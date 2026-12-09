//! Actions delivered in heartbeat answers, and the queue of unacknowledged finals.
//!
//! This reporter runs no actions: each one is answered `running`, then
//! `failed` as unsupported. A final the dashboard did not accept is kept and
//! re-sent after the next successful heartbeat, without re-running anything.
//! A `409` on a **re-sent** final means the dashboard already has a final for
//! that action (the earlier `200` was lost), so the final is dropped from the
//! queue; it is not a conflict to resolve. A `409` on the first send means the
//! action is not progressable (cancelled or already terminal) and is dropped too.

use std::collections::VecDeque;

use serde::Deserialize;
use serde_json::{Value, json};

use super::client::ResultAck;

/// Most actions waiting at once; the dashboard redelivers the rest.
pub const MAX_QUEUE: usize = 64;
/// Action ids remembered so a redelivered action is not answered twice.
pub const MAX_SEEN: usize = 128;
/// Most unacked finals kept for re-sending.
pub const MAX_UNACKED: usize = 64;

/// An action as the dashboard sends it. The payload is never kept.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    pub id: String,
    pub kind: String,
}

/// A final result waiting for the dashboard to accept it.
#[derive(Debug, Clone, PartialEq)]
pub struct Final {
    pub id: String,
    pub status: &'static str,
    pub result: Value,
}

/// What one [`ActionBook::process`] pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pass {
    /// Finals the dashboard accepted (2xx).
    pub acked: usize,
    /// Re-sent finals answered 409: already accepted earlier, dropped.
    pub already_accepted: usize,
    /// First-send finals answered 409: action not progressable, dropped.
    pub not_progressable: usize,
    /// Finals still unacked after this pass.
    pub unacked: usize,
    /// Oldest unacked finals dropped because the queue was full; those actions
    /// stay unfinished on the dashboard until it redelivers them.
    pub dropped_unacked: usize,
    /// A 403 was seen: the node is not enrolled. Processing stopped.
    pub forbidden: bool,
}

/// Queue, seen-ids and unacked finals.
#[derive(Debug, Default)]
pub struct ActionBook {
    queue: VecDeque<Action>,
    seen: VecDeque<String>,
    unacked: VecDeque<Final>,
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl ActionBook {
    /// Queues new actions from a heartbeat answer body; returns how many were new.
    /// An absent or malformed `actions` field is no actions.
    pub fn ingest(&mut self, answer: &str) -> usize {
        let Ok(v) = serde_json::from_str::<Value>(answer) else {
            return 0;
        };
        let Some(Value::Array(items)) = v.get("actions") else {
            return 0;
        };
        let mut added = 0;
        for a in items
            .iter()
            .filter_map(|a| serde_json::from_value::<Action>(a.clone()).ok())
        {
            if !id_ok(&a.id) || a.kind.is_empty() || a.kind.len() > 32 || self.seen.contains(&a.id)
            {
                continue;
            }
            if self.queue.len() >= MAX_QUEUE {
                break;
            }
            if self.seen.len() >= MAX_SEEN {
                self.seen.pop_front();
            }
            self.seen.push_back(a.id.clone());
            self.queue.push_back(a);
            added += 1;
        }
        added
    }

    /// Finals not yet accepted.
    #[must_use]
    pub fn unacked(&self) -> &VecDeque<Final> {
        &self.unacked
    }

    /// Re-sends unacked finals, then answers queued actions. `send(id, status, result)`
    /// posts one result. Stops at the first 403.
    pub fn process(
        &mut self,
        send: &mut dyn FnMut(&str, &str, Option<&Value>) -> ResultAck,
    ) -> Pass {
        let mut pass = Pass::default();
        let mut keep = VecDeque::new();
        while let Some(f) = self.unacked.pop_front() {
            match send(&f.id, f.status, Some(&f.result)) {
                ResultAck::Accepted => pass.acked += 1,
                ResultAck::Conflict => pass.already_accepted += 1,
                ResultAck::Forbidden => {
                    keep.push_back(f);
                    keep.extend(self.unacked.drain(..));
                    self.unacked = keep;
                    pass.forbidden = true;
                    pass.unacked = self.unacked.len();
                    return pass;
                }
                ResultAck::Retry(_) => keep.push_back(f),
            }
        }
        self.unacked = keep;
        while let Some(a) = self.queue.pop_front() {
            if send(&a.id, "running", None) == ResultAck::Forbidden {
                self.queue.push_front(a);
                pass.forbidden = true;
                break;
            }
            let f = Final {
                id: a.id.clone(),
                status: "failed",
                result: json!({ "error": "not supported by weft-dash-reporter (metrics-only node)", "kind": a.kind }),
            };
            match send(&f.id, f.status, Some(&f.result)) {
                ResultAck::Accepted => pass.acked += 1,
                ResultAck::Conflict => pass.not_progressable += 1,
                ResultAck::Forbidden => {
                    self.unacked.push_back(f);
                    pass.forbidden = true;
                    break;
                }
                ResultAck::Retry(_) => {
                    if self.unacked.len() >= MAX_UNACKED {
                        self.unacked.pop_front();
                        pass.dropped_unacked += 1;
                    }
                    self.unacked.push_back(f);
                }
            }
        }
        pass.unacked = self.unacked.len();
        pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"ok":true,"actions":[{"id":"a1","kind":"install","payload":{"x":1}},{"id":"bad id!","kind":"x"}]}"#;

    #[test]
    fn ingest_dedupes_and_filters() {
        let mut b = ActionBook::default();
        assert_eq!(b.ingest(ANSWER), 1);
        assert_eq!(b.ingest(ANSWER), 0, "redelivery is not new");
        assert_eq!(b.ingest("not json"), 0);
    }

    #[test]
    fn lost_final_is_resent_and_409_on_resend_drops_it() {
        let mut b = ActionBook::default();
        b.ingest(ANSWER);
        let mut first = |_: &str, s: &str, _: Option<&Value>| {
            if s == "running" {
                ResultAck::Accepted
            } else {
                ResultAck::Retry("HTTP 502".into())
            }
        };
        let p = b.process(&mut first);
        assert_eq!((p.acked, p.unacked), (0, 1));
        let mut statuses = Vec::new();
        let mut resend = |id: &str, s: &str, _: Option<&Value>| {
            statuses.push(format!("{id}:{s}"));
            ResultAck::Conflict
        };
        let p = b.process(&mut resend);
        assert_eq!(
            statuses,
            ["a1:failed"],
            "only the final is re-sent; the action is not re-run"
        );
        assert_eq!((p.already_accepted, p.unacked), (1, 0));
        assert!(b.unacked().is_empty());
    }

    #[test]
    fn forbidden_stops_processing() {
        let mut b = ActionBook::default();
        b.ingest(ANSWER);
        let p = b.process(&mut |_: &str, _: &str, _: Option<&Value>| ResultAck::Forbidden);
        assert!(p.forbidden);
    }
}
