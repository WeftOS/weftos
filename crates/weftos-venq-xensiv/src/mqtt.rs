//! Hand-rolled MQTT 3.1.1 publisher (QoS 0 only, no auth by owner decision).
//!
//! The broker is open/anonymous: CONNECT carries no username or password.
//! The client keeps a Last Will of `offline` (retained) on the status topic
//! and publishes `online` (retained) after CONNACK. The MCU path never blocks
//! on MQTT: messages go through a bounded queue with `try_send`, and are
//! dropped (and counted) when the queue is full or the broker is away.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::time::{Instant, interval_at, sleep, timeout};

use crate::stats::Stats;
use crate::topics::MqttMessage;

/// Keepalive advertised in CONNECT, seconds.
pub const KEEPALIVE_SECS: u16 = 60;
/// Reconnect backoff bounds.
pub const BACKOFF_MIN: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);
const QUEUE_DEPTH: usize = 256;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

// ------------------------------------------------------------- packets

/// Largest MQTT remaining length.
pub const MAX_REMAINING: usize = 268_435_455;

/// MQTT "remaining length" varint (1..=4 bytes); `None` above 256 MiB - 1.
pub fn remaining_length(mut n: usize) -> Option<Vec<u8>> {
    if n > MAX_REMAINING {
        return None;
    }
    let mut out = Vec::with_capacity(4);
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            return Some(out);
        }
    }
}

fn put_str(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s);
}

/// Last Will: topic, payload, retain.
pub struct Will<'a> {
    pub topic: &'a str,
    pub payload: &'a [u8],
    pub retain: bool,
}

/// CONNECT: clean session, no credentials, optional will (QoS 0).
/// Strings are small by construction (`--node` is validated to 32 characters).
pub fn connect_packet(client_id: &str, keepalive: u16, will: Option<&Will<'_>>) -> Vec<u8> {
    let mut flags = 0x02; // clean session
    if let Some(w) = will {
        flags |= 0x04;
        if w.retain {
            flags |= 0x20;
        }
    }
    let mut body = Vec::new();
    put_str(&mut body, b"MQTT");
    body.push(4); // protocol level 3.1.1
    body.push(flags);
    body.extend_from_slice(&keepalive.to_be_bytes());
    put_str(&mut body, client_id.as_bytes());
    if let Some(w) = will {
        put_str(&mut body, w.topic.as_bytes());
        put_str(&mut body, w.payload);
    }
    let mut out = vec![0x10];
    out.extend(remaining_length(body.len()).expect("CONNECT body is tiny"));
    out.extend(body);
    out
}

/// PUBLISH, QoS 0. `None` when the topic does not fit a u16 length or the
/// packet exceeds the MQTT maximum; never panics.
pub fn publish_packet(topic: &str, payload: &[u8], retain: bool) -> Option<Vec<u8>> {
    if topic.len() > usize::from(u16::MAX) {
        return None;
    }
    let mut out = vec![0x30 | u8::from(retain)];
    out.extend(remaining_length(2usize.checked_add(topic.len())?.checked_add(payload.len())?)?);
    put_str(&mut out, topic.as_bytes());
    out.extend_from_slice(payload);
    Some(out)
}

pub const PINGREQ: [u8; 2] = [0xc0, 0x00];
pub const DISCONNECT: [u8; 2] = [0xe0, 0x00];

/// Validate a CONNACK; `Ok` only for "connection accepted".
pub fn check_connack(b: &[u8; 4]) -> Result<()> {
    if b[0] != 0x20 || b[1] != 2 {
        bail!("not a CONNACK: {b:02x?}");
    }
    match b[3] {
        0 => Ok(()),
        rc => bail!("broker refused connection (CONNACK return code {rc})"),
    }
}

// -------------------------------------------------------------- client

enum Cmd {
    Publish(MqttMessage),
    Shutdown,
}

/// Connection settings.
#[derive(Debug, Clone)]
pub struct MqttConfig {
    pub addr: String,
    pub client_id: String,
    pub status_topic: String,
}

/// Cheap, cloneable, non-blocking publisher handle.
#[derive(Clone)]
pub struct MqttHandle {
    tx: mpsc::Sender<Cmd>,
    stats: Arc<Stats>,
}

impl MqttHandle {
    /// Queue a message; never blocks. Counts a drop when the queue is full.
    pub fn publish(&self, msg: MqttMessage) {
        if self.tx.try_send(Cmd::Publish(msg)).is_err() {
            Stats::inc(&self.stats.mqtt_dropped);
        }
    }

    /// Flush what is queued, publish `offline`, disconnect, and stop.
    pub async fn shutdown(&self) {
        let _ = timeout(IO_TIMEOUT, self.tx.send(Cmd::Shutdown)).await;
    }
}

/// Spawn the client task. Await the returned handle after [`MqttHandle::shutdown`].
pub fn spawn(cfg: MqttConfig, stats: Arc<Stats>) -> (MqttHandle, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
    let handle = MqttHandle { tx, stats: Arc::clone(&stats) };
    (handle, tokio::spawn(run(cfg, rx, stats)))
}

async fn run(cfg: MqttConfig, mut rx: mpsc::Receiver<Cmd>, stats: Arc<Stats>) {
    let mut backoff = BACKOFF_MIN;
    loop {
        let mut connected = false;
        match session(&cfg, &mut rx, &stats, &mut connected).await {
            Ok(()) => return,
            Err(e) => tracing::warn!(broker = %cfg.addr, "mqtt session ended: {e:#}"),
        }
        Stats::inc(&stats.mqtt_reconnects);
        if connected {
            backoff = BACKOFF_MIN;
        }
        // While away, drain (and count) instead of queueing stale readings.
        let wake = sleep(backoff);
        tokio::pin!(wake);
        loop {
            tokio::select! {
                () = &mut wake => break,
                cmd = rx.recv() => match cmd {
                    None | Some(Cmd::Shutdown) => return,
                    Some(Cmd::Publish(_)) => Stats::inc(&stats.mqtt_dropped),
                },
            }
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

async fn send(wr: &mut OwnedWriteHalf, bytes: &[u8]) -> Result<()> {
    timeout(IO_TIMEOUT, wr.write_all(bytes)).await.context("write timed out")??;
    Ok(())
}

/// One connection. `Ok(())` means an orderly stop; `Err` means reconnect.
async fn session(
    cfg: &MqttConfig,
    rx: &mut mpsc::Receiver<Cmd>,
    stats: &Stats,
    connected: &mut bool,
) -> Result<()> {
    let stream = timeout(IO_TIMEOUT, TcpStream::connect(&cfg.addr))
        .await
        .context("connect timed out")?
        .with_context(|| format!("connect {}", cfg.addr))?;
    stream.set_nodelay(true).ok();
    let (mut rd, mut wr) = stream.into_split();

    let will = Will { topic: &cfg.status_topic, payload: b"offline", retain: true };
    send(&mut wr, &connect_packet(&cfg.client_id, KEEPALIVE_SECS, Some(&will))).await?;
    let mut ack = [0u8; 4];
    timeout(IO_TIMEOUT, rd.read_exact(&mut ack)).await.context("CONNACK timed out")??;
    check_connack(&ack)?;
    *connected = true;
    tracing::info!(broker = %cfg.addr, client = %cfg.client_id, "mqtt connected");
    send(&mut wr, &publish_packet(&cfg.status_topic, b"online", true).context("status packet")?).await?;

    let period = Duration::from_secs(u64::from(KEEPALIVE_SECS) / 2);
    let mut ping = interval_at(Instant::now() + period, period);
    let mut last_rx = Instant::now();
    let mut buf = [0u8; 512];
    loop {
        tokio::select! {
            cmd = rx.recv() => match cmd {
                Some(Cmd::Publish(m)) => {
                    let Some(pkt) = publish_packet(&m.topic, &m.payload, m.retain) else {
                        Stats::inc(&stats.mqtt_dropped); // unencodable: never panic, never reconnect
                        continue;
                    };
                    match send(&mut wr, &pkt).await {
                        Ok(()) => Stats::inc(&stats.mqtt_published),
                        Err(e) => {
                            Stats::inc(&stats.mqtt_dropped);
                            return Err(e);
                        }
                    }
                }
                Some(Cmd::Shutdown) | None => {
                    if let Some(p) = publish_packet(&cfg.status_topic, b"offline", true) {
                        let _ = send(&mut wr, &p).await;
                    }
                    let _ = send(&mut wr, &DISCONNECT).await;
                    return Ok(());
                }
            },
            n = rd.read(&mut buf) => {
                if n.context("read")? == 0 {
                    bail!("broker closed the connection");
                }
                last_rx = Instant::now(); // PINGRESP and anything else: liveness only
            }
            _ = ping.tick() => {
                if last_rx.elapsed() > period * 3 {
                    bail!("no traffic from broker for {:?}", last_rx.elapsed());
                }
                send(&mut wr, &PINGREQ).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_length_varint_boundaries() {
        assert_eq!(remaining_length(0).unwrap(), [0x00]);
        assert_eq!(remaining_length(127).unwrap(), [0x7f]);
        assert_eq!(remaining_length(128).unwrap(), [0x80, 0x01]);
        assert_eq!(remaining_length(16_383).unwrap(), [0xff, 0x7f]);
        assert_eq!(remaining_length(16_384).unwrap(), [0x80, 0x80, 0x01]);
        assert_eq!(remaining_length(2_097_151).unwrap(), [0xff, 0xff, 0x7f]);
        assert_eq!(remaining_length(2_097_152).unwrap(), [0x80, 0x80, 0x80, 0x01]);
        assert_eq!(remaining_length(MAX_REMAINING).unwrap(), [0xff, 0xff, 0xff, 0x7f]);
        assert_eq!(remaining_length(MAX_REMAINING + 1), None);
        assert_eq!(remaining_length(usize::MAX), None);
    }

    #[test]
    fn connect_with_will_golden() {
        let will = Will { topic: "t/s", payload: b"offline", retain: true };
        let got = connect_packet("c", 60, Some(&will));
        let mut want = vec![0x10, 27, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x26, 0, 60, 0, 1, b'c', 0, 3];
        want.extend_from_slice(b"t/s");
        want.extend_from_slice(&[0, 7]);
        want.extend_from_slice(b"offline");
        assert_eq!(got, want);
    }

    #[test]
    fn connect_without_will_and_without_credentials() {
        let got = connect_packet("id", 60, None);
        // flags = clean session only: no username/password/will bits
        assert_eq!(got, [0x10, 14, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x02, 0, 60, 0, 2, b'i', b'd']);
        let will = Will { topic: "t", payload: b"x", retain: false };
        assert_eq!(connect_packet("i", 60, Some(&will))[9], 0x06);
        assert_eq!(connect_packet("i", 60, Some(&will))[9] & 0xc0, 0, "no user/pass flags");
    }

    #[test]
    fn publish_qos0_golden() {
        assert_eq!(publish_packet("a/b", b"hi", false).unwrap(), [0x30, 7, 0, 3, b'a', b'/', b'b', b'h', b'i']);
        assert_eq!(publish_packet("a/b", b"hi", true).unwrap()[0], 0x31);
        let big = publish_packet("t", &[0u8; 200], false).unwrap();
        assert_eq!(&big[..3], [0x30, 0xcb, 0x01]); // 2+1+200 = 203 = 0xCB 0x01
    }

    #[test]
    fn publish_packet_refuses_instead_of_panicking() {
        let long_topic = "t".repeat(usize::from(u16::MAX) + 1);
        assert_eq!(publish_packet(&long_topic, b"x", false), None);
        assert!(publish_packet(&"t".repeat(usize::from(u16::MAX)), b"x", false).is_some());
    }

    #[test]
    fn fixed_packets() {
        assert_eq!(PINGREQ, [0xc0, 0]);
        assert_eq!(DISCONNECT, [0xe0, 0]);
    }

    #[test]
    fn connack_parsing() {
        assert!(check_connack(&[0x20, 2, 0, 0]).is_ok());
        assert!(check_connack(&[0x20, 2, 0, 5]).is_err());
        assert!(check_connack(&[0x30, 2, 0, 0]).is_err());
    }
}
