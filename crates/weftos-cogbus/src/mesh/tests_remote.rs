//! B6c: a cog on one node reads another node's reading topic by its
//! `weftos://` name, sees the origin `node_id`, and keeps reading across a
//! withdrawal and a link drop.

use clawft_types::cog_topics::{InputPolicy, MeshLimits};

use super::super::MeshAudience;
use super::*;
use crate::proto::ErrorCode;

/// node-a runs the board cog; node-b runs a reader `reader` in `project`.
fn pair(audience: MeshAudience, project: Option<&str>) -> (Arc<Wire>, Node, Session, Node, Session) {
    let wire = Arc::new(Wire::default());
    let a = Node::new("node-a", &wire);
    let b = Node::new("node-b", &wire);
    let sa = a.board(Some(MeshLimits::STARTING));
    a.expo.expose(TOPIC, audience, false, &["node-b"]);
    a.hub.announce(&[b.peer()]);
    flush(&wire, &[&a, &b]);
    let sb = b.cog("reader", 'r', project, vec![], vec![telemetry_in(InputPolicy::DropOldest)]);
    (wire, a, sa, b, sb)
}

fn code<T: std::fmt::Debug>(r: Result<T, crate::types::BusError>) -> ErrorCode {
    r.expect_err("refused").code
}

#[test]
fn a_cog_reads_a_remote_reading_with_the_origin_node_id() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    a.publish(&sa, 41);
    a.publish(&sa, 42);
    flush(&wire, &[&a, &b]);
    let got = sb.drain();
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|d| d.sub == sub && d.node_id == "node-a" && d.topic == TOPIC && d.source_id == "venq-board"));
    assert_eq!(got.iter().map(|d| d.body["n"].as_u64().unwrap()).collect::<Vec<_>>(), [41, 42]);
    // The local proxy topic is written by the mesh, not by a cog here.
    let row = b.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert_eq!(row.writer.as_deref(), Some("@mesh:node-a"));
    assert_eq!(b.broker.mesh_remote_rows()[0].2, "open");
}

#[test]
fn the_audience_decides_the_project_a_remote_topic_belongs_to() {
    // `paired` puts it in the node bucket: a project's cog is refused.
    let (_w, _a, _sa, b, mut sb) = pair(MeshAudience::Paired, Some(P1));
    assert_eq!(code(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false)), ErrorCode::CrossProject);
    // `project:<id>` makes it that project's.
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Project(P1.into()), Some(P1));
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    a.publish(&sa, 1);
    flush(&wire, &[&a, &b]);
    assert_eq!(sb.drain().len(), 1);
    let mut other = b.cog("other", 'o', None, vec![], vec![telemetry_in(InputPolicy::DropOldest)]);
    assert_eq!(code(b.broker.subscribe_with(&mut other, NAME, "telemetry.v1", false)), ErrorCode::CrossProject);
}

#[test]
fn names_nobody_offers_and_local_writers_are_refused() {
    let (_w, _a, _sa, b, mut sb) = pair(MeshAudience::Paired, None);
    // A topic nobody offers yet is held pending, not refused (tests_pending).
    let missing = "weftos://home/sensors/venq-other/topics/telemetry";
    b.broker.subscribe_with(&mut sb, missing, "telemetry.v1", false).unwrap();
    assert_eq!(b.broker.mesh_pending_rows().len(), 1);
    assert_eq!(code(b.broker.subscribe_with(&mut sb, NAME, "senml.v1", false)), ErrorCode::SchemaMismatch);
    b.broker.set_mesh_name("other-mesh");
    assert_eq!(code(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false)), ErrorCode::BadRequest);
    let (_w, _a, _sa, b, mut sb) = pair(MeshAudience::Paired, None);
    let local = b.cog("local", 'l', None, vec![telemetry_out()], vec![]);
    b.publish(&local, 1);
    assert_eq!(code(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false)), ErrorCode::WriterConflict);
}

#[test]
fn the_subscription_resubscribes_after_a_withdrawal_and_a_link_drop() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    // The operator withdraws and re-exposes: the subscriber retries on its own.
    a.hub.withdraw(&super::super::exposure_id(TOPIC));
    flush(&wire, &[&a, &b]);
    assert!(b.broker.mesh_remote_rows()[0].2.starts_with("retrying"), "{:?}", b.broker.mesh_remote_rows());
    std::thread::sleep(std::time::Duration::from_millis(10));
    flush(&wire, &[&a, &b]);
    a.publish(&sa, 7);
    flush(&wire, &[&a, &b]);
    assert_eq!(sb.drain().iter().map(|d| d.body["n"].clone()).collect::<Vec<_>>(), [json!(7)]);
    // The link drops: both sides forget; the next advert brings it back.
    a.hub.peer_down("node-b");
    b.hub.peer_down("node-a");
    assert!(a.hub.served().is_empty());
    a.hub.announce(&[b.peer()]);
    std::thread::sleep(std::time::Duration::from_millis(10));
    flush(&wire, &[&a, &b]);
    a.publish(&sa, 8);
    flush(&wire, &[&a, &b]);
    assert_eq!(sb.drain().iter().map(|d| d.body["n"].clone()).collect::<Vec<_>>(), [json!(8)]);
}

#[test]
fn credit_is_renewed_as_readings_arrive_and_the_last_reader_unsubscribes() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    // A fast cog declares a high rate; the starting 600/min would drop most.
    a.broker.set_mesh_limits("board", MeshLimits { readings_per_min: 60_000, ..MeshLimits::STARTING });
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    // More readings than one credit window (64) arrive, none dropped.
    for n in 0..150 {
        a.publish(&sa, n);
        if n % 10 == 0 {
            flush(&wire, &[&a, &b]);
        }
    }
    flush(&wire, &[&a, &b]);
    assert_eq!(sb.drain().len(), 150);
    assert_eq!(a.hub.served()[0].3, 0, "no drops at the source");
    b.broker.unsubscribe(&mut sb, sub).unwrap();
    flush(&wire, &[&a, &b]);
    assert!(a.hub.served().is_empty(), "the source stopped serving");
    assert!(b.broker.mesh_remote_rows().is_empty());
}

/// ADR-122 section 14: a burst past one credit window is carried as credit
/// returns, not dropped for want of it (the unpaced 100-message loss).
#[test]
fn an_unpaced_burst_past_the_credit_window_is_delivered_whole() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    a.broker.set_mesh_limits("board", MeshLimits { readings_per_min: 600_000, ..MeshLimits::STARTING });
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    for n in 0..200 {
        a.publish(&sa, n);
    }
    flush(&wire, &[&a, &b]);
    let got: Vec<u64> = sb.drain().iter().map(|d| d.body["n"].as_u64().unwrap()).collect();
    assert_eq!(got, (0..200).collect::<Vec<_>>());
    let row = a.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert_eq!(row.drops, 0);
}

/// Past what the reader's queue holds, the overflow is counted (drop-oldest,
/// ADR-122 section 6) and so is a cog's rate limit: delivered + DROPS is
/// everything published, on the source node's `cogbus list` row.
#[test]
fn every_drop_of_a_large_burst_is_counted_on_the_source_topic() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    a.broker.set_mesh_limits("board", MeshLimits { readings_per_min: 600_000, ..MeshLimits::STARTING });
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    let before = a.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap().messages;
    for n in 0..2000 {
        a.publish(&sa, n);
    }
    flush(&wire, &[&a, &b]);
    let delivered = sb.drain().len() as u64;
    let row = a.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert_eq!(row.messages - before, 2000);
    assert!(delivered > 64, "delivered {delivered}");
    assert_eq!(delivered + row.drops, 2000, "delivered {delivered} + counted drops {}", row.drops);
    let b_row = b.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert_eq!(b_row.drops, 0);
}

/// The cog's own rate limit sheds readings at the source; the count is on
/// the topic row, not only in `served()`.
#[test]
fn readings_shed_by_the_cogs_rate_limit_show_in_the_topic_drops() {
    let (wire, a, sa, b, mut sb) = pair(MeshAudience::Paired, None);
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    for n in 0..100 {
        a.publish(&sa, n);
    }
    flush(&wire, &[&a, &b]);
    let delivered = sb.drain().len() as u64;
    let row = a.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert!(row.drops > 0, "the starting limit sheds a burst of 100");
    assert_eq!(delivered + row.drops, 100);
    assert_eq!(a.hub.served()[0].3, row.drops);
}

#[test]
fn a_name_for_another_mesh_is_refused_naming_both_meshes_and_follows_the_live_id() {
    let (_w, _a, _sa, b, mut sb) = pair(MeshAudience::Paired, None);
    let live = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let l = live.clone();
    b.broker.set_mesh_name_source(std::sync::Arc::new(move || l.lock().unwrap().clone()));
    // No id yet: the node cannot tell, so the name is not refused on that ground.
    assert!(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).is_ok());
    *live.lock().unwrap() = Some("mesh-z".into());
    let e = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).expect_err("refused");
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert!(e.message.contains("home") && e.message.contains("mesh-z"), "{}", e.message);
    *live.lock().unwrap() = Some("home".into());
    assert!(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).is_ok());
    // The live source wins over a name set at boot.
    b.broker.set_mesh_name("boot-time-mesh");
    assert_eq!(b.broker.mesh_name().as_deref(), Some("home"));
}
