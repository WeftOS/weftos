//! `weaver migrate user-key --rotate`: replace the user key and keep
//! verifying what the old one sealed (ADR-103 A13).
//!
//! Offline: the user daemon must be stopped (the user chain's lock is held
//! for the whole rotation), because it holds the old key in memory and would
//! go on signing with it. Boot verifies the user chain's `chain.rvf` with the
//! key it signs with (ADR-129), so the rotation re-signs that checkpoint
//! before it swaps the key. Before anything is written the chain must verify
//! under the key in use; a chain it does not verify (tampered, foreign, or
//! past the ML-DSA-65 cutover with no ML-DSA-65 key) refuses the rotation.
//! Steps, each idempotent so a crash is finished by running the verb again:
//!
//! 1. the new seed is written to `user.key.next` (0600);
//! 2. a dual-signed [`RotationRecord`] is appended to the rotation log in the
//!    manifest store (`user-key-rotations.jsonl`);
//! 3. the user chain is re-signed: the old `chain.rvf` is kept as
//!    `chain.rvf.pre-rotate-<seq>`, then the file is replaced by the same
//!    segments under the new Ed25519 key and the node's existing ML-DSA-65
//!    key (a pre-cutover file stays legacy). An ML-DSA-65 key that lives
//!    only beside `chain.key` is copied to `user.mldsa65` first, where the
//!    daemon looks once `user.key` exists;
//! 4. the old `user.key` is moved to `user.key.retired-<seq>` (0600; never
//!    deleted by code: delete it yourself once you are satisfied) and
//!    `user.key.next` becomes `user.key`.
//!
//! A crash after step 3 and before step 4 leaves a chain only the staged key
//! verifies: the daemon refuses to boot until the verb is run again (or the
//! backup is put back). There is no point at which neither key verifies.
//!
//! The daemon appends the record to the user chain (`user.key.rotated`) the
//! next time it builds its certificate environment. A user key that lives
//! only in the migrated `chain.key` is rotated by writing a new `user.key`,
//! which the chain loader prefers; `chain.key` stays untouched.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clawft_kernel::chain_resign::{ResignKeys, ResignPlan, commit_resign, plan_resign};
use clawft_kernel::project_identity::{RotationError, RotationLog, RotationRecord};
use clawft_kernel::user_key_rotation::mldsa65_fingerprint;
use clawft_types::config::chain_paths::user_key_path;
use clawft_types::project::canon::{hex_decode, hex_encode};
use ed25519_dalek::{SigningKey, VerifyingKey};
use rand::RngCore;
use rand::rngs::OsRng;
use weftos_pq_sign::mldsa65;

use crate::user_key::{UserKeyError, chain_key_path, read_seed, resolve_user_key};
pub use crate::user_key_cutover::CutoverPlan;

/// Suffix of the staged new key.
pub const NEXT_SUFFIX: &str = "next";

/// What a rotation did or would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RotateOutcome {
    /// Dry run.
    WouldRotate {
        /// `key_id` of the key in use.
        old_key_id: String,
    },
    /// Dry run of the PQ cutover: what a confirmed run would sign and change.
    WouldCutOver(Box<CutoverPlan>),
    /// The identity already carries an ML-DSA-65 cutover record; nothing was done.
    AlreadyCutOver {
        /// `key_id` of the user key in use.
        key_id: String,
        /// The cutover record's rotation point.
        cutover_at: DateTime<Utc>,
        /// Fingerprint of the ML-DSA-65 key the history binds (and the daemon holds).
        mldsa65_fingerprint: String,
    },
    /// Rotated (or a half-finished rotation was completed).
    Rotated {
        /// The record's sequence.
        seq: u64,
        /// `key_id` retired.
        old_key_id: String,
        /// `key_id` now in use.
        new_key_id: String,
        /// Where the retired private key was kept, if it was a `user.key`.
        retired: Option<PathBuf>,
        /// `chain.key` still holds the retired key: the chain loader prefers
        /// `user.key`, but the old secret remains on disk there.
        chain_key_is_old: bool,
        /// Where the user chain as the old key signed it was kept, when the
        /// rotation re-signed it.
        chain_backup: Option<PathBuf>,
    },
}

/// Why a rotation was refused.
#[derive(Debug, thiserror::Error)]
pub enum RotateError {
    /// Key file problem.
    #[error(transparent)]
    Key(#[from] UserKeyError),
    /// A cutover needs the ML-DSA-65 key the daemon signs the user chain with.
    #[error("no ML-DSA-65 key for the user chain at {0} (or beside chain.key); start the user daemon once so it creates one, then run this again")]
    NoPqKey(String),
    /// ML-DSA-65 signing failed (operating system RNG).
    #[error("ML-DSA-65 signing failed: {0}")]
    PqSign(String),
    /// The user daemon holds the chain.
    #[error("{0}; stop the user daemon first (it keeps the old key in memory)")]
    DaemonRunning(String),
    /// The rotation log refused the record.
    #[error(transparent)]
    Log(#[from] clawft_kernel::project_identity::RotationError),
    /// The user chain cannot be carried over to the new key.
    #[error("user chain: {0}; the key was not rotated past this point")]
    Chain(String),
    /// Filesystem failure.
    #[error("{path}: {source}")]
    Io {
        /// File involved.
        path: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> RotateError + '_ {
    move |source| RotateError::Io { path: path.display().to_string(), source }
}

fn pk(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

fn write_new(path: &Path, seed: &[u8; 32]) -> Result<(), RotateError> {
    clawft_kernel::project_identity::write_private_atomic(path, seed, false)
        .map_err(|e| RotateError::Io { path: path.display().to_string(), source: std::io::Error::other(e.to_string()) })
}

/// Does `chain.key` still hold the key whose public half is `old_pubkey` (hex)?
fn chain_key_matches(home: &Path, old_pubkey: &str) -> bool {
    read_seed(&chain_key_path(home)).is_ok_and(|s| hex_encode(&pk(&s)) == old_pubkey)
}

/// Events per checkpoint for the throwaway chain the verifier builds; the
/// value does not affect what verifies.
const CHECKPOINT_INTERVAL: u64 = 1000;

/// The user chain's re-sign, worked out before anything is written.
struct ChainStep {
    rvf: PathBuf,
    plan: ResignPlan,
    /// The node's ML-DSA-65 key must be copied here (it lives only beside
    /// `chain.key`, and the daemon looks beside `user.key`).
    carry_pq: Option<(PathBuf, mldsa65::SigningKey)>,
}

/// The node's ML-DSA-65 key for the user chain, and where it must be copied
/// so the daemon finds it once `user.key` exists.
fn user_pq_key(home: &Path) -> Result<(Option<mldsa65::SigningKey>, Option<PathBuf>), RotateError> {
    let load = |p: &Path| {
        weftos_pq_sign::keyfile::load(p).map_err(|e| RotateError::Chain(format!("ML-DSA-65 key {}: {e}", p.display())))
    };
    let after = clawft_kernel::chain_pq::pq_key_path_for(&user_key_path(home));
    if std::fs::symlink_metadata(&after).is_ok() {
        return Ok((Some(load(&after)?), None));
    }
    let before = clawft_kernel::chain_pq::pq_key_path_for(&chain_key_path(home));
    if std::fs::symlink_metadata(&before).is_ok() {
        return Ok((Some(load(&before)?), Some(after)));
    }
    Ok((None, None))
}

/// Verify the user chain under `old` and prepare it under `new`. `None` when
/// there is no `chain.rvf`. Writes nothing.
fn plan_chain(home: &Path, old: &VerifyingKey, new: &SigningKey) -> Result<Option<ChainStep>, RotateError> {
    let rvf = clawft_types::runtime_paths::user_chain_checkpoint(home).with_extension("rvf");
    if std::fs::symlink_metadata(&rvf).is_err() {
        return Ok(None);
    }
    let (pq, carry_to) = user_pq_key(home)?;
    let keys = ResignKeys { old_ed25519: old, new_ed25519: new, ml_dsa_65: pq.as_ref() };
    // The boot check under the key in use, or the check of the re-signed
    // bytes under the new key, refused it.
    let plan = plan_resign(&rvf, CHECKPOINT_INTERVAL, keys)
        .map_err(|e| RotateError::Chain(format!("{} is not re-signed: {e}", rvf.display())))?;
    Ok(Some(ChainStep { rvf, plan, carry_pq: carry_to.zip(pq) }))
}

/// `<chain dir>/chain.rvf.pre-rotate-<seq>`.
fn chain_backup_path(rvf: &Path, seq: u64) -> PathBuf {
    rvf.with_file_name(format!("chain.rvf.pre-rotate-{seq}"))
}

/// Apply a planned re-sign. Returns the backup of the old file, if one exists.
fn commit_chain(step: Option<ChainStep>, seq: u64) -> Result<Option<PathBuf>, RotateError> {
    let Some(ChainStep { rvf, plan, carry_pq }) = step else { return Ok(None) };
    if let Some((to, key)) = carry_pq {
        weftos_pq_sign::keyfile::save_new(&to, &key)
            .map_err(|e| RotateError::Chain(format!("copy the ML-DSA-65 key to {}: {e}", to.display())))?;
    }
    let backup = chain_backup_path(&rvf, seq);
    if let ResignPlan::Rewrite { original, resigned, .. } = plan {
        commit_resign(&rvf, &backup, &original, &resigned).map_err(io(&rvf))?;
    }
    Ok(Some(backup).filter(|p| p.exists()))
}

/// How the handover record is signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handover {
    /// Ed25519 by both keys (refused once the identity has cut over).
    Classical,
    /// The identity's one-time ML-DSA-65 cutover record (`user_key_cutover`).
    PqCutover,
}

/// Rotate the user key under `home`, recording the handover in
/// `manifests_dir` and re-signing the user chain under the new key.
///
/// The record is Ed25519-only; after the identity's ML-DSA-65 cutover this is
/// refused as a downgrade.
pub fn rotate_user_key(
    home: &Path,
    manifests_dir: &Path,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<RotateOutcome, RotateError> {
    rotate_user_key_with(home, manifests_dir, Handover::Classical, dry_run, now)
}

/// The retired-key path of a record.
fn retired_path(user: &Path, seq: u64) -> PathBuf {
    user.with_file_name(format!("user.key.retired-{seq}"))
}

/// [`rotate_user_key`] with the signing of the record chosen by `handover`.
pub(crate) fn rotate_user_key_with(
    home: &Path,
    manifests_dir: &Path,
    handover: Handover,
    dry_run: bool,
    now: DateTime<Utc>,
) -> Result<RotateOutcome, RotateError> {
    // The ML-DSA-65 key a cutover binds: refuse before touching anything (the
    // chain lock included) when there is none; it is never generated here.
    let (held, carry_to) = match handover {
        Handover::Classical => (None, None),
        Handover::PqCutover => {
            let (key, carry) = user_pq_key(home)?;
            let missing = || clawft_kernel::chain_pq::pq_key_path_for(&user_key_path(home)).display().to_string();
            (Some(key.ok_or_else(|| RotateError::NoPqKey(missing()))?), carry)
        }
    };
    let ckpt = clawft_types::runtime_paths::user_chain_checkpoint(home);
    // Hold the chain lock through the whole swap (not just probe it): a
    // daemon cannot start between the check and the key replacement. With no
    // chain directory no daemon has ever run here, so there is nothing to hold.
    let _lock = if dry_run || !ckpt.parent().is_some_and(Path::exists) {
        clawft_kernel::chain_storage::ChainLock::probe(&ckpt).map_err(RotateError::DaemonRunning)?;
        None
    } else {
        Some(
            clawft_kernel::chain_storage::ChainLock::try_acquire(&ckpt)
                .map_err(|e| RotateError::DaemonRunning(format!("{e:?}")))?,
        )
    };
    let user = user_key_path(home);
    let next = user.with_file_name(format!("user.key.{NEXT_SUFFIX}"));
    let log = RotationLog::new(manifests_dir);
    // Crash window: the record is appended, but `user.key.next` never became
    // `user.key` (the old `user.key` was moved aside, or there never was one
    // because the key lived in `chain.key`). Finish the chain and the swap.
    if std::fs::symlink_metadata(&user).is_err()
        && std::fs::symlink_metadata(&next).is_ok()
        && let Some(last) = log.read()?.last().cloned()
    {
        let seed = read_seed(&next)?;
        if last.new_pubkey == hex_encode(&pk(&seed)) {
            require_matching_kind(handover, &last)?;
            let old = hex_decode::<32>(&last.old_pubkey)
                .and_then(|b| VerifyingKey::from_bytes(&b).ok())
                .ok_or_else(|| RotateError::Chain(format!("rotation record {} names a malformed old key", last.seq)))?;
            let chain = plan_chain(home, &old, &SigningKey::from_bytes(&seed))?;
            if dry_run {
                return Ok(RotateOutcome::WouldRotate { old_key_id: last.old_key_id });
            }
            let chain_backup = commit_chain(chain, last.seq)?;
            carry_held_key(carry_to.as_deref(), held.as_ref())?;
            std::fs::rename(&next, &user).map_err(io(&next))?;
            return Ok(RotateOutcome::Rotated {
                seq: last.seq,
                old_key_id: last.old_key_id,
                new_key_id: last.new_key_id,
                retired: Some(retired_path(&user, last.seq)).filter(|p| p.exists()),
                chain_key_is_old: chain_key_matches(home, &last.old_pubkey),
                chain_backup,
            });
        }
    }
    let (old, _) = resolve_user_key(home, false)?;
    let old_pk = old.verifying_key().to_bytes();
    let records = log.read()?;
    let old_id = clawft_types::project::cert::key_id(&old_pk);

    // A half-finished rotation: the log already hands over from the key in
    // use to the staged key (crash after step 2).
    let staged = std::fs::symlink_metadata(&next).ok().map(|_| read_seed(&next)).transpose()?;
    let pending = records
        .last()
        .filter(|r| r.old_pubkey == hex_encode(&old_pk) && staged.is_some_and(|s| r.new_pubkey == hex_encode(&pk(&s))));
    if let Some(r) = pending {
        require_matching_kind(handover, r)?;
    }
    if pending.is_none() {
        // The log must already end at the key in use (or be empty).
        let history = log.history(&old_pk)?;
        match (handover, held.as_ref(), history.cutover_at()) {
            (Handover::Classical, _, Some(_)) => {
                return Err(RotationError::Downgrade { seq: records.last().map_or(1, |r| r.seq + 1) }.into());
            }
            (Handover::PqCutover, Some(held), Some(cutover_at)) => {
                history.check_held_mldsa65(held.verifying_key())?;
                return Ok(RotateOutcome::AlreadyCutOver {
                    key_id: old_id,
                    cutover_at,
                    mldsa65_fingerprint: mldsa65_fingerprint(held.verifying_key()),
                });
            }
            _ => {}
        }
    }
    let new_seed = match (pending, staged) {
        (Some(_), Some(s)) => s,
        _ => {
            let mut seed = [0u8; 32];
            OsRng.fill_bytes(&mut seed);
            seed
        }
    };
    let new = SigningKey::from_bytes(&new_seed);
    // The chain must verify under the key in use before anything is written.
    let chain = plan_chain(home, &old.verifying_key(), &new)?;
    if dry_run {
        let Some(held) = held else {
            return Ok(RotateOutcome::WouldRotate { old_key_id: old_id });
        };
        let seq = pending.map_or(records.last().map_or(1, |r| r.seq + 1), |r| r.seq);
        return Ok(RotateOutcome::WouldCutOver(Box::new(CutoverPlan {
            old_key_id: old_id,
            seq,
            rotated_at: now,
            mldsa65_fingerprint: mldsa65_fingerprint(held.verifying_key()),
            mldsa65_key_file: clawft_kernel::chain_pq::pq_key_path_for(&user),
            log_file: log.path().to_path_buf(),
            staged_key: next,
            retire_to: std::fs::symlink_metadata(&user).is_ok().then(|| retired_path(&user, seq)),
            chain_resign: chain.as_ref().map(|c| (c.rvf.clone(), chain_backup_path(&c.rvf, seq))),
        })));
    }
    let record = match (pending, held.as_ref()) {
        (Some(r), _) => r.clone(),
        (None, None) => RotationRecord::sign(&old, &new, records.last(), now),
        (None, Some(new_ml)) => RotationRecord::sign_pq(&old, &new, None, new_ml, records.last(), now)
            .map_err(|e| RotateError::PqSign(e.to_string()))?,
    };
    let retire_to = retired_path(&user, record.seq);
    let has_user_key = std::fs::symlink_metadata(&user).is_ok();
    // Never clobber an earlier retired key; checked before anything is written.
    if has_user_key && std::fs::symlink_metadata(&retire_to).is_ok() {
        return Err(RotateError::Io {
            path: retire_to.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a retired key is already there; move it away and run again"),
        });
    }
    if pending.is_none() {
        write_new(&next, &new_seed)?;
        log.append(&record)?;
    }
    fail_point(Step::Logged)?;
    let chain_backup = commit_chain(chain, record.seq)?;
    carry_held_key(carry_to.as_deref(), held.as_ref())?;
    fail_point(Step::Resigned)?;
    let retired = if has_user_key {
        std::fs::rename(&user, &retire_to).map_err(io(&user))?;
        Some(retire_to)
    } else {
        None
    };
    fail_point(Step::Retired)?;
    std::fs::rename(&next, &user).map_err(io(&next))?;
    debug_assert_eq!(read_seed(&user).ok(), Some(new_seed));
    Ok(RotateOutcome::Rotated {
        seq: record.seq,
        old_key_id: record.old_key_id,
        new_key_id: record.new_key_id,
        retired,
        chain_key_is_old: chain_key_matches(home, &record.old_pubkey),
        chain_backup,
    })
}

/// Put the held ML-DSA-65 key where the daemon looks once `user.key` exists,
/// when it lives only beside `chain.key` and the chain re-sign did not already
/// copy it (there may be no chain file to re-sign).
fn carry_held_key(to: Option<&Path>, key: Option<&mldsa65::SigningKey>) -> Result<(), RotateError> {
    let (Some(to), Some(key)) = (to, key) else { return Ok(()) };
    if std::fs::symlink_metadata(to).is_ok() {
        return Ok(());
    }
    weftos_pq_sign::keyfile::save_new(to, key)
        .map_err(|e| RotateError::Chain(format!("copy the ML-DSA-65 key to {}: {e}", to.display())))
}

/// A half-finished rotation is finished as the kind it started as; a cutover
/// never completes a classical record, and the reverse.
fn require_matching_kind(handover: Handover, record: &RotationRecord) -> Result<(), RotateError> {
    if (handover == Handover::PqCutover) == record.is_pq() {
        return Ok(());
    }
    Err(RotateError::Chain(format!(
        "rotation record {} is a half-finished {} handover; finish it with the matching verb first",
        record.seq,
        if record.is_pq() { "ML-DSA-65" } else { "Ed25519-only" }
    )))
}

/// Points where the crash tests stop a rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The staged key is written and the record appended.
    Logged,
    /// The user chain is re-signed under the staged key.
    Resigned,
    /// The old `user.key` is moved aside.
    Retired,
}

#[cfg(not(all(test, unix)))]
#[inline]
fn fail_point(_: Step) -> Result<(), RotateError> {
    Ok(())
}

#[cfg(all(test, unix))]
thread_local! {
    static FAIL_AT: std::cell::Cell<Option<Step>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, unix))]
fn fail_point(step: Step) -> Result<(), RotateError> {
    if FAIL_AT.with(|f| f.get()) == Some(step) {
        return Err(RotateError::Io { path: format!("{step:?}"), source: std::io::Error::other("injected crash") });
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[path = "user_key_rotate_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "user_key_rotate_chain_tests.rs"]
mod chain_tests;
