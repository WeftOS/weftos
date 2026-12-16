//! ADR-063 E4, daemon side: certified-leaf substrate writes over WLF1.
//!
//! The leaf key is the E1/E4 test-vector key, so the leaf id is the vector
//! author and the payload is the vector envelope (same path suffix and
//! value) with a current stamp: the gate's clock-skew bound refuses the
//! vector's fixed 2025 timestamp.

use std::sync::Arc;
use std::time::Duration;

use clawft_substrate::WRITE_DENIED_EVENT;
use clawft_substrate::signed::weftos_substrate_envelope::{DeltaRef, EnvelopeFields, Stamp, compact};
use ed25519_dalek::SigningKey;
use weftos_leaf_types::link::{
    ACK_MAGIC, FRAME_MAGIC, LeafCertificate, PublishAck, PublishRefusal, REFUSAL_MAGIC, RefusalReason,
    SignedPublish, node_id,
};

use super::serve_tests::memory_leaf_connection;
use super::*;
use crate::chain::ChainManager;
use crate::mesh_leaf::refusal::DaemonClock;
use crate::substrate_service::SubstrateService;
use crate::substrate_signed::WRITE_DENIED_SOURCE;

const VECTOR_SEED: &[u8; 32] = b"weftos-adr063-e1-test-vector-key";
const VECTOR_AUTHOR: &str = "a16f6b62cb07bdf98a2419a9df2bd6c3";
const VECTOR_SUFFIX: &str = "sensor/mic/summary";
const VECTOR_VALUE: &[u8] = b"{\"rms\":0.25,\"peak\":0.5}\n";

struct Leaf {
    dir: tempfile::TempDir,
    rt: Arc<MeshRuntime>,
    ingress: Arc<LeafIngress>,
    svc: SubstrateService,
    chain: Arc<ChainManager>,
    machine: SigningKey,
    parent: SigningKey,
    cert: LeafCertificate,
    key: SigningKey,
}

impl Leaf {
    /// An enrolled leaf on a daemon whose clock has settled.
    fn enrolled() -> Self {
        Self::enrolled_with_uptime(DaemonClock::SETTLE)
    }

    /// An enrolled leaf on a daemon that booted `uptime` ago.
    fn enrolled_with_uptime(uptime: Duration) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                .expect("chmod");
        }
        let parent = SigningKey::from_bytes(&[51; 32]);
        let machine = SigningKey::from_bytes(&[52; 32]);
        let key = SigningKey::from_bytes(VECTOR_SEED);
        let cert = issue(&parent, &machine, &key, 1);
        assert_eq!(cert.leaf_id(), VECTOR_AUTHOR, "leaf id is the vector author");
        let ingress = Arc::new(LeafIngress::open(dir.path(), machine.clone()).expect("open"));
        enrol(&dir, &cert);
        let mut rt = MeshRuntime::new("srv".into());
        rt.set_uptime(uptime);
        let rt = Arc::new(rt);
        rt.set_leaf_ingress(Arc::clone(&ingress)).ok().expect("ingress");
        let chain = Arc::new(ChainManager::new(0, 1000));
        rt.set_chain_manager(Arc::clone(&chain));
        let svc = SubstrateService::new();
        svc.set_mesh_bootstrap(node_id(&machine.verifying_key().to_bytes()));
        rt.set_leaf_substrate(svc.clone()).ok().expect("substrate");
        Self {
            dir,
            rt,
            ingress,
            svc,
            chain,
            machine,
            parent,
            cert,
            key,
        }
    }

    /// Re-enrol the same leaf key under a certificate with a new serial,
    /// as an operator does for a reflashed pad.
    fn reissue(&mut self, serial: u64) {
        self.cert = issue(&self.parent, &self.machine, &self.key, serial);
        enrol(&self.dir, &self.cert);
    }

    /// A WLF1 frame to the leaf's own vector path whose envelope publishes
    /// the vector value to `path` as `seq`. The envelope is signed without
    /// the own-prefix check, so a foreign `path` reaches the daemon (the
    /// frame target itself must stay under the leaf's prefix).
    fn frame(&self, path: &str, seq: u64) -> SignedPublish {
        self.frame_at(path, seq, unix_now_ms())
    }

    /// [`Leaf::frame`] with the envelope stamped `ts_ms`.
    fn frame_at(&self, path: &str, seq: u64, ts_ms: u64) -> SignedPublish {
        self.frame_of(DeltaRef::replace(path, VECTOR_VALUE), seq, ts_ms)
    }

    /// A WLF1 frame to the leaf's own vector path carrying `delta` as
    /// `seq`, stamped `ts_ms`.
    fn frame_of(&self, delta: DeltaRef<'_>, seq: u64, ts_ms: u64) -> SignedPublish {
        self.frame_raw(own_path(), seq, self.envelope_of(delta, seq, ts_ms))
    }

    /// The compact edge envelope carrying `delta` as `seq`, stamped `ts_ms`.
    fn envelope_of(&self, delta: DeltaRef<'_>, seq: u64, ts_ms: u64) -> Vec<u8> {
        let stamp = Stamp { seq, ts_ms };
        let fields = EnvelopeFields::new(VECTOR_AUTHOR, stamp, delta).expect("fields");
        let mut out = vec![0u8; 512];
        let (_, len) = EdgeEnvelope::sign_compact(fields, &self.key, &mut out).expect("fits");
        out.truncate(len);
        assert_eq!(&out[..compact::MAGIC.len()], &compact::MAGIC, "compact form");
        out
    }

    /// A WLF1 frame to `target` carrying `payload` as `seq`, validly signed
    /// by the leaf whatever the payload holds.
    fn frame_raw(&self, target: String, seq: u64, payload: Vec<u8>) -> SignedPublish {
        SignedPublish::sign(self.cert.clone(), &self.key, seq, target, payload).expect("sign frame")
    }

    fn denials(&self) -> Vec<serde_json::Value> {
        self.chain
            .tail(0)
            .into_iter()
            .filter(|e| e.source == WRITE_DENIED_SOURCE && e.kind == WRITE_DENIED_EVENT)
            .filter_map(|e| e.payload)
            .collect()
    }

    /// The payloads of the `mesh` chain events of `kind`.
    fn mesh_events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.chain
            .tail(0)
            .into_iter()
            .filter(|e| e.source == "mesh" && e.kind == kind)
            .filter_map(|e| e.payload)
            .collect()
    }

    /// The value at `path`, read as its owner `owner`.
    fn read(&self, owner: &str, path: &str) -> Option<serde_json::Value> {
        let caller = format!("node:{owner}");
        self.svc
            .read(Some(&caller), path)
            .expect("owner may read its own path")
            .value
    }
}

fn issue(parent: &SigningKey, machine: &SigningKey, key: &SigningKey, serial: u64) -> LeafCertificate {
    let user_id = clawft_types::project::cert::key_id(&parent.verifying_key().to_bytes());
    LeafCertificate::issue(
        parent,
        format!("user:{user_id}"),
        machine.verifying_key().to_bytes(),
        key.verifying_key().to_bytes(),
        serial,
        // A re-issue is issued later than the certificate it replaces.
        serial,
        u64::MAX,
        vec!["substrate.publish".into(), "input.publish".into()],
    )
    .expect("issue")
}

fn enrol(dir: &tempfile::TempDir, cert: &LeafCertificate) {
    std::fs::write(
        dir.path().join("registry").join(format!("{VECTOR_AUTHOR}.json")),
        serde_json::json!({"node_id": VECTOR_AUTHOR, "cert": cert}).to_string(),
    )
    .expect("enrol");
}

fn own_path() -> String {
    format!("substrate/{VECTOR_AUTHOR}/{VECTOR_SUFFIX}")
}

fn wire(frame: &SignedPublish) -> Vec<u8> {
    let mut wire = FRAME_MAGIC.to_vec();
    wire.extend_from_slice(&weftos_leaf_types::encode(frame).expect("encode"));
    wire
}

#[tokio::test]
async fn own_path_envelope_lands_and_is_acked() {
    let leaf = Leaf::enrolled();
    let path = own_path();
    let frame = leaf.frame(&path, 1);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&frame)).await.expect("send");

    let reply = tokio::time::timeout(Duration::from_secs(5), replies.recv())
        .await
        .expect("reply in time")
        .expect("reply");
    assert!(reply.starts_with(ACK_MAGIC), "an applied write is ACKed");
    let ack: PublishAck = weftos_leaf_types::decode(&reply[ACK_MAGIC.len()..]).expect("ack");
    ack.verify(&leaf.machine.verifying_key().to_bytes(), &frame)
        .expect("ack signed by the machine key");
    assert_eq!(
        leaf.read(VECTOR_AUTHOR, &path),
        Some(serde_json::json!({"rms": 0.25, "peak": 0.5})),
        "the value landed in the substrate"
    );
    assert_eq!(
        leaf.ingress.floor_of(VECTOR_AUTHOR),
        Some((1, frame.digest())),
        "the replay floor is committed"
    );
    assert!(leaf.denials().is_empty(), "no denial: {:?}", leaf.denials());

    // The same frame on a new connection is a duplicate: ACKed again,
    // nothing applied twice, still no denial.
    task.abort();
    drop(client);
    let (retry, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    retry.send(wire(&frame)).await.expect("send");
    let reply = tokio::time::timeout(Duration::from_secs(5), replies.recv())
        .await
        .expect("reply in time")
        .expect("reply");
    assert!(reply.starts_with(ACK_MAGIC), "a duplicate is ACKed");
    assert!(leaf.denials().is_empty());
    task.abort();
}

async fn reply(replies: &mut tokio::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(5), replies.recv())
        .await
        .expect("reply in time")
        .expect("reply")
}

/// The reply must be a machine-signed refusal of `frame` for `reason`.
fn assert_refused(leaf: &Leaf, reply: &[u8], frame: &SignedPublish, reason: RefusalReason) {
    assert!(reply.starts_with(REFUSAL_MAGIC), "a WLR1 refusal, not an ACK");
    let refusal: PublishRefusal =
        weftos_leaf_types::decode(&reply[REFUSAL_MAGIC.len()..]).expect("refusal decodes");
    refusal
        .verify(&leaf.machine.verifying_key().to_bytes(), frame)
        .expect("refusal signed by the machine key and bound to the frame");
    assert_eq!(refusal.reason, reason);
}

#[tokio::test]
async fn foreign_path_is_refused_for_good_and_unblocks_the_journal() {
    let leaf = Leaf::enrolled();
    let other = node_id(&SigningKey::from_bytes(&[54; 32]).verifying_key().to_bytes());
    let path = format!("substrate/{other}/{VECTOR_SUFFIX}");
    let frame = leaf.frame(&path, 1);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&frame)).await.expect("send");

    assert_refused(&leaf, &reply(&mut replies).await, &frame, RefusalReason::NOT_OWNED);
    let denials = leaf.denials();
    assert_eq!(denials.len(), 1, "one substrate.write.denied event: {denials:?}");
    assert_eq!(denials[0]["code"], "verify_failed");
    assert_eq!(denials[0]["author"], VECTOR_AUTHOR);
    assert_eq!(denials[0]["path"], path.as_str());
    assert_eq!(denials[0]["identity"], "verified");
    assert_eq!(
        leaf.ingress.floor_of(VECTOR_AUTHOR),
        Some((1, frame.digest())),
        "the refused frame is consumed"
    );
    assert_eq!(leaf.read(&other, &path), None, "nothing written");

    // The entry behind it lands on the same connection.
    let next = leaf.frame(&own_path(), 2);
    client.send(wire(&next)).await.expect("send");
    assert!(reply(&mut replies).await.starts_with(ACK_MAGIC), "the next entry is ACKed");
    task.abort();
}

/// A leaf that predates WLR1 ignores the refusal and resends the frame on
/// every reconnect: it gets the same refusal, and nothing is applied or
/// chained again.
#[tokio::test]
async fn a_resent_refused_frame_gets_its_refusal_again() {
    let leaf = Leaf::enrolled();
    let frame = leaf.frame_at(&own_path(), 1, 0);
    for _ in 0..3 {
        let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
        client.send(wire(&frame)).await.expect("send");
        // Stamped near the epoch (pre-SNTP): older than any backlog bound.
        assert_refused(&leaf, &reply(&mut replies).await, &frame, RefusalReason::TOO_OLD);
        task.abort();
    }
    assert_eq!(leaf.denials().len(), 1, "applied once, chained once: {:?}", leaf.denials());
    assert_eq!(leaf.read(VECTOR_AUTHOR, &own_path()), None);
}

#[tokio::test]
async fn a_future_stamp_is_retried_and_its_denial_chained_once() {
    let leaf = Leaf::enrolled();
    let frame = leaf.frame_at(&own_path(), 1, unix_now_ms() + 3_600_000);
    for _ in 0..3 {
        let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
        client.send(wire(&frame)).await.expect("send");
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the connection closes")
            .expect("pump task");
        assert!(replies.try_recv().is_err(), "no ACK and no refusal: it may pass later");
        drop(client);
    }
    assert_eq!(leaf.ingress.floor_of(VECTOR_AUTHOR), None, "no floor commit");
    let denials = leaf.denials();
    assert_eq!(denials.len(), 1, "deduplicated per (author, envelope id): {denials:?}");
    assert_eq!(denials[0]["code"], "clock_skew");
}

#[tokio::test]
async fn an_offline_backlog_entry_lands() {
    let leaf = Leaf::enrolled();
    let frame = leaf.frame_at(&own_path(), 1, unix_now_ms() - 6 * 3_600_000);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&frame)).await.expect("send");
    assert!(reply(&mut replies).await.starts_with(ACK_MAGIC), "six hours of backlog is accepted");
    assert!(leaf.read(VECTOR_AUTHOR, &own_path()).is_some());
    assert!(leaf.denials().is_empty());
    task.abort();
}

#[tokio::test]
async fn reflash_reset_restarts_both_the_floor_and_the_envelope_seq() {
    let mut leaf = Leaf::enrolled();
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    for seq in 1..=2 {
        client.send(wire(&leaf.frame(&own_path(), seq))).await.expect("send");
        assert!(reply(&mut replies).await.starts_with(ACK_MAGIC));
    }
    task.abort();
    drop(client);

    // Reflashed: NVS is wiped, the pad is re-enrolled and its floor reset.
    leaf.reissue(2);
    {
        let _guard = leaf.ingress.lock.lock().await;
        assert_eq!(leaf.rt.reset_leaf_floor(VECTOR_AUTHOR).expect("reset"), Some(2));
    }
    let restarted = leaf.frame(&own_path(), 1);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&restarted)).await.expect("send");
    let got = reply(&mut replies).await;
    assert!(got.starts_with(ACK_MAGIC), "seq 1 lands after the reset, not StaleSeq");
    assert!(leaf.denials().is_empty(), "{:?}", leaf.denials());
    task.abort();
}

/// Send `frame` on a fresh connection and expect the connection to close
/// with no reply at all: no ACK and no refusal, so the leaf keeps the
/// entry and retries it.
async fn assert_kept(leaf: &Leaf, frame: &SignedPublish) {
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(frame)).await.expect("send");
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the connection closes")
        .expect("pump task");
    assert!(replies.try_recv().is_err(), "no ACK and no refusal: the leaf keeps the entry");
    drop(client);
}

/// The kernel store takes replace deltas only. An append from a leaf is
/// not refused for good: a later daemon may apply it, so the entry stays.
#[tokio::test]
async fn an_unsupported_op_keeps_the_entry() {
    let leaf = Leaf::enrolled();
    let frame = leaf.frame_of(DeltaRef::append(&own_path(), VECTOR_VALUE), 1, unix_now_ms());
    assert_kept(&leaf, &frame).await;
    assert_eq!(leaf.ingress.floor_of(VECTOR_AUTHOR), None, "no floor commit");
    assert_eq!(leaf.read(VECTOR_AUTHOR, &own_path()), None, "nothing written");
}

/// ADR-022: a terminal refusal deletes a durable write on the leaf, so it
/// is chained, once. A resend is answered from the floor and adds nothing.
#[tokio::test]
async fn a_terminal_refusal_is_chained_once() {
    use crate::mesh_leaf::refusal::FRAME_REFUSED_EVENT;

    let leaf = Leaf::enrolled();
    let other = node_id(&SigningKey::from_bytes(&[54; 32]).verifying_key().to_bytes());
    let frame = leaf.frame(&format!("substrate/{other}/{VECTOR_SUFFIX}"), 1);
    for _ in 0..3 {
        let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
        client.send(wire(&frame)).await.expect("send");
        assert_refused(&leaf, &reply(&mut replies).await, &frame, RefusalReason::NOT_OWNED);
        task.abort();
    }
    let events = leaf.mesh_events(FRAME_REFUSED_EVENT);
    assert_eq!(events.len(), 1, "one event per refused frame, none per resend: {events:?}");
    assert_eq!(
        events[0],
        serde_json::json!({
            "leaf_id": VECTOR_AUTHOR,
            "seq": 1,
            "frame_digest": hex::encode(frame.digest()),
            "reason": "not_owned",
            "reason_code": RefusalReason::NOT_OWNED.code(),
        }),
        "ids, digest and reason only; no payload bytes or keys"
    );
}

/// Frames the leaf signed but this daemon cannot use: version skew between
/// leaf and daemon, which a later daemon may resolve. Never refused for
/// good; the entry stays and the wedge is chained once per (leaf, seq).
#[tokio::test]
async fn a_payload_this_daemon_cannot_use_is_kept_and_chained_once() {
    use crate::mesh_leaf::refusal::{FRAME_REFUSED_EVENT, STUCK_EVENT};

    let leaf = Leaf::enrolled();
    let mut bad_sig = leaf.envelope_of(DeltaRef::replace(&own_path(), VECTOR_VALUE), 1, unix_now_ms());
    *bad_sig.last_mut().expect("signature bytes") ^= 0x01;
    let id = VECTOR_AUTHOR;
    let cases = [
        ("verify_failed", leaf.frame_raw(own_path(), 1, bad_sig)),
        ("payload_decode", leaf.frame_raw(own_path(), 1, b"WSEC\x09 a newer compact form".to_vec())),
        ("ipc_route", leaf.frame_raw(format!("mesh.leaf.{id}.input"), 1, b"not a mesh envelope".to_vec())),
    ];
    for (reason, frame) in &cases {
        for _ in 0..3 {
            assert_kept(&leaf, frame).await;
        }
        assert_eq!(leaf.ingress.floor_of(VECTOR_AUTHOR), None, "{reason}: no floor commit");
    }
    assert!(leaf.mesh_events(FRAME_REFUSED_EVENT).is_empty());
    let stuck = leaf.mesh_events(STUCK_EVENT);
    // All three are seq 1 of the same leaf: one event for the pair, with
    // the retries counted on the next one after the window.
    assert_eq!(stuck.len(), 1, "once per (leaf, seq): {stuck:?}");
    assert_eq!(stuck[0]["leaf_id"], VECTOR_AUTHOR);
    assert_eq!(stuck[0]["seq"], 1);
    assert_eq!(stuck[0]["reason"], "verify_failed");
    assert_eq!(stuck[0]["frame_digest"], hex::encode(cases[0].1.digest()));
    assert_eq!(leaf.read(VECTOR_AUTHOR, &own_path()), None, "nothing written");

    // The good frame for that seq lands once the daemon can use it.
    let good = leaf.frame(&own_path(), 1);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&good)).await.expect("send");
    assert!(reply(&mut replies).await.starts_with(ACK_MAGIC));
    task.abort();
}

#[test]
fn only_reasons_that_hold_forever_are_terminal() {
    use clawft_substrate::DenialReason;
    use clawft_substrate::signed::weftos_substrate_envelope::VerifyError;

    use crate::mesh_leaf::refusal::denial_refusal;

    let now = 10_000_000;
    let cases = [
        (DenialReason::Verify(VerifyError::PathNotOwned), Some(RefusalReason::NOT_OWNED)),
        (DenialReason::StaleSeq { seq: 1, high_water: 2 }, Some(RefusalReason::STALE_SEQ)),
        (DenialReason::ClockSkew { ts_ms: 1, now_ms: now }, Some(RefusalReason::TOO_OLD)),
        (DenialReason::ClockSkew { ts_ms: now + 1, now_ms: now }, None),
        (DenialReason::Verify(VerifyError::BadSignature), None),
        (DenialReason::Verify(VerifyError::IdMismatch), None),
        (DenialReason::Verify(VerifyError::UnknownAuthor), None),
        (DenialReason::NonCanonicalPath, None),
        (DenialReason::MalformedValue, None),
        (DenialReason::UnsupportedOp, None),
        (DenialReason::ForeignPrefix, None),
        (DenialReason::Unowned, None),
        (DenialReason::MeshOwnedRequiresBootstrap, None),
    ];
    for (reason, want) in cases {
        assert_eq!(denial_refusal(reason, DaemonClock::Settled), want, "{reason:?}");
    }
    // Within the boot window the daemon's own clock may still step.
    let too_old = DenialReason::ClockSkew { ts_ms: 1, now_ms: now };
    assert_eq!(denial_refusal(too_old, DaemonClock::Settling), None);
    assert_eq!(DaemonClock::after(DaemonClock::SETTLE - Duration::from_secs(1)), DaemonClock::Settling);
    assert_eq!(DaemonClock::after(DaemonClock::SETTLE), DaemonClock::Settled);
}

/// Within ten minutes of daemon boot its wall clock may not be synced yet,
/// so a stamp that looks older than the backlog bound keeps the entry.
#[tokio::test]
async fn too_old_is_not_terminal_right_after_boot() {
    use crate::mesh_leaf::refusal::STUCK_EVENT;

    let leaf = Leaf::enrolled_with_uptime(Duration::from_secs(60));
    let frame = leaf.frame_at(&own_path(), 1, 0);
    assert_kept(&leaf, &frame).await;
    assert_eq!(leaf.ingress.floor_of(VECTOR_AUTHOR), None, "no floor commit");
    let stuck = leaf.mesh_events(STUCK_EVENT);
    assert_eq!(stuck.len(), 1, "{stuck:?}");
    assert_eq!(stuck[0]["reason"], "clock_skew");
}

/// The 24 h edge backlog relies on the durable leaf floor, so it is
/// WLF1-only: `substrate.publish` (the RPC path) resolves authors through
/// the node registry, which grants the daemon class only, and refuses an
/// enrolled leaf's edge envelope even when the leaf's key is also
/// registered there.
#[test]
fn the_rpc_path_refuses_an_enrolled_leafs_edge_envelope() {
    use clawft_substrate::DenialReason;
    use clawft_substrate::signed::weftos_substrate_envelope::VerifyError;

    use crate::node_registry::NodeRegistry;
    use crate::substrate_service::SignedPublishError;
    use crate::substrate_signed::{ChainDenialSink, DenialBudgets, EnvelopeWire, SignedApplyContext};

    let leaf = Leaf::enrolled();
    let bytes = leaf.envelope_of(DeltaRef::replace(&own_path(), VECTOR_VALUE), 1, unix_now_ms());
    let wire = EnvelopeWire::from_edge(&EdgeEnvelope::decode_compact(&bytes).expect("compact"));
    let policy = leaf.svc.write_policy().expect("policy");
    let budgets = DenialBudgets::default();
    let sink = ChainDenialSink::new(&budgets);
    let publish = |nodes: &NodeRegistry| {
        let ctx = SignedApplyContext { registry: nodes, policy: &policy, now_ms: unix_now_ms(), denials: &sink };
        match wire.open(|env| leaf.svc.publish_signed(env, &ctx)).expect("wire opens") {
            Err(SignedPublishError::Denied(denial)) => denial.reason(),
            other => panic!("expected a denial, got {other:?}"),
        }
    };

    let nodes = NodeRegistry::new();
    assert_eq!(publish(&nodes), DenialReason::Verify(VerifyError::UnknownAuthor));
    let registered = nodes.register(leaf.key.verifying_key().to_bytes(), None);
    assert_eq!(registered.node_id, VECTOR_AUTHOR, "same id as the enrolled leaf");
    assert_eq!(publish(&nodes), DenialReason::Verify(VerifyError::NotEdgeIdentity));
    assert_eq!(leaf.read(VECTOR_AUTHOR, &own_path()), None, "nothing written");
}
