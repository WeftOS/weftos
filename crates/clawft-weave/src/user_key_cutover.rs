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
//!   nothing;
//! * key files are read by path; only a short fingerprint of the ML-DSA-65
//!   public key is ever shown.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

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

#[cfg(all(test, unix))]
#[path = "user_key_cutover_tests.rs"]
mod tests;
