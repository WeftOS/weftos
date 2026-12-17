//! Mesh topics through the daemon's pieces: the exposure registry as the
//! hub's gate, and two kernel mesh runtimes carrying raw 0x12/0x13 frames.

use std::sync::Arc;
use std::time::Duration;

use clawft_kernel::exposure::{Audience, ExposureRegistry, ExposureState};
use clawft_kernel::mesh_admit::PeerClass;
use clawft_kernel::mesh_delivery::PeerCtx;
use clawft_kernel::mesh_runtime::MeshRuntime;
use clawft_types::cog_topics::{InputPolicy, MeshLimits, TopicClass};
use serde_json::json;
use weftos_cogbus::mesh::{MeshAudience, PeerInfo, TopicExposures};
use weftos_cogbus::{Broker, BrokerConfig, InputSpec, InstanceSpec, OutputSpec, Session, TopicInfo};

use super::{PairedFn, RegistryExposures, build};
use crate::cogbus_activity::topic_exposure;

const ID: &str = "topic.telemetry/venq-board";

fn info() -> TopicInfo {
    TopicInfo {
        topic: "telemetry/venq-board".into(),
        kind: "telemetry".into(),
        source_id: "venq-board".into(),
        schema: "telemetry.v1".into(),
        class: TopicClass::Reading,
        instance: "board".into(),
        cog_id: "board-telemetry".into(),
        project_id: None,
    }
}

fn paired(yes: bool) -> PairedFn {
    Arc::new(move |_: &str| yes)
}

#[test]
fn the_registry_decides_what_each_peer_is_served() {
    let reg = Arc::new(ExposureRegistry::new("node-a"));
    reg.register(topic_exposure(&info()));
    let ex = RegistryExposures::new(Some(reg.clone()), paired(false));
    assert!(ex.serve(ID, "node-b").unwrap_err().contains("local"), "registered local: never served");
    reg.set_audience(ID, Audience::Paired, "cli").unwrap();
    assert!(ex.serve(ID, "node-b").unwrap_err().contains("not paired"));
    let ex = RegistryExposures::new(Some(reg.clone()), paired(true));
    assert_eq!(ex.serve(ID, "node-b").unwrap().audience, MeshAudience::Paired);
    assert!(reg.get(ID).unwrap().announced, "served topics are announced");
    reg.set_audience(ID, Audience::Nodes(vec!["node-b".into()]), "cli").unwrap();
    reg.set_raw(ID, true, "cli").unwrap();
    let v = ex.serve(ID, "node-b").unwrap();
    assert!(v.raw && matches!(v.audience, MeshAudience::Nodes(_)));
    assert!(ex.serve(ID, "node-c").unwrap_err().contains("not in the audience"));
    reg.set_state(ID, ExposureState::Off, "cli").unwrap();
    assert!(ex.serve(ID, "node-b").unwrap_err().contains("switched off"));
    assert!(ex.serve("topic.nope/x", "node-b").is_err());
}

fn verified(id: &str) -> PeerCtx {
    let mut c = PeerCtx::unauthenticated(id.to_string());
    c.node_verified = true;
    c.class = PeerClass::Node;
    c
}

/// Two runtimes joined by channels, each side delivering what it receives
/// with the sender's verified context, as the admitted connection does.
fn link(a: &Arc<MeshRuntime>, a_id: &str, b: &Arc<MeshRuntime>, b_id: &str) {
    let (tx_ab, mut rx_ab) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
    let (tx_ba, mut rx_ba) = tokio::sync::mpsc::channel::<Vec<u8>>(256);
    a.add_peer(b_id.into(), tx_ab.clone());
    b.add_peer(a_id.into(), tx_ba.clone());
    let (rt, back, ctx) = (b.clone(), tx_ba, verified(a_id));
    tokio::spawn(async move {
        while let Some(bytes) = rx_ab.recv().await {
            let _ = rt.handle_incoming_peer(&bytes, back.clone(), Some(&ctx)).await;
        }
    });
    let (rt, back, ctx) = (a.clone(), tx_ab, verified(b_id));
    tokio::spawn(async move {
        while let Some(bytes) = rx_ba.recv().await {
            let _ = rt.handle_incoming_peer(&bytes, back.clone(), Some(&ctx)).await;
        }
    });
}

fn cog(b: &Broker, id: &str, c: char, outputs: Vec<OutputSpec>, inputs: Vec<InputSpec>) -> Session {
    let spec = InstanceSpec { instance_id: id.into(), cog_id: format!("{id}-cog"), project_id: None, uid: None, outputs, inputs };
    let token: String = std::iter::repeat_n(c, 64).collect();
    b.register(spec, &token).unwrap();
    b.authenticate(&token, None).unwrap()
}

#[tokio::test]
async fn a_reading_crosses_two_mesh_runtimes_as_raw_frames() {
    let (rt_a, rt_b) = (Arc::new(MeshRuntime::new("node-a".into())), Arc::new(MeshRuntime::new("node-b".into())));
    link(&rt_a, "node-a", &rt_b, "node-b");
    let (broker_a, broker_b) = (Arc::new(Broker::new(BrokerConfig::new("node-a"))), Arc::new(Broker::new(BrokerConfig::new("node-b"))));
    let reg_a = Arc::new(ExposureRegistry::new("node-a"));
    let reg_b = Arc::new(ExposureRegistry::new("node-b"));
    let hub_a = build(broker_a.clone(), rt_a.clone(), Arc::new(RegistryExposures::new(Some(reg_a.clone()), paired(false))));
    let hub_b = build(broker_b.clone(), rt_b.clone(), Arc::new(RegistryExposures::new(Some(reg_b), paired(false))));
    // node-a: the board cog, its limits, its topic exposed to node-b by name.
    let out = OutputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), class: TopicClass::Reading };
    let board = cog(&broker_a, "board", 'b', vec![out], vec![]);
    broker_a.set_mesh_limits("board", MeshLimits::STARTING);
    broker_a.publish(&board, "telemetry", "venq-board", "telemetry.v1", 1, json!({"n": 1})).unwrap();
    reg_a.register(topic_exposure(&info()));
    reg_a.set_audience(ID, Audience::Nodes(vec!["node-b".into()]), "cli").unwrap();
    let to_b: Arc<dyn Fn() -> Vec<PeerInfo> + Send + Sync> = Arc::new(|| vec![PeerInfo { node_id: "node-b".into(), admitted: true }]);
    tokio::spawn(hub_a.clone().run(to_b, Duration::from_millis(50)));
    tokio::spawn(hub_b.clone().run(Arc::new(Vec::new), Duration::from_secs(60)));
    // node-b: a reader subscribes by name once node-a's advert has arrived.
    let input = InputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), policy: InputPolicy::DropOldest };
    let mut reader = cog(&broker_b, "reader", 'r', vec![], vec![input]);
    let name = "weftos://home/sensors/venq-board/topics/telemetry";
    let mut subscribed = false;
    for _ in 0..100 {
        if broker_b.subscribe_with(&mut reader, name, "telemetry.v1", false).is_ok() {
            subscribed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(subscribed, "node-b never saw node-a's advert");
    let mut got = Vec::new();
    for n in 2..200 {
        broker_a.publish(&board, "telemetry", "venq-board", "telemetry.v1", n, json!({"n": n})).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        got.extend(reader.drain());
        if !got.is_empty() {
            break;
        }
    }
    assert!(!got.is_empty(), "no reading arrived");
    assert!(got.iter().all(|d| d.node_id == "node-a" && d.topic == "telemetry/venq-board"), "{got:?}");
    let log = reg_a.activity().query(Some(ID), 10);
    assert!(log.iter().any(|r| r.caller_node == "node-b" && r.outcome == "ok"), "{log:?}");
    // Off on node-a ends it at once.
    reg_a.set_state(ID, ExposureState::Off, "cli").unwrap();
    hub_a.withdraw(ID);
    assert!(hub_a.served().is_empty());
}

/// Two mesh runtimes joined as an admitted connection joins them (the real
/// 0x12/0x13 framing and a 256-frame outbound channel each way), the board
/// cog on node-a exposed to node-b, a reader on node-b subscribed by name.
struct Burst {
    broker_a: Arc<Broker>,
    broker_b: Arc<Broker>,
    board: Session,
    reader: Session,
}

async fn burst_pair() -> Burst {
    let (rt_a, rt_b) = (Arc::new(MeshRuntime::new("node-a".into())), Arc::new(MeshRuntime::new("node-b".into())));
    link(&rt_a, "node-a", &rt_b, "node-b");
    let (broker_a, broker_b) = (Arc::new(Broker::new(BrokerConfig::new("node-a"))), Arc::new(Broker::new(BrokerConfig::new("node-b"))));
    let (reg_a, reg_b) = (Arc::new(ExposureRegistry::new("node-a")), Arc::new(ExposureRegistry::new("node-b")));
    let hub_a = build(broker_a.clone(), rt_a, Arc::new(RegistryExposures::new(Some(reg_a.clone()), paired(false))));
    let hub_b = build(broker_b.clone(), rt_b, Arc::new(RegistryExposures::new(Some(reg_b), paired(false))));
    let out = OutputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), class: TopicClass::Reading };
    let board = cog(&broker_a, "board", 'b', vec![out], vec![]);
    broker_a.set_mesh_limits("board", MeshLimits { readings_per_min: 600_000, ..MeshLimits::STARTING });
    broker_a.publish(&board, "telemetry", "venq-board", "telemetry.v1", 1, json!({"n": -1})).unwrap();
    reg_a.register(topic_exposure(&info()));
    reg_a.set_audience(ID, Audience::Nodes(vec!["node-b".into()]), "cli").unwrap();
    let to_b: Arc<dyn Fn() -> Vec<PeerInfo> + Send + Sync> = Arc::new(|| vec![PeerInfo { node_id: "node-b".into(), admitted: true }]);
    tokio::spawn(hub_a.run(to_b, Duration::from_millis(50)));
    tokio::spawn(hub_b.run(Arc::new(Vec::new), Duration::from_secs(60)));
    let input = InputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), policy: InputPolicy::DropOldest };
    let mut reader = cog(&broker_b, "reader", 'r', vec![], vec![input]);
    let name = "weftos://home/sensors/venq-board/topics/telemetry";
    for _ in 0..200 {
        if broker_b.subscribe_with(&mut reader, name, "telemetry.v1", false).is_ok() {
            // Let the subscribe and its first credit settle.
            tokio::time::sleep(Duration::from_millis(200)).await;
            return Burst { broker_a, broker_b, board, reader };
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("node-b never saw node-a's advert");
}

fn drops(b: &Broker) -> u64 {
    b.snapshot().into_iter().find(|r| r.topic == "telemetry/venq-board").map_or(0, |r| r.drops)
}

/// Spike 2026-12-11: 100 unpaced readings, 96 arrived, DROPS 0. Credit ran
/// out inside the burst and the source dropped the rest uncounted.
#[tokio::test]
async fn an_unpaced_burst_of_100_crosses_whole() {
    let t = burst_pair().await;
    for n in 0..100u64 {
        t.broker_a.publish(&t.board, "telemetry", "venq-board", "telemetry.v1", 10 + n, json!({"n": n})).unwrap();
    }
    let mut got = Vec::new();
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        got.extend(t.reader.drain());
        if got.len() >= 100 {
            break;
        }
    }
    let n: Vec<u64> = got.iter().map(|d| d.body["n"].as_u64().unwrap()).collect();
    assert_eq!(n, (0..100).collect::<Vec<_>>(), "drops a {} b {}", drops(&t.broker_a), drops(&t.broker_b));
}

/// Past what the broker queues hold, a burst of 1000 is allowed to shed, but
/// every reading is either delivered or counted on a node's topic DROPS.
#[tokio::test]
async fn an_unpaced_burst_of_1000_is_delivered_or_counted() {
    let t = burst_pair().await;
    for n in 0..1000u64 {
        t.broker_a.publish(&t.board, "telemetry", "venq-board", "telemetry.v1", 10 + n, json!({"n": n})).unwrap();
    }
    let mut got = 0u64;
    let mut stable = 0;
    let mut last = (0, 0);
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        got += t.reader.drain().len() as u64;
        let now = (got, drops(&t.broker_a) + drops(&t.broker_b));
        stable = if now == last { stable + 1 } else { 0 };
        last = now;
        if now.0 + now.1 >= 1000 && stable >= 4 {
            break;
        }
    }
    assert_eq!(last.0 + last.1, 1000, "delivered {} + counted drops {}", last.0, last.1);
    assert!(last.0 >= 256, "the queue's worth arrives: {}", last.0);
}

/// weftos-cogs v0.1.3 cogs carry outputs and no `[mesh_limits]`: they run with
/// the starting values but `weaver expose on` refuses their topics.
#[test]
fn a_released_cog_without_limits_runs_but_cannot_be_exposed() {
    let broker = Arc::new(Broker::new(BrokerConfig::new("node-a")));
    let out = OutputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), class: TopicClass::Reading };
    let board = cog(&broker, "board", 'b', vec![out], vec![]);
    broker.set_default_mesh_limits("board");
    broker.publish(&board, "telemetry", "venq-board", "telemetry.v1", 1, json!({"n": 1})).unwrap();
    assert_eq!(broker.mesh_limits("board"), Some(MeshLimits::STARTING));
    let e = super::check_expose_on(&broker, ID).unwrap_err();
    assert!(e.contains("declares no [mesh_limits]"), "{e}");
    assert!(super::check_expose_on(&broker, "infer.chat").is_ok(), "only topics are checked");
    broker.set_mesh_limits("board", MeshLimits::STARTING);
    assert!(super::check_expose_on(&broker, ID).is_ok());
}

/// One node of the real-TCP test: a runtime under `enforce`, built as the
/// daemon builds it (no `require_authenticated_seeds`), with its broker.
struct TcpNode {
    id: String,
    rt: Arc<MeshRuntime>,
    broker: Arc<Broker>,
    reg: Arc<ExposureRegistry>,
    identity: Arc<clawft_kernel::mesh_admit::DialIdentity>,
    noise: Arc<clawft_kernel::mesh_noise::NoiseConfig>,
    gate: Arc<dyn clawft_kernel::mesh_admit::AdmissionGate>,
    _files: tempfile::TempDir,
}

impl TcpNode {
    fn new(seed: u8) -> Self {
        use clawft_kernel::mesh_admit::{CryptoGate, DialIdentity, OpenVerdicts};
        use clawft_kernel::mesh_noise::{NoiseConfig, NoisePattern, noise_static_public};
        use clawft_kernel::mesh_runtime::MeshAuthentication;
        const GENESIS: [u8; 32] = [91; 32];
        let files = tempfile::tempdir().unwrap();
        let identity = Arc::new(DialIdentity {
            key: ed25519_dalek::SigningKey::from_bytes(&[seed; 32]),
            genesis: GENESIS,
            platform: "cogbus-tcp-test".into(),
            capabilities: Vec::new(),
            ml_key: None,
        });
        let noise = Arc::new(NoiseConfig {
            pattern: NoisePattern::XX,
            local_private_key: [seed.wrapping_add(100); 32],
            remote_static_key: None,
            pq: clawft_kernel::mesh_noise::MeshNoisePq::Classical,
        });
        let gate: Arc<dyn clawft_kernel::mesh_admit::AdmissionGate> = Arc::new(CryptoGate::new(
            GENESIS,
            Arc::new(clawft_kernel::revocation::RevocationList::new(files.path().join("revocations.json"))),
            Arc::new(OpenVerdicts),
            clawft_types::config::MeshAdmissionMode::Enforce,
        ));
        let id = clawft_kernel::node_id_from_pubkey(&identity.key.verifying_key().to_bytes());
        let rt = Arc::new(MeshRuntime::new(id.clone()));
        rt.set_enforcing(true);
        assert!(rt.set_authentication(MeshAuthentication {
            gate: gate.clone(),
            identity: identity.clone(),
            noise_static: noise_static_public(&noise.local_private_key).unwrap(),
            require_authenticated_seeds: false,
        }));
        let broker = Arc::new(Broker::new(BrokerConfig::new(&id)));
        let reg = Arc::new(ExposureRegistry::new(&id));
        Self { id, rt, broker, reg, identity, noise, gate, _files: files }
    }
}

/// B (the publisher) dials A (the subscriber) under `enforce`: A learns B's
/// topic from B's advert and a reading published on B reaches A's reader.
/// Neither side configures anything beyond pinning the seed.
#[tokio::test]
async fn a_dialled_seed_carries_topic_adverts_and_readings_under_enforce() {
    use clawft_kernel::mesh::MeshTransport;
    let (a, b) = (TcpNode::new(71), TcpNode::new(72));
    let listener = clawft_kernel::mesh_tcp::TcpTransport.listen("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = tokio::spawn(clawft_kernel::mesh_serve::serve_listener(
        a.rt.clone(),
        listener,
        Some(a.noise.clone()),
        "tcp",
        "test",
        a.gate.clone(),
    ));
    let dials = clawft_kernel::mesh_serve::connect_seeds(
        &b.rt,
        &[format!("{addr}#{}", a.id)],
        "tcp",
        Some(b.noise.clone()),
        Some(b.identity.clone()),
    );
    let hub_a = build(a.broker.clone(), a.rt.clone(), Arc::new(RegistryExposures::new(Some(a.reg.clone()), paired(false))));
    let hub_b = build(b.broker.clone(), b.rt.clone(), Arc::new(RegistryExposures::new(Some(b.reg.clone()), paired(false))));
    // B: the board cog and its topic, exposed to A by id.
    let out = OutputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), class: TopicClass::Reading };
    let board = cog(&b.broker, "board", 'b', vec![out], vec![]);
    b.broker.set_mesh_limits("board", MeshLimits::STARTING);
    b.broker.publish(&board, "telemetry", "venq-board", "telemetry.v1", 1, json!({"n": 1})).unwrap();
    b.reg.register(topic_exposure(&info()));
    b.reg.set_audience(ID, Audience::Nodes(vec![a.id.clone()]), "cli").unwrap();
    // Adverts go to the verified peers of each runtime, as the daemon runs it.
    tokio::spawn(hub_b.clone().run(super::verified_peers(b.rt.clone()), Duration::from_millis(50)));
    tokio::spawn(hub_a.clone().run(super::verified_peers(a.rt.clone()), Duration::from_millis(50)));
    // The dialled seed must end up verified at both ends.
    let mut verified = false;
    for _ in 0..250 {
        if a.rt.peer_verified(&b.id) && b.rt.peer_verified(&a.id) {
            verified = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(verified, "a dialled seed is verified at both ends: A={} B={}", a.rt.peer_verified(&b.id), b.rt.peer_verified(&a.id));
    // A: a reader subscribes by name. Before B's advert arrives the broker
    // holds the subscription pending and binds it when the advert comes.
    let input = InputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), policy: InputPolicy::DropOldest };
    let mut reader = cog(&a.broker, "reader", 'r', vec![], vec![input]);
    let name = "weftos://home/sensors/venq-board/topics/telemetry";
    a.broker
        .subscribe_with(&mut reader, name, "telemetry.v1", false)
        .expect("a mesh subscribe is accepted, pending until B's advert");
    let mut got = Vec::new();
    for n in 2..400 {
        b.broker.publish(&board, "telemetry", "venq-board", "telemetry.v1", n, json!({"n": n})).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        got.extend(reader.drain());
        if !got.is_empty() {
            break;
        }
    }
    assert!(!got.is_empty(), "no reading crossed the dialled connection");
    assert!(got.iter().all(|d| d.node_id == b.id && d.topic == "telemetry/venq-board"), "{got:?}");
    let log = b.reg.activity().query(Some(ID), 10);
    assert!(log.iter().any(|r| r.caller_node == a.id && r.outcome == "ok"), "{log:?}");
    for d in dials {
        d.abort();
    }
    server.abort();
}

#[test]
fn a_mesh_id_that_arrives_after_boot_is_checked_and_a_refusal_names_both_meshes() {
    use clawft_kernel::licence::{LocalMeshId, MeshId};
    let broker = Broker::new(BrokerConfig::new("node-a"));
    let local = LocalMeshId::unset();
    // The daemon's boot call saw no mesh id (`MeshNames { mesh: None }`): no static name.
    crate::cogbus_serve::set_mesh_name_from(&broker, &crate::mesh_names::MeshNames { mesh: None });
    crate::cogbus_serve::set_mesh_name_source_from(&broker, local.clone());
    let input = InputSpec { topic: "telemetry".into(), schema: "telemetry.v1".into(), policy: InputPolicy::DropOldest };
    let mut reader = cog(&broker, "reader", 'r', vec![], vec![input]);
    let theirs = format!("weftos://{}/sensors/venq-board/topics/telemetry", "cd".repeat(32));
    // Without an id the node cannot tell: the name is held pending, not refused.
    assert!(broker.subscribe_with(&mut reader, &theirs, "telemetry.v1", false).is_ok());
    // The id arrives (pairing): the same name is now refused, naming both meshes.
    local.set(Some(MeshId::from_hex(&"ab".repeat(32)).unwrap()));
    assert_eq!(broker.mesh_name().as_deref(), Some("ab".repeat(32).as_str()));
    let e = broker.subscribe_with(&mut reader, &theirs, "telemetry.v1", false).unwrap_err();
    assert_eq!(e.code, weftos_cogbus::ErrorCode::BadRequest);
    assert!(e.message.contains(&"ab".repeat(32)) && e.message.contains(&"cd".repeat(32)), "{}", e.message);
    // A name for this node's own mesh is not refused on that ground.
    let ours = format!("weftos://{}/sensors/venq-board/topics/telemetry", "ab".repeat(32));
    assert!(broker.subscribe_with(&mut reader, &ours, "telemetry.v1", false).is_ok());
}
