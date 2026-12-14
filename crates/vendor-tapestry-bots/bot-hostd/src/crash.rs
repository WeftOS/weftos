//! Named crash points for the kill -9 harness (exit criterion 2, node N21).
//!
//! The harness arms one point with the `BOT_HOSTD_CRASH_AT` environment variable, as `name` or
//! `name@k` (the k-th time the point is reached, counting from 1). When an armed point is
//! reached the host writes `hostd: crash-point <name>` to stderr and then stops making
//! progress, holding every file and socket open, until the harness kills it with SIGKILL. No
//! cleanup runs, so the restart sees exactly what a kill at that step leaves.

use std::collections::BTreeMap;
use std::thread;

/// The environment variable that arms a crash point.
pub const CRASH_ENV: &str = "BOT_HOSTD_CRASH_AT";

/// After a send is accepted durably, before the reply is written to the client.
pub const SEND_AFTER_ACCEPT: &str = "send.after_accept";
/// After an attempt's start record, before the model is called.
pub const TURN_AFTER_ATTEMPT_START: &str = "turn.after_attempt_start";
/// After the first streamed text of an attempt arrived.
pub const TURN_MID_STREAM: &str = "turn.mid_stream";
/// After the attempt's output checkpoint, before the delivery intent.
pub const TURN_AFTER_CHECKPOINT: &str = "turn.after_checkpoint";
/// After a delivery's intent is durable, before the destination is written.
pub const DELIVERY_AFTER_INTENT: &str = "delivery.after_intent";
/// After the destination holds the delivery, before its outcome is recorded.
pub const DELIVERY_AFTER_PERFORM: &str = "delivery.after_perform";
/// After the delivery's outcome is recorded, before the turn's decision record.
pub const DELIVERY_AFTER_OUTCOME: &str = "delivery.after_outcome";
/// While settling: after the decision record, before the settle record.
pub const SETTLE_BEFORE_RECORD: &str = "settle.before_record";

/// Every named point, in turn order.
pub const POINTS: &[&str] = &[
    SEND_AFTER_ACCEPT,
    TURN_AFTER_ATTEMPT_START,
    TURN_MID_STREAM,
    TURN_AFTER_CHECKPOINT,
    DELIVERY_AFTER_INTENT,
    DELIVERY_AFTER_PERFORM,
    DELIVERY_AFTER_OUTCOME,
    SETTLE_BEFORE_RECORD,
];

/// The armed point, if any, and how often each point was reached.
#[derive(Debug, Clone, Default)]
pub struct CrashPoints {
    armed: Option<(String, u32)>,
    hits: BTreeMap<String, u32>,
}

impl CrashPoints {
    /// No point armed.
    #[must_use]
    pub fn disarmed() -> Self {
        Self::default()
    }

    /// Arms the point named in `spec` (`name` or `name@k`); `None` when the spec is malformed
    /// or names no known point.
    #[must_use]
    pub fn parse(spec: &str) -> Option<Self> {
        let (name, nth) = match spec.split_once('@') {
            Some((name, k)) => (name, k.parse::<u32>().ok().filter(|k| *k > 0)?),
            None => (spec, 1),
        };
        POINTS.contains(&name).then(|| Self {
            armed: Some((name.to_owned(), nth)),
            hits: BTreeMap::new(),
        })
    }

    /// The point armed by the environment, if any.
    ///
    /// # Errors
    ///
    /// The variable is set but names no known point.
    pub fn from_env() -> Result<Self, String> {
        match std::env::var(CRASH_ENV) {
            Ok(spec) => Self::parse(&spec).ok_or(spec),
            Err(_) => Ok(Self::disarmed()),
        }
    }

    /// Whether reaching `name` now would stop the host (counts the hit).
    fn hit(&mut self, name: &str) -> bool {
        let n = self.hits.entry(name.to_owned()).or_insert(0);
        *n += 1;
        matches!(&self.armed, Some((armed, k)) if armed == name && *k == *n)
    }

    /// Reaches `name`: when it is the armed point, announces it and stops for good.
    pub fn reach(&mut self, name: &str) {
        if self.hit(name) {
            crate::log(&format!("crash-point {name}"));
            loop {
                thread::park();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_names_known_points_only() {
        assert!(CrashPoints::parse("turn.mid_stream").is_some());
        assert!(CrashPoints::parse("turn.mid_stream@2").is_some());
        assert!(CrashPoints::parse("turn.mid_stream@0").is_none());
        assert!(CrashPoints::parse("nowhere").is_none());
    }

    #[test]
    fn the_kth_hit_is_the_armed_one() {
        let mut c = CrashPoints::parse("settle.before_record@2").expect("known");
        assert!(!c.hit("settle.before_record"));
        assert!(!c.hit("turn.mid_stream"));
        assert!(c.hit("settle.before_record"));
    }
}
