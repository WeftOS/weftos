use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SNAPSHOT_SCHEMA_VERSION: u64 = 1;

/// Encryption envelope descriptor. Plaintext is implemented in v0.1;
/// post-quantum ML-KEM-768 + AES-256-GCM slots in cleanly as a new variant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum EncryptionEnvelope {
    Plaintext,
    /// Reserved extension hook for future PQ encryption (ML-KEM-768 + AES-256-GCM).
    PqMlKem768Aes256Gcm {
        key_id: String,
        kem_ciphertext_b64: String,
        nonce_b64: String,
    },
}

impl Default for EncryptionEnvelope {
    fn default() -> Self {
        Self::Plaintext
    }
}

impl EncryptionEnvelope {
    pub fn mode_str(&self) -> &'static str {
        match self {
            Self::Plaintext => "plaintext",
            Self::PqMlKem768Aes256Gcm { .. } => "pq-mlkem768-aes256gcm",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowRunRecord {
    pub id: String,
    pub name: String,
    pub status: String,
    pub deployment_id: String,
    pub spec_version: Option<String>,
    pub input: Option<Value>,
    pub input_cbor_b64: Option<String>,
    pub output: Option<Value>,
    pub output_cbor_b64: Option<String>,
    pub error: Option<String>,
    pub error_cbor_b64: Option<String>,
    pub error_code: Option<String>,
    pub attributes: Value,
    pub execution_context: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowEventRecord {
    pub id: String,
    pub run_id: String,
    pub event_type: String,
    pub correlation_id: Option<String>,
    pub spec_version: Option<i32>,
    pub payload: Option<Value>,
    pub payload_cbor_b64: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowStepRecord {
    pub run_id: String,
    pub step_id: String,
    pub step_name: String,
    pub status: String,
    pub attempt: i32,
    pub spec_version: Option<i32>,
    pub input: Option<Value>,
    pub input_cbor_b64: Option<String>,
    pub output: Option<Value>,
    pub output_cbor_b64: Option<String>,
    pub error: Option<String>,
    pub error_cbor_b64: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowHookRecord {
    pub run_id: String,
    pub hook_id: String,
    pub token: String,
    pub owner_id: String,
    pub project_id: String,
    pub environment: String,
    pub metadata: Option<Value>,
    pub metadata_cbor_b64: Option<String>,
    pub is_webhook: Option<bool>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowWaitRecord {
    pub wait_id: String,
    pub run_id: String,
    pub status: String,
    pub resume_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowStreamChunkRecord {
    pub id: String,
    pub stream_id: String,
    pub run_id: Option<String>,
    pub eof: bool,
    pub data_b64: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TraceVectorRecord {
    pub vector_id: u64,
    pub run_id: String,
    pub step_id: String,
    pub workflow_name: String,
    pub record_kind: String,
    pub status: String,
    pub content_text: String,
    pub embedder_id: String,
    pub embedding: Vec<f32>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CausalEdgeRecord {
    pub src_run_id: String,
    pub src_step_id: String,
    pub dst_run_id: String,
    pub dst_step_id: String,
    pub edge_type: String,
    pub weight: f32,
    pub metadata: Value,
}

/// Complete, self-contained snapshot of a durable workflow run sealed inside an `.rvf` container.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowSnapshot {
    pub schema_version: u64,
    pub exported_at: DateTime<Utc>,
    pub encryption: EncryptionEnvelope,
    pub embedder_id: String,
    pub dimension: usize,
    pub run: WorkflowRunRecord,
    pub events: Vec<WorkflowEventRecord>,
    pub steps: Vec<WorkflowStepRecord>,
    pub hooks: Vec<WorkflowHookRecord>,
    pub waits: Vec<WorkflowWaitRecord>,
    pub stream_chunks: Vec<WorkflowStreamChunkRecord>,
    pub vectors: Vec<TraceVectorRecord>,
    pub causal_edges: Vec<CausalEdgeRecord>,
}
