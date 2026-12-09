use std::sync::Mutex as StdMutex;
use std::time::Instant;

use clawft_types::cog_topics::TopicClass;
use serde_json::json;
use weftos_cogbus::{Broker, BrokerConfig, InstanceSpec, OutputSpec, Session};

use super::*;

const HM: &str = "host.metrics";
const VSR: &str = "vsrgrp.metrics.v1";
const TEL: &str = "telemetry.v1";

/// Records every append and persist, in order; an append can be held.
#[derive(Default)]
struct Fake {
    log: StdMutex<Vec<(String, Option<Value>)>>,
    hold: StdMutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl Fake {
    fn appends(&self) -> Vec<Value> {
        self.log.lock().unwrap().iter().filter_map(|(_, p)| p.clone()).collect()
    }
    fn kinds(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|(k, _)| k.clone()).collect()
    }
}

impl ReceiptChain for Fake {
    fn append(&self, source: &str, kind: &str, payload: Value) -> Result<(), String> {
        assert_eq!(source, CHAIN_SOURCE);
        if let Some(rx) = self.hold.lock().unwrap().as_ref() {
            let _ = rx.recv();
        }
        self.log.lock().unwrap().push((kind.to_string(), Some(payload)));
        Ok(())
    }
    fn persist(&self) -> Result<(), String> {
        self.log.lock().unwrap().push(("persist".into(), None));
        Ok(())
    }
}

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

fn both(enabled: bool) -> ReceiptsConfig {
    ReceiptsConfig::from_config(&json!({SECTION: {
        "enabled": enabled,
        "sinks": [{"kind": HM, "schema": VSR}, {"kind": HM, "schema": TEL}],
    }}))
    .unwrap()
}

fn vsr_body(at: &str) -> Value {
    json!({"schema": VSR, "collected_at": at, "cadence_s": 15, "readings": {"node.load1": {"unit": "1", "samples": [{"labels": {}, "value": 0.5}]}}})
}

async fn settle(f: &Fake, n: usize) {
    for _ in 0..200 {
        if f.appends().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[test]
fn absent_or_disabled_section_is_off() {
    let c = ReceiptsConfig::from_config(&json!({})).unwrap();
    assert!(!c.enabled);
    assert!(c.active_sinks().is_empty());
    assert_eq!((c.persist_interval_secs, c.queue), (900, DEFAULT_QUEUE));
    // Listed but not enabled: still nothing to add, and not validated.
    let c = both(false);
    assert!(c.active_sinks().is_empty());
    c.validate().unwrap();
}

#[test]
fn an_enabled_section_is_checked_at_the_boundary() {
    let bad = |v: Value| ReceiptsConfig::from_config(&json!({SECTION: v})).and_then(|c| c.validate()).unwrap_err();
    assert!(bad(json!({"enabled": true})).contains("names no sinks"));
    let dup = json!({"enabled": true, "sinks": [{"kind": HM, "schema": VSR}, {"kind": HM, "schema": VSR}]});
    assert!(bad(dup).contains("twice"));
    let s = json!([{"kind": HM, "schema": VSR}]);
    assert!(bad(json!({"enabled": true, "sinks": s, "persist_interval_secs": 5})).contains("persist_interval_secs"));
    assert!(bad(json!({"enabled": true, "sinks": s, "queue": 0})).contains("queue"));
    assert!(bad(json!({"enabled": true, "sinks": s, "values": true})).contains("unknown field"));
    both(true).validate().unwrap();
}

#[tokio::test]
async fn off_by_default_adds_no_sink_and_appends_nothing() {
    let b = Broker::new(BrokerConfig::new("n"));
    let f = Arc::new(Fake::default());
    assert!(attach(&b, &ReceiptsConfig::default(), f.clone()).unwrap().is_none());
    assert!(attach(&b, &both(false), f.clone()).unwrap().is_none());
    let w = writer_of(&b, 1, VSR);
    b.publish(&w, HM, "8g", VSR, 1, vsr_body("t")).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(f.kinds().is_empty());
    // Nothing holds the (kind, schema) keys: the sinks can still be added.
    b.add_sink(HM, VSR, 1).unwrap();
    b.add_sink(HM, TEL, 1).unwrap();
}

#[tokio::test]
async fn two_schemas_on_host_metrics_each_get_hash_receipts_of_their_own_topic() {
    let b = Broker::new(BrokerConfig::new("node-8g"));
    let f = Arc::new(Fake::default());
    let rt = attach(&b, &both(true), f.clone()).unwrap().unwrap();
    assert_eq!(rt.attached.len(), 2);
    let reporter = writer_of(&b, 1, VSR);
    let host_stats = writer_of(&b, 2, TEL);
    let (b1, b2) = (vsr_body("2026-12-01T15:00:00Z"), vsr_body("2026-12-01T15:00:15Z"));
    let tel = json!({"items": [{"name": "load1", "value": 0.5, "unit": ""}]});
    b.publish(&reporter, HM, "8g", VSR, 10, b1.clone()).unwrap();
    b.publish(&host_stats, HM, "8g-host", TEL, 11, tel.clone()).unwrap();
    b.publish(&reporter, HM, "8g", VSR, 12, b2.clone()).unwrap();
    settle(&f, 3).await;
    rt.shutdown(Duration::from_secs(2)).await;
    let log = f.log.lock().unwrap().clone();
    let vsr: Vec<_> = log.iter().filter(|(k, _)| k == "vsrgrp.metrics.v1.receipt").map(|(_, p)| p.clone().unwrap()).collect();
    let telr: Vec<_> = log.iter().filter(|(k, _)| k == "telemetry.v1.receipt").map(|(_, p)| p.clone().unwrap()).collect();
    assert_eq!((vsr.len(), telr.len()), (2, 1));
    assert!(vsr.iter().all(|r| r["topic"] == "host.metrics/8g" && r["schema"] == VSR && r["source_id"] == "8g"));
    assert_eq!(telr[0]["topic"], "host.metrics/8g-host");
    assert_eq!(telr[0]["instance_id"], "w2");
    // Hash, not values: the body never reaches the chain.
    assert_eq!(vsr[0]["body_sha256"], body_sha256(&b1));
    assert_eq!(vsr[1]["body_sha256"], body_sha256(&b2));
    assert_eq!(telr[0]["body_sha256"], body_sha256(&tel));
    for r in vsr.iter().chain(&telr) {
        assert!(r.get("body").is_none() && r.get("readings").is_none() && r.get("items").is_none(), "{r}");
        assert_eq!(r["node_id"], "node-8g");
    }
    // Per-topic link to the previous receipted body; seq and stamps kept.
    assert!(vsr[0].get("prev_body_sha256").is_none());
    assert_eq!(vsr[1]["prev_body_sha256"], vsr[0]["body_sha256"]);
    assert!(telr[0].get("prev_body_sha256").is_none(), "topics do not share a prev link");
    assert_eq!((vsr[0]["seq"].as_u64(), vsr[1]["seq"].as_u64(), vsr[0]["t_ns"].as_u64()), (Some(1), Some(2), Some(10)));
    assert_eq!(vsr[0]["collected_at"], "2026-12-01T15:00:00Z");
    assert!(vsr[0]["recv_ns"].as_u64().unwrap() > 0);
    // Shutdown persisted once, after the last receipt.
    assert_eq!(log.last().unwrap().0, "persist");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_chain_drops_for_the_sink_and_never_blocks_the_publisher() {
    let b = Broker::new(BrokerConfig::new("n"));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let f = Arc::new(Fake { hold: StdMutex::new(Some(held)), ..Default::default() });
    let mut cfg = both(true);
    cfg.queue = 2;
    let rt = attach(&b, &cfg, f.clone()).unwrap().unwrap();
    let w = writer_of(&b, 1, VSR);
    let start = Instant::now();
    for i in 0..50 {
        b.publish(&w, HM, "8g", VSR, i, vsr_body("t")).unwrap();
    }
    assert!(start.elapsed() < Duration::from_millis(500), "publish waited on the chain: {:?}", start.elapsed());
    let row = b.snapshot().into_iter().find(|r| r.topic == "host.metrics/8g").unwrap();
    assert_eq!(row.messages, 50);
    // At most the queue plus the one being appended got through.
    assert!(row.drops >= 50 - 3, "drops {}", row.drops);
    drop(release);
    // What was queued drains once the chain moves again.
    let mut got = 0;
    for _ in 0..200 {
        got = f.appends().len();
        if got == (50 - row.drops) as usize {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!((1..=3).contains(&got), "appended {got}");
    // The next reading gets its receipt, and the drops show as a seq gap.
    b.publish(&w, HM, "8g", VSR, 51, vsr_body("t")).unwrap();
    rt.shutdown(Duration::from_secs(2)).await;
    let seqs: Vec<u64> = f.appends().iter().map(|r| r["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs.len(), got + 1, "{seqs:?}");
    assert_eq!(seqs[0], 1);
    assert_eq!(*seqs.last().unwrap(), 51);
    assert!(seqs[seqs.len() - 2] < 50, "a gap before 51: {seqs:?}");
}

#[tokio::test]
async fn the_chain_is_persisted_on_its_interval_and_on_shutdown() {
    let f: Arc<dyn ReceiptChain> = Arc::new(Fake::default());
    let counters = Arc::new(Counters::default());
    let (stop, rx) = watch::channel(false);
    let h = tokio::spawn(persist_every(Duration::from_millis(30), f.clone(), counters.clone(), rx));
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(counters.persisted.load(Ordering::Relaxed), 0, "no save at start");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let n = counters.persisted.load(Ordering::Relaxed);
    assert!(n >= 2, "saved {n} times");
    stop.send(true).unwrap();
    h.await.unwrap();

    // Shutdown drains the queue first, then saves once.
    let b = Broker::new(BrokerConfig::new("n"));
    let fake = Arc::new(Fake::default());
    let rt = attach(&b, &both(true), fake.clone()).unwrap().unwrap();
    let w = writer_of(&b, 1, VSR);
    for i in 0..3 {
        b.publish(&w, HM, "8g", VSR, i, vsr_body("t")).unwrap();
    }
    rt.shutdown(Duration::from_secs(2)).await;
    rt.shutdown(Duration::from_secs(2)).await; // idempotent
    let kinds = fake.kinds();
    assert_eq!(kinds.iter().filter(|k| k.ends_with(".receipt")).count(), 3);
    assert_eq!(kinds.iter().filter(|k| *k == "persist").count(), 1);
    assert_eq!(kinds.last().unwrap(), "persist");
    assert_eq!(rt.counters.persisted.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn the_kernel_chain_gets_the_receipt_and_saves_it_to_disk() {
    let dir = std::env::temp_dir().join(format!("cogbus-receipts-{}-{}", std::process::id(), now_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    let cm = Arc::new(clawft_kernel::chain::ChainManager::new(0, 1000));
    let ckpt = dir.join("chain.json").display().to_string();
    let chain = Arc::new(KernelChain::new(cm.clone(), Some(ckpt)));
    let b = Broker::new(BrokerConfig::new("n"));
    let rt = attach(&b, &both(true), chain).unwrap().unwrap();
    let w = writer_of(&b, 1, VSR);
    let body = vsr_body("t");
    b.publish(&w, HM, "8g", VSR, 1, body.clone()).unwrap();
    for _ in 0..200 {
        if cm.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rt.shutdown(Duration::from_secs(2)).await;
    let ev = cm.tail(1).pop().unwrap();
    assert_eq!((ev.source.as_str(), ev.kind.as_str()), (CHAIN_SOURCE, "vsrgrp.metrics.v1.receipt"));
    let p = ev.payload.unwrap();
    assert_eq!(p["body_sha256"], body_sha256(&body));
    assert!(p.get("readings").is_none());
    assert!(dir.join("chain.rvf").exists(), "persist wrote the RVF checkpoint");
    let _ = std::fs::remove_dir_all(&dir);
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}
