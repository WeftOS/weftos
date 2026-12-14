//! Per-bot chain journal and its stores, as spec 13 defines them.
//!
//! The journal ([`BotStore`]) is the authority: JSONL records in the TS-25 envelope, written
//! by prepare and commit (TS-18), with a commit watermark (TS-27). Beside it sit a
//! content-addressed blob store ([`BlobStore`], TS-7), an encrypted quarantine
//! ([`Quarantine`], TS-23), a separate recovery-progress store (TS-26), safe garbage
//! collection with compaction checkpoints (TS-21, TS-28) and the CN-20 sealed set with its
//! blob scan and superseding correction records (spec 07).
//!
//! Everything that depends on time, crashes or disk faults is driven by test hooks:
//! [`Clock`] is a settable clock and [`Faults`] arms a crash at a named step or a failing
//! blob deletion, so every crash branch can be tested without sleeping.

mod blobs;
mod clock;
mod durable;
mod envelope;
mod error;
mod faults;
mod fence;
mod gateway;
mod guard;
mod keyfile;
mod keys;
mod memory;
mod quarantine;
mod reader;
mod sealed;
mod sealed_cache;
mod sealed_match;
mod send;
mod store;

pub use blobs::{BlobRef, BlobStore};
pub use clock::{Clock, rfc3339};
pub use durable::{create_dir_all_synced, rename_synced, sync_dir, write_synced_replace};
pub use envelope::{Integrity, Kind, Record};
pub use error::Error;
pub use faults::Faults;
pub use fence::{FenceFault, PriorWrites, claim as claim_fence, current as current_fence};
pub use gateway::Gateway;
pub use guard::{MIN_TOKEN_CHARS, UNSETTLED_SECS, guard};
pub use keyfile::HostKeys;
pub use keys::{HostKey, KeyRegistry, OwnerKey, hmac_sha256};
pub use memory::{MemoryItem, MemoryStore, Scope};
pub use quarantine::{ListedItem, Quarantine};
pub use reader::{Edit, PlaceholderKind, apply_edits};
pub use sealed::{
    DeletionTarget, HARD_CAP_SECS, MATCHER_WINDOW_SECS, MemoryHold, Notice, NoticeKind,
    RETRY_BASE_SECS, RETRY_MAX_SECS, RegValue, SOFT_BOUND_SECS, SealedEntry, SealedSet,
    retry_delay,
};
pub use send::SendBody;
pub use store::{
    Acceptance, BotStore, Change, CommitView, Deletion, DeletionCause, Event, Field, GcOutcome,
    GcSwitch, HostContext, OWNER_SEND_KINDS, OwnerSession, Provenance, PruneOutcome,
    QUARANTINE_RETENTION_SECS, ReadEntry, RecoveryAdmin, RecoveryReport, Refusal, RegistrationAck,
    RunState, SalvageReport, SendAccepted, StoreConfig, StoreRedactor, StoreStatus, UsageBinding,
    locality_outage_open,
};
