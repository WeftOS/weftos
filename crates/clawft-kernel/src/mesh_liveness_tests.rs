use super::*;
use crate::mesh_admit::PeerClass;
use crate::mesh_heartbeat::HeartbeatState;
use crate::mesh_runtime::RouteTally;

fn ctx(peer: &str, verified: bool) -> PeerCtx {
    PeerCtx {
        node_verified: verified,
        class: if verified { PeerClass::Node } else { PeerClass::Legacy },
        ..PeerCtx::unauthenticated(peer)
    }
}

/// A runtime with one verified peer `p1` and one unverified peer `u1`, plus
/// the receivers of their outbound channels.
fn rig() -> (Arc<MeshRuntime>, tokio::sync::mpsc::Receiver<Vec<u8>>, tokio::sync::mpsc::Receiver<Vec<u8>>) {
    let rt = Arc::new(MeshRuntime::with_discovery("local".into(), [0u8; 32]));
    let tally = RouteTally::default();
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let (tx2, rx2) = tokio::sync::mpsc::channel(16);
    rt.register_authenticated_as("p1".into(), tx, true, PeerClass::Node, &tally);
    rt.register_authenticated_as("u1".into(), tx2, false, PeerClass::Legacy, &tally);
    (rt, rx, rx2)
}

/// The nonce of the ping in an outbound frame, if it is one.
fn ping_nonce(frame: &[u8]) -> Option<u64> {
    let v: Value = serde_json::from_slice(frame).ok()?;
    let p = &v["message"]["payload"]["Json"];
    (p["t"] == "ping").then(|| p["n"].as_u64()).flatten()
}

#[tokio::test]
async fn a_tick_pings_every_connected_peer_verified_or_not() {
    let (rt, mut rx, mut rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let frame = rx.try_recv().expect("verified peer is pinged");
    assert!(ping_nonce(&frame).is_some(), "{}", String::from_utf8_lossy(&frame));
    let frame2 = rx2.try_recv().expect("unverified peer is pinged too");
    assert!(ping_nonce(&frame2).is_some(), "{}", String::from_utf8_lossy(&frame2));
    assert!(rx.try_recv().is_err() && rx2.try_recv().is_err(), "one ping each per round");
}

#[tokio::test]
async fn a_matching_pong_from_the_verified_peer_counts_and_feeds_the_heartbeat() {
    let (rt, mut rx, _rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    assert!(lv.peer("p1").is_none());
    assert!(lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n})).is_empty());
    let l = lv.peer("p1").expect("counted");
    assert_eq!(l.missed, 0);
    assert!(l.rtt_ms >= 0.0);
    let d = rt.peer_details().into_iter().find(|d| d.node_id == "p1").unwrap();
    assert_eq!(d.heartbeat, Some(HeartbeatState::Alive));
    // A replay of the same nonce does not count again (it is no longer outstanding).
    let before = lv.peer("p1").unwrap().last_seen;
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n}));
    assert_eq!(lv.peer("p1").unwrap().last_seen, before);
}

#[tokio::test]
async fn pongs_that_were_not_asked_for_or_come_unverified_are_ignored() {
    let (rt, mut rx, _rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    // Unverified sender claiming p1's id.
    lv.on_peer_control(&ctx("p1", false), 0, &json!({"t": "pong", "n": n}));
    // Wrong nonce.
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n + 1000}));
    // A verified *other* peer answering p1's nonce.
    lv.on_peer_control(&ctx("u1", true), 0, &json!({"t": "pong", "n": n}));
    assert!(lv.peer("p1").is_none());
    assert!(lv.peer("u1").is_none());
    let d = rt.peer_details().into_iter().find(|d| d.node_id == "p1").unwrap();
    assert_ne!(d.heartbeat, Some(HeartbeatState::Alive), "none of those fed p1's heartbeat");
}

#[tokio::test]
async fn an_unverified_pong_feeds_the_heartbeat_and_nothing_else() {
    let (rt, _rx, mut rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx2.try_recv().unwrap()).unwrap();
    let before = rt.peer_details().into_iter().find(|d| d.node_id == "u1").unwrap();
    assert_ne!(before.heartbeat, Some(HeartbeatState::Alive));

    // The pong claims a load; an unverified peer's load is not kept.
    let pong = json!({"t": "pong", "n": n, "load": {"load1": 1.5, "load5": 0.25}});
    assert!(lv.on_peer_control(&ctx("u1", false), 0, &pong).is_empty());

    let d = rt.peer_details().into_iter().find(|d| d.node_id == "u1").unwrap();
    assert_eq!(d.heartbeat, Some(HeartbeatState::Alive), "the heartbeat was fed");
    assert!(lv.peer("u1").is_none(), "no liveness record for an unverified peer");
    assert!(d.last_seen.is_none() && d.rtt_ms.is_none() && d.missed_pongs.is_none() && d.load.is_none());
    assert!(!d.verified && !d.licensed, "a pong never verifies a peer");
    assert_eq!((d.class, d.connected_at), (before.class, before.connected_at), "the route is untouched");

    // A replay of the same nonce does not count again.
    assert!(!lv.on_pong("u1", n, false, None));
}

/// An unverified id is a claim, so the heartbeat entry a pong created for it
/// must not outlive the connection: otherwise connect, answer one ping,
/// disconnect, repeat grows the tracker without bound.
#[tokio::test]
async fn the_heartbeat_entry_of_an_unverified_peer_is_dropped_once_it_disconnects() {
    let (rt, _rx, mut rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx2.try_recv().unwrap()).unwrap();
    let tracked = rt.heartbeat_tracked();
    lv.on_peer_control(&ctx("u1", false), 0, &json!({"t": "pong", "n": n}));
    assert_eq!(rt.heartbeat_tracked(), tracked + 1, "the pong added u1 to the tracker");
    // Still connected: the entry stays across rounds.
    lv.tick().await;
    assert_eq!(rt.heartbeat_tracked(), tracked + 1);
    rt.disconnect_peer("u1");
    lv.tick().await;
    assert_eq!(rt.heartbeat_tracked(), tracked, "gone with the connection");
    assert!(lv.state.lock().unwrap().fed_unverified.is_empty());
}

#[tokio::test]
async fn a_pong_never_counts_across_the_verified_line() {
    let (rt, mut rx, mut rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n_p1 = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    let n_u1 = ping_nonce(&rx2.try_recv().unwrap()).unwrap();
    // An unverified connection claiming p1 cannot answer p1's ping.
    assert!(!lv.on_pong("p1", n_p1, false, None));
    // A verified connection naming u1 does not answer the ping sent to the unverified u1.
    assert!(!lv.on_pong("u1", n_u1, true, None));
    assert!(lv.peer("p1").is_none() && lv.peer("u1").is_none());
    for id in ["p1", "u1"] {
        let d = rt.peer_details().into_iter().find(|d| d.node_id == id).unwrap();
        assert_ne!(d.heartbeat, Some(HeartbeatState::Alive), "{id}");
    }
    // Both pings are still outstanding, so the right kind of pong still counts.
    assert!(lv.on_pong("p1", n_p1, true, None));
    assert!(lv.on_pong("u1", n_u1, false, None));
}

/// Poll cluster membership until `id` satisfies `ok` (the listener task
/// applies mesh events asynchronously), or fail after five seconds.
#[cfg(feature = "native")]
async fn wait_peer(
    m: &crate::cluster::ClusterMembership,
    id: &str,
    ok: impl Fn(&crate::cluster::PeerNode) -> bool,
) -> crate::cluster::PeerNode {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(p) = m.get_peer(id).filter(|p| ok(p)) {
            return p;
        }
        assert!(Instant::now() < deadline, "{id}: cluster membership never reached the expected state");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A connected, unverified peer (every peer under `observe`) stays `Active`
/// in cluster membership past the 600 s stale limit when it answers pings,
/// and goes `Unreachable` when it does not. The stale check runs on an
/// injected clock.
#[cfg(feature = "native")]
#[tokio::test]
async fn an_unverified_peer_that_answers_pings_stays_active_past_the_stale_limit() {
    use crate::cluster::{ClusterConfig, ClusterMembership, NodeState, STALE_REMOVE_AFTER, STALE_UNREACHABLE_AFTER};
    let membership =
        Arc::new(ClusterMembership::new(ClusterConfig::default()).with_min_peer_interval(Duration::ZERO));
    let rt = Arc::new(MeshRuntime::with_discovery("local".into(), [0u8; 32]));
    membership.spawn_mesh_peer_listener(rt.subscribe_peer_events());
    let tally = RouteTally::default();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let (tx2, _rx2) = tokio::sync::mpsc::channel(16);
    rt.register_authenticated_as("answers".into(), tx, false, PeerClass::Legacy, &tally);
    rt.register_authenticated_as("silent".into(), tx2, false, PeerClass::Legacy, &tally);
    // Observe counts an unverified peer as a member.
    let joined = wait_peer(&membership, "answers", |p| p.state == NodeState::Active).await;
    let silent = wait_peer(&membership, "silent", |p| p.state == NodeState::Active).await;

    // A ping round is answered by one peer only.
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    // The injected clock: just past 600 s after the later of the two joins.
    let later_join = joined.last_heartbeat.max(silent.last_heartbeat);
    let now = later_join + chrono::Duration::from_std(STALE_UNREACHABLE_AFTER).unwrap() + chrono::Duration::milliseconds(1);
    // Answer strictly after both joins, so the refreshed heartbeat is inside the window.
    tokio::time::sleep(Duration::from_millis(20)).await;
    lv.on_peer_control(&ctx("answers", false), 0, &json!({"t": "pong", "n": n}));
    wait_peer(&membership, "answers", |p| p.last_heartbeat > later_join + chrono::Duration::milliseconds(1)).await;

    membership.expire_stale_at(now, STALE_UNREACHABLE_AFTER, STALE_REMOVE_AFTER);
    assert_eq!(membership.get_peer("answers").unwrap().state, NodeState::Active);
    assert_eq!(membership.get_peer("silent").unwrap().state, NodeState::Unreachable);
    assert!(!rt.peer_details().iter().any(|d| d.verified), "nobody became verified");
}

/// Under `enforce` an unverified id is held as `Unverified` and gets no
/// liveness credit: a counted pong leaves its state and `last_heartbeat` alone.
#[cfg(feature = "native")]
#[tokio::test]
async fn under_enforce_an_unverified_pong_gives_no_cluster_credit() {
    use crate::cluster::{ClusterConfig, ClusterMembership, NodeState};
    let membership =
        Arc::new(ClusterMembership::new(ClusterConfig::default()).with_min_peer_interval(Duration::ZERO));
    let rt = Arc::new(MeshRuntime::with_discovery("local".into(), [0u8; 32]));
    rt.set_enforcing(true);
    membership.spawn_mesh_peer_listener(rt.subscribe_peer_events());
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    rt.register_authenticated_as("claim".into(), tx, false, PeerClass::Legacy, &RouteTally::default());
    let before = wait_peer(&membership, "claim", |p| p.state == NodeState::Unverified).await;

    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(lv.on_pong("claim", n, false, None), "the pong is counted by liveness");
    // Give the listener time to apply whatever the pong emitted.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = membership.get_peer("claim").unwrap();
    assert_eq!(after.state, NodeState::Unverified);
    assert_eq!(after.last_heartbeat, before.last_heartbeat, "no liveness credit under enforce");
    // The unverified-peer reaper still applies: the pong did not refresh the
    // entry, so it is older than a TTL shorter than the time elapsed since
    // the join (the production TTL is UNVERIFIED_TTL, 3600 s).
    assert_eq!(membership.expire_unverified(Duration::from_millis(100)), 1);
    assert!(membership.get_peer("claim").is_none(), "an unanswered-for-credit claim is still dropped");
}

/// Claimed ids that connect, answer one ping and leave must not accumulate
/// in the heartbeat tracker, and a pong never makes any of them verified or
/// licensed.
#[tokio::test]
async fn churning_unverified_ids_do_not_grow_the_tracker_or_gain_trust() {
    let (rt, _rx, _rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let baseline = rt.heartbeat_tracked();
    let tally = RouteTally::default();
    for i in 0..25 {
        let id = format!("claim-{i}");
        let (tx, mut crx) = tokio::sync::mpsc::channel(16);
        rt.register_authenticated_as(id.clone(), tx, false, PeerClass::Legacy, &tally);
        lv.tick().await;
        let n = ping_nonce(&crx.try_recv().unwrap()).unwrap();
        assert!(lv.on_pong(&id, n, false, None));
        assert!(!rt.peer_licensed(&id), "{id}: a pong does not license a peer");
        assert!(rt.peer_details().iter().any(|d| d.node_id == id && !d.verified));
        rt.disconnect_peer(&id);
    }
    lv.tick().await;
    assert_eq!(rt.heartbeat_tracked(), baseline, "tracker is back to its baseline");
    let st = lv.state.lock().unwrap();
    assert!(st.fed_unverified.is_empty());
    assert!(st.peers.keys().all(|k| k == "p1"), "only the verified peer has a liveness record");
}

#[tokio::test]
async fn a_ping_is_answered_and_only_a_verified_peer_is_told_this_hosts_load() {
    let (rt, _rx, _rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    let reply = lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "ping", "n": 7}));
    assert_eq!(reply.len(), 1);
    assert_eq!((reply[0]["t"].as_str(), reply[0]["n"].as_u64()), (Some("pong"), Some(7)));
    #[cfg(unix)]
    assert!(LoadSample::from_json(&reply[0]["load"]).is_some(), "the pong carries this host's load: {}", reply[0]);
    let bare = lv.on_peer_control(&ctx("x", false), 0, &json!({"t": "ping", "n": 7}));
    assert_eq!(bare, vec![json!({"t": "pong", "n": 7})], "an unverified peer gets a bare pong, no load");
    assert!(lv.on_peer_control(&ctx("x", false), 0, &json!({"t": "ping"})).is_empty(), "no nonce, no answer");
    assert!(lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "ping"})).is_empty(), "no nonce, no answer");
}

#[tokio::test]
async fn unanswered_pings_expire_count_as_misses_and_stay_bounded() {
    let (rt, mut rx, _rx2) = rig();
    let cfg = LivenessConfig { interval: Duration::from_millis(10), timeout: Duration::from_millis(0) };
    let lv = Liveness::new(&rt, cfg);
    // First answer one ping so p1 has a record, then let later ones time out.
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n}));
    for _ in 0..3 {
        lv.tick().await;
        std::thread::sleep(Duration::from_millis(2));
    }
    lv.tick().await;
    assert!(lv.peer("p1").unwrap().missed >= 3);
    let st = lv.state.lock().unwrap();
    for id in ["p1", "u1"] {
        let n = st.outstanding.keys().filter(|(p, _)| p == id).count();
        assert!(n <= MAX_OUTSTANDING_PER_PEER, "{id}: {n} outstanding");
    }
}

#[tokio::test]
async fn peer_details_carry_last_seen_and_rtt_once_liveness_runs() {
    let (rt, mut rx, _rx2) = rig();
    rt.start_liveness(LivenessConfig { interval: Duration::from_secs(3600), timeout: Duration::from_secs(30) });
    let lv = rt.liveness().unwrap().clone();
    // The spawned loop's first tick fires immediately; take that ping.
    let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
    let n = ping_nonce(&frame).unwrap();
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n, "load": {"load1": 1.5, "load5": 0.25}}));
    let d = rt.peer_details().into_iter().find(|d| d.node_id == "p1").unwrap();
    assert!(d.last_seen.is_some() && d.rtt_ms.is_some());
    assert_eq!((d.load.map(|l| l.load5), d.missed_pongs), (Some(0.25), Some(0)));
    let u = rt.peer_details().into_iter().find(|d| d.node_id == "u1").unwrap();
    assert!(u.last_seen.is_none() && u.rtt_ms.is_none());
}

#[tokio::test]
async fn a_pong_carries_the_peers_load_and_a_bad_load_is_dropped_but_still_counts() {
    let (rt, mut rx, _rx2) = rig();
    let lv = Liveness::new(&rt, LivenessConfig::default());
    lv.tick().await;
    let n = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    let load = json!({"load1": 0.5, "load5": 0.25, "cores": 4, "mem_avail": 10, "mem_total": 20});
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n, "load": load}));
    let l = lv.peer("p1").unwrap().load.expect("load kept");
    assert_eq!((l.load1, l.cores), (0.5, Some(4)));

    lv.tick().await;
    let n2 = ping_nonce(&rx.try_recv().unwrap()).unwrap();
    lv.on_peer_control(&ctx("p1", true), 0, &json!({"t": "pong", "n": n2, "load": {"load1": -3}}));
    let p = lv.peer("p1").unwrap();
    assert!(p.load.is_none(), "an out-of-range load is not shown");
    assert_eq!(p.missed, 0, "the pong itself still counted");
}
