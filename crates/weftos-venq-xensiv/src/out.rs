//! Fan-out of one MCU event to the mesh, the MQTT mirror and (for
//! `--dry-run`) stdout. Everything here is non-blocking.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::mesh::MeshHandle;
use crate::mqtt::MqttHandle;
use crate::router::Event;
use crate::senml;
use crate::stats::Stats;
use crate::topics::{self, MqttMessage};

/// Where events go.
pub struct Outputs {
    pub node: String,
    pub mesh_topic: String,
    pub dry_run: bool,
    pub mesh_enabled: bool,
    pub mqtt_enabled: bool,
    pub mesh: Option<MeshHandle>,
    pub mqtt: Option<MqttHandle>,
    pub stats: Arc<Stats>,
}

/// Host wall clock, UNIX seconds.
pub fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Outputs {
    /// Handle one MCU event. Returns `true` when a valid pack was handled
    /// (the `--once` exit condition).
    pub fn handle(&self, ev: Event, now: f64) -> bool {
        match ev {
            Event::Xensiv(raw) => self.pack(&raw, now),
            Event::Log(line) => {
                self.log(&line);
                false
            }
            Event::Malformed(m) => {
                Stats::inc(&self.stats.packs_rejected);
                tracing::warn!("`{m}` call without a single string param; dropped");
                false
            }
        }
    }

    fn pack(&self, raw: &str, now: f64) -> bool {
        let stamped = match senml::stamp(raw, now) {
            Ok(s) => s,
            Err(e) => {
                Stats::inc(&self.stats.packs_rejected);
                tracing::warn!("rejected xensiv pack: {e}");
                return false;
            }
        };
        Stats::inc(&self.stats.packs_ok);
        let json = stamped.to_json();
        if self.mesh_enabled {
            self.to_mesh(&self.mesh_topic, json);
        }
        if self.mqtt_enabled {
            let (msgs, skipped) = topics::pack_messages(&self.node, &stamped.records, stamped.wall);
            if skipped > 0 {
                self.stats.records_skipped.fetch_add(skipped as u64, std::sync::atomic::Ordering::Relaxed);
                tracing::warn!(skipped, "pack exceeds the per-record MQTT fan-out cap");
            }
            for m in msgs {
                self.to_mqtt(m);
            }
        }
        true
    }

    fn log(&self, line: &str) {
        Stats::inc(&self.stats.logs);
        tracing::info!(target: "mcu", "{line}");
        if self.mqtt_enabled {
            self.to_mqtt(MqttMessage {
                topic: topics::log_topic(&self.node),
                payload: line.as_bytes().to_vec(),
                retain: false,
            });
        }
    }

    /// Mirror one router-leaf payload to MQTT.
    pub fn leaf(&self, leaf_id: &str, payload: String) {
        Stats::inc(&self.stats.leaf_msgs);
        tracing::info!(leaf = leaf_id, bytes = payload.len(), "router leaf message");
        if self.mqtt_enabled {
            self.to_mqtt(MqttMessage {
                topic: topics::leaf_topic(leaf_id),
                payload: payload.into_bytes(),
                retain: false,
            });
        }
    }

    fn to_mesh(&self, topic: &str, message: String) {
        if self.dry_run {
            println!("{}", json!({"kind":"mesh","topic":topic,"message":message}));
        } else if let Some(m) = &self.mesh {
            m.publish(topic, message);
        }
    }

    fn to_mqtt(&self, msg: MqttMessage) {
        if self.dry_run {
            println!(
                "{}",
                json!({"kind":"mqtt","topic":msg.topic,"retain":msg.retain,
                       "payload":String::from_utf8_lossy(&msg.payload)})
            );
        } else if let Some(m) = &self.mqtt {
            m.publish(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outs(mesh: bool, mqtt: bool) -> Outputs {
        Outputs {
            node: "venq".into(),
            mesh_topic: "sensor.xensiv.venq".into(),
            dry_run: true,
            mesh_enabled: mesh,
            mqtt_enabled: mqtt,
            mesh: None,
            mqtt: None,
            stats: Arc::new(Stats::default()),
        }
    }

    #[test]
    fn oversized_fanout_is_counted_as_skipped() {
        let o = outs(false, true);
        let recs: Vec<String> = (0..130).map(|i| format!(r#"{{"n":"r{i}","v":1}}"#)).collect();
        let pack = format!(r#"[{{"bn":"x:","bt":1}},{}]"#, recs.join(","));
        assert!(o.handle(Event::Xensiv(pack), 10.0));
        assert!(o.stats.line().contains("records_skipped=4"), "{}", o.stats.line()); // bn record + 130 + mcu_uptime = 132, cap 128
    }

    #[test]
    fn counts_valid_and_rejected() {
        let o = outs(true, true);
        assert!(o.handle(Event::Xensiv(r#"[{"bn":"x:","bt":1,"n":"a","v":1}]"#.into()), 10.0));
        assert!(!o.handle(Event::Xensiv("garbage".into()), 10.0));
        assert!(!o.handle(Event::Malformed("xensiv"), 10.0));
        assert!(!o.handle(Event::Log("hi".into()), 10.0));
        let l = o.stats.line();
        assert!(l.contains("packs_ok=1 packs_rejected=2 logs=1"), "{l}");
    }
}
