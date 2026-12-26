//! Relayed edge authors need enrolment (ADR-063 amendment 7): the refusal
//! codes, what a refusal records, and what a flood of invented ids costs.

use super::*;

/// Relay `leaf`'s write `seq` through daemon `a`.
fn relay(rig: &Rig, via: &Daemon, leaf: &Leaf, seq: u64) -> SyncOutcome {
    let path = leaf.path();
    let seal = via
        .signer
        .seal_relay(leaf.envelope(&path, b"1", seq), unix_now_ms())
        .expect("seal");
    rig.receive(via, &relay_payload(&seal))
}

fn codes(outcome: SyncOutcome) -> (&'static str, Option<&'static str>) {
    let refusal = refusal(outcome);
    (refusal.code(), refusal.verify_code())
}

const NOT_ENROLLED: (&str, Option<&str>) = ("relay_inner_failed", Some("edge_not_enrolled"));
const DAEMON: (&str, Option<&str>) = ("relay_inner_failed", Some("relayed_key_mismatch"));

fn chained(rig: &Rig, verify_code: &str) -> usize {
    rig.denial_codes()
        .iter()
        .filter(|(_, v)| v.as_deref() == Some(verify_code))
        .count()
}

#[test]
fn an_unenrolled_author_is_refused_and_chained_as_claimed() {
    let rig = Rig::new();
    assert_eq!(codes(relay(&rig, &rig.a, &rig.l, 1)), NOT_ENROLLED);
    assert_eq!(chained(&rig, "edge_not_enrolled"), 1);
    let event = rig
        .chain
        .tail(0)
        .into_iter()
        .find(|e| e.kind == WRITE_DENIED_EVENT)
        .and_then(|e| e.payload)
        .expect("chained");
    assert_eq!(event["author"], json!(rig.l.id));
    assert_eq!(event["relay"], json!(rig.a.id()));
    assert_eq!(event["identity"], json!("claimed"));
}

#[test]
fn enrolling_one_leaf_does_not_admit_another() {
    let rig = Rig::new();
    rig.enrol_leaf();
    let stranger = Leaf::new(0x5a);
    assert_eq!(codes(relay(&rig, &rig.a, &stranger, 1)), NOT_ENROLLED);
    assert!(matches!(
        relay(&rig, &rig.a, &rig.l, 1),
        SyncOutcome::Applied(_)
    ));
}

#[test]
fn a_pinned_daemon_is_never_a_device_even_when_enrolled() {
    let rig = Rig::new();
    let registry = rig.rt.node_registry().expect("registry set");
    let c = Leaf {
        key: rig.c.ed.clone(),
        id: rig.c.id().to_owned(),
    };
    registry.enrol_edge_for_test(&c.id);
    assert_eq!(codes(relay(&rig, &rig.a, &c, 1)), DAEMON, "registered");
    assert!(registry.forget(&c.id));
    assert!(registry.pq_pins().get(&c.id).is_some(), "the pin stays");
    assert_eq!(codes(relay(&rig, &rig.a, &c, 1)), DAEMON, "removed");
    assert_eq!(rig.read(&c.id, &c.path()), None);
}

/// A classical-only daemon has no pin, so once removed only the empty
/// enrolled set stands between it and the device form.
#[test]
fn a_removed_daemon_without_a_pin_is_still_not_enrolled() {
    let rig = Rig::new();
    let registry = rig.rt.node_registry().expect("registry set");
    let d = Leaf {
        key: rig.d.ed.clone(),
        id: rig.d.id().to_owned(),
    };
    assert_eq!(codes(relay(&rig, &rig.a, &d, 1)), DAEMON, "registered");
    assert!(registry.forget(&d.id));
    assert!(registry.pq_pins().get(&d.id).is_none());
    assert_eq!(codes(relay(&rig, &rig.a, &d, 1)), NOT_ENROLLED);
    assert_eq!(rig.read(&d.id, &d.path()), None);
}

#[test]
fn a_flood_of_invented_ids_grows_neither_the_chain_nor_the_replay_table() {
    let rig = Rig::new();
    let peers = [&rig.a, &rig.c];
    let budget = crate::refusal_budget::DEFAULT_PER_WINDOW as usize;
    let per_peer = SyncLimits::default().refusals_per_window as usize;
    let mut refused_by_gate = 0;
    for n in 0..100u8 {
        // Seeds 1..=100 stay clear of every daemon seed in the rig.
        let invented = Leaf::new(1 + n);
        for via in peers {
            if codes(relay(&rig, via, &invented, 50)) == NOT_ENROLLED {
                refused_by_gate += 1;
            }
        }
    }
    // Each peer reaches the gate until its refusal budget is spent, and the
    // chain takes only the unproven budget however many peers send.
    assert_eq!(refused_by_gate, per_peer * peers.len());
    assert_eq!(chained(&rig, "edge_not_enrolled"), budget);
    assert_eq!(rig.denial_codes().len(), budget + peers.len());

    // Nothing was remembered for a refused author: once enrolled, a seq far
    // below the refused one applies.
    let rig = Rig::new();
    assert_eq!(codes(relay(&rig, &rig.a, &rig.l, 50)), NOT_ENROLLED);
    rig.enrol_leaf();
    assert!(matches!(
        relay(&rig, &rig.a, &rig.l, 1),
        SyncOutcome::Applied(_)
    ));
}
