//! The JSON `MeshIpcEnvelope` a certified leaf publish carries.
//!
//! The parent (`clawft-kernel` `mesh_serve::leaf_routed_envelope`) accepts a
//! leaf payload only when `source_node` is the leaf id, the kernel message
//! targets `Topic("ipc.publish")`, and the inner JSON `topic` equals the
//! signed outer target (`mesh.leaf.<id>.input` or `.announce`). `message`
//! is a JSON string; the parent re-parses it as JSON.

use serde_json::{json, Value};

/// RFC 3339 UTC timestamp from unix seconds (civil-from-days, no deps).
pub fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Build the envelope bytes for `topic`. `seq` makes the envelope id unique.
pub fn publish(leaf_id: &str, topic: &str, seq: u64, now: u64, message: &Value) -> Vec<u8> {
    json!({
        "source_node": leaf_id,
        "dest_node": "daemon",
        "message": {
            "id": format!("router-leaf-{seq}"),
            "from": 0,
            "target": {"Topic": "ipc.publish"},
            "payload": {"Json": {"topic": topic, "message": message.to_string()}},
            "timestamp": rfc3339(now),
        },
        "hop_count": 0,
        "envelope_id": format!("rl-{}-{seq}", &leaf_id[..leaf_id.len().min(8)]),
    })
    .to_string()
    .into_bytes()
}

pub fn input_topic(leaf_id: &str) -> String {
    format!("mesh.leaf.{leaf_id}.input")
}

pub fn announce_topic(leaf_id: &str) -> String {
    format!("mesh.leaf.{leaf_id}.announce")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_794_716_610), "2026-11-15T04:23:30Z");
    }

    #[test]
    fn envelope_has_the_shape_the_parent_routes() {
        let id = "0123456789abcdef0123456789abcdef";
        let topic = input_topic(id);
        let bytes = publish(id, &topic, 7, 0, &json!({"type": "router_telemetry"}));
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["source_node"], id);
        assert_eq!(v["message"]["target"]["Topic"], "ipc.publish");
        let inner = &v["message"]["payload"]["Json"];
        assert_eq!(inner["topic"], topic);
        let msg: Value = serde_json::from_str(inner["message"].as_str().unwrap()).unwrap();
        assert_eq!(msg["type"], "router_telemetry");
        assert_eq!(v["envelope_id"], "rl-01234567-7");
    }
}
