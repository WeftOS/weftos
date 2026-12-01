//! Built-in sinks and internal publishers (B4).

use clawft_types::cog_topics::{InputPolicy, TopicClass};
use serde_json::json;

use crate::broker::{Broker, BrokerConfig, InstanceSpec, Reading, Session};
use crate::proto::{ErrorCode, InputSpec, OutputSpec};

const P1: &str = "01J9ZXW0PRJCTAAAAAAAAAAAAA";
const P2: &str = "01J9ZXW0PRJCTBBBBBBBBBBBBB";
const KIND: &str = "store.vector";
const SCHEMA: &str = "store.vector.v1";

fn join(b: &Broker, n: u8, project: &str, writes: bool) -> Session {
    let out = OutputSpec { topic: KIND.into(), schema: SCHEMA.into(), class: TopicClass::Reading };
    let inp = InputSpec { topic: KIND.into(), schema: SCHEMA.into(), policy: InputPolicy::DropOldest };
    let spec = InstanceSpec {
        instance_id: format!("i{n}"),
        cog_id: "c".into(),
        project_id: Some(project.into()),
        uid: None,
        outputs: if writes { vec![out] } else { vec![] },
        inputs: if writes { vec![] } else { vec![inp] },
    };
    let token = format!("{n:02x}").repeat(32);
    b.register(spec, &token).unwrap();
    b.authenticate(&token, None).unwrap()
}

fn reading(src: &str) -> Reading {
    Reading {
        kind: KIND.into(),
        source_id: src.into(),
        schema: SCHEMA.into(),
        t_ns: 5,
        body: json!({"vectors": [[1, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]]]}),
    }
}

fn broker() -> Broker {
    Broker::new(BrokerConfig::new("n"))
}

#[test]
fn a_cogs_reading_reaches_the_sink_with_its_project_and_instance() {
    let b = broker();
    let mut rx = b.add_sink(KIND, SCHEMA, 4).unwrap();
    assert_eq!(b.add_sink(KIND, SCHEMA, 4).unwrap_err().code, ErrorCode::BadRequest);
    let w1 = join(&b, 1, P1, true);
    let w2 = join(&b, 2, P2, true);
    let body = reading("x").body;
    b.publish(&w1, KIND, "radar-a", SCHEMA, 7, body.clone()).unwrap();
    b.publish(&w2, KIND, "radar-b", SCHEMA, 8, body).unwrap();
    let a = rx.try_recv().unwrap();
    assert_eq!((a.project_id.as_deref(), a.instance_id.as_str()), (Some(P1), "i1"));
    assert_eq!((a.delivery.topic.as_str(), a.delivery.t_ns, a.delivery.seq), ("store.vector/radar-a", 7, 1));
    let b2 = rx.try_recv().unwrap();
    assert_eq!((b2.project_id.as_deref(), b2.instance_id.as_str()), (Some(P2), "i2"));
    assert!(rx.try_recv().is_err());
    // The sink shows as a subscriber of every store.vector topic.
    assert!(b.snapshot().iter().all(|r| r.subscribers == 1));
}

#[test]
fn a_full_sink_drops_and_counts_without_blocking_the_cog() {
    let b = broker();
    let _rx = b.add_sink(KIND, SCHEMA, 1).unwrap();
    let w = join(&b, 1, P1, true);
    for _ in 0..3 {
        b.publish(&w, KIND, "radar-a", SCHEMA, 1, reading("x").body).unwrap();
    }
    assert_eq!((b.snapshot()[0].messages, b.snapshot()[0].drops), (3, 2));
}

#[test]
fn an_internal_publish_reaches_its_projects_readers_and_comes_back_for_the_sink() {
    let b = broker();
    let mut rx = b.add_sink(KIND, SCHEMA, 4).unwrap();
    let mut mine = join(&b, 1, P1, false);
    let mut other = join(&b, 2, P2, false);
    b.subscribe(&mut mine, "store.vector/*", SCHEMA).unwrap();
    b.subscribe(&mut other, "store.vector/*", SCHEMA).unwrap();
    let sr = b.publish_internal("@ingest-bridge", "cog-1", Some(P1.into()), reading("cog-1")).unwrap();
    assert_eq!((sr.project_id.as_deref(), sr.instance_id.as_str(), sr.delivery.seq), (Some(P1), "cog-1", 1));
    assert_eq!(mine.drain().len(), 1);
    assert!(other.drain().is_empty(), "another project's reader sees nothing");
    assert!(rx.try_recv().is_err(), "the caller hands it to the sink, not the queue");
    let row = &b.snapshot()[0];
    assert_eq!((row.writer.as_deref(), row.project_id.as_deref()), (Some("@ingest-bridge"), Some(P1)));
}

#[test]
fn internal_publishers_keep_the_topic_rules() {
    let b = broker();
    let bad = |w: &str, r: Reading| b.publish_internal(w, "i", None, r).unwrap_err().code;
    assert_eq!(bad("ingest-bridge", reading("s")), ErrorCode::BadRequest);
    assert_eq!(bad("@", reading("s")), ErrorCode::BadRequest);
    assert_eq!(bad("@b", Reading { schema: "store.vector.v9".into(), ..reading("s") }), ErrorCode::BadRequest);
    assert_eq!(bad("@b", Reading { source_id: "Bad".into(), ..reading("s") }), ErrorCode::BadRequest);
    let big = json!({"pad": "x".repeat(crate::proto::MAX_BODY)});
    assert_eq!(bad("@b", Reading { body: big, ..reading("s") }), ErrorCode::TooLarge);
    // A topic of one project stays that project's, and one writer keeps it.
    b.publish_internal("@b", "i", Some(P1.into()), reading("s")).unwrap();
    let e = b.publish_internal("@b", "i", Some(P2.into()), reading("s")).unwrap_err();
    assert_eq!(e.code, ErrorCode::CrossProject);
    let w = join(&b, 1, P1, true);
    let e = b.publish(&w, KIND, "s", SCHEMA, 1, reading("s").body).unwrap_err();
    assert_eq!(e.code, ErrorCode::WriterConflict);
}

// Sinks keyed on (kind, schema) (ADR-122 section 5 amendment, draft
// 2026-12-01): two schemas on one kind, each with its own sink.

const HM: &str = "host.metrics";
const VSR: &str = "vsrgrp.metrics.v1";
const TEL: &str = "telemetry.v1";

fn writer_of(b: &Broker, n: u8, schema: &str) -> Session {
    let out = OutputSpec { topic: HM.into(), schema: schema.into(), class: TopicClass::Reading };
    let spec = InstanceSpec {
        instance_id: format!("w{n}"),
        cog_id: "c".into(),
        project_id: None,
        uid: None,
        outputs: vec![out],
        inputs: vec![],
    };
    let token = format!("{n:02x}").repeat(32);
    b.register(spec, &token).unwrap();
    b.authenticate(&token, None).unwrap()
}

#[test]
fn two_sinks_on_one_kind_with_different_schemas_each_get_only_their_own() {
    let b = broker();
    let mut vsr = b.add_sink(HM, VSR, 4).unwrap();
    let mut tel = b.add_sink(HM, TEL, 4).unwrap();
    // The same (kind, schema) twice is still refused.
    let e = b.add_sink(HM, VSR, 4).unwrap_err();
    assert_eq!(e.code, ErrorCode::BadRequest);
    assert!(e.message.contains("already has a sink"), "{}", e.message);
    let reporter = writer_of(&b, 1, VSR);
    let host_stats = writer_of(&b, 2, TEL);
    b.publish(&reporter, HM, "8g", VSR, 1, json!({"schema": VSR, "collected_at": "t"})).unwrap();
    b.publish(&host_stats, HM, "8g-host", TEL, 2, json!({"items": []})).unwrap();
    b.publish(&reporter, HM, "8g", VSR, 3, json!({"schema": VSR, "collected_at": "u"})).unwrap();
    let got: Vec<_> = std::iter::from_fn(|| vsr.try_recv().ok()).collect();
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|r| r.delivery.schema == VSR && r.delivery.topic == "host.metrics/8g"));
    assert_eq!((got[0].delivery.seq, got[1].delivery.seq), (1, 2));
    let got: Vec<_> = std::iter::from_fn(|| tel.try_recv().ok()).collect();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].delivery.schema.as_str(), got[0].delivery.topic.as_str()), (TEL, "host.metrics/8g-host"));
    assert_eq!(got[0].instance_id, "w2");
    // Each topic counts exactly one sink as a subscriber.
    assert!(b.snapshot().iter().all(|r| r.subscribers == 1));
}

#[test]
fn a_sink_for_one_schema_never_sees_the_other_and_topics_stay_one_schema() {
    let b = broker();
    let mut vsr = b.add_sink(HM, VSR, 4).unwrap();
    let host_stats = writer_of(&b, 2, TEL);
    b.publish(&host_stats, HM, "8g-host", TEL, 1, json!({"items": []})).unwrap();
    assert!(vsr.try_recv().is_err(), "a vsrgrp.metrics.v1 sink must not see telemetry.v1");
    // No sink for telemetry.v1 on host.metrics: its topic shows no sink.
    assert_eq!(b.snapshot()[0].subscribers, 0);
    // The topic key is unchanged: one (kind, source) carries one schema.
    let reporter = writer_of(&b, 1, VSR);
    let e = b.publish(&reporter, HM, "8g-host", VSR, 2, json!({})).unwrap_err();
    assert_eq!(e.code, ErrorCode::WriterConflict);
}

#[test]
fn two_full_sinks_on_one_kind_drop_without_blocking_and_count_on_the_topic() {
    let b = broker();
    let _vsr = b.add_sink(HM, VSR, 1).unwrap();
    let _tel = b.add_sink(HM, TEL, 1).unwrap();
    let reporter = writer_of(&b, 1, VSR);
    let host_stats = writer_of(&b, 2, TEL);
    for i in 0..5 {
        b.publish(&reporter, HM, "8g", VSR, i, json!({})).unwrap();
        b.publish(&host_stats, HM, "8g-host", TEL, i, json!({})).unwrap();
    }
    for r in b.snapshot() {
        assert_eq!((r.messages, r.drops), (5, 4), "{}", r.topic);
    }
}

#[test]
fn existing_kind_only_sinks_are_unaffected_by_a_second_kind() {
    let b = broker();
    let mut store = b.add_sink(KIND, SCHEMA, 4).unwrap();
    let _tel = b.add_sink("telemetry", TEL, 4).unwrap();
    // telemetry.v1 on host.metrics is a different key from telemetry/telemetry.v1.
    let _hm = b.add_sink(HM, TEL, 4).unwrap();
    let w = join(&b, 1, P1, true);
    b.publish(&w, KIND, "radar-a", SCHEMA, 1, reading("x").body).unwrap();
    assert_eq!(store.try_recv().unwrap().delivery.topic, "store.vector/radar-a");
}
