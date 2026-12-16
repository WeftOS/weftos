//! MQTT topic layout and the record-to-message mapping.
//!
//! `<node>` is `--node` (default `venq`). The layout:
//!
//! | Topic                                  | Payload                                   | Retained |
//! |----------------------------------------|-------------------------------------------|----------|
//! | `weftos/<node>/xensiv/senml`           | the full stamped SenML pack               | no       |
//! | `weftos/<node>/xensiv/rec/<name>`      | `{"t":<wall>,"v"/"vs"/"vb":..,"u":..}`    | no       |
//! | `weftos/<node>/log`                    | one MCU log line (plain text)             | no       |
//! | `weftos/<node>/status`                 | `online` / `offline` (also the MQTT LWT)  | yes      |
//! | `weftos/router/leaf/<leaf-id>/input`   | router leaf JSON payload                  | no       |
//!
//! Record names are restricted to `[a-z0-9_]`; anything else is skipped. Per-record topics live
//! under `rec/` so a record can never collide with the `senml` pack topic. At most
//! [`MAX_RECORD_FANOUT`] records of one pack are fanned out; the rest are counted as skipped.

use serde_json::{Map, Value, json};

/// Topic root.
pub const ROOT: &str = "weftos";
/// Segment under the node for sensor data.
pub const XENSIV_SEGMENT: &str = "xensiv";
/// Segment holding the per-record topics.
pub const REC_SEGMENT: &str = "rec";
/// Most records of one pack mirrored individually to MQTT.
pub const MAX_RECORD_FANOUT: usize = 128;
/// Last path segment of the full pack topic.
pub const SENML_LEAF: &str = "senml";
/// Last path segment of the log topic.
pub const LOG_LEAF: &str = "log";
/// Last path segment of the status topic.
pub const STATUS_LEAF: &str = "status";
/// Router leaf mirror: `weftos/router/leaf/<id>/input`.
pub const LEAF_PREFIX: &str = "weftos/router/leaf";
/// Router leaf mirror suffix.
pub const LEAF_SUFFIX: &str = "input";
/// Kernel topic a leaf publishes to: `mesh.leaf.<id>.input`.
pub const KERNEL_LEAF_PREFIX: &str = "mesh.leaf";
/// Default kernel topic for the sensor pack.
pub const DEFAULT_MESH_TOPIC: &str = "sensor.xensiv.venq";
/// Default router leaf id.
pub const DEFAULT_LEAF_ID: &str = "10dd051df3939dad49d53715d3d3750e";

/// One planned MQTT message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttMessage {
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
}

pub fn senml_topic(node: &str) -> String {
    format!("{ROOT}/{node}/{XENSIV_SEGMENT}/{SENML_LEAF}")
}

pub fn record_topic(node: &str, name: &str) -> String {
    format!("{ROOT}/{node}/{XENSIV_SEGMENT}/{REC_SEGMENT}/{name}")
}

pub fn log_topic(node: &str) -> String {
    format!("{ROOT}/{node}/{LOG_LEAF}")
}

pub fn status_topic(node: &str) -> String {
    format!("{ROOT}/{node}/{STATUS_LEAF}")
}

pub fn leaf_topic(leaf_id: &str) -> String {
    format!("{LEAF_PREFIX}/{leaf_id}/{LEAF_SUFFIX}")
}

pub fn kernel_leaf_topic(leaf_id: &str) -> String {
    format!("{KERNEL_LEAF_PREFIX}.{leaf_id}.{LEAF_SUFFIX}")
}

/// A record name is publishable when it is non-empty and `[a-z0-9_]` only.
pub fn valid_record_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// Leaf ids are interpolated into topics, so keep them to `[A-Za-z0-9_-]`.
pub fn valid_leaf_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Per-record payload: `{"t":wall,"v"|"vs"|"vb":..,"u":..}`; `None` when the
/// record has no usable name or no value.
pub fn record_message(node: &str, rec: &Value, wall: f64) -> Option<MqttMessage> {
    let obj = rec.as_object()?;
    let name = obj.get("n")?.as_str()?;
    if !valid_record_name(name) {
        return None;
    }
    let mut out = Map::new();
    out.insert("t".into(), json!(wall));
    let mut has_value = false;
    for key in ["v", "vs", "vb"] {
        if let Some(v) = obj.get(key) {
            out.insert(key.into(), v.clone());
            has_value = true;
        }
    }
    if !has_value {
        return None;
    }
    if let Some(u) = obj.get("u").and_then(Value::as_str) {
        out.insert("u".into(), json!(u));
    }
    Some(MqttMessage {
        topic: record_topic(node, name),
        payload: Value::Object(out).to_string().into_bytes(),
        retain: false,
    })
}

/// Every MQTT message a stamped pack produces: the full pack, then one per
/// record among the first [`MAX_RECORD_FANOUT`]. The second value counts the
/// records beyond the cap (not mirrored individually).
pub fn pack_messages(node: &str, records: &[Value], wall: f64) -> (Vec<MqttMessage>, usize) {
    let mut out = vec![MqttMessage {
        topic: senml_topic(node),
        payload: Value::Array(records.to_vec()).to_string().into_bytes(),
        retain: false,
    }];
    out.extend(records.iter().take(MAX_RECORD_FANOUT).filter_map(|r| record_message(node, r, wall)));
    (out, records.len().saturating_sub(MAX_RECORD_FANOUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_table() {
        assert_eq!(senml_topic("venq"), "weftos/venq/xensiv/senml");
        assert_eq!(record_topic("venq", "co2"), "weftos/venq/xensiv/rec/co2");
        assert_eq!(log_topic("venq"), "weftos/venq/log");
        assert_eq!(status_topic("venq"), "weftos/venq/status");
        assert_eq!(leaf_topic("abc"), "weftos/router/leaf/abc/input");
        assert_eq!(kernel_leaf_topic("abc"), "mesh.leaf.abc.input");
    }

    #[test]
    fn name_sanitising() {
        for ok in ["co2", "mic_level", "a", "x9_"] {
            assert!(valid_record_name(ok), "{ok}");
        }
        for bad in ["", "CO2", "a/b", "a+b", "a#", "a b", "é", "a.b", "../x", "a-b"] {
            assert!(!valid_record_name(bad), "{bad}");
        }
        assert!(valid_leaf_id("10dd051df3939dad49d53715d3d3750e"));
        assert!(!valid_leaf_id("a/b"));
        assert!(!valid_leaf_id(""));
        assert!(!valid_leaf_id("a.b"));
    }

    #[test]
    fn record_payload_shapes() {
        let m = record_message("venq", &json!({"n":"co2","u":"ppm","v":1166}), 100.5).unwrap();
        assert_eq!(m.topic, "weftos/venq/xensiv/rec/co2");
        assert!(!m.retain);
        let p: Value = serde_json::from_slice(&m.payload).unwrap();
        assert_eq!(p, json!({"t":100.5,"v":1166,"u":"ppm"}));

        let p: Value = serde_json::from_slice(&record_message("venq", &json!({"n":"presence","vb":true}), 1.0).unwrap().payload).unwrap();
        assert_eq!(p, json!({"t":1.0,"vb":true}));
        let p: Value = serde_json::from_slice(&record_message("venq", &json!({"n":"accel","u":"g","vs":"0.1,0.2,0.3"}), 1.0).unwrap().payload).unwrap();
        assert_eq!(p, json!({"t":1.0,"vs":"0.1,0.2,0.3","u":"g"}));
    }

    #[test]
    fn skips_unnamed_badly_named_and_valueless_records() {
        assert!(record_message("venq", &json!({"bn":"x:","bt":1}), 1.0).is_none());
        assert!(record_message("venq", &json!({"n":"Bad/Name","v":1}), 1.0).is_none());
        assert!(record_message("venq", &json!({"n":"empty"}), 1.0).is_none());
        assert!(record_message("venq", &json!(5), 1.0).is_none());
    }

    #[test]
    fn pack_messages_lead_with_full_pack() {
        let recs = vec![json!({"bn":"x:","bt":9,"n":"seq","v":1}), json!({"n":"BAD","v":1}), json!({"n":"temp","u":"Cel","v":25.5})];
        let (msgs, skipped) = pack_messages("venq", &recs, 9.0);
        let topics: Vec<&str> = msgs.iter().map(|m| m.topic.as_str()).collect();
        assert_eq!(topics, ["weftos/venq/xensiv/senml", "weftos/venq/xensiv/rec/seq", "weftos/venq/xensiv/rec/temp"]);
        assert_eq!(skipped, 0);
        let full: Value = serde_json::from_slice(&msgs[0].payload).unwrap();
        assert_eq!(full, Value::Array(recs));
    }

    #[test]
    fn a_record_named_senml_cannot_collide_with_the_pack_topic() {
        let (msgs, _) = pack_messages("venq", &[json!({"bn":"x:","n":"senml","v":1})], 1.0);
        assert_eq!(msgs[0].topic, "weftos/venq/xensiv/senml");
        assert_eq!(msgs[1].topic, "weftos/venq/xensiv/rec/senml");
        assert_ne!(msgs[0].topic, msgs[1].topic);
    }

    #[test]
    fn fanout_is_capped_and_the_rest_counted() {
        let recs: Vec<Value> = (0..200).map(|i| json!({"n":format!("r{i}"),"v":i})).collect();
        let (msgs, skipped) = pack_messages("venq", &recs, 1.0);
        assert_eq!(msgs.len(), 1 + MAX_RECORD_FANOUT);
        assert_eq!(skipped, 200 - MAX_RECORD_FANOUT);
        // the full pack still carries every record
        let full: Vec<Value> = serde_json::from_slice(&msgs[0].payload).unwrap();
        assert_eq!(full.len(), 200);
        let (_, none) = pack_messages("venq", &recs[..MAX_RECORD_FANOUT], 1.0);
        assert_eq!(none, 0);
    }
}
