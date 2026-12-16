//! The Noise `CAP_LEAF` route against a certified-leaf re-enrollment
//! (`weaver leaf provision --leaf-seed`, `enroll --replace`, then the
//! `leaf.reset_floor` reset). Ported from the held WO-132 stack
//! (`27a0c8563`), adapted to the RC's reset (the floor is removed, not set to 0).
//!
//! The Noise route has no certificate and no durable floor: identity is the
//! hello key, bound to one session's handshake hash, and replay protection is
//! the session itself. These tests pin what that means around a reset, over
//! real TCP with a real Noise handshake and the same `LeafIngress` the WLF1
//! path uses:
//!
//! * a hello/session captured before the reset cannot be replayed after it;
//! * the leaf, with a fresh hello, is served after it;
//! * another key is refused, and cannot speak as the leaf;
//! * a pre-reset WLF1 frame is refused on a Noise route, with the floor and
//!   enrollment untouched, so the Noise route cannot reopen the WLF1 floor.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ed25519_dalek::SigningKey;
use weftos_leaf_types::link::{LeafCertificate, SignedPublish, ACK_MAGIC, FRAME_MAGIC};

use super::*;
use crate::error::KernelResult;
use crate::ipc::{KernelMessage, MessageTarget};
use crate::mesh::MeshTransport;
use crate::mesh_admit::{AdmitHello, CryptoGate, Verdict, VerdictRequest, VerdictSource, CAP_LEAF};
use crate::mesh_delivery::{LocalDelivery, PeerCtx};
use crate::mesh_ipc::{MeshIpcEnvelope, Scope};
use crate::mesh_leaf::LeafIngress;
use crate::mesh_noise::{EncryptedChannel, NoiseChannel, NoiseConfig, NoisePattern};
use crate::revocation::RevocationList;
use clawft_types::config::MeshAdmissionMode;

const GENESIS: [u8; 32] = [7u8; 32];

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() }

fn noise_keypair() -> snow::Keypair {
    snow::Builder::new("Noise_XX_25519_ChaChaPoly_SHA256".parse().unwrap()).generate_keypair().unwrap()
}

/// Permits only the enrolled leaf's node id, like a real membership list.
struct OnlyThis(String);

#[async_trait]
impl VerdictSource for OnlyThis {
    async fn verdict(&self, req: &VerdictRequest) -> Verdict {
        if req.node_id == self.0 { Verdict::Permit } else { Verdict::Deny("not a member".into()) }
    }
}

#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

#[async_trait]
impl LocalDelivery for Rec {
    async fn deliver(&self, _: &PeerCtx, _: Option<&Scope>, m: KernelMessage) -> KernelResult<()> {
        if let MessageTarget::Topic(t) = m.target { self.0.lock().unwrap().push(t); }
        Ok(())
    }
}

impl Rec {
    fn has(&self, t: &str) -> bool { self.0.lock().unwrap().iter().any(|x| x == t) }
    async fn wait(&self, t: &str) -> bool {
        for _ in 0..200 {
            if self.has(t) { return true; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    ingress: Arc<LeafIngress>,
    addr: String,
    rec: Arc<Rec>,
    task: tokio::task::JoinHandle<()>,
    parent: SigningKey,
    machine: SigningKey,
    leaf: SigningKey,
    scope: String,
    cert1: LeafCertificate,
    id: String,
}

impl Drop for Rig { fn drop(&mut self) { self.task.abort(); } }

fn issue(p: &SigningKey, scope: &str, m: &SigningKey, l: &SigningKey, serial: u64, issued: u64) -> LeafCertificate {
    LeafCertificate::issue(p, scope.to_owned(), m.verifying_key().to_bytes(), l.verifying_key().to_bytes(),
        serial, issued, u64::MAX, vec!["input.publish".into()]).unwrap()
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap(); }
    let parent = SigningKey::from_bytes(&[51; 32]);
    let machine = SigningKey::from_bytes(&[52; 32]);
    let leaf = SigningKey::from_bytes(&[53; 32]);
    let scope = format!("user:{}", clawft_types::project::cert::key_id(&parent.verifying_key().to_bytes()));
    let cert1 = issue(&parent, &scope, &machine, &leaf, 111, now() - 1000);
    let id = cert1.leaf_id();
    let ingress = Arc::new(LeafIngress::open(dir.path(), machine.clone()).unwrap());
    std::fs::write(dir.path().join("registry").join(format!("{id}.json")), serde_json::json!({"node_id": id, "cert": cert1}).to_string()).unwrap();
    let rec = Arc::new(Rec::default());
    let mut rt = MeshRuntime::new("srv".into());
    rt.set_local_delivery(rec.clone());
    let rt = Arc::new(rt);
    rt.set_leaf_ingress(ingress.clone()).ok().unwrap();
    let listener = crate::mesh_tcp::TcpTransport.listen("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let kp = noise_keypair();
    let cfg = Arc::new(NoiseConfig { pattern: NoisePattern::XX, local_private_key: kp.private.clone().try_into().unwrap(), remote_static_key: None, pq: crate::mesh_noise::MeshNoisePq::Classical });
    let dir2 = tempfile::tempdir().unwrap().keep();
    let gate = Arc::new(CryptoGate::new(GENESIS, Arc::new(RevocationList::new(dir2.join("revoked.json"))),
        Arc::new(OnlyThis(id.clone())), MeshAdmissionMode::Enforce));
    let task = tokio::spawn(serve_listener(Arc::clone(&rt), listener, Some(cfg), "tcp", "x", gate));
    Rig { _dir: dir, ingress, addr, rec, task, parent, machine, leaf, scope, cert1, id }
}

impl Rig {
    /// Parent-signed re-enrollment of the same leaf key (`enroll --replace`),
    /// then the floor reset the daemon runs for `leaf.reset_floor`.
    async fn reissue_and_reset(&self) -> LeafCertificate {
        let cert2 = issue(&self.parent, &self.scope, &self.machine, &self.leaf, 222, now() - 10);
        std::fs::write(self._dir.path().join("registry").join(format!("{}.json", self.id)),
            serde_json::json!({"node_id": self.id, "cert": cert2}).to_string()).unwrap();
        let _guard = self.ingress.lock.lock().await;
        self.ingress.reset_floor(&self.id).unwrap();
        cert2
    }
    fn wlf1(&self, cert: &LeafCertificate, seq: u64) -> (SignedPublish, Vec<u8>) {
        let topic = format!("mesh.leaf.{}.input", self.id);
        let msg = KernelMessage::new(0, MessageTarget::Topic("ipc.publish".into()),
            crate::ipc::MessagePayload::Json(serde_json::json!({"topic": topic, "message": format!("m{seq}")})));
        let env = MeshIpcEnvelope::new(self.id.clone(), "srv".into(), msg).to_bytes().unwrap();
        let f = SignedPublish::sign(cert.clone(), &self.leaf, seq, topic, env).unwrap();
        let mut wire = FRAME_MAGIC.to_vec();
        wire.extend_from_slice(&weftos_leaf_types::encode(&f).unwrap());
        (f, wire)
    }
    fn floor_and_enrollment(&self) -> (Option<Vec<u8>>, Vec<u8>) {
        (std::fs::read(self._dir.path().join("floors").join(format!("{}.json", self.id))).ok(),
         std::fs::read(self._dir.path().join("registry").join(format!("{}.json", self.id))).unwrap())
    }
}

struct Client { ch: Box<dyn EncryptedChannel>, static_pub: Vec<u8> }

impl Client {
    async fn connect(addr: &str) -> Self {
        let stream = crate::mesh_tcp::TcpTransport.connect(addr).await.unwrap();
        let kp = noise_keypair();
        let cfg = NoiseConfig { pattern: NoisePattern::XX, local_private_key: kp.private.clone().try_into().unwrap(), remote_static_key: None, pq: crate::mesh_noise::MeshNoisePq::Classical };
        Self { ch: Box::new(NoiseChannel::initiate(stream, &cfg).await.unwrap()), static_pub: kp.public }
    }
    fn hello(&self, k: &SigningKey) -> Vec<u8> {
        let hash = self.ch.handshake_hash().unwrap().to_vec();
        AdmitHello::sign(k, &hash, &self.static_pub, &GENESIS, now(), "esp32", vec![CAP_LEAF.to_owned()]).to_bytes()
    }
    async fn send(&mut self, b: &[u8]) { let _ = self.ch.send_encrypted(b).await; }
    async fn publish(&mut self, src: &str, topic: &str) {
        let msg = KernelMessage::text(0, MessageTarget::Topic(topic.into()), "x");
        self.send(&MeshIpcEnvelope::new(src.into(), "srv".into(), msg).to_bytes().unwrap()).await;
    }
    async fn closed(&mut self) -> bool {
        matches!(tokio::time::timeout(Duration::from_secs(3), self.ch.recv_encrypted()).await, Ok(Err(_)))
    }
    async fn reply(&mut self) -> Option<Vec<u8>> {
        tokio::time::timeout(Duration::from_secs(3), self.ch.recv_encrypted()).await.ok()?.ok()
    }
}

#[tokio::test]
async fn noise_leaf_session_captured_before_reset_cannot_replay_after_it() {
    let r = rig().await;
    let mut first = Client::connect(&r.addr).await;
    let captured_hello = first.hello(&r.leaf);
    first.send(&captured_hello).await;
    first.publish(&r.id, &format!("substrate/{}/before", r.id)).await;
    assert!(r.rec.wait(&format!("substrate/{}/before", r.id)).await, "leaf is served before the reset");

    r.reissue_and_reset().await;

    let mut replay = Client::connect(&r.addr).await;
    replay.send(&captured_hello).await;
    replay.publish(&r.id, &format!("substrate/{}/replayed", r.id)).await;
    assert!(replay.closed().await, "a hello from an earlier session must close the new one");
    assert!(!r.rec.has(&format!("substrate/{}/replayed", r.id)));
}

#[tokio::test]
async fn noise_leaf_with_a_fresh_hello_is_served_after_the_reset() {
    let r = rig().await;
    r.reissue_and_reset().await;
    let mut c = Client::connect(&r.addr).await;
    let h = c.hello(&r.leaf);
    c.send(&h).await;
    c.publish(&r.id, &format!("substrate/{}/after", r.id)).await;
    assert!(r.rec.wait(&format!("substrate/{}/after", r.id)).await);
}

#[tokio::test]
async fn another_key_is_refused_and_cannot_speak_as_the_leaf() {
    let r = rig().await;
    r.reissue_and_reset().await;
    let other = SigningKey::from_bytes(&[99; 32]);
    let mut c = Client::connect(&r.addr).await;
    let h = c.hello(&other);
    c.send(&h).await;
    c.publish(&r.id, &format!("substrate/{}/spoof", r.id)).await;
    assert!(c.closed().await, "a key the verdict source does not permit is closed out");
    assert!(!r.rec.has(&format!("substrate/{}/spoof", r.id)));
    // Even with the leaf's own id claimed over a session signed by another key.
    let mut c2 = Client::connect(&r.addr).await;
    let mut h2 = AdmitHello::parse_frame(&c2.hello(&other)).unwrap().unwrap();
    h2.node_id = r.id.clone();
    c2.send(&h2.to_bytes()).await;
    c2.publish(&r.id, &format!("substrate/{}/spoof2", r.id)).await;
    assert!(c2.closed().await);
    assert!(!r.rec.has(&format!("substrate/{}/spoof2", r.id)));
}

#[tokio::test]
async fn pre_reset_wlf1_frame_is_refused_on_a_noise_route_and_changes_nothing() {
    let r = rig().await;
    // Floor at 3 under cert 111, captured frames 1..=3.
    let mut wires = Vec::new();
    for seq in 1..=3 {
        let (f, wire) = r.wlf1(&r.cert1, seq);
        assert!(r.ingress.prepare(&f, now()).is_ok());
        r.ingress.commit(&f).unwrap();
        wires.push(wire);
    }
    let cert2 = r.reissue_and_reset().await;
    let before = r.floor_and_enrollment();

    // (a) Noise-admitted CAP_LEAF connection sending a captured WLF1 frame.
    let mut c = Client::connect(&r.addr).await;
    let h = c.hello(&r.leaf);
    c.send(&h).await;
    c.send(&wires[2]).await;
    assert!(c.closed().await, "a WLF1 frame on a Noise-admitted route closes it");
    // (b) The same frames as the first frame of a Noise session (no hello).
    for w in &wires {
        let mut c = Client::connect(&r.addr).await;
        c.send(w).await;
        assert!(c.closed().await, "pre-reset frame refused as not enrolled");
    }
    assert!(!r.rec.has(&format!("mesh.leaf.{}.input", r.id)), "nothing delivered");
    assert_eq!(r.floor_and_enrollment(), before, "floor and enrollment untouched");

    // The reset floor still works: the leaf's own first frame under cert 222 is ACKed.
    let (_, fresh) = r.wlf1(&cert2, 1);
    let mut c = Client::connect(&r.addr).await;
    c.send(&fresh).await;
    let ack = c.reply().await.expect("ack");
    assert!(ack.starts_with(ACK_MAGIC));
    assert!(r.rec.wait(&format!("mesh.leaf.{}.input", r.id)).await);
}
