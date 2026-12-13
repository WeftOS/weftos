//! Seeds this node dials are verified at both ends under `enforce` with no
//! extra configuration (ADR-122 section 14 needs a verified peer on both
//! sides). Real TCP and Noise on 127.0.0.1 with ephemeral ports, two
//! runtimes in one process.
use super::*;
use crate::mesh::MeshTransport;
use crate::mesh_admit::{CryptoGate, DialIdentity, OpenVerdicts, PeerClass};
use crate::mesh_framing::{FrameType, MeshFrame};
use crate::mesh_noise::NoisePattern;
use crate::mesh_runtime::{MeshAuthentication, PeerFrameSink};
use clawft_types::config::MeshAdmissionMode;
use ed25519_dalek::SigningKey;
use std::sync::Mutex;
use std::time::Duration;

const GENESIS: [u8; 32] = [57; 32];
const SETTLE: Duration = Duration::from_secs(10);

/// What a frame sink saw: the sender, whether its grant would qualify for
/// the cogbus hub (an admitted full node), and the payload.
#[derive(Default)]
struct Sink(Mutex<Vec<(String, bool, Vec<u8>)>>);

impl Sink {
    fn payloads(&self) -> Vec<Vec<u8>> {
        self.0.lock().unwrap().iter().map(|(_, _, p)| p.clone()).collect()
    }
}

impl PeerFrameSink for Sink {
    fn on_peer_frame(&self, ctx: &PeerCtx, frame: MeshFrame) {
        let qualifies = ctx.grant().is_some_and(|g| g.admitted && g.class == PeerClass::Node && g.trust_scope);
        self.0.lock().unwrap().push((ctx.peer_id.clone(), qualifies, frame.payload));
    }
}

struct Node {
    id: String,
    identity: Arc<DialIdentity>,
    noise: Arc<NoiseConfig>,
    rt: Arc<MeshRuntime>,
    gate: Arc<dyn AdmissionGate>,
    sink: Arc<Sink>,
    _files: tempfile::TempDir,
}

impl Node {
    /// A runtime as the daemon builds it under `mode`: authentication
    /// installed with `require_authenticated_seeds` off (no nested mesh).
    fn new(seed: u8, mode: MeshAdmissionMode) -> Self {
        let files = tempfile::tempdir().unwrap();
        let identity = Arc::new(DialIdentity {
            key: SigningKey::from_bytes(&[seed; 32]),
            genesis: GENESIS,
            platform: "seed-verify-test".into(),
            capabilities: Vec::new(),
            ml_key: None,
        });
        let noise = Arc::new(NoiseConfig {
            pattern: NoisePattern::XX,
            local_private_key: [seed.wrapping_add(100); 32],
            remote_static_key: None,
            pq: crate::mesh_noise::MeshNoisePq::Classical,
        });
        let gate: Arc<dyn AdmissionGate> = Arc::new(CryptoGate::new(
            GENESIS,
            Arc::new(crate::revocation::RevocationList::new(files.path().join("revocations.json"))),
            Arc::new(OpenVerdicts),
            mode,
        ));
        let id = crate::node_id_from_pubkey(&identity.key.verifying_key().to_bytes());
        let rt = Arc::new(MeshRuntime::new(id.clone()));
        rt.set_enforcing(mode == MeshAdmissionMode::Enforce);
        assert!(rt.set_authentication(MeshAuthentication {
            gate: Arc::clone(&gate),
            identity: Arc::clone(&identity),
            noise_static: noise_static_public(&noise.local_private_key).unwrap(),
            require_authenticated_seeds: false,
        }));
        let sink = Arc::new(Sink::default());
        rt.set_frame_sink(FrameType::TopicData, sink.clone());
        Self { id, identity, noise, rt, gate, sink, _files: files }
    }

    /// Listen on an ephemeral port; returns the address and the accept task.
    async fn listen(&self) -> (String, tokio::task::JoinHandle<()>) {
        let listener = crate::mesh_tcp::TcpTransport.listen("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let task = tokio::spawn(serve_listener(
            Arc::clone(&self.rt),
            listener,
            Some(Arc::clone(&self.noise)),
            "tcp",
            "test",
            Arc::clone(&self.gate),
        ));
        (addr, task)
    }

    /// Dial `seed` (an `addr#node-id` entry) with quick redials.
    fn dial(&self, seed: String) -> Vec<tokio::task::JoinHandle<()>> {
        let timing = SeedTiming {
            base: Duration::from_millis(50),
            max: Duration::from_millis(200),
            stable: Duration::from_secs(30),
            idle: Duration::from_secs(30),
        };
        connect_seeds_with(&self.rt, &[seed], "tcp", Some(Arc::clone(&self.noise)), Some(Arc::clone(&self.identity)), timing)
    }

    fn send(&self, to: &Node, payload: &[u8]) -> bool {
        self.rt.try_send_frame(&to.id, &MeshFrame { frame_type: FrameType::TopicData, payload: payload.to_vec() })
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(SETTLE, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// Send `payload` from `from` to `to` until the sink at `to` has it.
async fn deliver(from: &Node, to: &Node, payload: &[u8]) {
    tokio::time::timeout(SETTLE, async {
        loop {
            from.send(to, payload);
            if to.sink.payloads().iter().any(|p| p == payload) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("frame {payload:?} from {} never reached {}", from.id, to.id));
}

fn stop(tasks: impl IntoIterator<Item = tokio::task::JoinHandle<()>>) {
    for t in tasks {
        t.abort();
    }
}

#[tokio::test]
async fn enforce_verifies_a_dialled_seed_at_both_ends() {
    let (a, b) = (Node::new(61, MeshAdmissionMode::Enforce), Node::new(62, MeshAdmissionMode::Enforce));
    let (addr, server) = a.listen().await;
    // B dials A. Before the fix B's route to A stayed unverified, so B's
    // adverts to A were never sent and A's frames to B were dropped.
    let dials = b.dial(format!("{addr}#{}", a.id));
    until("both ends verified", || b.rt.peer_verified(&a.id) && a.rt.peer_verified(&b.id)).await;
    assert!(a.rt.peer_licensed(&b.id) && b.rt.peer_licensed(&a.id), "both ends see a full node");
    // A topic frame published on B reaches the subscriber on A, and the reply
    // A sends over the same connection reaches B.
    deliver(&b, &a, b"b-to-a").await;
    deliver(&a, &b, b"a-to-b").await;
    for (who, sink, from) in [("A", &a.sink, &b.id), ("B", &b.sink, &a.id)] {
        let seen = sink.0.lock().unwrap();
        assert!(!seen.is_empty() && seen.iter().all(|(id, qualifies, _)| id == from && *qualifies),
            "{who} must see only grants that qualify for the topic hub: {:?}", seen.iter().map(|s| (&s.0, s.1)).collect::<Vec<_>>());
    }
    stop(dials);
    server.abort();
}

#[tokio::test]
async fn enforce_leaves_an_unpinned_seed_as_it_was() {
    let (a, b) = (Node::new(63, MeshAdmissionMode::Enforce), Node::new(64, MeshAdmissionMode::Enforce));
    let (addr, server) = a.listen().await;
    let dials = b.dial(addr.clone());
    // No pinned id: nothing to check a hello against, so B keeps the
    // one-way dial and does not hang waiting for a reply.
    until("the unpinned dial to connect", || b.rt.peer_ids().contains(&addr)).await;
    assert!(!b.rt.peer_verified(&addr), "an unpinned seed is not verified");
    stop(dials);
    server.abort();
}

#[tokio::test]
async fn mutual_dial_stays_verified_and_carries_frames_both_ways() {
    let (a, b) = (Node::new(65, MeshAdmissionMode::Enforce), Node::new(66, MeshAdmissionMode::Enforce));
    let (addr_a, server_a) = a.listen().await;
    let (addr_b, server_b) = b.listen().await;
    let mut tasks = a.dial(format!("{addr_b}#{}", b.id));
    tasks.extend(b.dial(format!("{addr_a}#{}", a.id)));
    until("both ends verified", || b.rt.peer_verified(&a.id) && a.rt.peer_verified(&b.id)).await;
    // Frames cross in both directions, and keep doing so: two connections
    // between the pair must settle on a route, not take turns closing each
    // other.
    deliver(&a, &b, b"first-a").await;
    deliver(&b, &a, b"first-b").await;
    let mut events = a.rt.subscribe_peer_events();
    let end = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut n = 0u32;
    while tokio::time::Instant::now() < end {
        n += 1;
        let (pa, pb) = (format!("a-{n}").into_bytes(), format!("b-{n}").into_bytes());
        deliver(&a, &b, &pa).await;
        deliver(&b, &a, &pb).await;
        assert!(a.rt.peer_verified(&b.id) && b.rt.peer_verified(&a.id), "route lost verification at round {n}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let mut left = 0;
    while let Ok(ev) = events.try_recv() {
        if matches!(ev, crate::mesh_discovery::MeshPeerEvent::Left { .. }) {
            left += 1;
        }
    }
    assert_eq!(left, 0, "the pair kept dropping each other's route over {n} rounds");
    stop(tasks);
    server_a.abort();
    server_b.abort();
}

#[tokio::test]
async fn observe_keeps_the_one_way_seed_dial() {
    let (a, b) = (Node::new(67, MeshAdmissionMode::Observe), Node::new(68, MeshAdmissionMode::Observe));
    let (addr, server) = a.listen().await;
    let dials = b.dial(format!("{addr}#{}", a.id));
    until("the observe dial to connect", || b.rt.peer_ids().contains(&addr)).await;
    // Unchanged: the dialled connection is not a verified member, and a
    // topic frame over it is dropped before any sink sees it.
    assert!(!b.rt.peer_verified(&a.id), "observe must not start verifying dialled seeds");
    assert!(!b.rt.peer_verified(&addr));
    for _ in 0..20 {
        a.send(&b, b"nope");
        b.send(&a, b"nope");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(b.sink.payloads().is_empty() && a.sink.payloads().is_empty(),
        "observe must not deliver topic frames over an unverified connection");
    stop(dials);
    server.abort();
}
