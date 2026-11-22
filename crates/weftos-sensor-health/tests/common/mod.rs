//! Shared helpers for the lane tests: build validated votes and lanes without a clock.
#![allow(dead_code)]

use core::time::Duration;

use weftos_sensor_health::{
    ContradictionHealth, ContradictionVote, EvidenceLevel, IndependenceMap, IneligibleReason,
    ItemTags, LaneIngest, LaneParams, LaneState, ProducerId, RigRef, RigStatus, SensorId, TagTrust,
    TrackerConfig, UnixMillis, ValidVote, Verdict, VoteStats,
};

pub const RIGS: [&str; 4] = ["rig-a", "rig-b", "rig-c", "rig-d"];

pub fn sensor() -> SensorId {
    SensorId::new("co2-1").expect("valid id")
}

pub fn producer() -> ProducerId {
    ProducerId::new("weftos.compensator").expect("valid id")
}

pub fn cfg() -> TrackerConfig {
    TrackerConfig::default()
}

/// Each rig sits in its own board group, so any two rigs are independent.
pub fn independence() -> IndependenceMap<SensorId> {
    let items: Vec<(SensorId, ItemTags)> = RIGS
        .iter()
        .map(|name| {
            let tag = format!("common-cause:board:{name}");
            (
                SensorId::new(*name).expect("valid id"),
                ItemTags::parse(&[tag], TagTrust::Enrolled).expect("valid tag"),
            )
        })
        .collect();
    IndependenceMap::from_items(&items)
}

pub fn rig_refs(names: &[&str]) -> Vec<RigRef> {
    names
        .iter()
        .map(|n| {
            RigRef::new(
                SensorId::new(*n).expect("valid id"),
                RigStatus::Known,
                EvidenceLevel::new(1).expect("level"),
            )
        })
        .collect()
}

fn base(at_ms: i64, verdict: Verdict) -> ContradictionVote {
    ContradictionVote::new(
        sensor(),
        UnixMillis::new(at_ms),
        producer(),
        verdict,
        EvidenceLevel::new(1).expect("level"),
    )
}

/// A sign-based vote (no stats) listing `rigs`.
pub fn vote_with(at_ms: i64, contradicted: bool, rigs: &[&str]) -> ValidVote {
    let verdict = if contradicted {
        Verdict::Contradicted
    } else {
        Verdict::Supported
    };
    base(at_ms, verdict)
        .with_rigs(rig_refs(rigs))
        .validate(&cfg(), &independence())
        .expect("consistent vote")
}

/// A vote with stats (innovation chi2 10 contradicts, 1 supports) listing two rigs.
pub fn vote_stats(at_ms: i64, contradicted: bool) -> ValidVote {
    let chi2 = if contradicted { 10.0 } else { 1.0 };
    let verdict = if contradicted {
        Verdict::Contradicted
    } else {
        Verdict::Supported
    };
    base(at_ms, verdict)
        .with_rigs(rig_refs(&["rig-a", "rig-b"]))
        .with_stats(VoteStats::new(chi2, 1.0))
        .validate(&cfg(), &independence())
        .expect("consistent vote")
}

pub fn vote(at_ms: i64, contradicted: bool) -> ValidVote {
    vote_with(at_ms, contradicted, &["rig-a", "rig-b"])
}

pub fn uncorroborated(at_ms: i64) -> ValidVote {
    base(at_ms, Verdict::Uncorroborated)
        .validate(&cfg(), &independence())
        .expect("passes through")
}

pub fn ineligible(at_ms: i64) -> ValidVote {
    base(at_ms, Verdict::Ineligible(IneligibleReason::LagTransition))
        .validate(&cfg(), &independence())
        .expect("passes through")
}

pub fn lane() -> LaneState {
    lane_with(&cfg(), None)
}

pub fn lane_with(cfg: &TrackerConfig, period: Option<Duration>) -> LaneState {
    LaneState::new(sensor(), producer(), LaneParams::from_config(cfg, period))
}

pub fn restored(health: ContradictionHealth, now_ms: i64) -> LaneState {
    LaneState::restored(
        sensor(),
        producer(),
        LaneParams::from_config(&cfg(), None),
        health,
        UnixMillis::new(now_ms),
    )
}

/// Feeds one tick at `at_ms`.
pub fn tick(lane: &mut LaneState, at_ms: i64, contradicted: bool) -> LaneIngest {
    lane.ingest(&vote(at_ms, contradicted))
}

/// Drives a fresh lane to Persistent with 20 contradicted ticks 7 s apart (buckets 0, 1, 2).
/// Returns the time of the last tick, in ms.
pub fn make_persistent(lane: &mut LaneState) -> i64 {
    let mut last = 0;
    for i in 0..20 {
        last = i * 7_000;
        tick(lane, last, true);
    }
    assert_eq!(lane.health(), ContradictionHealth::Persistent);
    last
}

/// Bresenham spread: true on `k` of every 100 ticks, evenly, never exceeding the ratio.
pub fn spread(i: i64, k: i64) -> bool {
    ((i + 1) * k) / 100 > (i * k) / 100
}

pub mod kit;
pub mod sim;

/// Group ids for the fan-out unit tests: each name in [`FANOUT_NAMES`] sits in its own board
/// group; any other name is unregistered and falls in the untagged group.
pub const FANOUT_NAMES: [&str; 14] = [
    "s", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "x", "co2", "radar", "y",
];

/// The map behind [`g`].
pub fn fanout_map() -> IndependenceMap<SensorId> {
    let items: Vec<(SensorId, ItemTags)> = FANOUT_NAMES
        .iter()
        .map(|name| {
            let tag = format!("common-cause:board:{name}");
            (
                SensorId::new(*name).expect("valid id"),
                ItemTags::parse(&[tag], TagTrust::Enrolled).expect("valid tag"),
            )
        })
        .collect();
    IndependenceMap::from_items(&items)
}

/// The group of `name` in [`fanout_map`].
pub fn g(name: &str) -> weftos_sensor_health::GroupId {
    fanout_map().group_of(&SensorId::new(name).expect("valid id"))
}
