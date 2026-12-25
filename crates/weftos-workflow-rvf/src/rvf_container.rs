use std::collections::HashMap;
use std::path::Path;

use ed25519_dalek::SigningKey;
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{
    MetadataEntry, MetadataValue, QueryOptions, RvfOptions, RvfStore, VectorMetadata,
};
use serde::{Deserialize, Serialize};

use crate::crypto::{build_witness_bundle, verify_witness_bundle};
use crate::embedder::{LocalHashEmbedder, TextEmbedder};
use crate::error::{BridgeError, Result};
use crate::live_query::MAX_TOP_K;
use crate::model::{
    EncryptionEnvelope, TraceVectorRecord, WorkflowSnapshot, SNAPSHOT_SCHEMA_VERSION,
};

// File-level metadata keys stored inside the `.rvf` container.
pub const META_SCHEMA_VERSION: &str = "weftos.workflow.schema_version";
pub const META_ENCRYPTION_MODE: &str = "weftos.workflow.encryption_mode";
pub const META_EMBEDDER_ID: &str = "weftos.workflow.embedder_id";
pub const META_RUN_ID: &str = "weftos.workflow.run_id";
pub const META_WORKFLOW_NAME: &str = "weftos.workflow.name";
pub const META_RUN_STATUS: &str = "weftos.workflow.status";
pub const META_SNAPSHOT_JSON: &str = "weftos.workflow.snapshot_json";
pub const META_WITNESS_CHAIN: &str = "weftos.workflow.witness_chain";
pub const META_WITNESS_ROOT: &str = "weftos.workflow.witness_root";
pub const META_SIGNATURE: &str = "weftos.workflow.signature";
pub const META_SIGNER_PUBKEY: &str = "weftos.workflow.signer_pubkey";

// Per-vector numeric field IDs inside RVF `VectorMetadata`.
pub const FIELD_RUN_ID: u16 = 1;
pub const FIELD_STEP_ID: u16 = 2;
pub const FIELD_WORKFLOW_NAME: u16 = 3;
pub const FIELD_RECORD_KIND: u16 = 4;
pub const FIELD_STATUS: u16 = 5;
pub const FIELD_CONTENT_TEXT: u16 = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedContainerReceipt {
    pub rvf_path: String,
    pub run_id: String,
    pub workflow_name: String,
    pub status: String,
    pub file_id: [u8; 16],
    pub witness_root: [u8; 32],
    pub witness_entries: usize,
    pub signature: Option<Vec<u8>>,
    pub signer_pubkey: Option<Vec<u8>>,
    pub encryption_mode: String,
    pub event_count: usize,
    pub step_count: usize,
    pub vector_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedContainer {
    pub run_id: String,
    pub workflow_name: String,
    pub status: String,
    pub file_id_hex: String,
    pub witness_root_hex: String,
    pub signed: bool,
    pub signer_pubkey_hex: Option<String>,
    pub encryption_mode: String,
    pub event_count: usize,
    pub step_count: usize,
    pub vector_count: usize,
    pub snapshot: WorkflowSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineQueryHit {
    pub vector_id: u64,
    pub distance: f32,
    pub similarity: f32,
    pub run_id: String,
    pub step_id: String,
    pub workflow_name: String,
    pub record_kind: String,
    pub status: String,
    pub content_text: String,
}

/// Writes and freezes an immutable `.rvf` Cognitive Container holding:
/// - All semantic trace vectors in RVF `VEC`/`INDEX` segments (HNSW cosine index)
/// - Full canonical `WorkflowSnapshot` (run, events, steps, hooks, waits, streams, causal edges)
/// - Real `rvf-crypto` SHAKE-256 hash-linked witness chain + root
/// - Optional Ed25519 signature over `(witness_root || snapshot_digest)`
pub fn seal_snapshot_to_rvf(
    snapshot: &WorkflowSnapshot,
    out_path: &Path,
    signing_key: Option<&SigningKey>,
) -> Result<SealedContainerReceipt> {
    if snapshot.encryption != EncryptionEnvelope::Plaintext {
        return Err(BridgeError::UnsupportedEncryptionMode(
            snapshot.encryption.mode_str().to_string(),
        ));
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    if out_path.exists() {
        std::fs::remove_file(out_path)?;
    }

    let dim = snapshot.dimension as u16;
    if dim == 0 {
        return Err(BridgeError::InvalidArgument(
            "snapshot embedding dimension must be > 0".into(),
        ));
    }

    let canonical_snapshot_bytes = serde_json::to_vec(snapshot)?;
    let witness = build_witness_bundle(snapshot, &canonical_snapshot_bytes, signing_key)?;

    let options = RvfOptions {
        dimension: dim,
        metric: DistanceMetric::Cosine,
        ..Default::default()
    };

    let mut store = RvfStore::create(out_path, options)?;

    // Ingest vectors (if the run has trace vectors) with per-vector metadata.
    if !snapshot.vectors.is_empty() {
        let mut vec_slices: Vec<&[f32]> = Vec::with_capacity(snapshot.vectors.len());
        let mut ids: Vec<u64> = Vec::with_capacity(snapshot.vectors.len());
        let mut metas: Vec<VectorMetadata> = Vec::with_capacity(snapshot.vectors.len());

        for rec in &snapshot.vectors {
            if rec.embedding.len() != snapshot.dimension {
                return Err(BridgeError::InvalidArgument(format!(
                    "vector {} dimension mismatch: got {}, expected {}",
                    rec.vector_id,
                    rec.embedding.len(),
                    snapshot.dimension
                )));
            }
            vec_slices.push(rec.embedding.as_slice());
            ids.push(rec.vector_id);
            metas.push(VectorMetadata {
                vector_id: rec.vector_id,
                delete_record: false,
                fields: vec![
                    MetadataEntry {
                        field_id: FIELD_RUN_ID,
                        value: MetadataValue::String(rec.run_id.clone()),
                    },
                    MetadataEntry {
                        field_id: FIELD_STEP_ID,
                        value: MetadataValue::String(rec.step_id.clone()),
                    },
                    MetadataEntry {
                        field_id: FIELD_WORKFLOW_NAME,
                        value: MetadataValue::String(rec.workflow_name.clone()),
                    },
                    MetadataEntry {
                        field_id: FIELD_RECORD_KIND,
                        value: MetadataValue::String(rec.record_kind.clone()),
                    },
                    MetadataEntry {
                        field_id: FIELD_STATUS,
                        value: MetadataValue::String(rec.status.clone()),
                    },
                    MetadataEntry {
                        field_id: FIELD_CONTENT_TEXT,
                        value: MetadataValue::String(rec.content_text.clone()),
                    },
                ],
            });
        }

        store.ingest_batch_with_metadata(&vec_slices, &ids, &metas)?;
    }

    // Store container-level metadata, canonical snapshot, and real SHAKE-256 witness chain.
    store.set_file_metadata(
        META_SCHEMA_VERSION.to_string(),
        MetadataValue::U64(SNAPSHOT_SCHEMA_VERSION),
    )?;
    store.set_file_metadata(
        META_ENCRYPTION_MODE.to_string(),
        MetadataValue::String(snapshot.encryption.mode_str().to_string()),
    )?;
    store.set_file_metadata(
        META_EMBEDDER_ID.to_string(),
        MetadataValue::String(snapshot.embedder_id.clone()),
    )?;
    store.set_file_metadata(
        META_RUN_ID.to_string(),
        MetadataValue::String(snapshot.run.id.clone()),
    )?;
    store.set_file_metadata(
        META_WORKFLOW_NAME.to_string(),
        MetadataValue::String(snapshot.run.name.clone()),
    )?;
    store.set_file_metadata(
        META_RUN_STATUS.to_string(),
        MetadataValue::String(snapshot.run.status.clone()),
    )?;
    store.set_file_metadata(
        META_SNAPSHOT_JSON.to_string(),
        MetadataValue::Bytes(canonical_snapshot_bytes),
    )?;
    store.set_file_metadata(
        META_WITNESS_CHAIN.to_string(),
        MetadataValue::Bytes(witness.chain_bytes.clone()),
    )?;
    store.set_file_metadata(
        META_WITNESS_ROOT.to_string(),
        MetadataValue::Bytes(witness.witness_root.to_vec()),
    )?;

    if let (Some(sig), Some(pk)) = (&witness.signature, &witness.signer_pubkey) {
        store.set_file_metadata(
            META_SIGNATURE.to_string(),
            MetadataValue::Bytes(sig.to_vec()),
        )?;
        store.set_file_metadata(
            META_SIGNER_PUBKEY.to_string(),
            MetadataValue::Bytes(pk.to_vec()),
        )?;
    }

    // Freeze as immutable archive snapshot (guardrail against rvf-runtime 0.5.5 U1/U5a COW compaction caveats).
    store.freeze()?;
    let file_id = *store.file_id();
    store.close()?;

    Ok(SealedContainerReceipt {
        rvf_path: out_path.display().to_string(),
        run_id: snapshot.run.id.clone(),
        workflow_name: snapshot.run.name.clone(),
        status: snapshot.run.status.clone(),
        file_id,
        witness_root: witness.witness_root,
        witness_entries: witness.entry_count,
        signature: witness.signature.map(|s| s.to_vec()),
        signer_pubkey: witness.signer_pubkey.map(|p| p.to_vec()),
        encryption_mode: snapshot.encryption.mode_str().to_string(),
        event_count: snapshot.events.len(),
        step_count: snapshot.steps.len(),
        vector_count: snapshot.vectors.len(),
    })
}

fn require_meta_bytes<'a>(store: &'a RvfStore, key: &str) -> Result<&'a [u8]> {
    match store.get_file_metadata(key) {
        Some(MetadataValue::Bytes(b)) => Ok(b.as_slice()),
        _ => Err(BridgeError::VerificationFailed(format!(
            "missing or invalid bytes metadata key '{key}'"
        ))),
    }
}

fn optional_meta_bytes<'a>(store: &'a RvfStore, key: &str) -> Option<&'a [u8]> {
    match store.get_file_metadata(key) {
        Some(MetadataValue::Bytes(b)) => Some(b.as_slice()),
        _ => None,
    }
}

fn require_meta_string<'a>(store: &'a RvfStore, key: &str) -> Result<&'a str> {
    match store.get_file_metadata(key) {
        Some(MetadataValue::String(s)) => Ok(s.as_str()),
        _ => Err(BridgeError::VerificationFailed(format!(
            "missing or invalid string metadata key '{key}'"
        ))),
    }
}

/// Offline verification of a sealed `.rvf` workflow container (no Postgres required):
/// - Opens the RVF file read-only
/// - Validates schema version and encryption mode
/// - Verifies the `rvf-crypto` SHAKE-256 witness chain and root against the snapshot bytes
/// - Verifies optional Ed25519 signature (and optional pinned expected public key)
/// - Cross-checks that every stored RVF vector matches the witnessed snapshot vectors
pub fn verify_rvf_container(
    rvf_path: &Path,
    expected_pubkey: Option<&[u8; 32]>,
) -> Result<VerifiedContainer> {
    let store = RvfStore::open_readonly(rvf_path)?;

    let schema_ver = match store.get_file_metadata(META_SCHEMA_VERSION) {
        Some(MetadataValue::U64(v)) => *v,
        _ => {
            return Err(BridgeError::VerificationFailed(
                "missing schema_version metadata".into(),
            ))
        }
    };
    if schema_ver != SNAPSHOT_SCHEMA_VERSION {
        return Err(BridgeError::VerificationFailed(format!(
            "unsupported schema_version {schema_ver} (expected {SNAPSHOT_SCHEMA_VERSION})"
        )));
    }

    let encryption_mode = require_meta_string(&store, META_ENCRYPTION_MODE)?.to_string();
    if encryption_mode != "plaintext" {
        return Err(BridgeError::UnsupportedEncryptionMode(encryption_mode));
    }

    let snapshot_bytes = require_meta_bytes(&store, META_SNAPSHOT_JSON)?;
    let witness_chain = require_meta_bytes(&store, META_WITNESS_CHAIN)?;
    let witness_root = require_meta_bytes(&store, META_WITNESS_ROOT)?;
    let signature = optional_meta_bytes(&store, META_SIGNATURE);
    let signer_pubkey = optional_meta_bytes(&store, META_SIGNER_PUBKEY);

    if let Some(expected_pk) = expected_pubkey {
        match signer_pubkey {
            Some(pk) if pk == expected_pk.as_slice() => {}
            Some(_) => {
                return Err(BridgeError::VerificationFailed(
                    "container signer public key does not match expected public key".into(),
                ));
            }
            None => {
                return Err(BridgeError::VerificationFailed(
                    "container is unsigned, but an expected signer public key was required".into(),
                ));
            }
        }
    }

    let snapshot: WorkflowSnapshot = serde_json::from_slice(snapshot_bytes)?;

    let verified_root = verify_witness_bundle(
        &snapshot,
        snapshot_bytes,
        witness_chain,
        witness_root,
        signature,
        signer_pubkey,
    )?;

    // Cross-check RVF vector segment contents against witnessed snapshot vectors.
    let stored_vectors: HashMap<u64, Vec<f32>> = store.read_all_vectors().into_iter().collect();
    if stored_vectors.len() != snapshot.vectors.len() {
        return Err(BridgeError::VerificationFailed(format!(
            "RVF vector count mismatch: store has {}, snapshot witnesses {}",
            stored_vectors.len(),
            snapshot.vectors.len()
        )));
    }
    for rec in &snapshot.vectors {
        let actual = stored_vectors.get(&rec.vector_id).ok_or_else(|| {
            BridgeError::VerificationFailed(format!(
                "missing witnessed vector_id {} in RVF VEC segment",
                rec.vector_id
            ))
        })?;
        if actual.len() != rec.embedding.len()
            || actual
                .iter()
                .zip(rec.embedding.iter())
                .any(|(a, b)| a.to_bits() != b.to_bits())
        {
            return Err(BridgeError::VerificationFailed(format!(
                "vector_id {} payload in RVF VEC segment does not match witnessed embedding",
                rec.vector_id
            )));
        }
    }

    let file_id_hex = hex::encode(store.file_id());

    Ok(VerifiedContainer {
        run_id: snapshot.run.id.clone(),
        workflow_name: snapshot.run.name.clone(),
        status: snapshot.run.status.clone(),
        file_id_hex,
        witness_root_hex: hex::encode(verified_root),
        signed: signature.is_some(),
        signer_pubkey_hex: signer_pubkey.map(hex::encode),
        encryption_mode,
        event_count: snapshot.events.len(),
        step_count: snapshot.steps.len(),
        vector_count: snapshot.vectors.len(),
        snapshot,
    })
}

/// Offline semantic HNSW query over a sealed `.rvf` container (no Postgres required).
pub fn query_rvf_container(
    rvf_path: &Path,
    query_text: &str,
    top_k: usize,
    embedder: Option<&dyn TextEmbedder>,
) -> Result<Vec<OfflineQueryHit>> {
    let store = RvfStore::open_readonly(rvf_path)?;
    let dim = store.dimension() as usize;
    let default_embedder = LocalHashEmbedder::new(dim);
    let active_embedder: &dyn TextEmbedder = embedder.unwrap_or(&default_embedder);

    let query_vec = active_embedder.embed(query_text);
    let qopts = QueryOptions {
        include_metadata: true,
        ..Default::default()
    };

    let results = store.query(&query_vec, top_k.clamp(1, MAX_TOP_K), &qopts)?;

    // Also decode snapshot metadata as fallback map if needed.
    let snapshot_map: HashMap<u64, TraceVectorRecord> =
        if let Some(bytes) = optional_meta_bytes(&store, META_SNAPSHOT_JSON) {
            serde_json::from_slice::<WorkflowSnapshot>(bytes)
                .map(|s| s.vectors.into_iter().map(|v| (v.vector_id, v)).collect())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

    let mut hits = Vec::with_capacity(results.len());
    for res in results {
        let mut run_id = String::new();
        let mut step_id = String::new();
        let mut workflow_name = String::new();
        let mut record_kind = String::new();
        let mut status = String::new();
        let mut content_text = String::new();

        if let Some(entries) = res.metadata {
            for entry in entries {
                if let MetadataValue::String(s) = entry.value {
                    match entry.field_id {
                        FIELD_RUN_ID => run_id = s,
                        FIELD_STEP_ID => step_id = s,
                        FIELD_WORKFLOW_NAME => workflow_name = s,
                        FIELD_RECORD_KIND => record_kind = s,
                        FIELD_STATUS => status = s,
                        FIELD_CONTENT_TEXT => content_text = s,
                        _ => {}
                    }
                }
            }
        } else if let Some(rec) = snapshot_map.get(&res.id) {
            run_id = rec.run_id.clone();
            step_id = rec.step_id.clone();
            workflow_name = rec.workflow_name.clone();
            record_kind = rec.record_kind.clone();
            status = rec.status.clone();
            content_text = rec.content_text.clone();
        }

        hits.push(OfflineQueryHit {
            vector_id: res.id,
            distance: res.distance,
            similarity: 1.0 - res.distance,
            run_id,
            step_id,
            workflow_name,
            record_kind,
            status,
            content_text,
        });
    }

    Ok(hits)
}
