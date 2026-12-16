mod support;


use serde_json::{Value, json};
use support::*;

fn publishes(seen: &[Mqtt]) -> Vec<(&str, &[u8], bool)> {
    seen.iter()
        .filter_map(|m| match m {
            Mqtt::Publish { topic, payload, retain } => Some((topic.as_str(), payload.as_slice(), *retain)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn mqtt_mirror_with_will_status_and_anonymous_connect() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let (addr, broker, _) = fake_broker("x").await;
    let router = fake_router(
        &rs,
        false,
        None,
        vec![notify("log", "hello from mcu"), notify("xensiv", PACK)],
    );
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--mqtt", &addr, "--no-mesh", "--no-leaf", "--once",
        "--stats-interval", "0", "--node", "venq",
    ])
    .await;
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    let seen = broker.await.unwrap();

    match &seen[0] {
        Mqtt::Connect { client_id, flags, keepalive, will, has_user } => {
            assert_eq!(client_id, "weftos-venq-xensiv-venq");
            assert_eq!(keepalive, &60);
            assert_eq!(flags, &0x26, "clean session + will + will-retain, nothing else");
            assert!(!has_user, "anonymous: no username/password");
            assert_eq!(will.as_ref().unwrap(), &("weftos/venq/status".to_string(), b"offline".to_vec()));
        }
        other => panic!("first packet must be CONNECT, got {other:?}"),
    }
    let p = publishes(&seen);
    assert_eq!(p[0], ("weftos/venq/status", &b"online"[..], true));
    assert_eq!(p[1], ("weftos/venq/log", &b"hello from mcu"[..], false));
    assert_eq!(p[2].0, "weftos/venq/xensiv/senml");
    assert!(!p[2].2, "pack is not retained");
    let pack: Vec<Value> = serde_json::from_slice(p[2].1).unwrap();
    assert_eq!(pack.last().unwrap(), &json!({"n":"mcu_uptime","u":"s","v":70}));
    let temp = p.iter().find(|(t, _, _)| *t == "weftos/venq/xensiv/rec/temp").expect("per-record topic");
    let v: Value = serde_json::from_slice(temp.1).unwrap();
    assert_eq!((&v["v"], &v["u"]), (&json!(25.75), &json!("Cel")));
    // graceful stop: retained offline, then DISCONNECT
    let last = p.last().unwrap();
    assert_eq!((last.0, last.1, last.2), ("weftos/venq/status", &b"offline"[..], true));
    assert_eq!(seen.last().unwrap(), &Mqtt::Disconnect);
    router.await.unwrap();
}

#[tokio::test]
async fn kernel_publish_and_leaf_mirror_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let ks = sock(dir.path(), "k.sock");
    let (addr, broker, leaf_seen) = fake_broker("weftos/router/leaf/").await;
    let oversize = format!(r#"{{"payload":{{"Text":"{}"}}}}"#, "z".repeat(100 * 1024));
    let leaf_line = r#"{"id":"m1","from":0,"payload":{"Json":{"cpu":3,"wifi":"ok"}}}"#.to_string();
    let (kernel, published) = fake_kernel(&ks, vec![oversize, leaf_line]);
    // the pack is released only after the broker has seen the leaf mirror
    let router = fake_router(&rs, false, Some(leaf_seen), vec![notify("xensiv", PACK)]);
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--kernel-socket", ks.to_str().unwrap(), "--mqtt", &addr,
        "--leaf-id", "abc123", "--project", "01J0000000000000000000000A", "--once", "--stats-interval", "0",
    ])
    .await;
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);

    let pubs = published.lock().unwrap().clone();
    assert_eq!(pubs.len(), 1, "one ipc.publish: {pubs:?}");
    assert_eq!(pubs[0]["project"], "01J0000000000000000000000A", "--project is on the envelope");
    let params = &pubs[0]["params"];
    assert_eq!(params["topic"], "sensor.xensiv.venq");
    assert!(params.get("actor_id").is_none());
    let pack: Vec<Value> = serde_json::from_str(params["message"].as_str().unwrap()).unwrap();
    assert_eq!(pack[0]["bn"], "urn:dev:weftos:venq:xensiv:");
    assert!(pack[0]["bt"].as_f64().unwrap() > 1.7e9, "wall clock, not uptime");

    let seen = broker.await.unwrap();
    let p = publishes(&seen);
    let leaf = p.iter().find(|(t, _, _)| *t == "weftos/router/leaf/abc123/input").expect("leaf mirrored");
    assert_eq!(serde_json::from_slice::<Value>(leaf.1).unwrap(), json!({"cpu":3,"wifi":"ok"}));
    assert!(!p.iter().any(|(_, pl, _)| pl.len() > 60_000), "oversize leaf line must not be mirrored");
    assert!(r.stderr.contains("leaf_oversize=1"), "oversize line counted: {}", r.stderr);
    kernel.abort();
    router.await.unwrap();
}

#[tokio::test]
async fn broker_down_never_blocks_the_mcu_path() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    // grab a free port, then close it so nothing listens there
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let router = fake_router(&rs, false, None, vec![notify("xensiv", PACK)]);
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--mqtt", &format!("127.0.0.1:{port}"), "--no-mesh",
        "--no-leaf", "--once", "--stats-interval", "0",
    ])
    .await;
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("packs_ok=1"), "{}", r.stderr);
    assert!(r.stderr.contains("mqtt_dropped="), "{}", r.stderr);
    router.await.unwrap();
}
