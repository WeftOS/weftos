//! `agent.sources` (what runs and is exposed, per node) and `agent.directory` (the joined,
//! etagged directory).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SOURCES: &str = "agent.sources";
pub const DIRECTORY: &str = "agent.directory";

/// `agent.sources` params. `mesh: true` asks the other nodes too and needs the admin scope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcesParams {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mesh: bool,
}

/// One running agent row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningAgent {
    pub row_id: String,
    pub pid: u64,
    pub agent_id: String,
    pub state: String,
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub cpu_time_ms: u64,
    #[serde(default)]
    pub parent_pid: Option<u64>,
}

/// One node's block. A node that could not be asked has `ok: false` and an `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeBlock {
    pub ok: bool,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub fetched_at: Option<String>,
    #[serde(default)]
    pub agents: Vec<RunningAgent>,
    #[serde(default)]
    pub exposures: Option<Value>,
    #[serde(default)]
    pub exposures_error: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// `agent.sources` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourcesResult {
    pub nodes: Vec<NodeBlock>,
}

/// `agent.directory` params. An unchanged directory answers `not_modified`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_etag: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mesh: bool,
}

/// `agent.directory` result: either `{etag, not_modified: true}` or `{etag, directory}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirectoryResult {
    pub etag: String,
    #[serde(default)]
    pub not_modified: bool,
    /// The joined directory, as the daemon builds it; its row shape is the daemon's to evolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<Value>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
