//! Directory records and the bot start order (MB-1, MB-2).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::grant::{Grant, GrantRequest};
use super::uri::BotUri;

/// Lifecycle state shown in the directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotState {
    /// Working.
    Running,
    /// Alive with nothing to do.
    Idle,
    /// Waiting on a question to its owner.
    NeedsInput,
    /// Waiting on a permission prompt.
    BlockedOnPermission,
    /// Under a hold.
    Held,
    /// Gone (process exited, node lost, stopped).
    Dead,
}

/// What runs the bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotEngine {
    /// A WeftOS-native agent run by the kernel supervisor.
    Native,
    /// A Tapestry session (Phase C; refused until then).
    Tapestry,
    /// Another agent runtime started on a node, such as openclaw (owner
    /// decision 2; refused until its launcher exists).
    External,
}

impl BotEngine {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Tapestry => "tapestry",
            Self::External => "external",
        }
    }
}

/// "Start definition D on node N with grants G" (MB-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotStartOrder {
    /// The bot's name.
    pub uri: BotUri,
    /// Agent definition id (catalog or kernel agent id).
    pub definition: String,
    /// Definition version, when the catalog pins one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<String>,
    /// Engine; Phase A runs `native` only.
    #[serde(default = "native")]
    pub engine: BotEngine,
    /// Grants to install for the bot before it starts.
    #[serde(default)]
    pub grants: Vec<GrantRequest>,
}

fn native() -> BotEngine {
    BotEngine::Native
}

/// Longest definition id.
pub const MAX_DEFINITION_LEN: usize = 128;
/// Most grants in one start order.
pub const MAX_GRANTS: usize = 64;

impl BotStartOrder {
    /// Shape checks (the URI is already validated by its type).
    pub fn validate(&self) -> Result<(), String> {
        let d = &self.definition;
        if d.is_empty()
            || d.len() > MAX_DEFINITION_LEN
            || !d
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
        {
            return Err("definition must be 1-128 of [A-Za-z0-9-_.:/]".into());
        }
        if self.grants.len() > MAX_GRANTS {
            return Err(format!("at most {MAX_GRANTS} grants in one start order"));
        }
        for g in &self.grants {
            super::grant::validate_capability(&g.capability).map_err(|e| e.to_string())?;
            if g.object_scope.as_ref().is_some_and(|s| s.len() > 256) {
                return Err("object_scope is at most 256 characters".into());
            }
        }
        Ok(())
    }
}

/// One bot in the directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotRecord {
    /// Name.
    pub uri: BotUri,
    /// Bot key id (stable across restarts).
    pub key_id: String,
    /// Bot public key, 64 lowercase hex.
    pub pubkey: String,
    /// Home node id.
    pub node_id: String,
    /// Definition id.
    pub definition: String,
    /// Definition version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<String>,
    /// Engine.
    pub engine: BotEngine,
    /// State.
    pub state: BotState,
    /// Why it is in that state, when it is not obvious (`dead`: exit reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Supervisor PID on its node, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u64>,
    /// Workload instance id, while placed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Last heartbeat seen.
    pub last_heartbeat: DateTime<Utc>,
    /// Current task, when one is assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_task: Option<String>,
    /// Grants held when the record was written.
    #[serde(default)]
    pub grants: Vec<Grant>,
    /// When the bot started.
    pub started_at: DateTime<Utc>,
}
