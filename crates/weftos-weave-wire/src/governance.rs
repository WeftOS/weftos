//! `governance.check`: ask the live governance engine whether an action would be allowed,
//! without doing it. Fails closed: a missing gate or a malformed request is an error reply
//! (`error_kind` `no_governance_gate`, `no_governance_engine` or `invalid_params`), never a
//! `permit`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const CHECK: &str = "governance.check";

/// The five effect magnitudes the engine's rules may test. A field left out is not sent; the
/// daemon treats it as zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fairness: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub novelty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<f64>,
}

/// `governance.check` params. `agent_id` is required (the daemon also accepts `principal`);
/// at least one of `action` and `tool` is required.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckParams {
    #[serde(alias = "principal")]
    pub agent_id: String,
    /// The gate action string, e.g. `tool.shell_exec`; defaults to `tool.<tool>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Permit,
    PermitWithWarning,
    EscalateToHuman,
    Deny,
}

/// `governance.check` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub decision: Decision,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub evaluated_rules: Vec<String>,
    #[serde(default)]
    pub grant_applied: bool,
    pub agent_id: String,
    pub action: String,
}
