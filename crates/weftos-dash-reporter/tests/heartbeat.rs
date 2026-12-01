//! The primary path offline: a fake 8G tick sent to a mock control plane as
//! `POST /api/nodes/heartbeat` with `report.metrics` (and `report.views`).

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use clawft_types::cog_topics::{METRICS_SCHEMA, MetricsV1, check_message};
use serde_json::{Value, json};
use weftos_dash_reporter::cards;
use weftos_dash_reporter::heartbeat::{Beat, NodeConfig, REPORT_BUDGET_BYTES, Reporter, len};
use weftos_dash_reporter::payload::{self, TickInput};
use weftos_dash_reporter::registry;
use weftos_dash_reporter::views::VIEWS_SCHEMA;

mod support;
use support::{Fake8g, Mock, T, fake_sysfs, mock};

const NODE_ID: &str = "0b7c3a9e-1111-4222-8333-444455556666";

fn tok(c: &str) -> String {
    format!("wft_{}", c.repeat(32))
}

fn node(m: &Mock, token_file: &Path, budget: usize) -> NodeConfig {
    NodeConfig {
        cp_url: m.url.clone(),
        token_file: token_file.to_path_buf(),
        node_id: NODE_ID.into(),
        installation_id: "vsrgrp".into(),
        kind: "weft-dash-reporter".into(),
        budget_bytes: budget,
        views: true,
        timeout: Duration::from_secs(5),
    }
}

/// One 8G-shaped tick at sample time `T + dt`.
fn tick(dir: &Path, fail: &'static str, cpus: usize, dt: u64) -> MetricsV1 {
    tick_with(dir, "6,7", fail, cpus, dt)
}

/// [`tick`] with `ours` set to `config`.
fn tick_with(dir: &Path, config: &str, fail: &'static str, cpus: usize, dt: u64) -> MetricsV1 {
    if !dir.join("sys").exists() {
        fake_sysfs(&dir.join("sys"));
    }
    let (ours, _) =
        cards::resolve_persisted(config, &dir.join("sys/class"), &dir.join("state/ours.json"))
            .expect("ours");
    let reg = registry::default_registry();
    let input = TickInput {
        registry: &reg,
        ours: &ours,
        cadence: Duration::from_secs(15),
        prometheus: "http://127.0.0.1:9090",
        now: UNIX_EPOCH + Duration::from_secs(1_795_644_530 + dt),
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(payload::collect(&Fake8g { fail, cpus }, &input))
}

fn ok_cp() -> Mock {
    mock(Box::new(|_, _| (200, r#"{"ok":true,"actions":[]}"#.into())))
}

fn token_file(dir: &Path, c: &str) -> std::path::PathBuf {
    let p = dir.join("node.token");
    std::fs::write(&p, format!("{}\n", tok(c))).expect("token");
    p
}

#[test]
fn the_heartbeat_carries_raw_metrics_beside_the_stock_report() {
    let d = tempfile::tempdir().expect("tempdir");
    let m = ok_cp();
    let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), REPORT_BUDGET_BYTES))
        .expect("reporter");
    assert!(matches!(
        rep.beat(tick(d.path(), "DRAM_Writes", 128, 0)),
        Beat::Ok(_)
    ));

    let seen = m.seen.lock().expect("lock");
    let (path, body, auth) = &seen[0];
    assert_eq!(path, "/api/nodes/heartbeat");
    assert_eq!(auth, &format!("Bearer {}", tok("ab")));
    let body: Value = serde_json::from_str(body).expect("json");
    // MESH-CONTRACT rules 1-3: {node_id, installation_id, report}, report an object with the stock fields.
    assert_eq!(body["node_id"], NODE_ID);
    assert!(
        body["node_id"]
            .as_str()
            .expect("id")
            .bytes()
            .all(|c| c.is_ascii_hexdigit() || c == b'-')
    );
    assert_eq!(body["installation_id"], "vsrgrp");
    let report = &body["report"];
    assert!(report.is_object());
    for k in ["host", "weaver_version", "kind", "observed"] {
        assert!(report.get(k).is_some(), "stock field {k}");
    }
    assert!(len(report) <= REPORT_BUDGET_BYTES, "{} bytes", len(report));

    // report.metrics is valid vsrgrp.metrics.v1 (OBSERVABILITY section 3, discovery section 8).
    let metrics = &report["metrics"];
    check_message(METRICS_SCHEMA, metrics).expect("valid block");
    assert!(metrics.get("part").is_none(), "the heartbeat never splits");
    assert_eq!(
        metrics["ours"]["bus_ids"],
        json!(["0000:cd:00.0", "0000:b4:00.0"])
    );
    let util = metrics["readings"]["card.util"]["samples"]
        .as_array()
        .expect("samples");
    let buses: Vec<&str> = util
        .iter()
        .map(|s| s["labels"]["bus_id"].as_str().expect("bus"))
        .collect();
    assert_eq!(buses, ["0000:cd:00.0", "0000:b4:00.0"]);
    assert_eq!(util[0]["labels"]["index"], "6");
    assert_eq!(util[0]["labels"]["module_id"], "5");
    assert_eq!(util[0]["t"], json!(T));
    assert_eq!(
        metrics["readings"]["card.util.other"]["samples"]
            .as_array()
            .expect("other")
            .len(),
        6
    );
    for (name, series) in metrics["readings"].as_object().expect("readings") {
        if name.starts_with("card.") {
            for s in series["samples"].as_array().expect("samples") {
                assert!(
                    s["labels"]["bus_id"].is_string(),
                    "{name}: every card sample keyed by bus_id"
                );
            }
        }
        let t = series["samples"]
            .as_array()
            .expect("samples")
            .iter()
            .map(|s| s["t"].as_f64().expect("t"));
        assert!(t.into_iter().all(|t| t > 0.0 && t < 253_402_300_800.0));
    }
    // A failed query is an error and absent from readings.
    assert!(
        metrics["errors"]
            .as_array()
            .expect("errors")
            .iter()
            .any(|e| e["name"] == "pcm.dram.writes")
    );
    assert!(metrics["readings"].get("pcm.dram.writes").is_none());
    // Derived views ride beside, never inside, metrics.
    assert_eq!(report["views"]["schema"], VIEWS_SCHEMA);
    assert!(metrics.get("views").is_none());
}

#[test]
fn no_claim_ships_every_card_as_other_and_claims_nothing() {
    for config in ["", "none"] {
        let d = tempfile::tempdir().expect("tempdir");
        let m = ok_cp();
        let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), REPORT_BUDGET_BYTES))
            .expect("reporter");
        assert!(matches!(
            rep.beat(tick_with(d.path(), config, "", 128, 0)),
            Beat::Ok(_)
        ));
        assert!(
            !d.path().join("state").exists(),
            "{config:?}: no ours.json, no state dir"
        );
        let seen = m.seen.lock().expect("lock");
        let body: Value = serde_json::from_str(&seen[0].1).expect("json");
        let metrics = &body["report"]["metrics"];
        check_message(METRICS_SCHEMA, metrics).expect("valid block");
        assert_eq!(
            metrics["ours"],
            json!({"config": "none", "resolved_as": "bus_id", "bus_ids": []}),
            "{config:?}"
        );
        let readings = metrics["readings"].as_object().expect("readings");
        for name in [
            "card.util",
            "card.hbm_used",
            "card.hbm_total",
            "card.hbm_util",
            "card.power",
            "card.temp",
        ] {
            assert!(readings.get(name).is_none(), "{name} not sent");
            assert!(
                !metrics["errors"]
                    .as_array()
                    .expect("errors")
                    .iter()
                    .any(|e| e["name"] == name),
                "{name} is not an error either"
            );
        }
        let all: Vec<&str> = support::CARDS.iter().map(|c| c.1).collect();
        for name in [
            "card.util.other",
            "card.hbm_used.other",
            "card.hbm_total.other",
            "card.power.other",
            "card.temp.other",
            "card.info",
        ] {
            let buses: Vec<&str> = readings[name]["samples"]
                .as_array()
                .expect("samples")
                .iter()
                .map(|s| s["labels"]["bus_id"].as_str().expect("bus"))
                .collect();
            assert_eq!(buses, all, "{name}: all 8 cards");
        }
        for k in ["node.cpu.seconds", "node.mem.total", "pcm.dram.reads"] {
            assert!(readings.contains_key(k), "{k} still shipped");
        }
        // Views: every card is "other"; the unqueried ours series are not errors.
        let views = &body["report"]["views"];
        let cards = views["cards"].as_object().expect("cards");
        assert_eq!(cards.len(), 8);
        assert!(cards.values().all(|c| c["set"] == "other"));
        assert!(
            !views["errors"]
                .as_array()
                .expect("errors")
                .iter()
                .any(|e| !e["name"].as_str().expect("name").ends_with(".other")),
            "{}",
            views["errors"]
        );
    }
}

#[test]
fn views_turn_real_once_history_covers_the_window() {
    let d = tempfile::tempdir().expect("tempdir");
    let m = ok_cp();
    let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), REPORT_BUDGET_BYTES))
        .expect("reporter");
    // The fixture's sample time is fixed, so feed the history ticks with advancing times directly.
    let mut last = Value::Null;
    for i in 0..=20 {
        let mut t = tick(d.path(), "", 128, 0);
        for s in t.readings.values_mut() {
            for x in &mut s.samples {
                x.t = serde_json::Number::from_f64(T + 15.0 * f64::from(i)).expect("t");
            }
        }
        last = rep.report(t).expect("report");
    }
    let w = &last["views"]["cards"]["0000:cd:00.0"]["series"]["util"]["windows"];
    assert_eq!(w["1m"]["provenance"], "REAL");
    assert_eq!(w["5m"]["provenance"], "REAL");
    assert_eq!(w["1h"]["provenance"], "INCOMPLETE");
    assert!(w["1h"].get("mean").is_none());
    assert_eq!(
        last["views"]["cards"]["0000:cd:00.0"]["attrs"]["module_id"],
        "5"
    );
    assert_eq!(last["views"]["cards"]["0000:19:00.0"]["set"], "other");
    assert!(
        len(&last) <= REPORT_BUDGET_BYTES,
        "{} bytes with views",
        len(&last)
    );
}

#[test]
fn a_report_over_budget_is_trimmed_in_order_never_thinned() {
    let d = tempfile::tempdir().expect("tempdir");
    let m = ok_cp();
    let budget = 16 * 1024;
    let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), budget)).expect("reporter");
    let report = rep
        .report(tick(d.path(), "", 128, 0))
        .expect("fits after trimming");
    assert!(len(&report) <= budget);
    assert!(report.get("views").is_none(), "views go first");
    let metrics = &report["metrics"];
    check_message(METRICS_SCHEMA, metrics).expect("still valid");
    // Whole readings moved to errors, never partially sent.
    let errors = metrics["errors"].as_array().expect("errors");
    let moved: Vec<&str> = errors
        .iter()
        .filter(|e| e["message"].as_str().is_some_and(|m| m.contains("budget")))
        .map(|e| e["name"].as_str().expect("name"))
        .collect();
    assert!(moved.contains(&"node.cpu.seconds"), "{moved:?}");
    for (name, s) in metrics["readings"].as_object().expect("readings") {
        if name == "card.util.other" {
            assert_eq!(
                s["samples"].as_array().expect("s").len(),
                6,
                "no sample thinned"
            );
            let keys: Vec<&String> = s["samples"][0]["labels"]
                .as_object()
                .expect("labels")
                .keys()
                .collect();
            assert_eq!(
                keys,
                ["bus_id", "index", "module_id"],
                "other cards' labels shortened"
            );
        }
    }
}

#[test]
fn rejected_tokens_keep_the_reporter_running_and_401_retries_a_rotated_token() {
    let d = tempfile::tempdir().expect("tempdir");
    let tf = token_file(d.path(), "ab");
    let answers: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(vec![401, 403, 200]));
    let a = answers.clone();
    let path = tf.clone();
    let m = mock(Box::new(move |_, _| {
        let s = a.lock().expect("lock").remove(0);
        if s == 401 {
            // A rotation lands while the first beat is in flight.
            std::fs::write(&path, format!("{}\n", tok("cd"))).expect("rotate");
        }
        (s, "{}".into())
    }));
    let mut rep = Reporter::new(node(&m, &tf, REPORT_BUDGET_BYTES)).expect("reporter");
    // 401, then the re-read token is answered 403: rejected, keep running.
    assert_eq!(rep.beat(tick(d.path(), "", 8, 0)), Beat::Rejected(403));
    assert_eq!(
        rep.next_delay(Duration::from_secs(15)),
        Duration::from_secs(30),
        "backoff doubles"
    );
    assert!(
        matches!(rep.beat(tick(d.path(), "", 8, 0)), Beat::Ok(_)),
        "the next beat still sends"
    );
    assert_eq!(
        rep.next_delay(Duration::from_secs(15)),
        Duration::from_secs(15)
    );
    let seen = m.seen.lock().expect("lock");
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[1].2,
        format!("Bearer {}", tok("cd")),
        "retried with the rotated token"
    );
}

#[test]
fn status_413_and_400_map_to_too_large_and_bad_request() {
    let d = tempfile::tempdir().expect("tempdir");
    let answers: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(vec![413, 400]));
    let a = answers.clone();
    let m = mock(Box::new(move |_, _| {
        (a.lock().expect("lock").remove(0), "{}".into())
    }));
    let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), REPORT_BUDGET_BYTES))
        .expect("reporter");
    assert!(matches!(rep.beat(tick(d.path(), "", 8, 0)), Beat::TooLarge(n) if n > 0));
    assert_eq!(rep.beat(tick(d.path(), "", 8, 0)), Beat::BadRequest);
}

#[test]
fn a_missing_or_malformed_token_sends_nothing() {
    let d = tempfile::tempdir().expect("tempdir");
    let m = ok_cp();
    let mut rep = Reporter::new(node(
        &m,
        &d.path().join("absent.token"),
        REPORT_BUDGET_BYTES,
    ))
    .expect("reporter");
    assert!(
        matches!(rep.beat(tick(d.path(), "", 8, 0)), Beat::Failed(e) if e.contains("unreadable"))
    );
    std::fs::write(d.path().join("bad.token"), "not-a-token").expect("bad");
    let mut rep = Reporter::new(node(&m, &d.path().join("bad.token"), REPORT_BUDGET_BYTES))
        .expect("reporter");
    assert!(
        matches!(rep.beat(tick(d.path(), "", 8, 0)), Beat::Failed(e) if !e.contains("not-a-token"))
    );
    assert!(
        m.seen.lock().expect("lock").is_empty(),
        "nothing reached the control plane"
    );
}

/// Keys of a JSON object, sorted.
fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    k.sort();
    k
}

#[test]
fn emitted_views_match_the_documented_fixture_shape() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/report-views-v1.json"))
        .expect("fixture parses");
    let d = tempfile::tempdir().expect("tempdir");
    let m = ok_cp();
    let mut rep = Reporter::new(node(&m, &token_file(d.path(), "ab"), REPORT_BUDGET_BYTES))
        .expect("reporter");
    let mut views = Value::Null;
    for i in 0..=8 {
        let mut t = tick(d.path(), "", 8, 0);
        for s in t.readings.values_mut() {
            for x in &mut s.samples {
                x.t = serde_json::Number::from_f64(T + 15.0 * f64::from(i)).expect("t");
            }
        }
        views = rep.report(t).expect("report")["views"].clone();
    }
    assert_eq!(keys(&views), keys(&fixture), "top-level keys");
    let card = |v: &Value, bus: &str| v["cards"][bus].clone();
    assert_eq!(
        keys(&card(&views, "0000:cd:00.0")),
        keys(&card(&fixture, "0000:cd:00.0"))
    );
    let real = |v: &Value| keys(&v["cards"]["0000:cd:00.0"]["series"]["util"]["windows"]["1m"]);
    assert_eq!(real(&views), real(&fixture), "REAL window fields");
    let inc = |v: &Value| keys(&v["cards"]["0000:cd:00.0"]["series"]["util"]["windows"]["1h"]);
    assert_eq!(inc(&views), inc(&fixture), "INCOMPLETE window fields");
    let fixture_run = keys(&fixture["runs"][0]);
    let run = keys(&views["runs"][0]);
    assert!(
        run.iter().all(|k| fixture_run.contains(k)),
        "{run:?} ⊆ {fixture_run:?}"
    );
}
