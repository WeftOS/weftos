//! Pinned ML-DSA-65 keys of node identities (ADR-133 section 3).
//!
//! The first verified binding for a node id pins its `(Ed25519, ML-DSA-65)`
//! pair. After that, the same ML-DSA key is accepted, a different one is
//! refused unless a verified rotation record replaces it, and a peer that
//! offers no ML-DSA key is refused as a downgrade.
//!
//! Pins persist in [`NODE_PQ_PINS_FILE`] under the runtime directory,
//! rewritten through a temporary file and a rename on every change. A pin
//! file that cannot be read refuses [`PqPins::load`] rather than starting
//! empty, because an empty store would reopen trust on first use for every
//! peer. The node's own pin ([`PinSource::Local`]) is held in memory only:
//! the key file is its source of truth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use crate::node_id::node_id_from_pubkey;
use crate::node_pq::{MlDsa65VerifyingKey, VerifiedPqBinding, VerifiedPqRotation};

/// File name of the pin store under the runtime directory.
pub const NODE_PQ_PINS_FILE: &str = "node-pq-pins.json";

/// Version of the pin file format.
const FILE_VERSION: u32 = 1;

/// Most pins the store holds. Pins come only from admitted members, so this
/// bounds a misbehaving gate, not normal growth.
pub const MAX_PINS: usize = 4096;

/// How a pin was established.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PinSource {
    /// This node's own keys (never persisted).
    Local,
    /// A verified dual hello at mesh admission (trust on first use).
    Admission,
    /// A verified rotation record replaced an earlier pin.
    Rotation,
}

/// A node's pinned keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PqPin {
    /// The Ed25519 public key the node id derives from.
    pub ed25519: [u8; 32],
    /// The pinned ML-DSA-65 verifying key.
    pub ml_dsa65: MlDsa65VerifyingKey,
    /// When this node set the pin, milliseconds since the Unix epoch (local
    /// clock; informational, never compared with a peer's clock).
    pub pinned_at_ms: u64,
    /// Rotation counter: 0 for a first pin, `n` after the `n`th accepted
    /// rotation record. A rotation must carry exactly `epoch + 1`.
    pub epoch: u64,
    /// How the pin was set.
    pub source: PinSource,
}

/// Where an offered key stands against a node's pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinCheck {
    /// No pin for this node yet.
    Unpinned,
    /// The offered key is the pinned key.
    Matches,
}

/// What [`PqPins::pin`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinOutcome {
    /// The binding was pinned now (first sight, or an upgrade from an
    /// Ed25519-only peer).
    Pinned,
    /// The same keys were already pinned.
    AlreadyPinned,
}

/// Why a key was refused against a pin, or a pin could not change.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PinError {
    /// A different ML-DSA-65 key than the pinned one, without a rotation.
    #[error("ml-dsa-65 key differs from the pinned key")]
    Mismatch,
    /// No ML-DSA-65 key offered for a node that has one pinned.
    #[error("node has a pinned ml-dsa-65 key but offered none")]
    Downgrade,
    /// The Ed25519 key differs from the pinned one for the same node id.
    #[error("ed25519 key differs from the pinned key")]
    Ed25519Mismatch,
    /// A rotation for a node with no pin.
    #[error("no pinned key to rotate")]
    NotPinned,
    /// A rotation record whose epoch is not the pin's epoch plus one.
    #[error("rotation epoch {offered} is not the pinned epoch {pinned} plus one")]
    RotationEpoch {
        /// The pin's current epoch.
        pinned: u64,
        /// The record's epoch.
        offered: u64,
    },
    /// The store already holds [`MAX_PINS`] pins; nothing changed.
    #[error("pin store is full ({MAX_PINS} pins)")]
    Full,
    /// The pin store could not be written; nothing changed.
    #[error("pin store not written: {0}")]
    Persist(String),
}

impl PinError {
    /// Stable machine-readable code (admission refusals, logs).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Mismatch => "pq_key_mismatch",
            Self::Downgrade => "pq_downgrade",
            Self::Ed25519Mismatch => "pq_ed25519_mismatch",
            Self::NotPinned => "pq_not_pinned",
            Self::RotationEpoch { .. } => "pq_rotation_epoch",
            Self::Full => "pq_pins_full",
            Self::Persist(_) => "pq_pin_unwritten",
        }
    }
}

/// The pin file could not be loaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PinStoreError {
    /// The file exists but could not be read.
    #[error("{path}: {source}")]
    Io {
        /// The pin file.
        path: PathBuf,
        /// The read error.
        source: std::io::Error,
    },
    /// The file is not a valid pin store.
    #[error("{path}: {reason}; repair or remove it (removing it re-pins every peer on first use)")]
    Malformed {
        /// The pin file.
        path: PathBuf,
        /// What is wrong.
        reason: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinFile {
    version: u32,
    pins: BTreeMap<String, PinRecord>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinRecord {
    /// 64 lowercase hex.
    ed25519: String,
    /// Standard base64.
    ml_dsa65: String,
    pinned_at_ms: u64,
    /// Absent in files written before rotation epochs: such a pin is epoch 0.
    #[serde(default)]
    epoch: u64,
    source: PinSource,
}

/// The node id → pinned keys store.
#[derive(Debug, Default)]
pub struct PqPins {
    path: Option<PathBuf>,
    pins: Mutex<BTreeMap<String, PqPin>>,
}

impl PqPins {
    /// A store that is never written to disk (tests, one-shot boots).
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Load the store at `path`; a missing file is an empty store. Every
    /// later change rewrites `path`.
    ///
    /// # Errors
    ///
    /// [`PinStoreError`] when the file exists but cannot be read or parsed,
    /// has an unknown version, or holds an entry whose id is not the id of
    /// its Ed25519 key.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, PinStoreError> {
        let path = path.into();
        let pins = match std::fs::read(&path) {
            Ok(bytes) => parse_file(&path, &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => return Err(PinStoreError::Io { path, source }),
        };
        Ok(Self { path: Some(path), pins: Mutex::new(pins) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, PqPin>> {
        self.pins.lock().expect("pq pin store lock poisoned")
    }

    /// The pin of `node_id`, if any.
    pub fn get(&self, node_id: &str) -> Option<PqPin> {
        self.lock().get(node_id).cloned()
    }

    /// Number of pins (the local one included).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether the store holds no pins.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Check what `node_id` offers (its Ed25519 key and, when it sent one,
    /// a verified ML-DSA binding) against its pin. Changes nothing.
    ///
    /// # Errors
    ///
    /// [`PinError::Ed25519Mismatch`], [`PinError::Mismatch`] or
    /// [`PinError::Downgrade`].
    pub fn check(
        &self,
        node_id: &str,
        ed25519: &[u8; 32],
        offered: Option<&MlDsa65VerifyingKey>,
    ) -> Result<PinCheck, PinError> {
        let pins = self.lock();
        match pins.get(node_id) {
            None => Ok(PinCheck::Unpinned),
            Some(pin) => compare(pin, ed25519, offered).map(|()| PinCheck::Matches),
        }
    }

    /// Pin `binding` for its node id unless a pin exists. Check and write
    /// happen under one lock, so two racing first contacts cannot both pin.
    ///
    /// # Errors
    ///
    /// [`PinError::Mismatch`] / [`PinError::Ed25519Mismatch`] when a
    /// different pin exists; [`PinError::Full`] at [`MAX_PINS`];
    /// [`PinError::Persist`] when the store could not be written (the pin is
    /// not kept).
    pub fn pin(
        &self,
        binding: &VerifiedPqBinding,
        source: PinSource,
        now_ms: u64,
    ) -> Result<PinOutcome, PinError> {
        let node_id = binding.node_id();
        let mut pins = self.lock();
        if let Some(pin) = pins.get(&node_id) {
            return compare(pin, binding.ed25519(), Some(binding.ml_dsa65()))
                .map(|()| PinOutcome::AlreadyPinned);
        }
        if pins.len() >= MAX_PINS {
            return Err(PinError::Full);
        }
        let pin = PqPin {
            ed25519: *binding.ed25519(),
            ml_dsa65: binding.ml_dsa65().clone(),
            pinned_at_ms: now_ms,
            epoch: 0,
            source,
        };
        pins.insert(node_id.clone(), pin);
        if let Err(e) = self.persist(&pins) {
            pins.remove(&node_id);
            return Err(e);
        }
        Ok(PinOutcome::Pinned)
    }

    /// Set this node's own pin, replacing any earlier one (the local key
    /// file is the source of truth). Not persisted.
    pub fn pin_local(&self, binding: &VerifiedPqBinding, now_ms: u64) {
        self.lock().insert(
            binding.node_id(),
            PqPin {
                ed25519: *binding.ed25519(),
                ml_dsa65: binding.ml_dsa65().clone(),
                pinned_at_ms: now_ms,
                epoch: 0,
                source: PinSource::Local,
            },
        );
    }

    /// Replace a pinned key by a verified rotation record. The record's old
    /// key must be the pinned key and its signed epoch exactly the pin's
    /// epoch plus one: an equal, lower or skipped epoch is refused, so a
    /// replayed or out-of-order record never applies, and a record carrying
    /// `u64::MAX` cannot jump the counter past later rotations.
    ///
    /// # Errors
    ///
    /// [`PinError::NotPinned`], [`PinError::Ed25519Mismatch`],
    /// [`PinError::Mismatch`] (the old key is not the pin),
    /// [`PinError::RotationEpoch`] or [`PinError::Persist`] (nothing
    /// changed).
    pub fn rotate(&self, rotation: &VerifiedPqRotation, now_ms: u64) -> Result<(), PinError> {
        let binding = rotation.binding();
        let node_id = binding.node_id();
        let mut pins = self.lock();
        let Some(current) = pins.get(&node_id).cloned() else {
            return Err(PinError::NotPinned);
        };
        compare(&current, binding.ed25519(), Some(rotation.old()))?;
        if current.epoch.checked_add(1) != Some(rotation.epoch()) {
            return Err(PinError::RotationEpoch { pinned: current.epoch, offered: rotation.epoch() });
        }
        pins.insert(
            node_id.clone(),
            PqPin {
                ed25519: current.ed25519,
                ml_dsa65: binding.ml_dsa65().clone(),
                pinned_at_ms: now_ms,
                epoch: rotation.epoch(),
                source: PinSource::Rotation,
            },
        );
        if let Err(e) = self.persist(&pins) {
            pins.insert(node_id, current);
            return Err(e);
        }
        Ok(())
    }

    /// Rewrite the pin file (non-local pins only) through a temporary file
    /// and a rename.
    fn persist(&self, pins: &BTreeMap<String, PqPin>) -> Result<(), PinError> {
        let Some(path) = &self.path else { return Ok(()) };
        let file = PinFile {
            version: FILE_VERSION,
            pins: pins
                .iter()
                .filter(|(_, p)| p.source != PinSource::Local)
                .map(|(id, p)| (id.clone(), to_record(p)))
                .collect(),
        };
        let body = serde_json::to_vec_pretty(&file).map_err(|e| PinError::Persist(e.to_string()))?;
        write_atomic(path, &body).map_err(|e| PinError::Persist(e.to_string()))
    }
}

fn compare(
    pin: &PqPin,
    ed25519: &[u8; 32],
    offered: Option<&MlDsa65VerifyingKey>,
) -> Result<(), PinError> {
    if &pin.ed25519 != ed25519 {
        return Err(PinError::Ed25519Mismatch);
    }
    match offered {
        None => Err(PinError::Downgrade),
        Some(vk) if vk == &pin.ml_dsa65 => Ok(()),
        Some(_) => Err(PinError::Mismatch),
    }
}

fn to_record(p: &PqPin) -> PinRecord {
    PinRecord {
        ed25519: hex::encode(p.ed25519),
        ml_dsa65: BASE64.encode(p.ml_dsa65.as_bytes()),
        pinned_at_ms: p.pinned_at_ms,
        epoch: p.epoch,
        source: p.source,
    }
}

fn parse_file(path: &Path, bytes: &[u8]) -> Result<BTreeMap<String, PqPin>, PinStoreError> {
    let bad = |reason: String| PinStoreError::Malformed { path: path.to_path_buf(), reason };
    let file: PinFile = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
    if file.version != FILE_VERSION {
        return Err(bad(format!("unknown version {}", file.version)));
    }
    let mut pins = BTreeMap::new();
    for (node_id, rec) in file.pins {
        let ed25519: [u8; 32] = hex::decode(&rec.ed25519)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| bad(format!("{node_id}: ed25519 is not 64 hex characters")))?;
        if node_id_from_pubkey(&ed25519) != node_id {
            return Err(bad(format!("{node_id}: id is not the id of its ed25519 key")));
        }
        let ml_dsa65 = BASE64
            .decode(&rec.ml_dsa65)
            .ok()
            .and_then(|b| MlDsa65VerifyingKey::from_bytes(&b).ok())
            .ok_or_else(|| bad(format!("{node_id}: ml_dsa65 is not a base64 ML-DSA-65 key")))?;
        if rec.source == PinSource::Local {
            return Err(bad(format!("{node_id}: a local pin is never persisted")));
        }
        pins.insert(
            node_id,
            PqPin {
                ed25519,
                ml_dsa65,
                pinned_at_ms: rec.pinned_at_ms,
                epoch: rec.epoch,
                source: rec.source,
            },
        );
    }
    Ok(pins)
}

/// Write `body` to `path` through `<path>.tmp`, synced, then renamed.
fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    let written = f.write_all(body).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}
