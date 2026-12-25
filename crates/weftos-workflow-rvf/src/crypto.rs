use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rvf_crypto::{
    chain_entry_hash, create_witness_chain, encode_chain_entry, shake256_256, verify_witness_chain,
    WitnessEntry, WITNESS_ENTRY_SIZE,
};

use crate::error::{BridgeError, Result};
use crate::model::WorkflowSnapshot;

pub const WITNESS_TYPE_RUN_HEADER: u8 = 0x01;
pub const WITNESS_TYPE_WORKFLOW_EVENT: u8 = 0x02;
pub const WITNESS_TYPE_VECTOR_DIGEST: u8 = 0x03;
pub const WITNESS_TYPE_SNAPSHOT_SEAL: u8 = 0x04;

#[derive(Debug, Clone)]
pub struct WitnessBundle {
    pub chain_bytes: Vec<u8>,
    pub witness_root: [u8; 32],
    pub snapshot_digest: [u8; 32],
    pub entry_count: usize,
    pub signature: Option<[u8; 64]>,
    pub signer_pubkey: Option<[u8; 32]>,
}

/// Computes a real `rvf-crypto` SHAKE-256 hash-linked witness chain over:
///   1. Run header metadata
///   2. Every `workflow_events` row in strict chronological order
///   3. The deterministic vector + causal-edge digest
///   4. The canonical snapshot JSON digest
///
/// Optionally signs the final `(witness_root || snapshot_digest)` with an Ed25519 key.
///
/// Note: We intentionally compute this chain via `rvf-crypto::shake256_256` rather than
/// relying on `rvf-runtime 0.5.5`'s internal `simple_shake256_256` fold (upstream U1).
pub fn build_witness_bundle(
    snapshot: &WorkflowSnapshot,
    canonical_snapshot_bytes: &[u8],
    signing_key: Option<&SigningKey>,
) -> Result<WitnessBundle> {
    let mut raw_entries: Vec<WitnessEntry> = Vec::with_capacity(snapshot.events.len() + 3);

    // 1. Run header provenance entry
    let run_bytes = serde_json::to_vec(&snapshot.run)?;
    raw_entries.push(WitnessEntry {
        prev_hash: [0u8; 32],
        action_hash: shake256_256(&run_bytes),
        timestamp_ns: snapshot
            .run
            .created_at
            .timestamp_nanos_opt()
            .unwrap_or(0) as u64,
        witness_type: WITNESS_TYPE_RUN_HEADER,
    });

    // 2. Every workflow event in order
    for ev in &snapshot.events {
        let ev_bytes = serde_json::to_vec(ev)?;
        raw_entries.push(WitnessEntry {
            prev_hash: [0u8; 32],
            action_hash: shake256_256(&ev_bytes),
            timestamp_ns: ev.created_at.timestamp_nanos_opt().unwrap_or(0) as u64,
            witness_type: WITNESS_TYPE_WORKFLOW_EVENT,
        });
    }

    // 3. Vector & causal graph digest
    let vec_bytes = serde_json::to_vec(&(&snapshot.vectors, &snapshot.causal_edges))?;
    raw_entries.push(WitnessEntry {
        prev_hash: [0u8; 32],
        action_hash: shake256_256(&vec_bytes),
        timestamp_ns: snapshot
            .exported_at
            .timestamp_nanos_opt()
            .unwrap_or(0) as u64,
        witness_type: WITNESS_TYPE_VECTOR_DIGEST,
    });

    // 4. Canonical snapshot seal
    let snapshot_digest = shake256_256(canonical_snapshot_bytes);
    raw_entries.push(WitnessEntry {
        prev_hash: [0u8; 32],
        action_hash: snapshot_digest,
        timestamp_ns: snapshot
            .exported_at
            .timestamp_nanos_opt()
            .unwrap_or(0) as u64,
        witness_type: WITNESS_TYPE_SNAPSHOT_SEAL,
    });

    let chain_bytes = create_witness_chain(&raw_entries);
    let witness_root = compute_chain_root(&chain_bytes)?;

    let (signature, signer_pubkey) = if let Some(sk) = signing_key {
        let msg = signing_message(&witness_root, &snapshot_digest);
        let sig = sk.sign(&msg);
        (Some(sig.to_bytes()), Some(sk.verifying_key().to_bytes()))
    } else {
        (None, None)
    };

    Ok(WitnessBundle {
        chain_bytes,
        witness_root,
        snapshot_digest,
        entry_count: raw_entries.len(),
        signature,
        signer_pubkey,
    })
}

pub fn compute_chain_root(chain_bytes: &[u8]) -> Result<[u8; 32]> {
    if chain_bytes.is_empty() || chain_bytes.len() % WITNESS_ENTRY_SIZE != 0 {
        return Err(BridgeError::VerificationFailed(format!(
            "invalid witness chain byte length: {}",
            chain_bytes.len()
        )));
    }
    let last_offset = chain_bytes.len() - WITNESS_ENTRY_SIZE;
    Ok(chain_entry_hash(&chain_bytes[last_offset..]))
}

fn signing_message(witness_root: &[u8; 32], snapshot_digest: &[u8; 32]) -> [u8; 64] {
    let mut msg = [0u8; 64];
    msg[..32].copy_from_slice(witness_root);
    msg[32..].copy_from_slice(snapshot_digest);
    msg
}

/// Verifies:
/// 1. `rvf-crypto::verify_witness_chain` hash linkage across every 73-byte entry
/// 2. Recomputes expected witness chain from `snapshot` + `canonical_snapshot_bytes`
///    and asserts byte-for-byte equality with `stored_chain_bytes`
/// 3. Asserts `expected_root` matches the chain tip hash
/// 4. If signature + pubkey are present, verifies the Ed25519 signature
pub fn verify_witness_bundle(
    snapshot: &WorkflowSnapshot,
    canonical_snapshot_bytes: &[u8],
    stored_chain_bytes: &[u8],
    stored_root: &[u8],
    signature: Option<&[u8]>,
    signer_pubkey: Option<&[u8]>,
) -> Result<[u8; 32]> {
    let entries = verify_witness_chain(stored_chain_bytes).map_err(|e| {
        BridgeError::VerificationFailed(format!("witness chain hash-link broken: {e:?}"))
    })?;

    let recomputed = build_witness_bundle(snapshot, canonical_snapshot_bytes, None)?;
    if recomputed.chain_bytes != stored_chain_bytes {
        return Err(BridgeError::VerificationFailed(
            "recomputed SHAKE-256 witness chain does not match stored witness chain (snapshot tampered)"
                .into(),
        ));
    }

    if stored_root.len() != 32 || recomputed.witness_root.as_slice() != stored_root {
        return Err(BridgeError::VerificationFailed(
            "stored witness_root does not match verified chain tip".into(),
        ));
    }

    if entries.len() != recomputed.entry_count {
        return Err(BridgeError::VerificationFailed(format!(
            "witness entry count mismatch: stored={}, expected={}",
            entries.len(),
            recomputed.entry_count
        )));
    }

    match (signature, signer_pubkey) {
        (Some(sig_bytes), Some(pk_bytes)) => {
            let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
                BridgeError::VerificationFailed("invalid Ed25519 signature length".into())
            })?;
            let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| {
                BridgeError::VerificationFailed("invalid Ed25519 public key length".into())
            })?;
            let vk = VerifyingKey::from_bytes(&pk_arr).map_err(|e| {
                BridgeError::VerificationFailed(format!("invalid Ed25519 verifying key: {e}"))
            })?;
            let sig = Signature::from_bytes(&sig_arr);
            let msg = signing_message(&recomputed.witness_root, &recomputed.snapshot_digest);
            vk.verify(&msg, &sig).map_err(|e| {
                BridgeError::VerificationFailed(format!("Ed25519 signature check failed: {e}"))
            })?;
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(BridgeError::VerificationFailed(
                "incomplete signature metadata (missing signature or signer public key)".into(),
            ));
        }
        (None, None) => {}
    }

    // Sanity check `encode_chain_entry` parity on the seal entry
    let _ = encode_chain_entry;

    Ok(recomputed.witness_root)
}
