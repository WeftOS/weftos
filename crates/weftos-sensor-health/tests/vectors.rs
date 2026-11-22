//! Replays the golden vector files in `tests/vectors/*.jsonl` and checks the expected transitions.
//! The format is described in `tests/vectors/README.md`. All vectors are SYNTHETIC.
#![cfg(feature = "serde")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::kit::{registry, registry_untagged_targets, sid};
use serde_json::Value;
use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, ContradictionVote, Disposition, Effect, RestoreKind,
    SensorHealthRecord, SensorRegistry, TrackerConfig, Transition, TransitionLevel, UnixMillis,
    Update, VoteStatus, restore,
};

fn health_label(h: ContradictionHealth) -> &'static str {
    match h {
        ContradictionHealth::Clear => "clear",
        ContradictionHealth::Watching => "watching",
        ContradictionHealth::Probation => "probation",
        ContradictionHealth::Persistent => "persistent",
    }
}

fn effect_label(e: &Effect) -> String {
    match e {
        Effect::RecalibrationRequested { sensor, .. } => {
            format!("recalibration_requested:{sensor}")
        }
        Effect::RigSuspended { rig } => format!("rig_suspended:{rig}"),
        Effect::RigReleased { rig } => format!("rig_released:{rig}"),
        Effect::PairDemoted { a, b } => format!("pair_demoted:{a}:{b}"),
        Effect::PairRestored { a, b } => format!("pair_restored:{a}:{b}"),
        Effect::WarningRaised { sensor, .. } => format!("warning_raised:{sensor}"),
        Effect::WarningCleared { sensor } => format!("warning_cleared:{sensor}"),
        Effect::RescoreIncomplete { sensor, rig } => format!("rescore_incomplete:{sensor}:{rig}"),
        Effect::FanoutTableFull { rig } => format!("fanout_table_full:{rig}"),
        Effect::UntaggedProducersCollapsed { sensor, .. } => format!("untagged_collapsed:{sensor}"),
        _ => "other".to_owned(),
    }
}

fn transition_label(t: &Transition) -> String {
    let level = match &t.level {
        TransitionLevel::Sensor => "sensor".to_owned(),
        TransitionLevel::Lane { producer } => format!("lane:{producer}"),
        _ => "other".to_owned(),
    };
    format!(
        "{}|{level}|{}|{}",
        t.sensor,
        health_label(t.from),
        health_label(t.to)
    )
}

fn status_label(s: VoteStatus) -> &'static str {
    match s {
        VoteStatus::Accepted => "accepted",
        VoteStatus::Downgraded(_) => "downgraded",
        VoteStatus::Uncounted => "uncounted",
        VoteStatus::Late => "late",
        VoteStatus::Duplicate => "duplicate",
        _ => "other",
    }
}

fn restore_label(kind: &RestoreKind, sensor: Option<&str>) -> String {
    let who = sensor.unwrap_or("-");
    match kind {
        RestoreKind::Restored { health } => format!("restored:{who}:{}", health_label(*health)),
        RestoreKind::NoPersistedState => format!("no_persisted_state:{who}"),
        RestoreKind::UnrecognisedState { raw } => format!("unrecognised_state:{who}:{raw}"),
        RestoreKind::UnrecognisedCause { raw } => format!("unrecognised_cause:{who}:{raw}"),
        RestoreKind::FlooredToWatching => format!("floored_to_watching:{who}"),
        RestoreKind::RigSuspensionRestored => format!("rig_suspension_restored:{who}"),
        _ => format!("other:{who}"),
    }
}

/// What one step produced, as comparable labels.
#[derive(Default)]
struct Observed {
    status: Option<&'static str>,
    transitions: Vec<String>,
    effects: Vec<String>,
    restore: Vec<String>,
}

impl Observed {
    fn from_update(update: &Update) -> Self {
        Self {
            transitions: update.transitions.iter().map(transition_label).collect(),
            effects: update.effects.iter().map(effect_label).collect(),
            ..Self::default()
        }
    }
}

struct Replay {
    name: String,
    cfg: TrackerConfig,
    reg: SensorRegistry,
    tracker: ContradictionTracker,
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("expected an array of strings, got {v}"))
        .iter()
        .map(|s| s.as_str().expect("string").to_owned())
        .collect()
}

fn at(step: &Value) -> UnixMillis {
    UnixMillis::new(step["at"].as_i64().expect("step needs integer `at`"))
}

impl Replay {
    fn from_header(header: &Value) -> Self {
        let sensors: Vec<String> = strings(&header["sensors"]);
        let sensors: Vec<&str> = sensors.iter().map(String::as_str).collect();
        let producers: Vec<(String, Vec<String>)> = header["producers"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), strings(v))).collect())
            .unwrap_or_default();
        let borrowed: Vec<Vec<&str>> = producers
            .iter()
            .map(|(_, t)| t.iter().map(String::as_str).collect())
            .collect();
        let pairs: Vec<(&str, &[&str])> = producers
            .iter()
            .zip(&borrowed)
            .map(|((name, _), tags)| (name.as_str(), tags.as_slice()))
            .collect();
        let reg = if header["untagged_targets"].as_bool() == Some(true) {
            registry_untagged_targets(&sensors, &pairs)
        } else {
            registry(&sensors, &pairs)
        };
        let cfg = TrackerConfig::default();
        Self {
            name: header["vector"].as_str().expect("vector name").to_owned(),
            tracker: ContradictionTracker::new(cfg.clone(), reg.clone()),
            cfg,
            reg,
        }
    }

    fn apply(&mut self, step: &Value) -> Observed {
        match step["op"].as_str().expect("op") {
            "vote" => {
                let vote: ContradictionVote =
                    serde_json::from_value(step["vote"].clone()).expect("vote shape");
                // The host moves the clock to the vote's time first; what that releases is observed
                // with the vote.
                let clock = if self.tracker.clock().is_none_or(|c| vote.at() > c) {
                    self.tracker.advance(vote.at())
                } else {
                    Update::default()
                };
                let out = self.tracker.ingest(&vote).expect("consistent vote");
                Observed {
                    status: Some(status_label(out.status)),
                    transitions: clock
                        .transitions
                        .iter()
                        .chain(&out.transitions)
                        .map(transition_label)
                        .collect(),
                    effects: clock
                        .effects
                        .iter()
                        .chain(&out.effects)
                        .map(effect_label)
                        .collect(),
                    restore: Vec::new(),
                }
            }
            "advance" => Observed::from_update(&self.tracker.advance(at(step))),
            "recalibrated" => {
                let sensor = sid(step["sensor"].as_str().expect("sensor"));
                Observed::from_update(&self.tracker.recalibration_completed(&sensor, at(step)))
            }
            "restart" => {
                let records = self.tracker.records();
                self.restore_from(records, at(step))
            }
            "restore" => {
                let records: Vec<SensorHealthRecord> =
                    serde_json::from_value(step["records"].clone()).expect("record shape");
                self.restore_from(records, at(step))
            }
            other => panic!("{}: unknown op {other}", self.name),
        }
    }

    fn restore_from(&mut self, records: Vec<SensorHealthRecord>, now: UnixMillis) -> Observed {
        let (tracker, report) = restore(self.cfg.clone(), self.reg.clone(), records, now);
        self.tracker = tracker;
        Observed {
            restore: report
                .entries()
                .iter()
                .map(|e| restore_label(&e.kind, e.sensor.as_ref().map(|s| s.as_str())))
                .collect(),
            ..Observed::default()
        }
    }

    fn check(&self, line: usize, step: &Value, seen: &Observed) -> usize {
        let Some(expect) = step.get("expect") else {
            return 0;
        };
        let at_line = |what: &str| format!("{} line {line}: {what}", self.name);
        let mut checks = 0;
        if let Some(want) = expect.get("status") {
            assert_eq!(seen.status, want.as_str(), "{}", at_line("status"));
            checks += 1;
        }
        for (key, got) in [
            ("transitions", &seen.transitions),
            ("effects", &seen.effects),
            ("restore", &seen.restore),
        ] {
            if let Some(want) = expect.get(key) {
                assert_eq!(*got, strings(want), "{}", at_line(key));
                checks += 1;
            }
        }
        checks + self.check_state(expect, &at_line)
    }

    fn check_state(&self, expect: &Value, at_line: &dyn Fn(&str) -> String) -> usize {
        let mut checks = 0;
        let per_sensor = |key: &str| -> Vec<(String, Value)> {
            expect
                .get(key)
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default()
        };
        for (sensor, want) in per_sensor("health") {
            let got = health_label(self.tracker.health(&sid(&sensor)));
            assert_eq!(
                Some(got),
                want.as_str(),
                "{}",
                at_line(&format!("health {sensor}"))
            );
            checks += 1;
        }
        for (sensor, want) in per_sensor("disposition") {
            let got = match self.tracker.disposition(&sid(&sensor)) {
                Disposition::Abstains => "abstains",
                _ => "contributes",
            };
            assert_eq!(
                Some(got),
                want.as_str(),
                "{}",
                at_line(&format!("disposition {sensor}"))
            );
            checks += 1;
        }
        for (sensor, want) in per_sensor("warning") {
            let got: Option<Vec<String>> = self
                .tracker
                .warning(&sid(&sensor))
                .map(|w| w.producers.iter().map(|p| p.as_str().to_owned()).collect());
            let want: Option<Vec<String>> = want.as_array().map(|_| strings(&want));
            assert_eq!(got, want, "{}", at_line(&format!("warning {sensor}")));
            checks += 1;
        }
        for (sensor, want) in per_sensor("cause") {
            let rec = self.tracker.record(&sid(&sensor));
            let got = rec.cause.as_ref().map(|c| c.as_str().to_owned());
            assert_eq!(
                got.as_deref(),
                want.as_str(),
                "{}",
                at_line(&format!("cause {sensor}"))
            );
            checks += 1;
        }
        checks
    }
}

fn vector_files() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("vectors dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    files
}

/// Replays one file; returns (steps run, expectations checked).
fn replay(path: &Path) -> (usize, usize) {
    let text = fs::read_to_string(path).expect("read vector");
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty());
    let (_, first) = lines.next().expect("header line");
    let header: Value = serde_json::from_str(first).expect("header json");
    assert_eq!(
        header["label"],
        "SYNTHETIC",
        "{}: every vector is labelled SYNTHETIC",
        path.display()
    );
    let mut world = Replay::from_header(&header);
    let (mut steps, mut checks) = (0, 0);
    for (idx, raw) in lines {
        let step: Value = serde_json::from_str(raw)
            .unwrap_or_else(|e| panic!("{} line {}: {e}", path.display(), idx + 1));
        let seen = world.apply(&step);
        checks += world.check(idx + 1, &step, &seen);
        steps += 1;
    }
    (steps, checks)
}

#[test]
fn every_vector_replays_to_its_expected_transitions() {
    let files = vector_files();
    for path in &files {
        let (steps, checks) = replay(path);
        assert!(steps > 0 && checks > 0, "{} checks nothing", path.display());
    }
}

#[test]
fn the_required_scenarios_are_present() {
    let names: Vec<String> = vector_files()
        .iter()
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    for needed in [
        "enter",
        "exit",
        "probation",
        "failed_probation",
        "silence",
        "fanout",
        "fanout_untagged_targets",
        "restart",
        "unknown_slug",
        "second_producer",
        "q1_one_dissenter",
        "q1_two_of_three",
        "q1_common_cause_counted_once",
        "s6_bus_one_vote",
        "s6_untagged_notice",
        "s6_same_host_one_vote",
    ] {
        assert!(names.iter().any(|n| n == needed), "missing vector {needed}");
    }
}
