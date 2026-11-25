//! Offline end-to-end: a fake 8G (sysfs + Prometheus table) through the real
//! cogbus broker and Unix-socket client, read back by a second cog.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clawft_types::cog_topics::{InputPolicy, METRICS_SCHEMA, MetricsV1, TopicClass, check_message};
use weftos_cogbus::{Broker, BrokerConfig, Client, InputSpec, InstanceSpec, OutputSpec};
use weftos_dash_reporter::cards;
use weftos_dash_reporter::payload::{self, TickInput};
use weftos_dash_reporter::publish;
use weftos_dash_reporter::registry;

mod support;
use support::{Fake8g, T, fake_sysfs};

const NODE: &str = "0123456789abcdef0123456789abcdef";
fn token(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// A broker on a temp socket with our cog (`pub`) and a reader cog (`sub`) registered.
async fn bus(
    dir: &Path,
) -> (
    Arc<Broker>,
    weftos_cogbus::server::ServerHandle,
    std::path::PathBuf,
) {
    let broker = Arc::new(Broker::new(BrokerConfig::new(NODE)));
    let out = OutputSpec {
        topic: "host.metrics".into(),
        schema: METRICS_SCHEMA.into(),
        class: TopicClass::Reading,
    };
    let inp = InputSpec {
        topic: "host.metrics".into(),
        schema: METRICS_SCHEMA.into(),
        policy: InputPolicy::DropOldest,
    };
    let spec = |id: &str, outputs, inputs| InstanceSpec {
        instance_id: id.into(),
        cog_id: id.into(),
        project_id: None,
        uid: None,
        outputs,
        inputs,
    };
    broker
        .register(spec("weft-dash-reporter", vec![out], vec![]), &token(1))
        .expect("register publisher");
    broker
        .register(spec("graph-reader", vec![], vec![inp]), &token(2))
        .expect("register reader");
    let sock = dir.join("cogbus.sock");
    let server = weftos_cogbus::server::serve(broker.clone(), &sock)
        .await
        .expect("serve");
    (broker, server, sock)
}

fn ours_and_input(dir: &Path) -> cards::Ours {
    fake_sysfs(&dir.join("sys"));
    let (ours, _) =
        cards::resolve_persisted("6,7", &dir.join("sys/class"), &dir.join("state/ours.json"))
            .expect("ours");
    ours
}

#[tokio::test(flavor = "current_thread")]
async fn a_tick_reaches_a_reader_as_a_raw_vsrgrp_metrics_v1_reading() {
    let d = tempfile::tempdir().expect("tempdir");
    let ours = ours_and_input(d.path());
    assert_eq!(ours.bus_ids, ["0000:cd:00.0", "0000:b4:00.0"]);
    let (_b, _srv, sock) = bus(d.path()).await;
    let reader = Client::connect(&sock, &token(2)).await.expect("reader");
    let mut sub = reader
        .subscribe("host.metrics/*", METRICS_SCHEMA)
        .await
        .expect("subscribe");
    let publisher = Client::connect(&sock, &token(1)).await.expect("publisher");

    let reg = registry::default_registry();
    let now = UNIX_EPOCH + Duration::from_secs(1_795_644_530);
    let input = TickInput {
        registry: &reg,
        ours: &ours,
        cadence: Duration::from_secs(15),
        prometheus: "http://127.0.0.1:9090",
        now,
    };
    let tick = payload::collect(
        &Fake8g {
            fail: "DRAM_Writes",
            cpus: 128,
        },
        &input,
    )
    .await;
    let parts = payload::split(tick, payload::DEFAULT_BUDGET);
    assert_eq!(parts.len(), 1, "one 8G tick fits one reading");
    let seqs = publish::tick(&publisher, "host.metrics", "8g", payload::t_ns(now), parts)
        .await
        .expect("publish");
    assert_eq!(seqs, [1]);

    let m = tokio::time::timeout(Duration::from_secs(5), sub.recv())
        .await
        .expect("delivered")
        .expect("open");
    assert_eq!(
        (
            m.topic.as_str(),
            m.source_id.as_str(),
            m.node_id.as_str(),
            m.seq
        ),
        ("host.metrics/8g", "8g", NODE, 1)
    );
    assert_eq!(
        m.t_ns,
        payload::t_ns(now),
        "producer time kept; broker time is beside it"
    );
    assert!(m.recv_ns > 0);
    check_message(METRICS_SCHEMA, &m.body).expect("body is a valid vsrgrp.metrics.v1");
    let body: MetricsV1 = serde_json::from_value(m.body).expect("typed");
    assert_eq!(body.collected_at, "2026-11-25T22:08:50Z");
    assert_eq!(body.cadence_s, 15);
    assert_eq!(body.ours.bus_ids, ["0000:cd:00.0", "0000:b4:00.0"]);

    // Ours: keyed by bus, AIP index and module_id as attributes, raw value and Prometheus time.
    let util = &body.readings["card.util"].samples;
    let buses: Vec<&str> = util.iter().map(|s| s.labels["bus_id"].as_str()).collect();
    assert_eq!(buses, ["0000:cd:00.0", "0000:b4:00.0"]);
    assert_eq!(util[0].labels["module_id"], "5");
    assert_eq!(util[0].labels["index"], "6");
    assert_eq!(util[0].t.as_f64(), Some(T));
    for s in util {
        assert!(
            !s.labels.contains_key("host")
                && !s.labels.contains_key("instance")
                && !s.labels.contains_key("__name__")
        );
    }
    // The other six are raw per-card series, not an aggregate.
    assert_eq!(body.readings["card.util.other"].samples.len(), 6);
    assert_eq!(body.readings["node.cpu.seconds"].samples.len(), 128);
    // A failed query is an error and absent from readings; nothing invented.
    assert!(body.errors.iter().any(|e| e.name == "pcm.dram.writes"));
    assert!(!body.readings.contains_key("pcm.dram.writes"));
    assert_eq!(body.readings["pcm.dram.reads"].samples.len(), 2);
    // A NaN-only series is an error, not a zero.
    assert!(
        body.errors
            .iter()
            .any(|e| e.name == "vllm.up" && e.message.contains("non-finite"))
    );
    // Run labels only, from the allowed set.
    let run = &body.readings["bench.run"].samples[0].labels;
    assert_eq!(run["run_id"], "run8-nextfp8-tp2-filebkt-20261125T220339Z");
    assert!(!run.contains_key("le") && !run.contains_key("host"));
}

#[tokio::test(flavor = "current_thread")]
async fn a_tick_over_budget_is_split_into_parts_not_thinned() {
    let d = tempfile::tempdir().expect("tempdir");
    let ours = ours_and_input(d.path());
    let (_b, _srv, sock) = bus(d.path()).await;
    let reader = Client::connect(&sock, &token(2)).await.expect("reader");
    let mut sub = reader
        .subscribe("host.metrics/8g", METRICS_SCHEMA)
        .await
        .expect("subscribe");
    let publisher = Client::connect(&sock, &token(1)).await.expect("publisher");

    let reg = registry::default_registry();
    let input = TickInput {
        registry: &reg,
        ours: &ours,
        cadence: Duration::from_secs(15),
        prometheus: "p",
        now: SystemTime::now(),
    };
    let tick = payload::collect(
        &Fake8g {
            fail: "",
            cpus: 128,
        },
        &input,
    )
    .await;
    let total: usize = tick.readings.values().map(|s| s.samples.len()).sum();
    // A reading too big for any message is an error, never thinned.
    let tiny = payload::split(tick.clone(), 8 * 1024);
    assert!(
        tiny[0]
            .errors
            .iter()
            .any(|e| e.name == "node.cpu.seconds" && e.message.contains("budget"))
    );
    let budget = 16 * 1024;
    let parts = payload::split(tick, budget);
    assert!(parts.len() > 1, "small budget forces a split");
    assert!(
        parts[0]
            .errors
            .iter()
            .all(|e| !e.message.contains("budget")),
        "{:?}",
        parts[0].errors
    );
    let seqs = publish::tick(&publisher, "host.metrics", "8g", 1, parts.clone())
        .await
        .expect("publish");
    assert_eq!(seqs, (1..=parts.len() as u64).collect::<Vec<_>>());
    let mut seen = 0;
    for (i, p) in parts.iter().enumerate() {
        let m = tokio::time::timeout(Duration::from_secs(5), sub.recv())
            .await
            .expect("delivered")
            .expect("open");
        assert!(serde_json::to_vec(&m.body).expect("ser").len() <= budget);
        check_message(METRICS_SCHEMA, &m.body).expect("each part validates");
        let part = p.part.expect("part set");
        assert_eq!(
            (part.index as usize, part.count as usize),
            (i + 1, parts.len())
        );
        seen += p.readings.values().map(|s| s.samples.len()).sum::<usize>();
    }
    assert_eq!(seen, total, "every sample is sent; none thinned");
}

#[tokio::test(flavor = "current_thread")]
async fn the_broker_refuses_an_undeclared_topic() {
    let d = tempfile::tempdir().expect("tempdir");
    let (_b, _srv, sock) = bus(d.path()).await;
    let publisher = Client::connect(&sock, &token(1)).await.expect("publisher");
    let e = publish::Sink::publish(&publisher, "host.other", "8g", 1, serde_json::json!({}))
        .await
        .expect_err("undeclared");
    assert!(e.contains("not a declared output"), "{e}");
}

#[test]
fn topic_names() {
    assert_eq!(
        publish::local_topic("host.metrics", "8g"),
        "host.metrics/8g"
    );
    let mesh = "ab".repeat(32);
    assert_eq!(
        publish::mesh_uri(&mesh, "host.metrics", "8g"),
        format!("weftos://{mesh}/sensors/8g/topics/host.metrics")
    );
}
