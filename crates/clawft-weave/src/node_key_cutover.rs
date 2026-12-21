//! `weaver identity cutover node`: the one-time ML-DSA-65 cutover of the node
//! key (S10 / WEFT-107, audit F6).
//!
//! The cutover is an `identity.key_rotation` chain event whose payload
//! carries a [`PqHandover`]: the node's ML-DSA-65 key (the one beside
//! `node.key`, never generated here) bound inside the Ed25519-signed
//! message, with a possession signature. After it an Ed25519-only rotation
//! is [`KeyRotationError::Downgrade`] for every verifier that applied the
//! event, and [`refuse_if_cut_over`] stops `weaver kernel rotate-key` from
//! writing one.
//!
//! The record is kept in the local chain export (`<chain dir>/local.jsonl`),
//! which is also what makes a second run report "already cut over". Steps,
//! each safe to repeat so a crash is finished by running the verb again:
//!
//! 1. the new Ed25519 seed is staged as `node.key.next` (0600);
//! 2. the export gains the rotation event (existing events are kept);
//! 3. the old `node.key` is moved to `node.key.retired-<unix time>` (0600,
//!    never deleted by code) and `node.key.next` becomes `node.key`.
//!
//! Key files are read by path; only a short fingerprint of the ML-DSA-65
//! public key is ever shown.

use std::path::{Path, PathBuf};

use clawft_kernel::chain_pq::pq_key_path_for;
use clawft_types::project::canon::hex_encode;
use clawft_types::runtime_paths::RuntimePaths;
use clawft_kernel::key_rotation::{PqHandover, build_pq_key_rotation_payload};
use clawft_kernel::user_key_rotation::mldsa65_fingerprint;
use clawft_kernel::{
    ChainEvent, ChainManager, KIND_KEY_ROTATION, KeyRotationError, KeyRotationPayload, KeyRotationVerifier,
    SOURCE_IDENTITY, node_id_from_pubkey, verify_key_rotation_event,
};
use ed25519_dalek::SigningKey;
use rand::RngCore;
use rand::rngs::OsRng;
use weftos_pq_sign::mldsa65;

use crate::instance_lock::KernelLock;
pub use crate::user_key_cutover::Confirm;

/// Events per checkpoint of the export chain; does not affect what verifies.
const CHECKPOINT_INTERVAL: u64 = 1000;

/// Why a node cutover was refused.
#[derive(Debug, thiserror::Error)]
pub enum NodeCutoverError {
    /// There is no node key to retire.
    #[error("no node key at {0}; a cutover never invents an identity")]
    NoNodeKey(String),
    /// The node has no ML-DSA-65 key to bind.
    #[error("no ML-DSA-65 key at {0}; start the node daemon once so it creates one, then run this again")]
    NoPqKey(String),
    /// The node daemon holds the runtime directory.
    #[error(
        "the node daemon is running (pid {pid} holds {lock}); stop it first with `weaver kernel stop`, then run this again: \
         it keeps the old node id in memory, so swapping node.key under it leaves it announcing an identity its key file no longer has"
    )]
    DaemonRunning {
        /// The kernel lock the daemon holds.
        lock: String,
        /// Holder pid, or `?` when the lock file does not name one.
        pid: String,
    },
    /// Whether the node daemon runs could not be told.
    #[error("cannot tell whether the node daemon is running ({0}); stop it and fix that before cutting the key over")]
    DaemonUnknown(String),
    /// A key file is malformed or unreadable.
    #[error("{0}")]
    Key(String),
    /// The chain export cannot be read, or holds a rotation that does not verify.
    #[error("chain export {path}: {why}; move it aside or repair it, nothing was changed")]
    Export {
        /// The export file.
        path: String,
        /// What is wrong.
        why: String,
    },
    /// The export records a cutover to a different ML-DSA-65 key than the one held.
    #[error("the chain export binds a different ML-DSA-65 key to this node than the one held ({held}); refusing")]
    PqKeyMismatch {
        /// Fingerprint of the key held.
        held: String,
    },
    /// An Ed25519-only rotation for a node that already cut over.
    #[error("key rotation refused: the node already cut over to ML-DSA-65 (downgrade); use a PQ rotation")]
    Downgrade,
    /// The rotation payload or event did not verify.
    #[error(transparent)]
    Rotation(#[from] KeyRotationError),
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

fn io(path: &Path) -> impl Fn(std::io::Error) -> NodeCutoverError + '_ {
    move |source| NodeCutoverError::Io { path: path.display().to_string(), source }
}

/// Where the node keeps its key and its local chain export.
#[derive(Debug, Clone)]
pub struct NodePaths {
    /// `node.key`; the ML-DSA-65 key is beside it.
    pub node_key: PathBuf,
    /// The local chain export (`<chain dir>/local.jsonl`).
    pub export: PathBuf,
}

/// What a confirmed node cutover would sign and change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeCutoverPlan {
    /// Node id of the key being retired.
    pub old_node_id: String,
    /// The rotation time the payload would carry (Unix seconds).
    pub rotated_at_unix: u64,
    /// Seconds the old key stays trusted after the rotation.
    pub grace_period_secs: u64,
    /// Fingerprint of the ML-DSA-65 public key the payload would bind.
    pub mldsa65_fingerprint: String,
    /// File that key is read from (by path; never printed).
    pub mldsa65_key_file: PathBuf,
    /// The chain export that would gain the event.
    pub export: PathBuf,
    /// Where the new Ed25519 seed is staged before it becomes `node.key`.
    pub staged_key: PathBuf,
    /// Where the retired `node.key` would be kept.
    pub retire_to: PathBuf,
    /// A crashed earlier run already recorded the event: a confirmed run only
    /// finishes the key swap (no new event, no new key).
    pub resume: bool,
}

/// What a node cutover did or would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeOutcome {
    /// Dry run.
    WouldCutOver(Box<NodeCutoverPlan>),
    /// The export already records the cutover; nothing was done.
    AlreadyCutOver {
        /// Node id of the key in use.
        node_id: String,
        /// When the cutover was recorded (Unix seconds).
        rotated_at_unix: u64,
        /// Fingerprint of the ML-DSA-65 key the export binds (and the node holds).
        mldsa65_fingerprint: String,
    },
    /// Cut over (or a half-finished cutover was completed).
    CutOver {
        /// Node id retired.
        old_node_id: String,
        /// Node id now in use.
        new_node_id: String,
        /// Where the retired private key was kept.
        retired: Option<PathBuf>,
        /// The chain export that holds the event.
        export: PathBuf,
    },
}

/// The last PQ rotation recorded in an export.
struct Mark {
    payload: KeyRotationPayload,
    handover: PqHandover,
}

/// Every verified rotation event in `export`, oldest first; a missing file is empty.
fn rotation_payloads(export: &Path) -> Result<Vec<KeyRotationPayload>, NodeCutoverError> {
    let bad = |why: String| NodeCutoverError::Export { path: export.display().to_string(), why };
    let text = match std::fs::read_to_string(export) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(bad(e.to_string())),
    };
    let mut out = Vec::new();
    for (n, line) in text.lines().map(str::trim).enumerate().filter(|(_, l)| !l.is_empty()) {
        let event: ChainEvent = serde_json::from_str(line).map_err(|e| bad(format!("line {}: {e}", n + 1)))?;
        if event.kind == KIND_KEY_ROTATION {
            out.push(verify_key_rotation_event(&event).map_err(|e| bad(format!("line {}: {e}", n + 1)))?);
        }
    }
    Ok(out)
}

fn last_pq_mark(export: &Path) -> Result<Option<Mark>, NodeCutoverError> {
    Ok(rotation_payloads(export)?
        .into_iter()
        .filter_map(|p| p.pq.clone().map(|handover| Mark { payload: p, handover }))
        .next_back())
}

/// Refuse an Ed25519-only rotation for a node whose export records a cutover.
///
/// # Errors
///
/// [`NodeCutoverError::Downgrade`] when the export holds a PQ rotation, or
/// [`NodeCutoverError::Export`] when it cannot be read (fail closed).
pub fn refuse_if_cut_over(export: &Path) -> Result<(), NodeCutoverError> {
    match last_pq_mark(export)? {
        Some(_) => Err(NodeCutoverError::Downgrade),
        None => Ok(()),
    }
}

fn read_seed(path: &Path) -> Result<[u8; 32], NodeCutoverError> {
    let bytes = std::fs::read(path).map_err(io(path))?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| NodeCutoverError::Key(format!("{} is malformed (expected 32 bytes, got {})", path.display(), bytes.len())))
}

fn write_seed(path: &Path, seed: &[u8; 32]) -> Result<(), NodeCutoverError> {
    clawft_kernel::project_identity::write_private_atomic(path, seed, false)
        .map_err(|e| NodeCutoverError::Key(format!("{}: {e}", path.display())))
}

fn pk_of(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

fn next_path(node_key: &Path) -> PathBuf {
    node_key.with_file_name("node.key.next")
}

/// Refuse while the node daemon holds the runtime directory.
///
/// The daemon keeps its node id in memory, so a key swapped under it leaves
/// it announcing an identity its key file no longer has. The check is the
/// daemon's own single-instance lock ([`crate::instance_lock`]), probed
/// without taking it away from its owner or writing the lock file; a probe
/// that cannot tell fails closed.
///
/// # Errors
///
/// [`NodeCutoverError::DaemonRunning`] when a kernel holds the lock,
/// [`NodeCutoverError::DaemonUnknown`] when the probe failed.
pub fn refuse_if_node_running(paths: &RuntimePaths) -> Result<(), NodeCutoverError> {
    match crate::instance_lock::probe(paths) {
        KernelLock::Free(_) => Ok(()),
        KernelLock::Held { pid } => Err(NodeCutoverError::DaemonRunning {
            lock: paths.lock().display().to_string(),
            pid: pid.map_or_else(|| "?".to_owned(), |p| p.to_string()),
        }),
        KernelLock::Unknown(why) => Err(NodeCutoverError::DaemonUnknown(why)),
    }
}

/// What a dry run says when a confirmed run would be refused for a running
/// node daemon (see [`refuse_if_node_running`]); `None` when it would not.
#[must_use]
pub fn running_daemon_warning(paths: &RuntimePaths) -> Option<String> {
    refuse_if_node_running(paths)
        .err()
        .map(|why| format!("WARNING: {why}. A confirmed run (--yes) will refuse until that is done."))
}

/// Cut the node key over to ML-DSA-65.
///
/// # Errors
///
/// [`NodeCutoverError::NoPqKey`] when the node has no ML-DSA-65 key,
/// [`NodeCutoverError::PqKeyMismatch`] when the export binds another one,
/// [`NodeCutoverError::Export`] when the export cannot be trusted, and the
/// usual key and I/O failures. Nothing is written before every check passed.
pub fn cutover_node_key(
    paths: &NodePaths,
    confirm: Confirm,
    grace_period_secs: u64,
    now_unix: u64,
) -> Result<NodeOutcome, NodeCutoverError> {
    let NodePaths { node_key, export } = paths;
    let old_seed = read_seed(node_key).map_err(|e| match e {
        NodeCutoverError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            NodeCutoverError::NoNodeKey(node_key.display().to_string())
        }
        other => other,
    })?;
    let pq_file = pq_key_path_for(node_key);
    let held = match weftos_pq_sign::keyfile::load(&pq_file) {
        Ok(k) => k,
        Err(_) if std::fs::symlink_metadata(&pq_file).is_err() => {
            return Err(NodeCutoverError::NoPqKey(pq_file.display().to_string()));
        }
        Err(e) => return Err(NodeCutoverError::Key(e.to_string())),
    };
    let fingerprint = mldsa65_fingerprint(held.verifying_key());
    let old_pk = pk_of(&old_seed);
    let mark = last_pq_mark(export)?;
    let next = next_path(node_key);

    // A staged key that the export already hands over to: finish the swap.
    let staged = std::fs::symlink_metadata(&next).is_ok().then(|| read_seed(&next)).transpose()?;
    let resume = match (&mark, staged) {
        (Some(m), Some(seed)) if m.payload.new_pubkey_hex == hex_encode(&pk_of(&seed)) => Some((seed, m)),
        _ => None,
    };
    if resume.is_none()
        && let Some(m) = &mark
    {
        if m.handover.verifying_key()? != *held.verifying_key() {
            return Err(NodeCutoverError::PqKeyMismatch { held: fingerprint });
        }
        return Ok(NodeOutcome::AlreadyCutOver {
            node_id: node_id_from_pubkey(&old_pk),
            rotated_at_unix: m.payload.rotated_at_unix,
            mldsa65_fingerprint: fingerprint,
        });
    }

    let retire_to = node_key.with_file_name(format!("node.key.retired-{now_unix}"));
    if confirm == Confirm::DryRun {
        return Ok(NodeOutcome::WouldCutOver(Box::new(NodeCutoverPlan {
            old_node_id: node_id_from_pubkey(&old_pk),
            rotated_at_unix: resume.as_ref().map_or(now_unix, |(_, m)| m.payload.rotated_at_unix),
            grace_period_secs: resume.as_ref().map_or(grace_period_secs, |(_, m)| m.payload.grace_period_secs),
            mldsa65_fingerprint: fingerprint,
            mldsa65_key_file: pq_file,
            export: export.clone(),
            staged_key: next,
            retire_to,
            resume: resume.is_some(),
        })));
    }
    if std::fs::symlink_metadata(&retire_to).is_ok() {
        return Err(NodeCutoverError::Io {
            path: retire_to.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a retired key is already there; move it away and run again"),
        });
    }

    let (new_seed, new_pk) = match resume {
        Some((seed, _)) => (seed, pk_of(&seed)),
        None => {
            let mut seed = [0u8; 32];
            OsRng.fill_bytes(&mut seed);
            record_cutover(paths, &old_seed, &seed, &held, grace_period_secs, now_unix, &next)?;
            (seed, pk_of(&seed))
        }
    };
    std::fs::rename(node_key, &retire_to).map_err(io(node_key))?;
    std::fs::rename(&next, node_key).map_err(io(&next))?;
    debug_assert_eq!(read_seed(node_key).ok(), Some(new_seed));
    Ok(NodeOutcome::CutOver {
        old_node_id: node_id_from_pubkey(&old_pk),
        new_node_id: node_id_from_pubkey(&new_pk),
        retired: Some(retire_to),
        export: export.clone(),
    })
}

/// Stage the new key, build and check the payload, and append it to the export.
fn record_cutover(
    paths: &NodePaths,
    old_seed: &[u8; 32],
    new_seed: &[u8; 32],
    held: &mldsa65::SigningKey,
    grace_period_secs: u64,
    now_unix: u64,
    next: &Path,
) -> Result<(), NodeCutoverError> {
    let (old_key, new_key) = (SigningKey::from_bytes(old_seed), SigningKey::from_bytes(new_seed));
    let payload = build_pq_key_rotation_payload(&old_key, &new_key, None, held, grace_period_secs, now_unix)?;
    let base = if paths.export.exists() {
        ChainManager::load_from_file(&paths.export, CHECKPOINT_INTERVAL)
            .map_err(|e| NodeCutoverError::Export { path: paths.export.display().to_string(), why: e.to_string() })?
    } else {
        ChainManager::new(0, CHECKPOINT_INTERVAL)
    };
    let chain = base.with_signing_key(old_key.clone());
    let event = chain.append(
        SOURCE_IDENTITY,
        KIND_KEY_ROTATION,
        Some(serde_json::to_value(&payload).map_err(|e| NodeCutoverError::Key(e.to_string()))?),
    );
    // Defense in depth: a verifier that trusts the old key must accept it as a cutover.
    let verifier = KeyRotationVerifier::with_real_clock();
    let node_id = node_id_from_pubkey(&old_key.verifying_key().to_bytes());
    verifier.trust_peer(&node_id, old_key.verifying_key().to_bytes())?;
    verifier.apply_rotation(&node_id, &event)?;

    write_seed(next, new_seed)?;
    chain
        .save_to_file(&paths.export)
        .map_err(|e| NodeCutoverError::Export { path: paths.export.display().to_string(), why: e.to_string() })
}

#[cfg(test)]
#[path = "node_key_cutover_tests.rs"]
mod tests;
