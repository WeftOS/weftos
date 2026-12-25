//! Records, request and response types, and errors of the live world.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::BridgeError;

pub fn slot_to_event_id(slot: u64) -> String {
    format!("evnt_{slot:026}")
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchEngine {
    #[default]
    Hnsw,
    RabitQ,
    DiskAnn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRun {
    pub run_id: String,
    pub deployment_id: String,
    pub status: String,
    pub workflow_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_context: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineage: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_workflow_code: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encryption_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expired_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    // Internal sequencer counters (not exposed directly on public run entity except via snapshots)
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub seq_in_band: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveEvent {
    pub event_id: String,
    pub run_id: String,
    pub event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consumed_through: Option<u64>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStep {
    pub run_id: String,
    pub step_id: String,
    pub step_name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    pub attempt: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_version: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveHook {
    pub run_id: String,
    pub hook_id: String,
    pub token: String,
    pub owner_id: String,
    pub project_id: String,
    pub environment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_webhook: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_retention_until: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWait {
    pub wait_id: String,
    pub run_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStreamChunk {
    pub index: usize,
    pub data_b64: String,
    pub eof: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStream {
    pub run_id: String,
    pub name: String,
    pub closed: bool,
    pub chunks: Vec<LiveStreamChunk>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveVectorMeta {
    pub vector_id: u64,
    pub run_id: String,
    pub step_id: String,
    pub workflow_name: String,
    pub record_kind: String,
    pub status: String,
    pub content_text: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveWorldState {
    pub runs: BTreeMap<String, LiveRun>,
    pub events_by_run: BTreeMap<String, Vec<LiveEvent>>,
    pub steps_by_run: BTreeMap<String, BTreeMap<String, LiveStep>>,
    pub hooks: BTreeMap<String, LiveHook>,
    pub hook_token_index: BTreeMap<String, String>, // token -> hook_id
    pub hook_resume_dedup: BTreeMap<String, String>, // "runId:resumeId" -> event_id
    pub waits_by_run: BTreeMap<String, BTreeMap<String, LiveWait>>,
    pub streams: BTreeMap<String, LiveStream>, // "runId::streamName" -> LiveStream
    pub vector_meta: BTreeMap<u64, LiveVectorMeta>,
    pub next_vector_id: u64,
    /// COW branch records; each is bound to one witness entry.
    #[serde(default)]
    pub branches: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateEventInput {
    pub run_id: Option<String>,
    pub event_type: String,
    pub correlation_id: Option<String>,
    pub event_data: Option<Value>,
    pub spec_version: Option<u32>,
    pub in_band: Option<bool>,
    pub expected_seq_in_band: Option<i64>,
    pub consumed_through: Option<u64>,
    pub resume_id: Option<String>,
    pub resolve_data: Option<String>,
    /// When the sender says an in-band write happened; recorded as its time.
    pub occurred_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateEventOutput {
    pub event: LiveEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<LiveRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<LiveStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook: Option<LiveHook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait: Option<LiveWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allocated: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventLogSnapshot {
    pub seq: u64,
    pub seq_in_band: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSearchHit {
    pub vector_id: u64,
    pub engine: SearchEngine,
    pub distance: f32,
    pub similarity: f32,
    pub run_id: String,
    pub step_id: String,
    pub workflow_name: String,
    pub record_kind: String,
    pub status: String,
    pub content_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CowBranchReport {
    pub parent_path: String,
    pub child_path: String,
    pub parent_file_id_hex: String,
    pub child_file_id_hex: String,
    pub lineage_depth: u32,
    pub is_cow_child: bool,
    pub inherited_runs: usize,
    pub inherited_events: usize,
    pub inherited_vectors: usize,
    pub witness_root_hex: String,
    pub cow_cluster_count: u32,
    pub cow_local_clusters: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveWorldStats {
    pub rvf_path: String,
    pub file_id_hex: String,
    pub parent_id_hex: String,
    pub lineage_depth: u32,
    pub is_cow_child: bool,
    pub cow_cluster_count: u32,
    pub cow_local_clusters: u32,
    pub run_count: usize,
    pub event_count: usize,
    pub step_count: usize,
    pub hook_count: usize,
    pub stream_count: usize,
    pub vector_count: usize,
    pub diskann_count: usize,
    pub diskann_built: bool,
    pub witness_entries: usize,
    pub witness_root_hex: String,
    pub file_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveVerifyReport {
    pub verified: bool,
    /// Whether the head carries a signature that verified.
    pub signed: bool,
    pub rvf_path: String,
    pub file_id_hex: String,
    pub witness_entries: usize,
    pub witness_root_hex: String,
    pub vector_count: usize,
    /// Stored vectors left behind by a commit that failed; never searched.
    pub untracked_vector_count: usize,
    pub run_count: usize,
    pub event_count: usize,
}

#[derive(Debug, Clone)]
pub enum LiveWorldError {
    NotFound(String),
    HookNotFound(String),
    EntityConflict(String),
    RunExpired(String),
    TooEarly {
        message: String,
        retry_after: u64,
    },
    InBandSuperseded {
        message: String,
        seq: u64,
        seq_in_band: u64,
    },
    BadRequest(String),
    Internal(String),
}

impl std::fmt::Display for LiveWorldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m)
            | Self::HookNotFound(m)
            | Self::EntityConflict(m)
            | Self::RunExpired(m)
            | Self::BadRequest(m)
            | Self::Internal(m) => write!(f, "{m}"),
            Self::TooEarly { message, .. } => write!(f, "{message}"),
            Self::InBandSuperseded { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for LiveWorldError {}

impl From<BridgeError> for LiveWorldError {
    fn from(e: BridgeError) -> Self {
        Self::Internal(e.to_string())
    }
}

impl From<rvf_types::RvfError> for LiveWorldError {
    fn from(e: rvf_types::RvfError) -> Self {
        Self::Internal(format!("rvf error: {e:?}"))
    }
}

impl From<serde_json::Error> for LiveWorldError {
    fn from(e: serde_json::Error) -> Self {
        Self::Internal(format!("json error: {e}"))
    }
}

pub type LiveResult<T> = std::result::Result<T, LiveWorldError>;
