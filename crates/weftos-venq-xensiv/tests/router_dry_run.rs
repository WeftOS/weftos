mod support;

use serde_json::{Value, json};
use support::*;
use weftos_venq_xensiv::msgpack::Value as M;

fn lines(out: &str) -> Vec<Value> {
    out.lines().map(|l| serde_json::from_str(l).expect("stdout line is JSON")).collect()
}

#[tokio::test]
async fn dry_run_prints_stamped_pack_and_mqtt_fanout() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let router = fake_router(
        &rs,
        false,
        None,
        vec![
            notify("xensiv", "garbage, not json"),
            notify("xensiv", &format!("[{{\"bn\":\"x:\",\"n\":\"{}\"}}]", "a".repeat(20_000))),
            notify("log", "boot ok"),
            // an MCU *request* to an unknown method must be answered, not left hanging
            M::Array(vec![M::Int(0), M::Int(77), M::Str("foo".into()), M::Array(vec![])]),
            // a malformed xensiv call (no string param)
            M::Array(vec![M::Int(2), M::Str("xensiv".into()), M::Array(vec![M::Int(5)])]),
            // request ids must be echoed faithfully: huge unsigned, negative, non-integer
            M::Array(vec![M::Int(0), M::UInt(u64::MAX), M::Str("foo".into()), M::Array(vec![])]),
            M::Array(vec![M::Int(0), M::Int(-5), M::Str("log".into()), M::Array(vec![M::Str("req log".into())])]),
            M::Array(vec![M::Int(0), M::Nil, M::Str("foo".into()), M::Array(vec![])]),
            notify("xensiv", PACK),
        ],
    );
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--dry-run", "--once", "--no-leaf", "--stats-interval", "0",
    ])
    .await;
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);

    let out = lines(&r.stdout);
    // one mesh line, carrying the stamped pack
    let mesh = out.iter().find(|l| l["kind"] == "mesh").expect("a mesh line");
    assert_eq!(out.iter().filter(|l| l["kind"] == "mesh").count(), 1);
    assert_eq!(mesh["topic"], "sensor.xensiv.venq");
    let pack: Vec<Value> = serde_json::from_str(mesh["message"].as_str().unwrap()).unwrap();
    let bt = pack[0]["bt"].as_f64().unwrap();
    assert!(bt >= before - 1.0 && bt < before + 60.0, "bt is host wall clock, got {bt}");
    assert_eq!(pack.last().unwrap(), &json!({"n":"mcu_uptime","u":"s","v":70}));
    assert_eq!(pack.len(), 10);

    let mqtt: Vec<(&str, &str)> = out
        .iter()
        .filter(|l| l["kind"] == "mqtt")
        .map(|l| (l["topic"].as_str().unwrap(), l["payload"].as_str().unwrap()))
        .collect();
    // the log line came before the pack and was mirrored
    assert_eq!(mqtt[0], ("weftos/venq/log", "boot ok"));
    assert!(mqtt.contains(&("weftos/venq/log", "req log")), "a log *request* is handled too");
    let topics: Vec<&str> = mqtt.iter().map(|(t, _)| *t).collect();
    assert!(topics.contains(&"weftos/venq/xensiv/senml"));
    for n in ["seq", "co2", "co2_age", "temp", "rh", "accel", "presence", "direction", "mic_level", "mcu_uptime"] {
        assert!(topics.contains(&format!("weftos/venq/xensiv/rec/{n}").as_str()), "missing {n}: {topics:?}");
    }
    let co2: Value = serde_json::from_str(mqtt.iter().find(|(t, _)| t.ends_with("/rec/co2")).unwrap().1).unwrap();
    assert_eq!(co2["v"], 1166);
    assert_eq!(co2["u"], "ppm");
    assert_eq!(co2["t"].as_f64().unwrap(), bt);
    let presence: Value = serde_json::from_str(mqtt.iter().find(|(t, _)| t.ends_with("/rec/presence")).unwrap().1).unwrap();
    assert_eq!(presence["vb"], true);
    // rejected packs never reached the output
    assert!(!r.stdout.contains("garbage"));

    let got = router.await.unwrap();
    assert!(got.contains(&M::Array(vec![
        M::Int(1),
        M::Int(77),
        M::Str("method not found: foo".into()),
        M::Nil
    ])), "unknown-method request must get an error response: {got:?}");
    for want in [
        M::Array(vec![M::Int(1), M::UInt(u64::MAX), M::Str("method not found: foo".into()), M::Nil]),
        M::Array(vec![M::Int(1), M::Int(-5), M::Nil, M::Nil]),
        M::Array(vec![M::Int(1), M::Nil, M::Str("method not found: foo".into()), M::Nil]),
    ] {
        assert!(got.contains(&want), "missing reply {want:?} in {got:?}");
    }
    // it registered both methods
    let regs: Vec<&str> = got
        .iter()
        .filter_map(|f| match f.as_array() {
            Some([M::Int(0), _, M::Str(m), M::Array(p)]) if m == "$/register" => p[0].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(regs, ["xensiv", "log"]);
    assert!(r.stderr.contains("rejected xensiv pack"), "rejects are logged: {}", r.stderr);
}

#[tokio::test]
async fn no_mesh_and_no_mqtt_flags_silence_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let rs = sock(dir.path(), "r.sock");
    let router = fake_router(&rs, false, None, vec![notify("xensiv", PACK)]);
    let r = run_cog(&[
        "--router-socket", rs.to_str().unwrap(), "--dry-run", "--once", "--no-leaf", "--no-mqtt",
        "--stats-interval", "0", "--mesh-topic", "custom.topic",
    ])
    .await;
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let out = lines(&r.stdout);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["topic"], "custom.topic");
    router.await.unwrap();
}
