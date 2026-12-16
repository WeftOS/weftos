//! Blocking std::net port of the ESP32 leaf client
//! (`clawft-edge-pad-idf/src/mesh.rs`), outbound only.
//!
//! - Discovery: UDP `WLD1 | leaf id (32 hex) | nonce (16)` to the unicast
//!   hint (retried), then broadcast. Only a mesh-key-signed, scope- and
//!   nonce-bound `ParentAdvertisement` selects the TCP endpoint.
//! - Publish: `[u32 BE len][WLF1 || CBOR SignedPublish]`, oldest first; the
//!   frame leaves the journal only after its `WLA1` ACK verifies.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use weftos_leaf_types::link::{ParentAdvertisement, PublishAck, ACK_MAGIC, FRAME_MAGIC};

use crate::identity::{unix_now, Identity};
use crate::journal::Journal;

/// Parent replies (ACKs, or pushes we ignore) are bounded like the ESP32 leaf.
const RX_MAX: usize = 8192;
/// The parent refuses larger leaf frames.
const MAX_FRAME: usize = 32 * 1024;

pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut out = [0u8; N];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut out))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(out)
}

pub fn probe_request(leaf_id: &str, nonce: &[u8; 16]) -> Vec<u8> {
    let mut req = Vec::with_capacity(52);
    req.extend_from_slice(b"WLD1");
    req.extend_from_slice(leaf_id.as_bytes());
    req.extend_from_slice(nonce);
    req
}

/// What one discovery pass saw.
#[derive(Debug, Default)]
pub struct Discovery {
    /// The endpoint of the first verified advertisement.
    pub endpoint: Option<SocketAddr>,
    /// Probes sent, per target.
    pub probes: Vec<SocketAddr>,
    /// Datagrams received that did not verify (wrong key/scope/nonce, junk).
    pub rejected: Vec<SocketAddr>,
    pub last_error: Option<String>,
}

/// Send probes along `plan`, waiting `wait` after each. With `id = None`
/// (no certificate installed) a throwaway id is probed and nothing can
/// verify: the pass only shows whether anything answers on the network.
pub fn discover(id: Option<&Identity>, plan: &[SocketAddr], wait: Duration) -> Result<Discovery, String> {
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("bind discovery socket: {e}"))?;
    socket.set_broadcast(true).map_err(|e| format!("SO_BROADCAST: {e}"))?;
    let leaf_id = match id {
        Some(id) => id.leaf_id(),
        None => random_bytes::<16>()?.iter().map(|b| format!("{b:02x}")).collect(),
    };
    let mut seen = Discovery::default();
    for &target in plan {
        let nonce = random_bytes::<16>()?;
        seen.probes.push(target);
        if let Err(e) = socket.send_to(&probe_request(&leaf_id, &nonce), target) {
            seen.last_error = Some(format!("send to {target}: {e}"));
            continue;
        }
        let deadline = Instant::now() + wait;
        let mut buf = [0u8; 1024];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            socket.set_read_timeout(Some(left)).map_err(|e| format!("set timeout: {e}"))?;
            let (n, from) = match socket.recv_from(&mut buf) {
                Ok(r) => r,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => break,
                Err(e) => {
                    seen.last_error = Some(format!("recv: {e}"));
                    break;
                }
            };
            let verified = id.and_then(|id| {
                let ad = weftos_leaf_types::decode::<ParentAdvertisement>(&buf[..n]).ok()?;
                ad.verify_for(&id.cert.mesh_pubkey, &id.cert.parent_scope, unix_now(), &nonce).ok()?;
                ad.endpoint.parse::<SocketAddr>().ok()
            });
            match verified {
                Some(ep) => {
                    seen.endpoint = Some(ep);
                    return Ok(seen);
                }
                None => seen.rejected.push(from),
            }
        }
    }
    Ok(seen)
}

fn write_frame(sock: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    sock.write_all(&(payload.len() as u32).to_be_bytes())?;
    sock.write_all(payload)
}

fn read_frame(sock: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    sock.read_exact(&mut len).map_err(|e| format!("read reply length: {e}"))?;
    let len = u32::from_be_bytes(len) as usize;
    if !(1..=RX_MAX).contains(&len) {
        return Err(format!("invalid parent reply length {len}"));
    }
    let mut buf = vec![0u8; len];
    sock.read_exact(&mut buf).map_err(|e| format!("read reply: {e}"))?;
    Ok(buf)
}

/// Connect and send every journaled frame, oldest first. Returns how many
/// were acknowledged. Stops at the first error; unacknowledged frames stay
/// journaled byte-identical for the next attempt.
pub fn replay(journal: &mut Journal, endpoint: SocketAddr, timeout: Duration) -> Result<usize, String> {
    let mut sock = TcpStream::connect_timeout(&endpoint, timeout).map_err(|e| format!("connect {endpoint}: {e}"))?;
    // Long enough for the parent's fsync of its replay floor before the ACK.
    sock.set_read_timeout(Some(Duration::from_secs(10))).ok();
    sock.set_write_timeout(Some(Duration::from_secs(10))).ok();
    sock.set_nodelay(true).ok();
    let mut acked = 0;
    while let Some(frame) = journal.queue.oldest().cloned() {
        let mut wire = FRAME_MAGIC.to_vec();
        wire.extend_from_slice(&weftos_leaf_types::encode(&frame).map_err(|e| format!("encode frame: {e:?}"))?);
        if wire.len() > MAX_FRAME {
            return Err(format!("frame seq {} is {} bytes, over the {MAX_FRAME} parent bound", frame.seq, wire.len()));
        }
        write_frame(&mut sock, &wire).map_err(|e| format!("send seq {}: {e}", frame.seq))?;
        let ack = loop {
            let reply = read_frame(&mut sock)?;
            if let Some(body) = reply.strip_prefix(ACK_MAGIC) {
                break weftos_leaf_types::decode::<PublishAck>(body).map_err(|e| format!("decode ACK: {e:?}"))?;
            }
            // The router subscribes to nothing; any push is ignored.
        };
        journal.acknowledge(&ack)?;
        acked += 1;
    }
    Ok(acked)
}
