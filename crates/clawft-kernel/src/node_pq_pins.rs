//! Pinned ML-DSA-65 keys of node identities (ADR-133 section 3).
//!
//! The first verified binding for a node id pins its `(Ed25519, ML-DSA-65)`
//! pair. After that, the same ML-DSA key is accepted, a different one is
//! refused unless a verified rotation record replaces it, and a peer that
//! offers no ML-DSA key is refused as a downgrade.
//!
//! Pins persist in [`NODE_PQ_PINS_FILE`] under the runtime directory. A pin
//! file that cannot be read refuses [`PqPins::load`] rather than starting
//! empty, because an empty store would reopen trust on first use for every
//! peer. The node's own pin ([`PinSource::Local`]) is held in memory only:
//! the key file is its source of truth.
//!
//! # Writes
//!
//! A change is *reserved* in memory under the store lock (so a racing hello
//! with another key already sees it and is refused), then written with the
//! lock released, and finally committed, or rolled back if the write failed.
//! Writes are serialized by a second lock that is only ever taken off the
//! async runtime ([`PqPins::pin_async`] runs it on `spawn_blocking`), so a
//! hello's [`PqPins::check`] never waits on disk.
//!
//! Each write rewrites the whole file and syncs it: O(pins) bytes, about
//! 2.7 KB per pin (the base64 ML-DSA key), so up to ~11 MB at [`MAX_PINS`].
//! New pins come only from first admissions and rotations, so this is rare;
//! an append-only log with compaction would make it O(1) and is follow-up
//! work.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::node_pq::{MlDsa65VerifyingKey, VerifiedPqBinding, VerifiedPqRotation};

#[path = "node_pq_pins_file.rs"]
mod file;

/// File name of the pin store under the runtime directory.
pub const NODE_PQ_PINS_FILE: &str = "node-pq-pins.json";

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
    /// Another change to this node's pin is still being written.
    #[error("another change to this pin is being written")]
    Pending,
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
            Self::Pending => "pq_pin_pending",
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

/// One node's pin: what is on disk (`durable`) and, while a write is in
/// flight, the change being written (`reserved`). Checks see `reserved`
/// first, so a reservation already refuses a conflicting key.
#[derive(Debug, Default)]
struct Slot {
    durable: Option<PqPin>,
    reserved: Option<PqPin>,
}

impl Slot {
    fn current(&self) -> Option<&PqPin> {
        self.reserved.as_ref().or(self.durable.as_ref())
    }
}

#[derive(Debug, Default)]
struct Inner {
    path: Option<PathBuf>,
    slots: Mutex<BTreeMap<String, Slot>>,
    /// Serializes file writes. Taken only off the async runtime, and never
    /// while `slots` is held.
    writer: Mutex<()>,
    /// New pins refused because the store was at [`MAX_PINS`].
    full_refusals: AtomicU64,
}

/// The node id → pinned keys store. Cheap to clone (shared state).
#[derive(Clone, Debug, Default)]
pub struct PqPins {
    inner: Arc<Inner>,
}

/// What [`PqPins::reserve_pin`] left to do.
enum Reserved {
    /// Nothing to write.
    Done(PinOutcome),
    /// A new pin for this node id is reserved and must be written.
    Write(String),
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
    /// has an unknown version, holds more than [`MAX_PINS`] pins, or holds
    /// an entry whose id is not the id of its Ed25519 key.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, PinStoreError> {
        let path = path.into();
        let pins = match std::fs::read(&path) {
            Ok(bytes) => file::parse(&path, &bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => return Err(PinStoreError::Io { path, source }),
        };
        let slots = pins
            .into_iter()
            .map(|(id, pin)| (id, Slot { durable: Some(pin), reserved: None }))
            .collect();
        Ok(Self {
            inner: Arc::new(Inner {
                path: Some(path),
                slots: Mutex::new(slots),
                writer: Mutex::new(()),
                full_refusals: AtomicU64::new(0),
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Slot>> {
        self.inner.slots.lock().expect("pq pin store lock poisoned")
    }

    /// The pin of `node_id`, if any (a reserved one included).
    pub fn get(&self, node_id: &str) -> Option<PqPin> {
        self.lock().get(node_id).and_then(Slot::current).cloned()
    }

    /// Number of pins, reserved ones and the local one included.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// How many new pins were refused because the store was full.
    pub fn full_refusals(&self) -> u64 {
        self.inner.full_refusals.load(Ordering::Relaxed)
    }

    /// Whether the store holds no pins.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Check what `node_id` offers (its Ed25519 key and, when it sent one,
    /// a verified ML-DSA binding) against its pin. Changes nothing and never
    /// waits on disk.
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
        let slots = self.lock();
        match slots.get(node_id).and_then(Slot::current) {
            None => Ok(PinCheck::Unpinned),
            Some(pin) => compare(pin, ed25519, offered).map(|()| PinCheck::Matches),
        }
    }

    /// Pin `binding` for its node id unless a pin exists, writing the store
    /// on the calling thread. From async code use [`PqPins::pin_async`].
    ///
    /// The existence check, the [`MAX_PINS`] check and the reservation
    /// happen under one lock, so two racing first contacts cannot both pin
    /// and the cap cannot be overshot.
    ///
    /// # Errors
    ///
    /// [`PinError::Mismatch`] / [`PinError::Ed25519Mismatch`] when a
    /// different pin exists (or is reserved); [`PinError::Pending`] when the
    /// same pin is reserved by a write still in flight (retry once it
    /// settles); [`PinError::Full`] at
    /// [`MAX_PINS`]; [`PinError::Persist`] when the store could not be
    /// written (the reservation is rolled back).
    pub fn pin(
        &self,
        binding: &VerifiedPqBinding,
        source: PinSource,
        now_ms: u64,
    ) -> Result<PinOutcome, PinError> {
        match self.reserve_pin(binding, source, now_ms)? {
            Reserved::Done(outcome) => Ok(outcome),
            Reserved::Write(node_id) => self.write_reserved(&node_id).map(|()| PinOutcome::Pinned),
        }
    }

    /// [`PqPins::pin`] for async callers: the reservation is made here, the
    /// file write runs on `spawn_blocking`, so neither the store lock nor an
    /// async worker is held across disk I/O.
    ///
    /// # Errors
    ///
    /// As [`PqPins::pin`]; a write task that panicked is
    /// [`PinError::Persist`] and its reservation is rolled back.
    pub async fn pin_async(
        &self,
        binding: &VerifiedPqBinding,
        source: PinSource,
        now_ms: u64,
    ) -> Result<PinOutcome, PinError> {
        let node_id = match self.reserve_pin(binding, source, now_ms)? {
            Reserved::Done(outcome) => return Ok(outcome),
            Reserved::Write(node_id) => node_id,
        };
        let store = self.clone();
        let id = node_id.clone();
        match tokio::task::spawn_blocking(move || store.write_reserved(&id)).await {
            Ok(written) => written.map(|()| PinOutcome::Pinned),
            Err(join) => {
                self.settle(&node_id, false);
                Err(PinError::Persist(format!("pin write task failed: {join}")))
            }
        }
    }

    /// Under the store lock: compare against an existing pin, or check the
    /// cap and reserve a new one.
    fn reserve_pin(
        &self,
        binding: &VerifiedPqBinding,
        source: PinSource,
        now_ms: u64,
    ) -> Result<Reserved, PinError> {
        let node_id = binding.node_id();
        let mut slots = self.lock();
        if let Some(slot) = slots.get(&node_id)
            && let Some(pin) = slot.current()
        {
            compare(pin, binding.ed25519(), Some(binding.ml_dsa65()))?;
            // Same key as a write still in flight: it is not durable yet and
            // may roll back, so this hello must not be admitted on its strength.
            return if slot.reserved.is_some() {
                Err(PinError::Pending)
            } else {
                Ok(Reserved::Done(PinOutcome::AlreadyPinned))
            };
        }
        if slots.len() >= MAX_PINS {
            self.inner.full_refusals.fetch_add(1, Ordering::Relaxed);
            return Err(PinError::Full);
        }
        let pin = PqPin {
            ed25519: *binding.ed25519(),
            ml_dsa65: binding.ml_dsa65().clone(),
            pinned_at_ms: now_ms,
            epoch: 0,
            source,
        };
        slots.insert(node_id.clone(), Slot { durable: None, reserved: Some(pin) });
        Ok(Reserved::Write(node_id))
    }

    /// Set this node's own pin, replacing any earlier one (the local key
    /// file is the source of truth). Not persisted.
    pub fn pin_local(&self, binding: &VerifiedPqBinding, now_ms: u64) {
        let pin = PqPin {
            ed25519: *binding.ed25519(),
            ml_dsa65: binding.ml_dsa65().clone(),
            pinned_at_ms: now_ms,
            epoch: 0,
            source: PinSource::Local,
        };
        self.lock().insert(binding.node_id(), Slot { durable: Some(pin), reserved: None });
    }

    /// Replace a pinned key by a verified rotation record, writing the
    /// store on the calling thread. The record's old key must be the pinned
    /// key and its signed epoch exactly the pin's epoch plus one: an equal,
    /// lower or skipped epoch is refused, so a replayed or out-of-order
    /// record never applies, and a record carrying `u64::MAX` cannot jump
    /// the counter past later rotations.
    ///
    /// # Errors
    ///
    /// [`PinError::NotPinned`], [`PinError::Ed25519Mismatch`],
    /// [`PinError::Mismatch`] (the old key is not the pin),
    /// [`PinError::RotationEpoch`], [`PinError::Pending`] (a write for this
    /// pin is in flight) or [`PinError::Persist`] (nothing changed).
    pub fn rotate(&self, rotation: &VerifiedPqRotation, now_ms: u64) -> Result<(), PinError> {
        let binding = rotation.binding();
        let node_id = binding.node_id();
        {
            let mut slots = self.lock();
            let Some(slot) = slots.get_mut(&node_id) else {
                return Err(PinError::NotPinned);
            };
            if slot.reserved.is_some() {
                return Err(PinError::Pending);
            }
            let Some(current) = slot.durable.as_ref() else {
                return Err(PinError::NotPinned);
            };
            compare(current, binding.ed25519(), Some(rotation.old()))?;
            if current.epoch.checked_add(1) != Some(rotation.epoch()) {
                return Err(PinError::RotationEpoch { pinned: current.epoch, offered: rotation.epoch() });
            }
            slot.reserved = Some(PqPin {
                ed25519: current.ed25519,
                ml_dsa65: binding.ml_dsa65().clone(),
                pinned_at_ms: now_ms,
                epoch: rotation.epoch(),
                source: PinSource::Rotation,
            });
        }
        self.write_reserved(&node_id)
    }

    /// Write the store with `node_id`'s reservation in it, then commit or
    /// roll back that reservation. Blocking: call off the async runtime.
    ///
    /// Holding the writer lock from snapshot to commit means every write
    /// contains every change committed before it, so a later write never
    /// drops an earlier one. Other nodes' in-flight reservations are left
    /// out: they reach disk with their own write, or never.
    fn write_reserved(&self, node_id: &str) -> Result<(), PinError> {
        let Some(path) = self.inner.path.as_deref() else {
            self.settle(node_id, true);
            return Ok(());
        };
        let _writer = self.inner.writer.lock().expect("pq pin writer lock poisoned");
        let body = {
            let slots = self.lock();
            let pins = slots.iter().filter_map(|(id, slot)| {
                let pin = if id == node_id { slot.reserved.as_ref() } else { slot.durable.as_ref() };
                pin.map(|p| (id, p))
            });
            file::encode(pins)
        };
        let written = body
            .map_err(|e| PinError::Persist(e.to_string()))
            .and_then(|body| file::write_atomic(path, &body).map_err(|e| PinError::Persist(e.to_string())));
        self.settle(node_id, written.is_ok());
        written
    }

    /// Commit (`true`) or roll back `node_id`'s reservation.
    fn settle(&self, node_id: &str, commit: bool) {
        let mut slots = self.lock();
        let Some(slot) = slots.get_mut(node_id) else { return };
        let reserved = slot.reserved.take();
        if commit {
            slot.durable = reserved.or(slot.durable.take());
        }
        if slot.durable.is_none() {
            slots.remove(node_id);
        }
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

#[cfg(test)]
#[path = "node_pq_pins_tests.rs"]
mod tests;
