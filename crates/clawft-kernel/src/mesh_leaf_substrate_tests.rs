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
use weftos_leaf_types::link::{ACK_MAGIC, FRAME_MAGIC, LeafCertificate, PublishAck, SignedPublish, node_id};

use super::serve_tests::memory_leaf_connection;
use super::*;
use crate::chain::ChainManager;
use crate::substrate_service::SubstrateService;
use crate::substrate_signed::WRITE_DENIED_SOURCE;

const VECTOR_SEED: &[u8; 32] = b"weftos-adr063-e1-test-vector-key";
const VECTOR_AUTHOR: &str = "a16f6b62cb07bdf98a2419a9df2bd6c3";
const VECTOR_SUFFIX: &str = "sensor/mic/summary";
const VECTOR_VALUE: &[u8] = b"{\"rms\":0.25,\"peak\":0.5}\n";

struct Leaf {
    _dir: tempfile::TempDir,
    rt: Arc<MeshRuntime>,
    ingress: Arc<LeafIngress>,
    svc: SubstrateService,
    chain: Arc<ChainManager>,
    machine: SigningKey,
    cert: LeafCertificate,
    key: SigningKey,
}

impl Leaf {
    fn enrolled() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                .expect("chmod");
        }
        let parent = SigningKey::from_bytes(&[51; 32]);
        let user_id = clawft_types::project::cert::key_id(&parent.verifying_key().to_bytes());
        let machine = SigningKey::from_bytes(&[52; 32]);
        let key = SigningKey::from_bytes(VECTOR_SEED);
        let cert = LeafCertificate::issue(
            &parent,
            format!("user:{user_id}"),
            machine.verifying_key().to_bytes(),
            key.verifying_key().to_bytes(),
            1,
            1,
            u64::MAX,
            vec!["substrate.publish".into()],
        )
        .expect("issue");
        assert_eq!(cert.leaf_id(), VECTOR_AUTHOR, "leaf id is the vector author");
        let ingress = Arc::new(LeafIngress::open(dir.path(), machine.clone()).expect("open"));
        std::fs::write(
            dir.path().join("registry").join(format!("{VECTOR_AUTHOR}.json")),
            serde_json::json!({"node_id": VECTOR_AUTHOR, "cert": cert}).to_string(),
        )
        .expect("enrol");
        let rt = Arc::new(MeshRuntime::new("srv".into()));
        rt.set_leaf_ingress(Arc::clone(&ingress)).ok().expect("ingress");
        let chain = Arc::new(ChainManager::new(0, 1000));
        rt.set_chain_manager(Arc::clone(&chain));
        let svc = SubstrateService::new();
        svc.set_mesh_bootstrap(node_id(&machine.verifying_key().to_bytes()));
        rt.set_leaf_substrate(svc.clone()).ok().expect("substrate");
        Self {
            _dir: dir,
            rt,
            ingress,
            svc,
            chain,
            machine,
            cert,
            key,
        }
    }

    /// A WLF1 frame to the leaf's own vector path whose envelope publishes
    /// the vector value to `path` as `seq`. The envelope is signed without
    /// the own-prefix check, so a foreign `path` reaches the daemon (the
    /// frame target itself must stay under the leaf's prefix).
    fn frame(&self, path: &str, seq: u64) -> SignedPublish {
        let stamp = Stamp {
            seq,
            ts_ms: unix_now_ms(),
        };
        let fields = EnvelopeFields::new(VECTOR_AUTHOR, stamp, DeltaRef::replace(path, VECTOR_VALUE))
            .expect("fields");
        let mut out = vec![0u8; 512];
        let (_, len) = EdgeEnvelope::sign_compact(fields, &self.key, &mut out).expect("fits");
        out.truncate(len);
        assert_eq!(&out[..compact::MAGIC.len()], &compact::MAGIC, "compact form");
        SignedPublish::sign(self.cert.clone(), &self.key, seq, own_path(), out).expect("sign frame")
    }

    fn denials(&self) -> Vec<serde_json::Value> {
        self.chain
            .tail(0)
            .into_iter()
            .filter(|e| e.source == WRITE_DENIED_SOURCE && e.kind == WRITE_DENIED_EVENT)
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

#[tokio::test]
async fn foreign_path_is_denied_once_without_ack() {
    let leaf = Leaf::enrolled();
    let other = node_id(&SigningKey::from_bytes(&[54; 32]).verifying_key().to_bytes());
    let path = format!("substrate/{other}/{VECTOR_SUFFIX}");
    let frame = leaf.frame(&path, 1);
    let (client, mut replies, task) = memory_leaf_connection(Arc::clone(&leaf.rt));
    client.send(wire(&frame)).await.expect("send");

    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("the connection closes")
        .expect("pump task");
    assert!(replies.try_recv().is_err(), "a denied write gets no ACK");
    let denials = leaf.denials();
    assert_eq!(denials.len(), 1, "one substrate.write.denied event: {denials:?}");
    assert_eq!(denials[0]["code"], "verify_failed");
    assert_eq!(denials[0]["author"], VECTOR_AUTHOR);
    assert_eq!(denials[0]["path"], path.as_str());
    assert_eq!(denials[0]["identity"], "verified");
    assert_eq!(leaf.ingress.floor_of(VECTOR_AUTHOR), None, "no floor commit");
    assert_eq!(leaf.read(&other, &path), None, "nothing written");
    drop(client);
}
