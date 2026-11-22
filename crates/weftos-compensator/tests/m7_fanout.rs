//! M7 fan-out on the E0b fixtures.
//!
//! The C5 tracker suspends a rig that contradicts more than `max_fanout` (2) distinct common-cause
//! GROUPS of targets, not more than two distinct sensors. The gate's attribution rule needs the
//! target's rigs (at least two, independent of the target and of each other) to agree pairwise, so
//! a rig can only be listed in a Contradicted vote when it agrees with the other rigs. A lone
//! faulty rig therefore cannot fan out through the gate: it makes the others' rig sets disagree,
//! which turns their votes Uncorroborated. What does list one honest rig in many Contradicted votes
//! is the opposite case, several faulty TARGETS that exclude each other as rigs (a shared common
//! cause, here the CFO jump on links B and C, which share `clock:xtal-2`). Counting sensors, that
//! suspended every honest rig; counting groups, those targets are one cause and suspend nobody.
//!
//! A rig that really contradicts targets from more than two independent groups cannot be produced
//! by the gate on these fixtures, so that case is built at the tracker level with hand-built votes
//! over the fixture's registry (and so its real common-cause tags).

mod m7_common;

use m7_common::{PRODUCER, Run, build_tracker, drive, sid};
use weftos_compensator::fixture::{E0bConfig, Prng, e0b, e0b_sensor};
use weftos_compensator::model::{Fixture, Reading, ReadingFlags};
use weftos_sensor_health::{
    ContradictionTracker, ContradictionVote, Effect, EvidenceLevel, ProducerId, RigRef, RigStatus,
    SensorId, UnixMillis, Verdict,
};

const CFO_FIRST_TICK: usize = 1500;
const CFO_LEN: usize = 60;

fn suspended(run: &Run) -> Vec<(i64, String)> {
    run.effects
        .iter()
        .filter_map(|(at, e)| match e {
            Effect::RigSuspended { rig } => Some((*at, rig.as_str().to_owned())),
            _ => None,
        })
        .collect()
}

/// The default fixture plus link E, on clock `xtal-2` like B and C, with the same CFO jump.
fn with_third_cfo_link(seed: u64) -> Fixture {
    let mut fx = e0b(seed, &E0bConfig::default());
    let mut def = fx.sensors[e0b_sensor::LINK_C].clone();
    def.id = "csi-link-e".to_owned();
    def.tags = vec![
        "common-cause:board:esp-e".to_owned(),
        "common-cause:clock:xtal-2".to_owned(),
        "sensor-class:csi".to_owned(),
    ];
    let sigma = def.sigma[0];
    fx.sensors.push(def);
    let index = fx.sensors.len() - 1;
    let mut rng = Prng::stream(seed, 99);
    for (k, tick) in fx.ticks.iter_mut().enumerate() {
        let truth = &fx.truth[k][0].2;
        let jump = (CFO_FIRST_TICK..CFO_FIRST_TICK + CFO_LEN).contains(&k);
        let (bx, by) = if jump { (-1.0, 1.0) } else { (0.0, 0.0) };
        let dydt = tick.readings[e0b_sensor::LINK_C].dydt_per_ms.clone();
        tick.readings.push(Reading {
            sensor: index,
            value: Some(vec![
                truth[0] + bx + sigma * rng.gaussian(),
                truth[1] + by + sigma * rng.gaussian(),
            ]),
            dydt_per_ms: dydt,
            flags: ReadingFlags::default(),
        });
    }
    fx
}

#[test]
fn three_faulty_links_on_one_clock_suspend_no_honest_rig() {
    for seed in 1..=6 {
        let fx = with_third_cfo_link(seed);
        let run = drive(&fx);
        assert_eq!(run.rejected, 0, "seed {seed}");
        let sus = suspended(&run);
        assert!(
            sus.is_empty(),
            "seed {seed}: B, C and E share clock:xtal-2, one group, so nobody fans out: {sus:?}"
        );
        for s in 0..fx.sensors.len() {
            assert!(
                !run.tracker.is_rig_suspended(&sid(&fx.sensors[s].id)),
                "seed {seed}"
            );
        }
    }
}

#[test]
fn a_single_faulty_source_never_fans_out() {
    let d = E0bConfig::default();
    let singles = [
        E0bConfig {
            own_tx: None,
            cfo: None,
            ..d.clone()
        },
        E0bConfig {
            ghost: None,
            cfo: None,
            ..d.clone()
        },
        E0bConfig {
            ghost: None,
            own_tx: None,
            cfo: None,
            ..d.clone()
        },
    ];
    for cfg in &singles {
        for seed in 1..=6 {
            let run = drive(&e0b(seed, cfg));
            assert!(suspended(&run).is_empty(), "seed {seed}: {cfg:?}");
        }
    }
}

#[test]
fn default_fixture_suspends_no_honest_rig() {
    for seed in 1..=6 {
        let run = drive(&e0b(seed, &E0bConfig::default()));
        assert_eq!(run.rejected, 0, "seed {seed}");
        let sus = suspended(&run);
        assert!(
            sus.is_empty(),
            "seed {seed}: the CFO links B and C are one group; {sus:?}"
        );
    }
}

/// Fixture sensors the tracker holds suspended, in fixture order.
fn suspended_now(tracker: &ContradictionTracker, fx: &Fixture) -> Vec<SensorId> {
    fx.sensors
        .iter()
        .map(|d| sid(&d.id))
        .filter(|id| tracker.is_rig_suspended(id))
        .collect()
}

/// One Contradicted vote against `target` listing `rigs`, ingested at `at_ms`.
fn contradict(
    (tracker, fx): (&mut ContradictionTracker, &Fixture),
    target: usize,
    rigs: &[usize],
    at_ms: i64,
) {
    let refs: Vec<RigRef> = rigs
        .iter()
        .map(|&r| {
            RigRef::new(
                sid(&fx.sensors[r].id),
                RigStatus::Known,
                EvidenceLevel::new(1).expect("level"),
            )
        })
        .collect();
    let vote = ContradictionVote::new(
        sid(&fx.sensors[target].id),
        UnixMillis::new(at_ms),
        ProducerId::new(PRODUCER).expect("producer"),
        Verdict::Contradicted,
        EvidenceLevel::new(1).expect("level"),
    )
    .with_rigs(refs);
    let _ = tracker.advance(UnixMillis::new(at_ms));
    let _outcome = tracker.ingest(&vote).expect("valid vote");
}

#[test]
fn a_rig_contradicting_three_independent_groups_is_suspended_alone() {
    use e0b_sensor::{BEAM, CAMERA, LINK_A, LINK_D};
    let fx = e0b(1, &E0bConfig::default());
    let mut tracker = build_tracker(&fx);
    // Link A is a rig in every vote; the partner differs, so only A fans out. Targets: the camera,
    // the beam router and link D sit in three independent groups.
    contradict((&mut tracker, &fx), CAMERA, &[LINK_A, BEAM], 1_000);
    contradict((&mut tracker, &fx), BEAM, &[LINK_A, LINK_D], 2_000);
    assert!(
        !tracker.is_rig_suspended(&sid(&fx.sensors[LINK_A].id)),
        "two groups"
    );
    contradict((&mut tracker, &fx), LINK_D, &[LINK_A, CAMERA], 3_000);
    let suspended = suspended_now(&tracker, &fx);
    assert_eq!(suspended, vec![sid(&fx.sensors[LINK_A].id)], "three groups");
}

#[test]
fn links_on_one_clock_count_once_at_the_tracker_level() {
    use e0b_sensor::{BEAM, CAMERA, LINK_A, LINK_B, LINK_C, LINK_D};
    let fx = e0b(1, &E0bConfig::default());
    let mut tracker = build_tracker(&fx);
    // Targets B, C (one clock) and the camera: two groups, the limit, so no suspension.
    contradict((&mut tracker, &fx), LINK_B, &[LINK_A, BEAM], 1_000);
    contradict((&mut tracker, &fx), LINK_C, &[LINK_A, LINK_D], 2_000);
    contradict((&mut tracker, &fx), CAMERA, &[LINK_A, BEAM], 3_000);
    assert!(suspended_now(&tracker, &fx).is_empty());
    // A third independent group tips it.
    contradict((&mut tracker, &fx), BEAM, &[LINK_A, LINK_D], 4_000);
    assert_eq!(
        suspended_now(&tracker, &fx),
        vec![sid(&fx.sensors[LINK_A].id)]
    );
}
