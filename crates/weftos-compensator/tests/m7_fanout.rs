//! M7 fan-out on the E0b fixtures.
//!
//! Which fixture scenarios can list one rig in contradicting votes for more than two sensors?
//! The gate's attribution rule needs the target's rigs (at least two, independent of the target and
//! of each other) to agree pairwise, so a rig can only be listed in a Contradicted vote when it
//! agrees with the other rigs. That rules out a lone faulty rig fanning out: it makes the others'
//! rig sets disagree, which turns their votes Uncorroborated. What does fan out is the opposite
//! case: several faulty TARGETS that exclude each other as rigs (a shared common cause), because
//! then every honest source is listed in all of their Contradicted votes. The tracker counts
//! distinct sensors, not distinct causes, so three links on one faulty clock suspend every honest
//! rig. The default fixture reaches that count on some seeds, through the two CFO links plus a
//! third sensor pulled out of line by their bias.

mod m7_common;

use m7_common::{Run, drive, sid};
use weftos_compensator::fixture::{E0bConfig, Prng, e0b, e0b_sensor};
use weftos_compensator::model::{Fixture, Reading, ReadingFlags};
use weftos_sensor_health::{ContradictionHealth, Disposition, Effect, Trigger};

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
fn three_faulty_links_on_one_clock_suspend_every_honest_rig() {
    for seed in [1, 2, 3] {
        let fx = with_third_cfo_link(seed);
        let run = drive(&fx);
        assert_eq!(run.rejected, 0, "seed {seed}");
        let cfo_start = fx.ticks[CFO_FIRST_TICK].at_ms;
        let cfo_end = fx.ticks[CFO_FIRST_TICK + CFO_LEN - 1].at_ms;
        // The beam is suspended too on some seeds (when its own agreement with the biased links
        // lets it into all three votes), so it is checked as "never a faulty link", not required.
        let honest = [e0b_sensor::LINK_A, e0b_sensor::LINK_D, e0b_sensor::CAMERA];
        let sus = suspended(&run);
        eprintln!("m7 fanout seed {seed}: suspended {sus:?}");
        for s in honest {
            let id = fx.sensors[s].id.clone();
            let hit = sus.iter().find(|(_, rig)| *rig == id);
            let (at, _) = hit.unwrap_or_else(|| panic!("seed {seed}: {id} was not suspended"));
            assert!(
                (cfo_start..=cfo_end).contains(at),
                "seed {seed}: {id} suspended outside the CFO window"
            );
            let sensor = sid(&id);
            assert!(run.tracker.is_rig_suspended(&sensor), "seed {seed}: {id}");
            assert_eq!(run.tracker.health(&sensor), ContradictionHealth::Persistent);
            assert_eq!(run.tracker.disposition(&sensor), Disposition::Abstains);
            let record = run.tracker.record(&sensor);
            assert!(record.flags.rig_suspended, "seed {seed}: {id}");
            assert_eq!(
                record.evidence.as_ref().map(|e| e.trigger),
                Some(Trigger::FanOut)
            );
            let recals = run.effects_matching(|e| {
                matches!(e, Effect::RecalibrationRequested { sensor, .. } if sensor.as_str() == id)
            });
            assert!(!recals.is_empty(), "seed {seed}: {id}");
        }
        // Only honest sources are suspended: nothing suspends the faulty links.
        for s in [e0b_sensor::LINK_B, e0b_sensor::LINK_C, fx.sensors.len() - 1] {
            assert!(
                !sus.iter().any(|(_, rig)| *rig == fx.sensors[s].id),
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
fn default_fixture_suspensions_stay_inside_the_cfo_window_and_hit_only_independent_rigs() {
    let mut seeds_with_suspension = 0;
    for seed in 1..=6 {
        let fx = e0b(seed, &E0bConfig::default());
        let run = drive(&fx);
        let cfo_start = fx.ticks[CFO_FIRST_TICK].at_ms;
        let cfo_end = fx.ticks[CFO_FIRST_TICK + CFO_LEN - 1].at_ms;
        let sus = suspended(&run);
        eprintln!("m7 fanout default seed {seed}: {sus:?}");
        seeds_with_suspension += usize::from(!sus.is_empty());
        for (at, rig) in &sus {
            assert!(
                (cfo_start..=cfo_end).contains(at),
                "seed {seed}: {rig} at {at}"
            );
            // The two CFO links count once as targets, so never as suspended rigs; the beam can
            // be the third contradicted sensor, so it is not suspended either.
            assert!(
                ["csi-link-a", "csi-link-d", "track-camera"].contains(&rig.as_str()),
                "seed {seed}: unexpected rig {rig}"
            );
        }
    }
    // Characterisation, not a goal: 2 of the 6 seeds reach the count (seeds 2 and 3).
    assert!(
        seeds_with_suspension >= 1,
        "the CFO window never reached the fan-out limit"
    );
}
