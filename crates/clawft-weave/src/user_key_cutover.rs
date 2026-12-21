//! `weaver identity cutover user`: the one-time ML-DSA-65 cutover of the user
//! key (ADR-103 A13, audit F6).
//!
//! The cutover is a key rotation whose record is version 2: the new Ed25519
//! key signs with the old one as before, and the ML-DSA-65 key the daemon
//! already holds for the user chain is bound inside the Ed25519-signed body
//! and proves possession. After it an Ed25519-only rotation is a downgrade
//! and is refused. Everything else (the offline requirement, the chain
//! re-sign, the crash-safe steps) is [`crate::user_key_rotate`].
//!
//! Safeguards:
//!
//! * nothing is written unless the caller passes [`Confirm::Yes`]; the dry
//!   run returns a [`CutoverPlan`] listing what a confirmed run would sign
//!   and change;
//! * the verb refuses unless the user chain's ML-DSA-65 key exists (it never
//!   generates one), and, for an identity that already cut over, unless the
//!   history binds that same key;
//! * a second run reports [`RotateOutcome::AlreadyCutOver`] and writes
//!   nothing: the check runs before the chain lock is taken, so even the pid
//!   recorded in `chain/chain.lock` is left alone;
//! * key files are read by path; only a short fingerprint of the ML-DSA-65
//!   public key is ever shown.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clawft_kernel::chain_storage::{ChainLock, ChainLockError};
use clawft_kernel::project_identity::{RotationError, RotationLog, UserKeyHistory};
use clawft_kernel::user_key_rotation::mldsa65_fingerprint;
use weftos_pq_sign::mldsa65;

use crate::user_key::resolve_user_key;
use crate::user_key_rotate::{Handover, RotateError, RotateOutcome, rotate_user_key_with};

/// Whether the caller confirmed a change. There is no implicit default: a
/// caller that does not say [`Confirm::Yes`] gets a dry run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirm {
    /// Show what would be signed and changed; write nothing.
    DryRun,
    /// Perform the cutover.
    Yes,
}

/// What a confirmed cutover would sign and change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CutoverPlan {
    /// `key_id` of the user key being retired.
    pub old_key_id: String,
    /// Sequence of the record.
    pub seq: u64,
    /// The rotation point the record would carry.
    pub rotated_at: DateTime<Utc>,
    /// Fingerprint of the ML-DSA-65 public key the record would bind.
    pub mldsa65_fingerprint: String,
    /// File that key is read from (by path; never printed).
    pub mldsa65_key_file: PathBuf,
    /// The rotation log the record would be appended to.
    pub log_file: PathBuf,
    /// Where the new Ed25519 seed is staged before it becomes `user.key`.
    pub staged_key: PathBuf,
    /// Where the retired `user.key` would be kept, if there is one.
    pub retire_to: Option<PathBuf>,
    /// The user chain file that would be re-signed and where its original is kept.
    pub chain_resign: Option<(PathBuf, PathBuf)>,
}

/// Cut the user key under `home` over to ML-DSA-65.
///
/// # Errors
///
/// [`RotateError::NoPqKey`] when the user chain has no ML-DSA-65 key,
/// [`RotateError::Log`] when the history binds a different ML-DSA-65 key than
/// the one held, plus everything [`crate::user_key_rotate::rotate_user_key`]
/// refuses (a running daemon, a chain that does not verify).
pub fn cutover_user_key(
    home: &Path,
    manifests_dir: &Path,
    confirm: Confirm,
    now: DateTime<Utc>,
) -> Result<RotateOutcome, RotateError> {
    rotate_user_key_with(home, manifests_dir, Handover::PqCutover, confirm == Confirm::DryRun, now)
}

/// Turn a refused chain lock into the refusal the operator reads: the daemon
/// still holds the chain. [`ChainLockError`] is a Rust enum whose messages
/// advise starting a kernel (`--new-chain`), which is the wrong advice here,
/// so a held lock is re-described by [`ChainLock::probe`].
pub(crate) fn lock_refusal(checkpoint: &Path) -> impl Fn(ChainLockError) -> RotateError + '_ {
    move |e| match e {
        ChainLockError::InUse(_) | ChainLockError::SelfHeld(_) => RotateError::DaemonRunning(
            ChainLock::probe(checkpoint)
                .err()
                .unwrap_or_else(|| format!("chain {} is in use by another kernel", checkpoint.display())),
        ),
        ChainLockError::Other(why) => RotateError::Chain(why),
    }
}

/// What the files alone say about a cutover, answered before anything is
/// locked: `Some` when the identity already cut over (and the held ML-DSA-65
/// key is the one its history binds) or when the verb asked is a downgrade of
/// one that did. A run that ends here changes nothing on disk, not even the
/// pid in `chain/chain.lock`.
///
/// A history that does not end at the key in use (a half-finished rotation)
/// is not settled: the locked path in [`crate::user_key_rotate`] finishes it.
pub(crate) fn settled_before_lock(
    home: &Path,
    manifests_dir: &Path,
    handover: Handover,
    held: Option<&mldsa65::SigningKey>,
) -> Result<Option<RotateOutcome>, RotateError> {
    let Ok((key, _)) = resolve_user_key(home, false) else { return Ok(None) };
    let old_pk = key.verifying_key().to_bytes();
    let log = RotationLog::new(manifests_dir);
    let Ok(history) = log.history(&old_pk) else { return Ok(None) };
    already_cut_over(&log, &history, &old_pk, handover, held)
}

/// The refusal or "already cut over" outcome for a history that records a
/// cutover; `None` for one that does not.
pub(crate) fn already_cut_over(
    log: &RotationLog,
    history: &UserKeyHistory,
    key: &[u8; 32],
    handover: Handover,
    held: Option<&mldsa65::SigningKey>,
) -> Result<Option<RotateOutcome>, RotateError> {
    let Some(cutover_at) = history.cutover_at() else { return Ok(None) };
    match (handover, held) {
        (Handover::Classical, _) => Err(RotationError::Downgrade { seq: log.read()?.last().map_or(1, |r| r.seq + 1) }.into()),
        (Handover::PqCutover, Some(held)) => {
            history.check_held_mldsa65(held.verifying_key())?;
            Ok(Some(RotateOutcome::AlreadyCutOver {
                key_id: clawft_types::project::cert::key_id(key),
                cutover_at,
                mldsa65_fingerprint: mldsa65_fingerprint(held.verifying_key()),
            }))
        }
        (Handover::PqCutover, None) => Ok(None),
    }
}

/// A warning for the operator when the user's identity journal is missing.
///
/// A home whose daemon never wrote one is fine, but on a real install a
/// missing journal makes the daemon refuse to issue or verify after the
/// rotation until it is repaired, so the dry run says so. Never a refusal:
/// the verb does not read the journal.
pub fn journal_warning(manifests_dir: &Path) -> Option<String> {
    let journal = manifests_dir.join(clawft_kernel::project_identity::JOURNAL_FILE);
    std::fs::symlink_metadata(&journal).is_err().then(|| {
        format!(
            "WARNING: no identity journal at {}. If this install has used one, the daemon will \
             refuse to issue or verify after the rotation until it is repaired \
             (project.identity.repair); check that the file is present before running with --yes. \
             A home that never had a journal is fine.",
            journal.display()
        )
    })
}

#[cfg(all(test, unix))]
#[path = "user_key_cutover_tests.rs"]
mod tests;
