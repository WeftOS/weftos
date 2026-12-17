//! [`BotGrantGate`]: a bot's grants in front of the governance gate it
//! would otherwise get (MB-16). The most restrictive answer wins, so a grant
//! can narrow what governance allows but never widen it.
//!
//! Order: hard limits and missing grants deny; a `go` grant defers with the
//! object the owner's GO must name; an `auto` grant passes the action to the
//! inner gate, whose Deny or Defer stands.

use std::sync::Arc;

use chrono::Utc;
use clawft_types::mesh_bot::GrantVerdict;
use clawft_types::project::canon::canonical_json;
use serde_json::{Value, json};

use super::BotJournal;
use super::grants::GrantRegistry;
use crate::gate::{GateBackend, GateDecision};

/// Chain kind of a bot gate verdict that was not a plain permit.
pub const EVENT_BOT_GATE: &str = "mesh_bot.gate";
/// Longest object text carried into a reason.
const MAX_OBJECT: usize = 256;

/// The object of an action for grant scoping, whole (never truncated, so a
/// cut cannot drop a `..` segment): `object` or `path`, whichever the
/// context carries. `Err` when it carries both and they differ, since the
/// scope check and the tool would then look at different objects.
pub fn scoped_object(context: &Value) -> Result<Option<String>, String> {
    let object = context.get("object").and_then(Value::as_str);
    let path = context.get("path").and_then(Value::as_str);
    match (object, path) {
        (Some(o), Some(p)) if o != p => {
            Err("context names two different objects (object, path)".into())
        }
        (Some(o), _) => Ok(Some(o.to_string())),
        (None, p) => Ok(p.map(str::to_string)),
    }
}

/// The exact object a GO must name: the action plus its canonical context.
///
/// A long object is shortened to a readable prefix plus the SHA-256 of the
/// whole text, so two objects that share a prefix never name the same GO.
pub fn go_object(action: &str, context: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut s = format!("{action} {}", canonical_json(context));
    if s.len() > MAX_OBJECT {
        let digest = hex::encode(Sha256::digest(s.as_bytes()));
        let mut cut = MAX_OBJECT - (digest.len() + 9);
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push_str(" sha256:");
        s.push_str(&digest);
    }
    s
}

/// Grants of one bot in front of an inner gate.
pub struct BotGrantGate {
    bot_key_id: String,
    bot_uri: String,
    grants: Arc<GrantRegistry>,
    inner: Option<Arc<dyn GateBackend>>,
    journal: Arc<dyn BotJournal>,
}

impl BotGrantGate {
    /// Gate for bot `bot_key_id` (`bot_uri` for the record).
    pub fn new(
        bot_key_id: &str,
        bot_uri: &str,
        grants: Arc<GrantRegistry>,
        inner: Option<Arc<dyn GateBackend>>,
        journal: Arc<dyn BotJournal>,
    ) -> Self {
        Self {
            bot_key_id: bot_key_id.to_string(),
            bot_uri: bot_uri.to_string(),
            grants,
            inner,
            journal,
        }
    }

    fn note(&self, agent_id: &str, action: &str, verdict: &str, reason: &str) {
        self.journal.record(
            EVENT_BOT_GATE,
            json!({ "bot": self.bot_uri, "key_id": self.bot_key_id, "agent_id": agent_id,
                    "action": action, "verdict": verdict, "reason": reason }),
        );
    }
}

impl GateBackend for BotGrantGate {
    fn check(&self, agent_id: &str, action: &str, context: &Value) -> GateDecision {
        let object = match scoped_object(context) {
            Ok(o) => o,
            Err(reason) => {
                self.note(agent_id, action, "deny", &reason);
                return GateDecision::Deny {
                    reason,
                    receipt: None,
                };
            }
        };
        match self
            .grants
            .check(&self.bot_key_id, action, object.as_deref(), Utc::now())
        {
            GrantVerdict::Deny { reason } => {
                self.note(agent_id, action, "deny", &reason);
                GateDecision::Deny {
                    reason,
                    receipt: None,
                }
            }
            GrantVerdict::NeedsGo { .. } => {
                let inner = self
                    .inner
                    .as_ref()
                    .map(|g| g.check(agent_id, action, context));
                if let Some(d @ GateDecision::Deny { .. }) = inner {
                    return d;
                }
                let reason = format!("owner GO required naming: {}", go_object(action, context));
                self.note(agent_id, action, "defer", &reason);
                GateDecision::Defer { reason }
            }
            GrantVerdict::Allow => match &self.inner {
                Some(g) => g.check(agent_id, action, context),
                None => GateDecision::Permit { token: None },
            },
        }
    }
}
