use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signer, SigningKey};
use rvf_crypto::{
    chain_entry_hash, encode_chain_entry, shake256_256, verify_witness_chain, WITNESS_ENTRY_SIZE,
};
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{
    MetadataEntry, MetadataValue, QueryOptions, RvfOptions, RvfStore, VectorMetadata,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::diskann::LiveDiskAnnIndex;
use crate::embedder::{LocalHashEmbedder, TextEmbedder, DEFAULT_EMBEDDING_DIM};
use crate::error::{BridgeError, Result};

// File-level metadata keys inside a live `.rvf` World container.
pub const LIVE_META_VERSION: &str = "weftos.live_world.version";
pub const LIVE_META_STATE_JSON: &str = "weftos.live_world.state_json";
pub const LIVE_META_WITNESS_CHAIN: &str = "weftos.live_world.witness_chain";
pub const LIVE_META_WITNESS_ROOT: &str = "weftos.live_world.witness_root";
pub const LIVE_META_EMBEDDER_ID: &str = "weftos.live_world.embedder_id";
pub const LIVE_META_SIGNATURE: &str = "weftos.live_world.signature";
pub const LIVE_META_SIGNER_PUBKEY: &str = "weftos.live_world.signer_pubkey";

pub const LIVE_WORLD_VERSION: u64 = 1;

const FIELD_RUN_ID: u16 = 1;
const FIELD_STEP_ID: u16 = 2;
const FIELD_WORKFLOW_NAME: u16 = 3;
const FIELD_RECORD_KIND: u16 = 4;
const FIELD_STATUS: u16 = 5;
const FIELD_CONTENT_TEXT: u16 = 6;

const WITNESS_TYPE_LIVE_EVENT: u8 = 0x10;
const WITNESS_TYPE_COW_BRANCH: u8 = 0x11;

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
    pub rvf_path: String,
    pub file_id_hex: String,
    pub witness_entries: usize,
    pub witness_root_hex: String,
    pub vector_count: usize,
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

fn is_terminal_run_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

fn summarize_json_short(v: Option<&Value>, max_len: usize) -> String {
    let Some(val) = v else {
        return String::new();
    };
    if let Some(obj) = val.as_object() {
        if let Some(b64) = obj.get("__rvf_bytes_b64").and_then(|x| x.as_str()) {
            // Decode UTF-8 preview if printable
            if let Ok(raw) = BASE64.decode(b64) {
                let s = String::from_utf8_lossy(&raw);
                let cleaned: String = s
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .take(max_len)
                    .collect();
                return cleaned;
            }
            return format!("[bytes:{}]", b64.len());
        }
    }
    match val {
        Value::String(s) => s.chars().take(max_len).collect(),
        other => other.to_string().chars().take(max_len).collect(),
    }
}

/// Live Vercel Workflow World backed directly by a single `.rvf` Cognitive Container
/// (`rvf-runtime` HNSW + RaBitQ + COW branching + `ruvector-diskann` Vamana graph +
/// `rvf-crypto` SHAKE-256 witness chain).
///
/// Zero Postgres. Zero SQLite. Every event, step, hook, wait, stream chunk, vector,
/// and cryptographic witness entry lives natively inside the `.rvf` file.
pub struct LiveRvfWorld {
    path: PathBuf,
    store: RvfStore,
    state: LiveWorldState,
    witness_chain: Vec<u8>,
    witness_root: [u8; 32],
    embedder: LocalHashEmbedder,
    diskann: LiveDiskAnnIndex,
    signing_key: Option<SigningKey>,
}

impl LiveRvfWorld {
    /// Opens an existing live `.rvf` workflow container or creates a new one at `path`.
    pub fn open_or_create(path: &Path, signing_key: Option<SigningKey>) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let embedder = LocalHashEmbedder::default();
        let mut diskann = LiveDiskAnnIndex::new(DEFAULT_EMBEDDING_DIM);

        let (store, state, witness_chain, witness_root) = if path.exists() {
            let store = RvfStore::open(path)?;
            let state: LiveWorldState = match store.get_file_metadata(LIVE_META_STATE_JSON) {
                Some(MetadataValue::Bytes(b)) => serde_json::from_slice(b)?,
                _ => LiveWorldState {
                    next_vector_id: 1,
                    ..Default::default()
                },
            };
            let witness_chain = match store.get_file_metadata(LIVE_META_WITNESS_CHAIN) {
                Some(MetadataValue::Bytes(b)) => b.clone(),
                _ => Vec::new(),
            };
            let witness_root = if witness_chain.len() >= WITNESS_ENTRY_SIZE
                && witness_chain.len() % WITNESS_ENTRY_SIZE == 0
            {
                chain_entry_hash(&witness_chain[witness_chain.len() - WITNESS_ENTRY_SIZE..])
            } else {
                [0u8; 32]
            };

            // Hydrate live DiskANN index from local `.rvf` VEC segments + COW-inherited vectors.
            let mut hydrated_ids = std::collections::HashSet::new();
            for (vid, vec) in store.read_all_vectors() {
                hydrated_ids.insert(vid);
                diskann.upsert(vid, vec);
            }
            if store.is_cow_child() {
                for (&vid, meta) in &state.vector_meta {
                    if !hydrated_ids.contains(&vid) {
                        diskann.upsert(vid, embedder.embed(&meta.content_text));
                    }
                }
            }

            (store, state, witness_chain, witness_root)
        } else {
            let options = RvfOptions {
                dimension: DEFAULT_EMBEDDING_DIM as u16,
                metric: DistanceMetric::Cosine,
                ..Default::default()
            };
            let mut store = RvfStore::create(path, options)?;
            let state = LiveWorldState {
                next_vector_id: 1,
                ..Default::default()
            };
            let state_bytes = serde_json::to_vec(&state)?;
            store.set_file_metadata(
                LIVE_META_VERSION.to_string(),
                MetadataValue::U64(LIVE_WORLD_VERSION),
            )?;
            store.set_file_metadata(
                LIVE_META_EMBEDDER_ID.to_string(),
                MetadataValue::String(embedder.id().to_string()),
            )?;
            store.set_file_metadata(
                LIVE_META_STATE_JSON.to_string(),
                MetadataValue::Bytes(state_bytes),
            )?;
            store.set_file_metadata(
                LIVE_META_WITNESS_CHAIN.to_string(),
                MetadataValue::Bytes(Vec::new()),
            )?;
            store.set_file_metadata(
                LIVE_META_WITNESS_ROOT.to_string(),
                MetadataValue::Bytes(vec![0u8; 32]),
            )?;
            (store, state, Vec::new(), [0u8; 32])
        };

        Ok(Self {
            path: path.to_path_buf(),
            store,
            state,
            witness_chain,
            witness_root,
            embedder,
            diskann,
            signing_key,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn append_witness(&mut self, action_payload: &[u8], witness_type: u8, ts: DateTime<Utc>) {
        let ts_ns = ts.timestamp_nanos_opt().unwrap_or(0) as u64;
        let entry = encode_chain_entry(&self.witness_root, action_payload, ts_ns, witness_type);
        self.witness_root = chain_entry_hash(&entry);
        self.witness_chain.extend_from_slice(&entry);
    }

    fn persist_state(&mut self) -> LiveResult<()> {
        let state_bytes = serde_json::to_vec(&self.state)?;
        self.store.set_file_metadata(
            LIVE_META_VERSION.to_string(),
            MetadataValue::U64(LIVE_WORLD_VERSION),
        )?;
        self.store.set_file_metadata(
            LIVE_META_STATE_JSON.to_string(),
            MetadataValue::Bytes(state_bytes.clone()),
        )?;
        self.store.set_file_metadata(
            LIVE_META_WITNESS_CHAIN.to_string(),
            MetadataValue::Bytes(self.witness_chain.clone()),
        )?;
        self.store.set_file_metadata(
            LIVE_META_WITNESS_ROOT.to_string(),
            MetadataValue::Bytes(self.witness_root.to_vec()),
        )?;

        if let Some(ref sk) = self.signing_key {
            let state_digest = shake256_256(&state_bytes);
            let mut msg = [0u8; 64];
            msg[..32].copy_from_slice(&self.witness_root);
            msg[32..].copy_from_slice(&state_digest);
            let sig = sk.sign(&msg);
            self.store.set_file_metadata(
                LIVE_META_SIGNATURE.to_string(),
                MetadataValue::Bytes(sig.to_bytes().to_vec()),
            )?;
            self.store.set_file_metadata(
                LIVE_META_SIGNER_PUBKEY.to_string(),
                MetadataValue::Bytes(sk.verifying_key().to_bytes().to_vec()),
            )?;
        }

        Ok(())
    }

    fn index_trace_vector(
        &mut self,
        run_id: &str,
        step_id: &str,
        workflow_name: &str,
        record_kind: &str,
        status: &str,
        content_text: String,
    ) -> LiveResult<()> {
        let vec = self.embedder.embed(&content_text);
        let vid = self.state.next_vector_id.max(1);
        self.state.next_vector_id = vid + 1;

        let meta = VectorMetadata {
            vector_id: vid,
            delete_record: false,
            fields: vec![
                MetadataEntry {
                    field_id: FIELD_RUN_ID,
                    value: MetadataValue::String(run_id.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_STEP_ID,
                    value: MetadataValue::String(step_id.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_WORKFLOW_NAME,
                    value: MetadataValue::String(workflow_name.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_RECORD_KIND,
                    value: MetadataValue::String(record_kind.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_STATUS,
                    value: MetadataValue::String(status.to_string()),
                },
                MetadataEntry {
                    field_id: FIELD_CONTENT_TEXT,
                    value: MetadataValue::String(content_text.clone()),
                },
            ],
        };

        self.store
            .ingest_batch_with_metadata(&[vec.as_slice()], &[vid], &[meta])?;
        self.diskann.upsert(vid, vec);
        self.state.vector_meta.insert(
            vid,
            LiveVectorMeta {
                vector_id: vid,
                run_id: run_id.to_string(),
                step_id: step_id.to_string(),
                workflow_name: workflow_name.to_string(),
                record_kind: record_kind.to_string(),
                status: status.to_string(),
                content_text,
                created_at: Utc::now(),
            },
        );
        Ok(())
    }

    fn release_non_retained_hooks(&mut self, run_id: &str, now: DateTime<Utc>) {
        let to_remove: Vec<(String, String)> = self
            .state
            .hooks
            .iter()
            .filter(|(_, h)| {
                h.run_id == run_id
                    && match h.token_retention_until {
                        Some(until) => until <= now,
                        None => true,
                    }
            })
            .map(|(id, h)| (id.clone(), h.token.clone()))
            .collect();

        for (hook_id, token) in to_remove {
            self.state.hooks.remove(&hook_id);
            if self.state.hook_token_index.get(&token) == Some(&hook_id) {
                self.state.hook_token_index.remove(&token);
            }
        }
    }

    /// Atomic Vercel Workflow v5 `events.create()` state transition persisted directly into `.rvf`.
    pub fn create_event(&mut self, input: CreateEventInput) -> LiveResult<CreateEventOutput> {
        let now = Utc::now();
        let data = input.event_data.clone().unwrap_or_else(|| json!({}));
        let ev_type = input.event_type.as_str();

        // 1. Handle `run_created`
        if ev_type == "run_created" {
            let run_id = input
                .run_id
                .clone()
                .unwrap_or_else(|| format!("wrun_{}", uuid::Uuid::new_v4().simple()));

            if self.state.runs.contains_key(&run_id) {
                return Err(LiveWorldError::EntityConflict(format!(
                    "Workflow run already exists: {run_id}"
                )));
            }

            let workflow_name = data
                .get("workflowName")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let deployment_id = data
                .get("deploymentId")
                .and_then(|v| v.as_str())
                .unwrap_or("rvf")
                .to_string();
            let spec_version = input.spec_version.or(Some(11));

            // Optional atomic startHook check
            let mut created_hook: Option<LiveHook> = None;
            if let Some(sh) = data.get("startHook").and_then(|v| v.as_object()) {
                if let Some(token) = sh.get("token").and_then(|v| v.as_str()) {
                    if self.state.hook_token_index.contains_key(token) {
                        return Err(LiveWorldError::EntityConflict(format!(
                            "Start hook token already active: {token}"
                        )));
                    }
                    let hook_id = sh
                        .get("hookId")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("hook_{}", uuid::Uuid::new_v4().simple()));
                    let hook = LiveHook {
                        run_id: run_id.clone(),
                        hook_id: hook_id.clone(),
                        token: token.to_string(),
                        owner_id: "rvf-owner".into(),
                        project_id: "rvf-project".into(),
                        environment: "local".into(),
                        metadata: sh.get("metadata").cloned(),
                        is_webhook: sh.get("isWebhook").and_then(|v| v.as_bool()),
                        spec_version,
                        token_retention_until: sh
                            .get("tokenRetentionUntil")
                            .and_then(|v| v.as_str())
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc)),
                        created_at: now,
                    };
                    self.state
                        .hook_token_index
                        .insert(token.to_string(), hook_id.clone());
                    self.state.hooks.insert(hook_id, hook.clone());
                    created_hook = Some(hook);
                }
            }

            let run = LiveRun {
                run_id: run_id.clone(),
                deployment_id,
                status: "pending".into(),
                workflow_name: workflow_name.clone(),
                spec_version,
                execution_context: data.get("executionContext").cloned(),
                input: data.get("input").cloned(),
                output: None,
                error: None,
                attributes: data.get("attributes").cloned(),
                lineage: data.get("lineage").cloned(),
                dynamic_workflow_code: data.get("dynamicWorkflowCode").cloned(),
                encryption_public_key: data
                    .get("encryptionPublicKey")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                expired_at: None,
                started_at: None,
                completed_at: None,
                created_at: now,
                updated_at: now,
                seq: 1,
                seq_in_band: 1,
            };

            let event = LiveEvent {
                event_id: slot_to_event_id(1),
                run_id: run_id.clone(),
                event_type: "run_created".into(),
                correlation_id: input.correlation_id.clone(),
                event_data: input.event_data.clone(),
                spec_version,
                consumed_through: input.consumed_through,
                created_at: now,
            };

            self.state.runs.insert(run_id.clone(), run.clone());
            self.state
                .events_by_run
                .entry(run_id.clone())
                .or_default()
                .push(event.clone());

            let ev_bytes = serde_json::to_vec(&event)?;
            self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, now);

            let summary = format!(
                "workflow={workflow_name} | status=pending | input={}",
                summarize_json_short(run.input.as_ref(), 256)
            );
            self.index_trace_vector(&run_id, "", &workflow_name, "run_created", "pending", summary)?;
            self.persist_state()?;

            return Ok(CreateEventOutput {
                event,
                run: Some(run),
                step: None,
                hook: created_hook,
                wait: None,
                allocated: Some(1),
            });
        }

        let run_id = input
            .run_id
            .clone()
            .ok_or_else(|| LiveWorldError::BadRequest("runId is required".into()))?;

        // Check if run exists; support resilient `run_started` creating a run if absent
        if !self.state.runs.contains_key(&run_id) {
            if ev_type == "run_started" {
                let workflow_name = data
                    .get("workflowName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let deployment_id = data
                    .get("deploymentId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("rvf")
                    .to_string();
                let run = LiveRun {
                    run_id: run_id.clone(),
                    deployment_id,
                    status: "running".into(),
                    workflow_name: workflow_name.clone(),
                    spec_version: input.spec_version.or(Some(11)),
                    execution_context: data.get("executionContext").cloned(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attributes: data.get("attributes").cloned(),
                    lineage: data.get("lineage").cloned(),
                    dynamic_workflow_code: data.get("dynamicWorkflowCode").cloned(),
                    encryption_public_key: None,
                    expired_at: None,
                    started_at: Some(now),
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    seq: 1,
                    seq_in_band: 2,
                };
                let event = LiveEvent {
                    event_id: slot_to_event_id(1),
                    run_id: run_id.clone(),
                    event_type: "run_started".into(),
                    correlation_id: input.correlation_id.clone(),
                    event_data: input.event_data.clone(),
                    spec_version: run.spec_version,
                    consumed_through: input.consumed_through,
                    created_at: now,
                };
                self.state.runs.insert(run_id.clone(), run.clone());
                self.state
                    .events_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .push(event.clone());
                let ev_bytes = serde_json::to_vec(&event)?;
                self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, now);
                self.persist_state()?;
                return Ok(CreateEventOutput {
                    event,
                    run: Some(run),
                    step: None,
                    hook: None,
                    wait: None,
                    allocated: Some(1),
                });
            }
            return Err(LiveWorldError::NotFound(format!(
                "Workflow run not found: {run_id}"
            )));
        }

        // 2. Enforce In-Band Writer Fence BEFORE allocating any slot or mutating state!
        let in_band = input.in_band.unwrap_or(false);
        if in_band {
            let expected = input.expected_seq_in_band.ok_or_else(|| {
                LiveWorldError::BadRequest(
                    "expectedSeqInBand is required when inBand is true".into(),
                )
            })?;
            let run = self.state.runs.get(&run_id).unwrap();
            if expected != run.seq_in_band as i64 {
                return Err(LiveWorldError::InBandSuperseded {
                    message: format!(
                        "In-band sequence mismatch for run {run_id}: expected {expected}, actual {}",
                        run.seq_in_band
                    ),
                    seq: run.seq,
                    seq_in_band: run.seq_in_band,
                });
            }
        }

        // 3. Pre-allocation validation guards (never leave a hole in the log!)
        let run_status = self.state.runs.get(&run_id).unwrap().status.clone();
        let workflow_name = self.state.runs.get(&run_id).unwrap().workflow_name.clone();
        let run_spec = self.state.runs.get(&run_id).unwrap().spec_version;

        if ev_type == "step_started" {
            if is_terminal_run_status(&run_status) {
                return Err(LiveWorldError::RunExpired(format!(
                    "Cannot start step on terminal run {run_id} (status={run_status})"
                )));
            }
            let step_id = input
                .correlation_id
                .as_deref()
                .ok_or_else(|| LiveWorldError::BadRequest("step_started requires correlationId".into()))?;
            if let Some(step) = self
                .state
                .steps_by_run
                .get(&run_id)
                .and_then(|m| m.get(step_id))
            {
                if let Some(retry_after) = step.retry_after {
                    if retry_after > now {
                        let secs = (retry_after - now).num_seconds().max(1) as u64;
                        return Err(LiveWorldError::TooEarly {
                            message: format!("Step {step_id} retryAfter not reached yet"),
                            retry_after: secs,
                        });
                    }
                }
            }
        }

        if ev_type == "step_created" {
            let step_id = input
                .correlation_id
                .as_deref()
                .ok_or_else(|| LiveWorldError::BadRequest("step_created requires correlationId".into()))?;
            if self
                .state
                .steps_by_run
                .get(&run_id)
                .and_then(|m| m.get(step_id))
                .is_some()
            {
                return Err(LiveWorldError::EntityConflict(format!(
                    "Step already exists: {run_id}/{step_id}"
                )));
            }
        }

        if ev_type == "hook_received" {
            // Check `(runId, resumeId)` dedup first
            if let Some(ref resume_id) = input.resume_id {
                let dedup_key = format!("{run_id}:{resume_id}");
                if let Some(existing_event_id) = self.state.hook_resume_dedup.get(&dedup_key) {
                    if let Some(existing_event) = self
                        .state
                        .events_by_run
                        .get(&run_id)
                        .and_then(|evs| evs.iter().find(|e| &e.event_id == existing_event_id))
                        .cloned()
                    {
                        let run = self.state.runs.get(&run_id).cloned();
                        return Ok(CreateEventOutput {
                            event: existing_event,
                            run,
                            step: None,
                            hook: None,
                            wait: None,
                            allocated: Some(0),
                        });
                    }
                }
            }
            if let Some(ref hook_id) = input.correlation_id {
                if !self.state.hooks.contains_key(hook_id) {
                    return Err(LiveWorldError::HookNotFound(format!(
                        "Hook not found: {hook_id}"
                    )));
                }
            }
        }

        // 4. Allocate next 1-based slot & update in-band counter
        let next_slot = {
            let run = self.state.runs.get_mut(&run_id).unwrap();
            run.seq += 1;
            if in_band {
                run.seq_in_band += 1;
            }
            run.updated_at = now;
            run.seq
        };

        let event_id = slot_to_event_id(next_slot);
        let mut final_event_type = ev_type.to_string();
        let mut final_event_data = input.event_data.clone();
        let mut out_run: Option<LiveRun> = None;
        let mut out_step: Option<LiveStep> = None;
        let mut out_hook: Option<LiveHook> = None;
        let mut out_wait: Option<LiveWait> = None;
        let mut pending_vector: Option<(String, String, String, String)> = None; // (step_id, kind, status, text)

        // 5. Apply entity state transition
        match ev_type {
            "run_started" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                if !is_terminal_run_status(&run.status) {
                    run.status = "running".into();
                    if run.started_at.is_none() {
                        run.started_at = Some(now);
                    }
                }
                out_run = Some(run.clone());
            }
            "run_completed" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "completed".into();
                run.output = data.get("output").cloned();
                run.completed_at = Some(now);
                let out_summary = format!(
                    "workflow={} | status=completed | output={}",
                    run.workflow_name,
                    summarize_json_short(run.output.as_ref(), 384)
                );
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, now);
                pending_vector = Some((String::new(), "run_summary".into(), "completed".into(), out_summary));
            }
            "run_failed" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "failed".into();
                run.error = data.get("error").cloned();
                run.completed_at = Some(now);
                let err_summary = format!(
                    "workflow={} | status=failed | error={}",
                    run.workflow_name,
                    summarize_json_short(run.error.as_ref(), 384)
                );
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, now);
                pending_vector = Some((String::new(), "run_error".into(), "failed".into(), err_summary));
            }
            "run_cancelled" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                run.status = "cancelled".into();
                run.completed_at = Some(now);
                out_run = Some(run.clone());
                self.release_non_retained_hooks(&run_id, now);
            }
            "step_created" => {
                let step_id = input.correlation_id.clone().unwrap();
                let step_name = data
                    .get("stepName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let step = LiveStep {
                    run_id: run_id.clone(),
                    step_id: step_id.clone(),
                    step_name,
                    status: "pending".into(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attempt: 0,
                    started_at: None,
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    retry_after: None,
                    spec_version: input.spec_version.or(run_spec),
                };
                self.state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .insert(step_id, step.clone());
                out_step = Some(step);
            }
            "step_started" => {
                let step_id = input.correlation_id.clone().unwrap();
                let steps = self.state.steps_by_run.entry(run_id.clone()).or_default();
                let step = steps.entry(step_id.clone()).or_insert_with(|| LiveStep {
                    run_id: run_id.clone(),
                    step_id: step_id.clone(),
                    step_name: data
                        .get("stepName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    status: "pending".into(),
                    input: data.get("input").cloned(),
                    output: None,
                    error: None,
                    attempt: 0,
                    started_at: None,
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                    retry_after: None,
                    spec_version: input.spec_version.or(run_spec),
                });
                step.status = "running".into();
                step.attempt += 1;
                if step.started_at.is_none() {
                    step.started_at = Some(now);
                }
                step.retry_after = None;
                step.updated_at = now;
                out_step = Some(step.clone());
            }
            "step_completed" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "completed".into();
                    step.output = data.get("result").or_else(|| data.get("output")).cloned();
                    step.completed_at = Some(now);
                    step.updated_at = now;
                    let text = format!(
                        "workflow={} | step={} | status=completed | attempt={} | output={}",
                        workflow_name,
                        step.step_name,
                        step.attempt,
                        summarize_json_short(step.output.as_ref(), 384)
                    );
                    out_step = Some(step.clone());
                    pending_vector = Some((step_id, "step_output".into(), "completed".into(), text));
                }
            }
            "step_failed" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "failed".into();
                    step.error = data.get("error").cloned();
                    step.completed_at = Some(now);
                    step.updated_at = now;
                    let text = format!(
                        "workflow={} | step={} | status=failed | attempt={} | error={}",
                        workflow_name,
                        step.step_name,
                        step.attempt,
                        summarize_json_short(step.error.as_ref(), 384)
                    );
                    out_step = Some(step.clone());
                    pending_vector = Some((step_id, "step_error".into(), "failed".into(), text));
                }
            }
            "step_retrying" => {
                let step_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(step) = self
                    .state
                    .steps_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&step_id)
                {
                    step.status = "pending".into();
                    step.error = data.get("error").cloned();
                    step.retry_after = data
                        .get("retryAfter")
                        .and_then(|v| v.as_str())
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc));
                    step.updated_at = now;
                    out_step = Some(step.clone());
                }
            }
            "hook_created" => {
                let hook_id = input
                    .correlation_id
                    .clone()
                    .unwrap_or_else(|| format!("hook_{}", uuid::Uuid::new_v4().simple()));
                let token = data
                    .get("token")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                let force_claim = data
                    .get("forceClaim")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                if let Some(existing_hook_id) = self.state.hook_token_index.get(&token).cloned() {
                    if force_claim {
                        self.state.hooks.remove(&existing_hook_id);
                        self.state.hook_token_index.remove(&token);
                    } else {
                        // Spec v5: token collision writes a `hook_conflict` event instead of throwing!
                        final_event_type = "hook_conflict".into();
                        final_event_data = Some(json!({ "token": token }));
                    }
                }

                if final_event_type == "hook_created" {
                    let hook = LiveHook {
                        run_id: run_id.clone(),
                        hook_id: hook_id.clone(),
                        token: token.clone(),
                        owner_id: "rvf-owner".into(),
                        project_id: "rvf-project".into(),
                        environment: "local".into(),
                        metadata: data.get("metadata").cloned(),
                        is_webhook: data.get("isWebhook").and_then(|v| v.as_bool()),
                        spec_version: input.spec_version.or(run_spec),
                        token_retention_until: data
                            .get("tokenRetentionUntil")
                            .and_then(|v| v.as_str())
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc)),
                        created_at: now,
                    };
                    self.state.hook_token_index.insert(token, hook_id.clone());
                    self.state.hooks.insert(hook_id, hook.clone());
                    out_hook = Some(hook);
                }
            }
            "hook_received" => {
                if let Some(ref resume_id) = input.resume_id {
                    self.state
                        .hook_resume_dedup
                        .insert(format!("{run_id}:{resume_id}"), event_id.clone());
                }
                let text = format!(
                    "workflow={} | hook_received | correlation={} | payload={}",
                    workflow_name,
                    input.correlation_id.as_deref().unwrap_or(""),
                    summarize_json_short(data.get("payload"), 256)
                );
                pending_vector = Some((
                    input.correlation_id.clone().unwrap_or_default(),
                    "hook_payload".into(),
                    "received".into(),
                    text,
                ));
            }
            "hook_disposed" => {
                if let Some(ref hook_id) = input.correlation_id {
                    if let Some(removed) = self.state.hooks.remove(hook_id) {
                        if self.state.hook_token_index.get(&removed.token) == Some(hook_id) {
                            self.state.hook_token_index.remove(&removed.token);
                        }
                    }
                }
            }
            "wait_created" => {
                let wait_id = input
                    .correlation_id
                    .clone()
                    .unwrap_or_else(|| format!("wait_{}", uuid::Uuid::new_v4().simple()));
                let wait = LiveWait {
                    wait_id: wait_id.clone(),
                    run_id: run_id.clone(),
                    status: "waiting".into(),
                    resume_at: data
                        .get("resumeAt")
                        .and_then(|v| v.as_str())
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc)),
                    completed_at: None,
                    created_at: now,
                    updated_at: now,
                };
                self.state
                    .waits_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .insert(wait_id, wait.clone());
                out_wait = Some(wait);
            }
            "wait_completed" => {
                let wait_id = input.correlation_id.clone().unwrap_or_default();
                if let Some(wait) = self
                    .state
                    .waits_by_run
                    .entry(run_id.clone())
                    .or_default()
                    .get_mut(&wait_id)
                {
                    wait.status = "completed".into();
                    wait.completed_at = Some(now);
                    wait.updated_at = now;
                    out_wait = Some(wait.clone());
                }
            }
            "attr_set" => {
                let run = self.state.runs.get_mut(&run_id).unwrap();
                let mut attrs = run
                    .attributes
                    .as_ref()
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_default();
                if let Some(changes) = data.get("changes").and_then(|v| v.as_array()) {
                    for entry in changes {
                        if let Some(k) = entry.get("key").and_then(|v| v.as_str()) {
                            let val = entry.get("value").cloned().unwrap_or(Value::Null);
                            if val.is_null() {
                                attrs.remove(k);
                            } else {
                                attrs.insert(k.to_string(), val);
                            }
                        }
                    }
                } else if let Some(changes) = data.get("attributes").and_then(|v| v.as_object()) {
                    for (k, v) in changes {
                        if v.is_null() {
                            attrs.remove(k);
                        } else {
                            attrs.insert(k.clone(), v.clone());
                        }
                    }
                }
                run.attributes = Some(Value::Object(attrs));
                out_run = Some(run.clone());
            }
            _ => {}
        }

        let event = LiveEvent {
            event_id,
            run_id: run_id.clone(),
            event_type: final_event_type,
            correlation_id: input.correlation_id,
            event_data: final_event_data,
            spec_version: input.spec_version.or(run_spec),
            consumed_through: input.consumed_through,
            created_at: now,
        };

        self.state
            .events_by_run
            .entry(run_id.clone())
            .or_default()
            .push(event.clone());

        // Extend live SHAKE-256 witness chain on EVERY event!
        let ev_bytes = serde_json::to_vec(&event)?;
        self.append_witness(&ev_bytes, WITNESS_TYPE_LIVE_EVENT, now);

        // Live-embed semantic vector into `.rvf` VEC/INDEX + DiskANN!
        if let Some((step_id, kind, status, text)) = pending_vector {
            self.index_trace_vector(&run_id, &step_id, &workflow_name, &kind, &status, text)?;
        }

        // Persist updated live world state & witness chain into `.rvf`
        self.persist_state()?;

        Ok(CreateEventOutput {
            event,
            run: out_run,
            step: out_step,
            hook: out_hook,
            wait: out_wait,
            allocated: Some(1),
        })
    }

    pub fn get_run(&self, run_id: &str, resolve_data: Option<&str>) -> LiveResult<LiveRun> {
        let mut run = self
            .state
            .runs
            .get(run_id)
            .cloned()
            .ok_or_else(|| LiveWorldError::NotFound(format!("Workflow run not found: {run_id}")))?;
        if resolve_data == Some("none") {
            run.input = None;
            run.output = None;
            run.dynamic_workflow_code = None;
        }
        Ok(run)
    }

    pub fn list_runs(
        &self,
        workflow_name: Option<&str>,
        statuses: Option<&[String]>,
        limit: usize,
        resolve_data: Option<&str>,
    ) -> Vec<LiveRun> {
        let mut runs: Vec<LiveRun> = self
            .state
            .runs
            .values()
            .filter(|r| {
                if let Some(wn) = workflow_name {
                    if r.workflow_name != wn {
                        return false;
                    }
                }
                if let Some(sts) = statuses {
                    if !sts.is_empty() && !sts.iter().any(|s| s == &r.status) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();
        runs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        runs.truncate(limit.max(1));
        if resolve_data == Some("none") {
            for r in &mut runs {
                r.input = None;
                r.output = None;
                r.dynamic_workflow_code = None;
            }
        }
        runs
    }

    pub fn get_step(&self, run_id: &str, step_id: &str, resolve_data: Option<&str>) -> LiveResult<LiveStep> {
        let mut step = self
            .state
            .steps_by_run
            .get(run_id)
            .and_then(|m| m.get(step_id))
            .cloned()
            .ok_or_else(|| LiveWorldError::NotFound(format!("Step not found: {run_id}/{step_id}")))?;
        if resolve_data == Some("none") {
            step.input = None;
            step.output = None;
        }
        Ok(step)
    }

    pub fn list_steps(&self, run_id: &str, resolve_data: Option<&str>) -> Vec<LiveStep> {
        let mut steps: Vec<LiveStep> = self
            .state
            .steps_by_run
            .get(run_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        steps.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        if resolve_data == Some("none") {
            for s in &mut steps {
                s.input = None;
                s.output = None;
            }
        }
        steps
    }

    pub fn get_event(&self, run_id: &str, event_id: &str) -> LiveResult<LiveEvent> {
        self.state
            .events_by_run
            .get(run_id)
            .and_then(|evs| evs.iter().find(|e| e.event_id == event_id))
            .cloned()
            .ok_or_else(|| LiveWorldError::NotFound(format!("Event not found: {run_id}/{event_id}")))
    }

    pub fn list_events(
        &self,
        run_id: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
        sort_order: Option<&str>,
        resolve_data: Option<&str>,
    ) -> LiveResult<(Vec<LiveEvent>, Option<String>, bool, EventLogSnapshot)> {
        let run = self
            .state
            .runs
            .get(run_id)
            .ok_or_else(|| LiveWorldError::NotFound(format!("Workflow run not found: {run_id}")))?;
        let snapshot = EventLogSnapshot {
            seq: run.seq,
            seq_in_band: run.seq_in_band,
        };

        let mut evs: Vec<LiveEvent> = self
            .state
            .events_by_run
            .get(run_id)
            .cloned()
            .unwrap_or_default();

        if sort_order == Some("desc") {
            evs.reverse();
        }

        if let Some(cur) = cursor {
            if let Some(pos) = evs.iter().position(|e| e.event_id == cur) {
                evs = evs.split_off(pos + 1);
            }
        }

        let has_more;
        if let Some(lim) = limit {
            if evs.len() > lim {
                evs.truncate(lim);
                has_more = true;
            } else {
                has_more = false;
            }
        } else {
            has_more = false;
        }

        let next_cursor = if has_more {
            evs.last().map(|e| e.event_id.clone())
        } else {
            None
        };

        // Respect `resolveData`: `'none'` strips eventData; `'skip-step-inputs'` strips step_created.input only
        match resolve_data {
            Some("none") => {
                for ev in &mut evs {
                    ev.event_data = None;
                }
            }
            Some("skip-step-inputs") => {
                for ev in &mut evs {
                    if ev.event_type == "step_created" {
                        if let Some(Value::Object(ref mut obj)) = ev.event_data {
                            obj.remove("input");
                        }
                    }
                }
            }
            _ => {}
        }

        Ok((evs, next_cursor, has_more, snapshot))
    }

    pub fn list_events_by_correlation_id(
        &self,
        correlation_id: &str,
        resolve_data: Option<&str>,
    ) -> Vec<LiveEvent> {
        let mut out = Vec::new();
        for evs in self.state.events_by_run.values() {
            for ev in evs {
                if ev.correlation_id.as_deref() == Some(correlation_id) {
                    let mut c = ev.clone();
                    if resolve_data == Some("none") {
                        c.event_data = None;
                    }
                    out.push(c);
                }
            }
        }
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    pub fn get_hook(&self, hook_id: &str) -> LiveResult<LiveHook> {
        self.state
            .hooks
            .get(hook_id)
            .cloned()
            .ok_or_else(|| LiveWorldError::HookNotFound(format!("Hook not found: {hook_id}")))
    }

    pub fn get_hook_by_token(&self, token: &str) -> LiveResult<LiveHook> {
        let hook_id = self
            .state
            .hook_token_index
            .get(token)
            .ok_or_else(|| LiveWorldError::HookNotFound(format!("Hook not found for token: {token}")))?;
        self.get_hook(hook_id)
    }

    pub fn list_hooks(&self, run_id: Option<&str>) -> Vec<LiveHook> {
        let mut hooks: Vec<LiveHook> = self
            .state
            .hooks
            .values()
            .filter(|h| run_id.map_or(true, |rid| h.run_id == rid))
            .cloned()
            .collect();
        hooks.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        hooks
    }

    pub fn stream_write(&mut self, run_id: &str, name: &str, data_b64: String) -> LiveResult<usize> {
        let key = format!("{run_id}::{name}");
        let stream = self.state.streams.entry(key).or_insert_with(|| LiveStream {
            run_id: run_id.to_string(),
            name: name.to_string(),
            closed: false,
            chunks: Vec::new(),
        });
        if stream.closed {
            return Ok(stream.chunks.len());
        }
        let idx = stream.chunks.len();
        stream.chunks.push(LiveStreamChunk {
            index: idx,
            data_b64,
            eof: false,
            created_at: Utc::now(),
        });
        self.persist_state()?;
        Ok(idx)
    }

    pub fn stream_close(&mut self, run_id: &str, name: &str) -> LiveResult<()> {
        let key = format!("{run_id}::{name}");
        let stream = self.state.streams.entry(key).or_insert_with(|| LiveStream {
            run_id: run_id.to_string(),
            name: name.to_string(),
            closed: false,
            chunks: Vec::new(),
        });
        if !stream.closed {
            stream.closed = true;
            self.persist_state()?;
        }
        Ok(())
    }

    pub fn stream_get_chunks(
        &self,
        run_id: &str,
        name: &str,
        start_index: usize,
    ) -> (Vec<LiveStreamChunk>, bool) {
        let key = format!("{run_id}::{name}");
        match self.state.streams.get(&key) {
            Some(s) => {
                let slice = if start_index < s.chunks.len() {
                    s.chunks[start_index..].to_vec()
                } else {
                    Vec::new()
                };
                (slice, s.closed)
            }
            None => (Vec::new(), false),
        }
    }

    pub fn stream_list(&self, run_id: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .state
            .streams
            .values()
            .filter(|s| s.run_id == run_id)
            .map(|s| s.name.clone())
            .collect();
        names.sort();
        names
    }

    /// Live multi-engine semantic search directly over the `.rvf` container's workflows & steps:
    /// - `SearchEngine::Hnsw`: `rvf-runtime` progressive HNSW index
    /// - `SearchEngine::RabitQ`: `rvf-runtime` 1-bit RaBitQ binary scan + exact f32 rescore
    /// - `SearchEngine::DiskAnn`: `ruvector-diskann` Vamana graph index
    pub fn search(
        &mut self,
        query_text: &str,
        engine: SearchEngine,
        top_k: usize,
        record_kind: Option<&str>,
        status: Option<&str>,
    ) -> LiveResult<Vec<LiveSearchHit>> {
        if self.state.vector_meta.is_empty() {
            return Ok(Vec::new());
        }

        let query_vec = self.embedder.embed(query_text);
        let oversample_k = (top_k.max(1) * 4).min(self.state.vector_meta.len()).max(1);

        let pairs: Vec<(u64, f32)> = match engine {
            SearchEngine::Hnsw => {
                let qopts = QueryOptions::default();
                self.store
                    .query(&query_vec, oversample_k, &qopts)?
                    .into_iter()
                    .map(|r| (r.id, r.distance))
                    .collect()
            }
            SearchEngine::RabitQ => {
                let mut qopts = QueryOptions::default();
                qopts.rabitq = true;
                qopts.rabitq_oversample = 4;
                self.store
                    .query(&query_vec, oversample_k, &qopts)?
                    .into_iter()
                    .map(|r| (r.id, r.distance))
                    .collect()
            }
            SearchEngine::DiskAnn => self.diskann.search(&query_vec, oversample_k),
        };

        let mut hits = Vec::new();
        for (vid, dist) in pairs {
            let Some(meta) = self.state.vector_meta.get(&vid) else {
                continue;
            };
            if let Some(rk) = record_kind {
                if meta.record_kind != rk
                    && !meta.record_kind.starts_with(&format!("{rk}_"))
                {
                    continue;
                }
            }
            if let Some(st) = status {
                if meta.status != st {
                    continue;
                }
            }
            hits.push(LiveSearchHit {
                vector_id: vid,
                engine,
                distance: dist,
                similarity: 1.0 - dist,
                run_id: meta.run_id.clone(),
                step_id: meta.step_id.clone(),
                workflow_name: meta.workflow_name.clone(),
                record_kind: meta.record_kind.clone(),
                status: meta.status.clone(),
                content_text: meta.content_text.clone(),
            });
            if hits.len() >= top_k.max(1) {
                break;
            }
        }

        Ok(hits)
    }

    /// **Live Copy-on-Write (COW) Branching** of the workflow container via `RvfStore::branch()`!
    ///
    /// Creates a COW child `.rvf` file sharing immutable parent vector clusters (`COW_MAP` +
    /// `MembershipFilter`) and inheriting the complete live workflow state (including suspended
    /// runs, active hooks, events, steps, streams, and SHAKE-256 witness chain) with verifiable
    /// parent lineage (`parent_id`, `lineage_depth`).
    ///
    /// Guardrail (per `rvf-runtime 0.5.x` upstream U5a): depth is capped at 1 until upstream
    /// depth-2 COW branching lands.
    pub fn branch_cow(&mut self, child_path: &Path) -> LiveResult<CowBranchReport> {
        if self.store.lineage_depth() >= 1 {
            return Err(LiveWorldError::BadRequest(
                "COW branching from a depth-1 COW child is guarded until upstream rvf-runtime U5a lands; branch from the root .rvf container instead".into(),
            ));
        }

        if let Some(parent) = child_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| LiveWorldError::Internal(e.to_string()))?;
            }
        }
        if child_path.exists() {
            std::fs::remove_file(child_path)
                .map_err(|e| LiveWorldError::Internal(e.to_string()))?;
        }

        // Persist latest state before branching so parent is clean on disk
        self.persist_state()?;

        // Snapshot an immutable content-addressed COW base keyed by the SHAKE-256 witness root.
        // Because `rvf-runtime` verifies `parent.compute_own_manifest_hash() == header.base_file_hash`
        // when opening a COW child, branching from an immutable checkpoint base lets the live parent
        // `.rvf` keep mutating freely while any number of speculative COW children share the same
        // immutable base clusters with zero ParentHashMismatch.
        let witness_prefix = &hex::encode(self.witness_root)[..16];
        let base_dir = self
            .path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(".rvf-bases");
        std::fs::create_dir_all(&base_dir)
            .map_err(|e| LiveWorldError::Internal(e.to_string()))?;
        let base_path = base_dir.join(format!("base_{witness_prefix}.rvf"));
        if !base_path.exists() {
            let tmp_base = base_dir.join(format!("base_{witness_prefix}.rvf.tmp.{}", std::process::id()));
            std::fs::copy(&self.path, &tmp_base)
                .map_err(|e| LiveWorldError::Internal(e.to_string()))?;
            std::fs::rename(&tmp_base, &base_path)
                .map_err(|e| LiveWorldError::Internal(e.to_string()))?;
        }

        let base_store = RvfStore::open_readonly(&base_path)?;
        let parent_file_id = *base_store.file_id();
        let mut child_store = base_store.branch(child_path)?;
        let _ = base_store.close();

        // Append a COW-branch provenance witness entry into the child's witness chain
        let now = Utc::now();
        let branch_event = json!({
            "type": "cow_branch",
            "parentFileId": hex::encode(parent_file_id),
            "childFileId": hex::encode(child_store.file_id()),
            "lineageDepth": child_store.lineage_depth(),
            "branchedAt": now,
        });
        let branch_bytes = serde_json::to_vec(&branch_event)?;
        let mut child_chain = self.witness_chain.clone();
        let ts_ns = now.timestamp_nanos_opt().unwrap_or(0) as u64;
        let entry = encode_chain_entry(&self.witness_root, &branch_bytes, ts_ns, WITNESS_TYPE_COW_BRANCH);
        let child_root = chain_entry_hash(&entry);
        child_chain.extend_from_slice(&entry);

        // Explicitly copy live workflow state + child witness chain into COW child metadata
        // (guardrail against rvf-runtime 0.5.x U4 custom-segment inheritance limits).
        let state_bytes = serde_json::to_vec(&self.state)?;
        child_store.set_file_metadata(
            LIVE_META_VERSION.to_string(),
            MetadataValue::U64(LIVE_WORLD_VERSION),
        )?;
        child_store.set_file_metadata(
            LIVE_META_EMBEDDER_ID.to_string(),
            MetadataValue::String(self.embedder.id().to_string()),
        )?;
        child_store.set_file_metadata(
            LIVE_META_STATE_JSON.to_string(),
            MetadataValue::Bytes(state_bytes),
        )?;
        child_store.set_file_metadata(
            LIVE_META_WITNESS_CHAIN.to_string(),
            MetadataValue::Bytes(child_chain),
        )?;
        child_store.set_file_metadata(
            LIVE_META_WITNESS_ROOT.to_string(),
            MetadataValue::Bytes(child_root.to_vec()),
        )?;

        let child_file_id = *child_store.file_id();
        let lineage_depth = child_store.lineage_depth();
        let is_cow_child = child_store.is_cow_child();
        let cow_stats = child_store.cow_stats();
        let inherited_vectors = self.state.vector_meta.len();
        child_store.close()?;

        let inherited_events: usize = self.state.events_by_run.values().map(|v| v.len()).sum();

        Ok(CowBranchReport {
            parent_path: self.path.display().to_string(),
            child_path: child_path.display().to_string(),
            parent_file_id_hex: hex::encode(parent_file_id),
            child_file_id_hex: hex::encode(child_file_id),
            lineage_depth,
            is_cow_child,
            inherited_runs: self.state.runs.len(),
            inherited_events,
            inherited_vectors,
            witness_root_hex: hex::encode(child_root),
            cow_cluster_count: cow_stats.as_ref().map(|c| c.cluster_count).unwrap_or(0),
            cow_local_clusters: cow_stats.as_ref().map(|c| c.local_cluster_count).unwrap_or(0),
        })
    }

    /// Live cryptographic verification of the container's SHAKE-256 witness chain and vector store.
    pub fn verify_live(&self) -> LiveResult<LiveVerifyReport> {
        let entries = if self.witness_chain.is_empty() {
            Vec::new()
        } else {
            verify_witness_chain(&self.witness_chain).map_err(|e| {
                LiveWorldError::Internal(format!("SHAKE-256 witness chain verification failed: {e:?}"))
            })?
        };

        if !self.witness_chain.is_empty() {
            let tip = chain_entry_hash(&self.witness_chain[self.witness_chain.len() - WITNESS_ENTRY_SIZE..]);
            if tip != self.witness_root {
                return Err(LiveWorldError::Internal(
                    "live witness_root does not match chain tip".into(),
                ));
            }
        }

        let local_vec_count = self.store.read_all_vectors().len();
        let tracked_vec_count = self.state.vector_meta.len();
        if self.store.is_cow_child() {
            if self.store.cow_stats().is_none() {
                return Err(LiveWorldError::Internal(
                    "COW child store is missing CowMap metadata".into(),
                ));
            }
            if local_vec_count > tracked_vec_count {
                return Err(LiveWorldError::Internal(format!(
                    "COW child local VEC count ({local_vec_count}) exceeds tracked vectors ({tracked_vec_count})"
                )));
            }
        } else if local_vec_count != tracked_vec_count {
            return Err(LiveWorldError::Internal(format!(
                "vector count mismatch: RVF VEC segment has {local_vec_count}, state tracks {tracked_vec_count}"
            )));
        }

        let event_count: usize = self.state.events_by_run.values().map(|v| v.len()).sum();

        Ok(LiveVerifyReport {
            verified: true,
            rvf_path: self.path.display().to_string(),
            file_id_hex: hex::encode(self.store.file_id()),
            witness_entries: entries.len(),
            witness_root_hex: hex::encode(self.witness_root),
            vector_count: tracked_vec_count,
            run_count: self.state.runs.len(),
            event_count,
        })
    }

    pub fn stats(&self) -> LiveWorldStats {
        let cow_stats = self.store.cow_stats();
        let file_size_bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let event_count: usize = self.state.events_by_run.values().map(|v| v.len()).sum();
        let step_count: usize = self.state.steps_by_run.values().map(|m| m.len()).sum();

        LiveWorldStats {
            rvf_path: self.path.display().to_string(),
            file_id_hex: hex::encode(self.store.file_id()),
            parent_id_hex: hex::encode(self.store.parent_id()),
            lineage_depth: self.store.lineage_depth(),
            is_cow_child: self.store.is_cow_child(),
            cow_cluster_count: cow_stats.as_ref().map(|c| c.cluster_count).unwrap_or(0),
            cow_local_clusters: cow_stats.as_ref().map(|c| c.local_cluster_count).unwrap_or(0),
            run_count: self.state.runs.len(),
            event_count,
            step_count,
            hook_count: self.state.hooks.len(),
            stream_count: self.state.streams.len(),
            vector_count: self.state.vector_meta.len(),
            diskann_count: self.diskann.len(),
            diskann_built: self.diskann.is_built(),
            witness_entries: self.witness_chain.len() / WITNESS_ENTRY_SIZE,
            witness_root_hex: hex::encode(self.witness_root),
            file_size_bytes,
        }
    }

    pub fn close(self) -> Result<()> {
        self.store.close()?;
        Ok(())
    }
}

/// Helper to read a live `.rvf` container offline in read-only mode and verify its SHAKE-256 chain.
pub fn verify_live_rvf_file(path: &Path) -> Result<LiveVerifyReport> {
    let store = RvfStore::open_readonly(path)?;
    let state: LiveWorldState = match store.get_file_metadata(LIVE_META_STATE_JSON) {
        Some(MetadataValue::Bytes(b)) => serde_json::from_slice(b)?,
        _ => {
            return Err(BridgeError::VerificationFailed(
                "missing live world state metadata in .rvf file".into(),
            ))
        }
    };
    let chain = match store.get_file_metadata(LIVE_META_WITNESS_CHAIN) {
        Some(MetadataValue::Bytes(b)) => b.as_slice(),
        _ => {
            return Err(BridgeError::VerificationFailed(
                "missing live world witness chain in .rvf file".into(),
            ))
        }
    };
    let root = match store.get_file_metadata(LIVE_META_WITNESS_ROOT) {
        Some(MetadataValue::Bytes(b)) => b.as_slice(),
        _ => {
            return Err(BridgeError::VerificationFailed(
                "missing live world witness root in .rvf file".into(),
            ))
        }
    };

    let entries = if chain.is_empty() {
        Vec::new()
    } else {
        let verified = verify_witness_chain(chain).map_err(|e| {
            BridgeError::VerificationFailed(format!("witness chain corrupted: {e:?}"))
        })?;
        let tip = chain_entry_hash(&chain[chain.len() - WITNESS_ENTRY_SIZE..]);
        if root != tip.as_slice() {
            return Err(BridgeError::VerificationFailed(
                "stored witness root does not match verified chain tip".into(),
            ));
        }
        verified
    };

    let local_vec_count = store.read_all_vectors().len();
    let tracked_vec_count = state.vector_meta.len();
    if store.is_cow_child() {
        if store.cow_stats().is_none() {
            return Err(BridgeError::VerificationFailed(
                "COW child store is missing CowMap metadata".into(),
            ));
        }
        if local_vec_count > tracked_vec_count {
            return Err(BridgeError::VerificationFailed(format!(
                "COW child local VEC count ({local_vec_count}) exceeds tracked vectors ({tracked_vec_count})"
            )));
        }
    } else if local_vec_count != tracked_vec_count {
        return Err(BridgeError::VerificationFailed(format!(
            "RVF vector count mismatch: store={local_vec_count}, state={tracked_vec_count}"
        )));
    }

    let event_count: usize = state.events_by_run.values().map(|v| v.len()).sum();

    Ok(LiveVerifyReport {
        verified: true,
        rvf_path: path.display().to_string(),
        file_id_hex: hex::encode(store.file_id()),
        witness_entries: entries.len(),
        witness_root_hex: hex::encode(root),
        vector_count: tracked_vec_count,
        run_count: state.runs.len(),
        event_count,
    })
}

#[allow(dead_code)]
fn _unused_map_guard(_: HashMap<String, String>) {}
