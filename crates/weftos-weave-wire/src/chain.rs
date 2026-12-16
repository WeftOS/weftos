//! `chain.append`, `chain.get`, `chain.get_range`, `chain.checkpoint`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const APPEND: &str = "chain.append";
pub const GET: &str = "chain.get";
pub const GET_RANGE: &str = "chain.get_range";
pub const CHECKPOINT: &str = "chain.checkpoint";

/// Most events one `chain.get_range` call returns.
pub const RANGE_MAX: u64 = 1000;

/// The witness record a client appends: `kind` becomes the chain event kind and the whole
/// record is the event payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WitnessRecord {
    pub kind: String,
    pub entries: Vec<String>,
    /// SHA-256 hex of the content before the witnessed change.
    pub hash_before: String,
    /// SHA-256 hex of the content after it.
    pub hash_after: String,
    /// RFC 3339 wall-clock at witness time.
    pub ts: String,
}

/// `chain.append` params. A source the daemon reserves for its own events is refused with
/// `error_kind: "reserved_source"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendParams {
    #[serde(default = "default_source")]
    pub source: String,
    pub record: WitnessRecord,
}

fn default_source() -> String {
    "agent".to_owned()
}

/// `chain.append` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendResult {
    pub sequence: u64,
    pub chain_id: u32,
    pub hash: String,
    pub source: String,
    pub kind: String,
}

fn default_true() -> bool {
    true
}

/// `chain.get` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetParams {
    pub sequence: u64,
    /// Include the hex signatures in the coverage (default true).
    #[serde(default = "default_true")]
    pub signatures: bool,
}

/// `chain.get_range` params.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetRangeParams {
    /// First sequence, inclusive.
    pub from: u64,
    /// Last sequence, inclusive; not past the head.
    pub to: u64,
    /// Most events the caller accepts; at most [`RANGE_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    #[serde(default = "default_true")]
    pub signatures: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    Signed,
    UnsignedPendingCheckpoint,
    SignatureInvalid,
}

/// The signed checkpoint that covers an event, with the checks made against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointCoverage {
    pub range_start: u64,
    pub range_end: u64,
    pub event_count: u64,
    pub signed_root: String,
    pub checkpoint_hash: String,
    pub sig_suite: String,
    #[serde(default)]
    pub ed25519_key_id: Option<String>,
    #[serde(default)]
    pub ml_dsa65_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ed25519_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ml_dsa65_signature: Option<String>,
    /// The remaining verdict fields (`ed25519_valid`, `chain_linked`, ...), kept as the daemon
    /// sent them so a newer daemon's fields round-trip.
    #[serde(flatten)]
    pub verdict: Map<String, Value>,
}

/// Coverage of one event in a `chain.get` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureCoverage {
    pub status: CoverageStatus,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<CheckpointCoverage>,
}

/// The event fields shared by `chain.get` and each `chain.get_range` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBody {
    pub sequence: u64,
    pub chain_id: u32,
    pub timestamp: String,
    pub prev_hash: String,
    pub hash: String,
    pub payload_hash: String,
    pub source: String,
    pub kind: String,
    pub payload: Option<Value>,
    /// The exact JSON text `payload_hash` is computed over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_canonical: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_hash: Option<String>,
    pub hash_valid: bool,
    pub payload_hash_valid: bool,
}

/// `chain.get` result: the event plus its signature coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDetail {
    #[serde(flatten)]
    pub event: EventBody,
    pub coverage: SignatureCoverage,
}

/// Per-event coverage in a range reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeEntryCoverage {
    pub status: CoverageStatus,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain_linked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeEvent {
    #[serde(flatten)]
    pub event: EventBody,
    pub coverage: RangeEntryCoverage,
}

/// `chain.get_range` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeDetail {
    pub from: u64,
    pub to: u64,
    pub count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<CheckpointCoverage>,
    pub events: Vec<RangeEvent>,
}

/// `chain.checkpoint` result. Fields beyond these (a signed checkpoint adds its paths and
/// signature suite) are kept in `extra`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointResult {
    pub chain_id: u32,
    pub sequence: u64,
    /// The head hash, as the daemon serializes the 32-byte array.
    pub last_hash: Vec<u8>,
    pub timestamp: String,
    pub events_since_last: u64,
    /// Whether this call wrote a signed checkpoint.
    #[serde(default)]
    pub signed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
