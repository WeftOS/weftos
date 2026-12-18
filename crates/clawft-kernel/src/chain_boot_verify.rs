//! Boot-time verification of a restored `chain.rvf` (post-quantum audit F9,
//! ADR-129).
//!
//! [`ChainManager::load_from_rvf`] checks only that signature footers are
//! present. At boot the node reads its chain file once, parses those bytes
//! and verifies the checkpoint signatures on the same bytes with its own
//! Ed25519 and ML-DSA-65 keys, so the file cannot change between the check
//! and the load.
//!
//! - Before the cutover (no cutover record beside the file and no
//!   `chain`/`pq.cutover` event in it), the checkpoint must verify under the
//!   node's Ed25519 key. A legacy placeholder second footer, or none, is
//!   accepted and reported as [`RestoredCheckpoint::Legacy`].
//! - Past the cutover, the checkpoint must be [`Verdict::Valid`] with
//!   [`PqStatus::Verified`]: Ed25519 and ML-DSA-65 both verify. Anything
//!   else is [`RestoreError::Refused`], and the caller must not fall back to
//!   the unsigned JSON file.
//!
//! The loader ties the checkpoint to the events before it (count, head
//! hash, chain id), so a verified checkpoint vouches for the whole history.

use std::fmt;
use std::path::Path;

use ed25519_dalek::VerifyingKey;
use weftos_pq_sign::{PqStatus, Verdict, mldsa65};

use crate::chain::ChainManager;

/// The node's own keys a restored chain file is checked against.
#[derive(Clone, Copy, Debug, Default)]
pub struct NodeChainKeys<'k> {
    /// The key the node signs its chain with (Ed25519).
    pub ed25519: Option<&'k VerifyingKey>,
    /// The node's ML-DSA-65 key, kept beside the Ed25519 key.
    pub ml_dsa_65: Option<&'k mldsa65::VerifyingKey>,
}

/// How a restored checkpoint that the boot accepted was signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoredCheckpoint {
    /// Ed25519 and ML-DSA-65 both verified under the node's keys.
    PostQuantum,
    /// A file from before the cutover: Ed25519 verified, and the second
    /// footer is the legacy placeholder or absent. Never post-quantum.
    Legacy(PqStatus),
}

/// Why a chain file was not restored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// The file could not be read or parsed. A node that never cut over may
    /// still fall back to its JSON chain.
    Unreadable(String),
    /// The file was read but its checkpoint is not acceptable under the
    /// node's keys, or it is past the cutover and cannot be loaded. Boot
    /// must refuse; never fall back to the unsigned JSON chain.
    Refused(String),
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(m) => write!(f, "chain file unreadable: {m}"),
            Self::Refused(m) => write!(f, "chain checkpoint refused: {m}"),
        }
    }
}

impl std::error::Error for RestoreError {}

/// Read `path` once, load the chain from those bytes and verify their
/// checkpoint signatures under `keys` (see the module docs for the rule).
///
/// # Errors
///
/// [`RestoreError::Unreadable`] when the file cannot be read or parsed
/// before any cutover; [`RestoreError::Refused`] when it is past the cutover
/// and cannot be loaded, or when its checkpoint fails the check.
pub fn restore_verified(
    path: &Path,
    checkpoint_interval: u64,
    keys: NodeChainKeys<'_>,
) -> Result<(ChainManager, RestoredCheckpoint), RestoreError> {
    let data = std::fs::read(path)
        .map_err(|e| RestoreError::Unreadable(format!("read {}: {e}", path.display())))?;
    verify_chain_bytes(&data, path, checkpoint_interval, keys)
}

/// The check [`restore_verified`] makes, on bytes the caller already read
/// from `path` (the cutover record beside `path` is consulted). Used where
/// the bytes must be verified once and then reused, as the user-key
/// rotation does before it re-signs them.
///
/// # Errors
///
/// As [`restore_verified`].
pub fn verify_chain_bytes(
    data: &[u8],
    path: &Path,
    checkpoint_interval: u64,
    keys: NodeChainKeys<'_>,
) -> Result<(ChainManager, RestoredCheckpoint), RestoreError> {
    // A record that exists but cannot be parsed is not "no record".
    let recorded = crate::chain_pq::read_cutover_record(path).map_err(RestoreError::Refused)?;
    let in_file = match crate::chain_pq::cutover_in_file(data) {
        Ok(found) => found,
        Err(e) if recorded.is_some() => return Err(RestoreError::Refused(e)),
        Err(e) => return Err(RestoreError::Unreadable(e)),
    };
    let past_cutover = recorded.is_some() || in_file.is_some();

    let chain =
        ChainManager::load_from_rvf_bytes(data, Some(path), checkpoint_interval).map_err(|e| {
            if past_cutover {
                RestoreError::Refused(e.to_string())
            } else {
                RestoreError::Unreadable(e.to_string())
            }
        })?;

    let verdict = checkpoint_verdict(data, keys, past_cutover)?;
    let accepted = accept(verdict, past_cutover)
        .map_err(|why| RestoreError::Refused(format!("{} {why} ({verdict:?})", path.display())))?;
    Ok((chain, accepted))
}

/// Verify the checkpoint signatures on `data` under the node's keys.
fn checkpoint_verdict(
    data: &[u8],
    keys: NodeChainKeys<'_>,
    past_cutover: bool,
) -> Result<Verdict, RestoreError> {
    let Some(ed) = keys.ed25519 else {
        return Err(RestoreError::Refused(
            "the node has no Ed25519 chain key to verify the restored chain with".into(),
        ));
    };
    let verdict = match keys.ml_dsa_65 {
        Some(ml) => crate::chain_pq::verify_checkpoint(data, ed, ml),
        None if past_cutover => {
            return Err(RestoreError::Refused(
                "the chain is past the ML-DSA-65 cutover and the node's ML-DSA-65 key is unavailable".into(),
            ));
        }
        // Before the cutover a legacy checkpoint never consults the ML-DSA-65
        // key. A throwaway key stands in, so a v2 checkpoint is rejected
        // rather than passed.
        None => {
            let throwaway = mldsa65::SigningKey::try_generate().map_err(|e| {
                RestoreError::Refused(format!("ML-DSA-65 key generation failed: {e}"))
            })?;
            crate::chain_pq::verify_checkpoint(data, ed, throwaway.verifying_key())
        }
    };
    verdict.map_err(RestoreError::Refused)
}

/// Apply the cutover rule to a verdict.
fn accept(verdict: Verdict, past_cutover: bool) -> Result<RestoredCheckpoint, &'static str> {
    match verdict {
        Verdict::Valid(PqStatus::Verified) => Ok(RestoredCheckpoint::PostQuantum),
        _ if past_cutover => Err(
            "is past the ML-DSA-65 cutover and its checkpoint is not Ed25519 + ML-DSA-65 verified under the node keys",
        ),
        Verdict::Valid(status) => Ok(RestoredCheckpoint::Legacy(status)),
        Verdict::Rejected(_) => {
            Err("has a checkpoint that does not verify under the node's Ed25519 key")
        }
    }
}

#[cfg(test)]
#[path = "chain_boot_verify_tests.rs"]
pub(crate) mod tests;
