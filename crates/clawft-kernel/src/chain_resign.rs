//! Re-signing a chain file's checkpoint under a new Ed25519 key, offline,
//! for `weaver migrate user-key --rotate` (ADR-103 A13, ADR-129).
//!
//! Boot verifies the restored `chain.rvf` with the node's own keys
//! ([`crate::chain_boot_verify`]), so a rotated user key must leave behind a
//! checkpoint the new key verifies. The re-sign keeps every segment byte
//! (events and checkpoint) and replaces only the signature footers:
//!
//! - the file must first pass the boot check under the **old** keys; a file
//!   it refuses is never re-signed;
//! - a post-quantum checkpoint gets a new Ed25519 footer and a fresh
//!   ML-DSA-65 footer from the node's existing ML-DSA-65 key;
//! - a legacy (pre-cutover) checkpoint gets a new Ed25519 footer and keeps
//!   whatever followed the old one (the legacy placeholder, or nothing), so
//!   it stays exactly as legacy as before;
//! - the result must pass the boot check under the **new** keys with the
//!   same outcome, or nothing is written.

use std::path::Path;

use ed25519_dalek::{SigningKey, VerifyingKey};
use rvf_crypto::{encode_signature_footer, sign_segment};
use rvf_wire::read_segment;
use weftos_pq_sign::mldsa65;

use crate::chain_boot_verify::{
    NodeChainKeys, RestoreError, RestoredCheckpoint, verify_chain_bytes,
};

/// The keys a rotation re-signs with.
#[derive(Clone, Copy, Debug)]
pub struct ResignKeys<'k> {
    /// Public half of the key the checkpoint is signed with now.
    pub old_ed25519: &'k VerifyingKey,
    /// The key that will sign the chain after the rotation.
    pub new_ed25519: &'k SigningKey,
    /// The node's ML-DSA-65 key, unchanged by the rotation. Required once the
    /// chain is past the cutover.
    pub ml_dsa_65: Option<&'k mldsa65::SigningKey>,
}

/// What the re-sign has to do to a chain file.
#[derive(Debug)]
pub enum ResignPlan {
    /// The checkpoint already verifies under the new key: a rotation that
    /// was interrupted after the re-sign is being finished.
    AlreadyResigned(RestoredCheckpoint),
    /// Replace the file's bytes `original` (verified under the old key) with
    /// `resigned` (verified under the new key).
    Rewrite {
        /// The bytes read and verified under the old key.
        original: Vec<u8>,
        /// The same segments under new footers.
        resigned: Vec<u8>,
        /// How the checkpoint is signed (unchanged by the re-sign).
        signed: RestoredCheckpoint,
    },
}

fn node_keys<'k>(ed: &'k VerifyingKey, ml: Option<&'k mldsa65::VerifyingKey>) -> NodeChainKeys<'k> {
    NodeChainKeys {
        ed25519: Some(ed),
        ml_dsa_65: ml,
    }
}

/// Read `path` once and work out the re-sign. Writes nothing.
///
/// # Errors
///
/// [`RestoreError`] from the boot check when the file does not verify under
/// the old keys (tampered, foreign, unreadable, or past the cutover without
/// the ML-DSA-65 key), or [`RestoreError::Refused`] when the re-signed bytes
/// would not pass the boot check under the new keys.
pub fn plan_resign(
    path: &Path,
    checkpoint_interval: u64,
    keys: ResignKeys<'_>,
) -> Result<ResignPlan, RestoreError> {
    let data = std::fs::read(path)
        .map_err(|e| RestoreError::Unreadable(format!("read {}: {e}", path.display())))?;
    let ml_vk = keys.ml_dsa_65.map(mldsa65::SigningKey::verifying_key);
    let new_vk = keys.new_ed25519.verifying_key();
    if let Ok((_, signed)) =
        verify_chain_bytes(&data, path, checkpoint_interval, node_keys(&new_vk, ml_vk))
    {
        return Ok(ResignPlan::AlreadyResigned(signed));
    }
    let (_, signed) = verify_chain_bytes(
        &data,
        path,
        checkpoint_interval,
        node_keys(keys.old_ed25519, ml_vk),
    )?;
    let resigned = resign_bytes(&data, signed, keys).map_err(RestoreError::Refused)?;
    match verify_chain_bytes(
        &resigned,
        path,
        checkpoint_interval,
        node_keys(&new_vk, ml_vk),
    ) {
        Ok((_, again)) if again == signed => Ok(ResignPlan::Rewrite {
            original: data,
            resigned,
            signed,
        }),
        Ok((_, again)) => Err(RestoreError::Refused(format!(
            "re-signed {} verifies as {again:?}, not {signed:?}; nothing written",
            path.display()
        ))),
        Err(e) => Err(RestoreError::Refused(format!(
            "re-signed {} does not verify under the new key ({e}); nothing written",
            path.display()
        ))),
    }
}

/// `data` with its checkpoint footers replaced (see the module docs).
fn resign_bytes(
    data: &[u8],
    signed: RestoredCheckpoint,
    keys: ResignKeys<'_>,
) -> Result<Vec<u8>, String> {
    let crate::chain_pq::Layout { cp_start, cp_end } = crate::chain_pq::locate_checkpoint(data)?;
    let segment = &data[cp_start..cp_end];
    let (header, payload) =
        read_segment(segment).map_err(|e| format!("re-read checkpoint segment: {e}"))?;
    let mut out = data[..cp_end].to_vec();
    out.extend_from_slice(&encode_signature_footer(&sign_segment(
        &header,
        payload,
        keys.new_ed25519,
    )));
    match signed {
        RestoredCheckpoint::PostQuantum => {
            let ml = keys
                .ml_dsa_65
                .ok_or("the checkpoint is post-quantum and no ML-DSA-65 key was given")?;
            let footer = crate::chain_pq::ml_dsa_checkpoint_footer(segment, ml)
                .map_err(|e| format!("ML-DSA-65 checkpoint signature: {e}"))?;
            out.extend_from_slice(&encode_signature_footer(&footer));
        }
        RestoredCheckpoint::Legacy(_) => {
            let (_, after_ed) = crate::chain_pq::footer_at(data, cp_end)
                .ok_or("no Ed25519 footer after the checkpoint")?;
            out.extend_from_slice(&data[after_ed..]);
        }
    }
    Ok(out)
}

/// Apply a [`ResignPlan::Rewrite`]: keep `original` at `backup` (written
/// once, never overwritten with other bytes), then replace `path` with
/// `resigned`. Both writes are atomic and durable. Call with the chain lock
/// held.
///
/// # Errors
///
/// `AlreadyExists` when `backup` holds other bytes, `InvalidData` when `path`
/// changed since it was planned, or the I/O failure.
pub fn commit_resign(
    path: &Path,
    backup: &Path,
    original: &[u8],
    resigned: &[u8],
) -> std::io::Result<()> {
    match std::fs::read(backup) {
        Ok(kept) if kept == original => {}
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "{} already holds another chain; move it away and run again",
                    backup.display()
                ),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            crate::chain::write_file_atomic(backup, original)?
        }
        Err(e) => return Err(e),
    }
    if std::fs::read(path)? != original {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{} changed after it was verified; nothing re-signed",
                path.display()
            ),
        ));
    }
    crate::chain::write_file_atomic(path, resigned)
}

#[cfg(test)]
#[path = "chain_resign_tests.rs"]
mod tests;
