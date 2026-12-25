//! Durable layout of a live world inside one `.rvf` file.
//!
//! `RvfStore` replaces one file-metadata key atomically, but has no batch write,
//! and it refuses to *read back* a value over 16 MiB that it accepted on write.
//! So the state and the witness chain are written as chunks into the slot the
//! committed head does not point at, and then the single head key is replaced.
//! The head is the commit point: a failure before it leaves the previous state,
//! chain, root and signature intact.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use rvf_crypto::{chain_entry_hash, shake256_256, verify_witness_chain, WITNESS_ENTRY_SIZE};
use rvf_runtime::{MetadataValue, RvfStore};
use serde::{Deserialize, Serialize};

use crate::embedder::LOCAL_HASH_EMBEDDER_ID;
use crate::error::{BridgeError, Result};
use crate::live_types::LiveWorldState;

/// File-metadata key of the committed head record.
pub const LIVE_META_HEAD: &str = "weftos.live_world.head";

/// Layout version written into the head.
pub const LIVE_WORLD_VERSION: u64 = 2;

/// Upper bound on serialized state plus witness chain.
///
/// Both slots and the per-vector records have to fit in `rvf-runtime`'s 256 MiB
/// metadata snapshot, so this leaves half of it for vector records.
pub const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;

/// Size of one stored chunk, well under the 16 MiB read limit.
const CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// File-metadata key of one chunk. `part` is `"state"` or `"chain"`.
pub fn live_chunk_key(slot: u8, part: &str, index: u32) -> String {
    format!("weftos.live_world.slot.{slot}.{part}.{index}")
}

/// The committed head of a live world.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveHead {
    pub version: u64,
    pub slot: u8,
    pub state_chunks: u32,
    pub state_len: u64,
    pub chain_chunks: u32,
    pub chain_len: u64,
    pub state_digest_hex: String,
    pub witness_root_hex: String,
    pub embedder_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signer_pubkey_hex: Option<String>,
}

/// A committed world read back from a store and checked against its head.
pub(crate) struct Loaded {
    pub(crate) slot: u8,
    pub(crate) state: LiveWorldState,
    pub(crate) witness_chain: Vec<u8>,
    pub(crate) witness_root: [u8; 32],
    /// Public key whose signature over this head was verified.
    pub(crate) signer: Option<[u8; 32]>,
}

/// Root of an empty chain is all zeroes; otherwise it is the hash of the tip.
fn chain_tip(chain: &[u8]) -> [u8; 32] {
    match chain.len().checked_sub(WITNESS_ENTRY_SIZE) {
        Some(offset) => chain_entry_hash(&chain[offset..]),
        None => [0u8; 32],
    }
}

fn signing_message(witness_root: &[u8; 32], state_digest: &[u8; 32]) -> [u8; 64] {
    let mut msg = [0u8; 64];
    msg[..32].copy_from_slice(witness_root);
    msg[32..].copy_from_slice(state_digest);
    msg
}

fn write_chunks(store: &mut RvfStore, slot: u8, part: &str, bytes: &[u8]) -> Result<u32> {
    let mut count = 0u32;
    for chunk in bytes.chunks(CHUNK_BYTES) {
        let key = live_chunk_key(slot, part, count);
        let value = MetadataValue::Bytes(chunk.to_vec());
        if store.get_file_metadata(&key) != Some(&value) {
            store.set_file_metadata(key, value)?;
        }
        count += 1;
    }
    Ok(count)
}

/// Writes `state` and `chain` into `slot` and then publishes them with the head.
///
/// `slot` must not be the slot of the currently committed head.
pub(crate) fn write_snapshot(
    store: &mut RvfStore,
    slot: u8,
    state: &[u8],
    chain: &[u8],
    signing_key: Option<&SigningKey>,
) -> Result<()> {
    let witness_root = chain_tip(chain);
    let state_digest = shake256_256(state);
    let state_chunks = write_chunks(store, slot, "state", state)?;
    let chain_chunks = write_chunks(store, slot, "chain", chain)?;

    let signature = signing_key.map(|sk| sk.sign(&signing_message(&witness_root, &state_digest)));
    let head = LiveHead {
        version: LIVE_WORLD_VERSION,
        slot,
        state_chunks,
        state_len: state.len() as u64,
        chain_chunks,
        chain_len: chain.len() as u64,
        state_digest_hex: hex::encode(state_digest),
        witness_root_hex: hex::encode(witness_root),
        embedder_id: LOCAL_HASH_EMBEDDER_ID.to_string(),
        signature_hex: signature.map(|s| hex::encode(s.to_bytes())),
        signer_pubkey_hex: signing_key.map(|sk| hex::encode(sk.verifying_key().to_bytes())),
    };
    store.set_file_metadata(
        LIVE_META_HEAD.to_string(),
        MetadataValue::Bytes(serde_json::to_vec(&head)?),
    )?;
    Ok(())
}

fn corrupt(reason: impl Into<String>) -> BridgeError {
    BridgeError::VerificationFailed(reason.into())
}

fn read_chunks(
    store: &RvfStore,
    slot: u8,
    part: &str,
    count: u32,
    expected_len: u64,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for index in 0..count {
        let key = live_chunk_key(slot, part, index);
        match store.get_file_metadata(&key) {
            Some(MetadataValue::Bytes(chunk)) => out.extend_from_slice(chunk),
            _ => return Err(corrupt(format!("missing live world metadata {key}"))),
        }
    }
    if out.len() as u64 != expected_len {
        return Err(corrupt(format!(
            "live world {part} is {} bytes, head says {expected_len}",
            out.len()
        )));
    }
    Ok(out)
}

fn hex_array<const N: usize>(label: &str, text: &str) -> Result<[u8; N]> {
    hex::decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| corrupt(format!("malformed {label} in live world head")))
}

fn verify_signature(
    head: &LiveHead,
    witness_root: &[u8; 32],
    state_digest: &[u8; 32],
) -> Result<Option<[u8; 32]>> {
    let (signature, pubkey) = match (&head.signature_hex, &head.signer_pubkey_hex) {
        (Some(signature), Some(pubkey)) => (signature, pubkey),
        (None, None) => return Ok(None),
        _ => return Err(corrupt("live world head has only half of its signature")),
    };
    let pubkey: [u8; 32] = hex_array("signer public key", pubkey)?;
    let signature = Signature::from_bytes(&hex_array("signature", signature)?);
    VerifyingKey::from_bytes(&pubkey)
        .and_then(|vk| vk.verify_strict(&signing_message(witness_root, state_digest), &signature))
        .map_err(|e| corrupt(format!("Ed25519 signature check failed: {e}")))?;
    Ok(Some(pubkey))
}

/// Reads the committed world, refusing anything incomplete or altered.
///
/// Never substitutes an empty world for missing metadata.
pub(crate) fn load(store: &RvfStore) -> Result<Loaded> {
    let recovery = store.metadata_recovery();
    if recovery.dropped_generations > 0 || recovery.dropped_records > 0 {
        return Err(corrupt(format!(
            "metadata recovery dropped {} generation(s) and {} record(s); refusing to open a partial world",
            recovery.dropped_generations, recovery.dropped_records
        )));
    }
    let head: LiveHead = match store.get_file_metadata(LIVE_META_HEAD) {
        Some(MetadataValue::Bytes(bytes)) => serde_json::from_slice(bytes)?,
        _ => return Err(corrupt("missing live world head metadata in .rvf file")),
    };
    if head.version != LIVE_WORLD_VERSION || head.slot > 1 {
        return Err(corrupt(format!(
            "unsupported live world layout (version {}, slot {})",
            head.version, head.slot
        )));
    }
    if head.embedder_id != LOCAL_HASH_EMBEDDER_ID {
        return Err(corrupt(format!(
            "live world was written with embedder {}, not {LOCAL_HASH_EMBEDDER_ID}",
            head.embedder_id
        )));
    }

    let state_bytes = read_chunks(store, head.slot, "state", head.state_chunks, head.state_len)?;
    let witness_chain = read_chunks(store, head.slot, "chain", head.chain_chunks, head.chain_len)?;

    let state_digest = shake256_256(&state_bytes);
    if hex::encode(state_digest) != head.state_digest_hex {
        return Err(corrupt("live world state does not match its digest"));
    }
    if !witness_chain.is_empty() {
        verify_witness_chain(&witness_chain)
            .map_err(|e| corrupt(format!("SHAKE-256 witness chain is broken: {e:?}")))?;
    }
    let witness_root = chain_tip(&witness_chain);
    if hex::encode(witness_root) != head.witness_root_hex {
        return Err(corrupt(
            "live world witness root does not match the chain tip",
        ));
    }
    let signer = verify_signature(&head, &witness_root, &state_digest)?;

    Ok(Loaded {
        slot: head.slot,
        state: serde_json::from_slice(&state_bytes)?,
        witness_chain,
        witness_root,
        signer,
    })
}
