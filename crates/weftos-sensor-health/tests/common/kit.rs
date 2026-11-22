//! Tracker-level helpers: a registry with independent rigs, vote builders, and a recording driver.
#![allow(dead_code)]

use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, ContradictionVote, Effect, EvidenceLevel,
    IngestOutcome, ProducerId, ProducerSpec, RigRef, RigStatus, SensorClass, SensorId,
    SensorRegistry, SensorSpec, TagTrust, TrackerConfig, Transition, TransitionLevel, UnixMillis,
    Update, Verdict, VoteStats,
};

pub const RIGS: [&str; 8] = [
    "rig-a", "rig-b", "rig-c", "rig-d", "rig-e", "rig-f", "rig-g", "rig-h",
];

pub fn sid(name: &str) -> SensorId {
    SensorId::new(name).expect("valid id")
}

pub fn pid(name: &str) -> ProducerId {
    ProducerId::new(name).expect("valid id")
}

/// Registry with eight rigs (each its own board group), the given target sensors, each in its own
/// `site` group (fan-out counts common-cause groups of targets, S11), and producers with
/// `(name, common-cause tags)`.
pub fn registry(sensors: &[&str], producers: &[(&str, &[&str])]) -> SensorRegistry {
    let targets: Vec<(String, Vec<String>)> = sensors
        .iter()
        .map(|n| ((*n).to_owned(), vec![format!("common-cause:mount:{n}")]))
        .collect();
    registry_tagged_targets(&targets, producers)
}

/// Like [`registry`], but with the targets untagged: all in one group, so no rig can fan out.
pub fn registry_untagged_targets(
    sensors: &[&str],
    producers: &[(&str, &[&str])],
) -> SensorRegistry {
    let targets: Vec<(String, Vec<String>)> = sensors
        .iter()
        .map(|n| ((*n).to_owned(), Vec::new()))
        .collect();
    registry_tagged_targets(&targets, producers)
}

/// Like [`registry`], with each target's own `common-cause:` tags: targets sharing a tag are one
/// group for fan-out.
pub fn registry_tagged_targets(
    targets: &[(String, Vec<String>)],
    producers: &[(&str, &[&str])],
) -> SensorRegistry {
    let mut reg = SensorRegistry::new();
    for rig in RIGS {
        let tag = format!("common-cause:board:{rig}");
        let spec = SensorSpec::new(sid(rig), SensorClass::new("rig").expect("class"))
            .with_tags(&[tag], TagTrust::Enrolled)
            .expect("tag");
        reg.register_sensor(spec).expect("register rig");
    }
    for (name, tags) in targets {
        let spec = SensorSpec::new(sid(name), SensorClass::new("co2").expect("class"))
            .with_tags(tags, TagTrust::Enrolled)
            .expect("tags");
        reg.register_sensor(spec).expect("register sensor");
    }
    for (name, tags) in producers {
        let spec = ProducerSpec::new(pid(name))
            .with_tags(tags, TagTrust::Enrolled)
            .expect("tags");
        reg.register_producer(spec).expect("register producer");
    }
    reg
}

/// Three producers in three independent groups.
pub const THREE: [(&str, &[&str]); 3] = [
    ("p1", &["common-cause:host:h1"]),
    ("p2", &["common-cause:host:h2"]),
    ("p3", &["common-cause:host:h3"]),
];

pub fn rig_refs(rigs: &[&str]) -> Vec<RigRef> {
    rigs.iter()
        .map(|r| {
            RigRef::new(
                sid(r),
                RigStatus::Known,
                EvidenceLevel::new(1).expect("level"),
            )
        })
        .collect()
}

/// A sign-based vote (no stats).
pub fn vote(
    sensor: &str,
    producer: &str,
    at_ms: i64,
    contradicted: bool,
    rigs: &[&str],
) -> ContradictionVote {
    let verdict = if contradicted {
        Verdict::Contradicted
    } else {
        Verdict::Supported
    };
    ContradictionVote::new(
        sid(sensor),
        UnixMillis::new(at_ms),
        pid(producer),
        verdict,
        EvidenceLevel::new(1).expect("level"),
    )
    .with_rigs(rig_refs(rigs))
}

/// A vote with stats (innovation chi2 10 contradicts, 1 supports).
pub fn vote_stats(
    sensor: &str,
    producer: &str,
    at_ms: i64,
    contradicted: bool,
    rigs: &[&str],
) -> ContradictionVote {
    vote(sensor, producer, at_ms, contradicted, rigs)
        .with_stats(VoteStats::new(if contradicted { 10.0 } else { 1.0 }, 1.0))
}

/// An ingest outcome the kit has already recorded, so a test may ignore it.
pub struct Seen(IngestOutcome);

impl core::ops::Deref for Seen {
    type Target = IngestOutcome;
    fn deref(&self) -> &IngestOutcome {
        &self.0
    }
}

/// A tracker that records everything it returns.
pub struct Kit {
    pub tracker: ContradictionTracker,
    pub transitions: Vec<Transition>,
    pub effects: Vec<Effect>,
}

impl Kit {
    pub fn new(sensors: &[&str], producers: &[(&str, &[&str])]) -> Self {
        Self::with_config(TrackerConfig::default(), sensors, producers)
    }

    pub fn with_config(
        cfg: TrackerConfig,
        sensors: &[&str],
        producers: &[(&str, &[&str])],
    ) -> Self {
        Self::from_tracker(ContradictionTracker::new(cfg, registry(sensors, producers)))
    }

    pub fn from_tracker(tracker: ContradictionTracker) -> Self {
        Self {
            tracker,
            transitions: Vec::new(),
            effects: Vec::new(),
        }
    }

    /// Moves the tracker clock forward to the vote's time when it is ahead (as a host's clock
    /// does), then ingests the vote. A vote behind the clock leaves the clock alone.
    pub fn ingest(&mut self, vote: &ContradictionVote) -> Seen {
        if self.tracker.clock().is_none_or(|c| vote.at() > c) {
            let _ = self.advance(vote.at());
        }
        let out = self.tracker.ingest(vote).expect("consistent vote");
        self.transitions.extend(out.transitions.iter().cloned());
        self.effects.extend(out.effects.iter().cloned());
        Seen(out)
    }

    /// Advances the tracker clock and records what it returns.
    pub fn advance(&mut self, now: UnixMillis) -> Update {
        let update = self.tracker.advance(now);
        self.transitions.extend(update.transitions.iter().cloned());
        self.effects.extend(update.effects.iter().cloned());
        update
    }

    /// `n` ticks from `from_ms`, `step_ms` apart.
    pub fn drive(
        &mut self,
        sensor: &str,
        producer: &str,
        (from_ms, step_ms): (i64, i64),
        n: i64,
        contradicted: bool,
        rigs: &[&str],
    ) -> i64 {
        let mut last = from_ms;
        for i in 0..n {
            last = from_ms + i * step_ms;
            self.ingest(&vote(sensor, producer, last, contradicted, rigs));
        }
        last
    }

    /// Persistent entry: 20 contradicted ticks 7 s apart (three buckets).
    pub fn persist(&mut self, sensor: &str, producer: &str, from_ms: i64) -> i64 {
        self.drive(
            sensor,
            producer,
            (from_ms, 7_000),
            20,
            true,
            &["rig-a", "rig-b"],
        )
    }

    pub fn health(&self, sensor: &str) -> ContradictionHealth {
        self.tracker.health(&sid(sensor))
    }

    pub fn count_effects(&self, wanted: impl Fn(&Effect) -> bool) -> usize {
        self.effects.iter().filter(|e| wanted(e)).count()
    }

    pub fn sensor_transitions(&self, sensor: &str) -> Vec<&Transition> {
        self.transitions
            .iter()
            .filter(|t| t.sensor == sid(sensor) && t.level == TransitionLevel::Sensor)
            .collect()
    }
}
