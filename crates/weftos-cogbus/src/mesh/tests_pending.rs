//! A `weftos://` subscription made before any node offers the topic is held
//! by the broker and binds when the advert arrives (ADR-122 section 14).

use std::time::Duration;

use clawft_types::cog_topics::{InputPolicy, MeshLimits};

use super::super::{MeshAudience, MeshConfig};
use super::*;
use crate::proto::{ErrorCode, Event};

/// node-a runs and exposes the board; node-b has not heard its advert yet.
fn before_advert(audience: MeshAudience, project: Option<&str>) -> (Arc<Wire>, Node, Session, Node, Session) {
    let wire = Arc::new(Wire::default());
    let a = Node::new("node-a", &wire);
    let b = Node::new("node-b", &wire);
    let sa = a.board(Some(MeshLimits::STARTING));
    a.expo.expose(TOPIC, audience, false, &["node-b"]);
    let sb = b.cog("reader", 'r', project, vec![], vec![telemetry_in(InputPolicy::DropOldest)]);
    (wire, a, sa, b, sb)
}

fn advert(wire: &Arc<Wire>, a: &Node, b: &Node) {
    a.hub.announce(&[b.peer()]);
    flush(wire, &[a, b]);
}

fn numbers(s: &mut Session) -> Vec<serde_json::Value> {
    s.drain().iter().map(|d| d.body["n"].clone()).collect()
}

#[test]
fn subscribe_then_advert_binds_and_delivers() {
    let (wire, a, sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    flush(&wire, &[&a, &b]);
    let rows = b.broker.mesh_pending_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].name.as_str(), rows[0].instance.as_str(), rows[0].refused.clone()), (NAME, "reader", None));
    assert!(b.broker.mesh_remote_rows().is_empty(), "nothing is asked of any node yet");
    assert!(a.hub.served().is_empty());

    advert(&wire, &a, &b);
    assert!(b.broker.mesh_pending_rows().is_empty(), "bound");
    assert_eq!(b.broker.mesh_remote_rows()[0].2, "open");
    a.publish(&sa, 5);
    a.publish(&sa, 6);
    flush(&wire, &[&a, &b]);
    let got = sb.drain();
    assert!(got.iter().all(|d| d.sub == sub && d.node_id == "node-a"), "{got:?}");
    assert_eq!(got.iter().map(|d| d.body["n"].clone()).collect::<Vec<_>>(), [json!(5), json!(6)]);
}

#[test]
fn advert_then_subscribe_never_waits() {
    let (wire, a, _sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    advert(&wire, &a, &b);
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    assert!(b.broker.mesh_pending_rows().is_empty());
    assert_eq!(b.broker.mesh_remote_rows()[0].2, "pending");
    flush(&wire, &[&a, &b]);
    assert_eq!(b.broker.mesh_remote_rows()[0].2, "open");
}

#[test]
fn checks_that_need_no_offer_still_refuse_at_once() {
    let (_w, _a, _sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    let bad = |r: Result<u64, crate::types::BusError>| r.expect_err("refused").code;
    assert_eq!(bad(b.broker.subscribe_with(&mut sb, NAME, "senml.v1", false)), ErrorCode::SchemaMismatch);
    assert_eq!(bad(b.broker.subscribe_with(&mut sb, "weftos://home/sensors/x/topics/undeclared", "telemetry.v1", false)), ErrorCode::Undeclared);
    b.gov.deny.lock().unwrap().push("reader".into());
    assert_eq!(bad(b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false)), ErrorCode::Denied);
    assert!(b.broker.mesh_pending_rows().is_empty());
}

#[test]
fn unsubscribe_and_close_end_the_wait() {
    let (wire, a, _sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    b.broker.unsubscribe(&mut sb, sub).unwrap();
    assert!(b.broker.mesh_pending_rows().is_empty());
    advert(&wire, &a, &b);
    assert!(b.broker.mesh_remote_rows().is_empty() && a.hub.served().is_empty(), "the advert bound nothing");

    let mut other = b.cog("other", 'o', None, vec![], vec![telemetry_in(InputPolicy::DropOldest)]);
    b.broker.subscribe_with(&mut other, "weftos://home/sensors/venq-late/topics/telemetry", "telemetry.v1", false).unwrap();
    assert_eq!(b.broker.mesh_pending_rows().len(), 1);
    b.broker.close(&other);
    assert!(b.broker.mesh_pending_rows().is_empty());

    let mut gone = b.cog("gone", 'g', None, vec![], vec![telemetry_in(InputPolicy::DropOldest)]);
    b.broker.subscribe_with(&mut gone, "weftos://home/sensors/venq-late/topics/telemetry", "telemetry.v1", false).unwrap();
    b.broker.revoke("gone");
    assert!(b.broker.mesh_pending_rows().is_empty());
}

#[test]
fn the_wait_is_bounded_and_the_subscriber_hears_it_ended() {
    let (wire, a, _sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    b.broker.mesh_configure(&MeshConfig { pending_wait: Duration::from_millis(5), ..MeshConfig::default() });
    b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    assert_eq!(b.broker.mesh_pending_rows().len(), 1);
    std::thread::sleep(Duration::from_millis(20));
    flush(&wire, &[&a, &b]);
    assert!(b.broker.mesh_pending_rows().is_empty(), "expired");
    let told = sb.pushed.as_mut().expect("push channel").try_recv().expect("an event");
    match told {
        Event::Error { code, message, .. } => {
            assert_eq!(code, ErrorCode::Unavailable);
            assert!(message.contains(NAME), "{message}");
        }
        other => panic!("{other:?}"),
    }
    advert(&wire, &a, &b);
    assert!(b.broker.mesh_remote_rows().is_empty(), "an expired subscription does not bind later");
}

#[test]
fn a_refused_bind_stays_visible_until_the_wait_ends_and_leaks_nothing() {
    // `paired` puts the topic in the node bucket: a project's cog is refused at bind.
    let (wire, a, _sa, b, mut sb) = before_advert(MeshAudience::Paired, Some(P1));
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    advert(&wire, &a, &b);
    let rows = b.broker.mesh_pending_rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].refused.as_deref().is_some_and(|w| w.contains("another project")), "{rows:?}");
    assert!(b.broker.mesh_remote_rows().is_empty());
    b.broker.unsubscribe(&mut sb, sub).unwrap();
    assert!(b.broker.mesh_pending_rows().is_empty());
}

#[test]
fn a_withdrawn_advert_leaks_no_subscription_after_the_reader_goes() {
    let (wire, a, sa, b, mut sb) = before_advert(MeshAudience::Paired, None);
    let sub = b.broker.subscribe_with(&mut sb, NAME, "telemetry.v1", false).unwrap();
    advert(&wire, &a, &b);
    a.publish(&sa, 1);
    flush(&wire, &[&a, &b]);
    assert_eq!(numbers(&mut sb), [json!(1)]);
    a.hub.withdraw(&super::super::exposure_id(TOPIC));
    flush(&wire, &[&a, &b]);
    assert!(b.broker.mesh_remote_rows()[0].2.starts_with("retrying"));
    b.broker.unsubscribe(&mut sb, sub).unwrap();
    flush(&wire, &[&a, &b]);
    assert!(b.broker.mesh_remote_rows().is_empty(), "the mesh subscription went with its last reader");
    assert!(b.broker.mesh_pending_rows().is_empty());
    assert!(a.hub.served().is_empty());
    let row = b.broker.snapshot().into_iter().find(|r| r.topic == TOPIC).unwrap();
    assert_eq!(row.writer, None);
}
