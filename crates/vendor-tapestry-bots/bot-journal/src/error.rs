//! The crate's error type.

use crate::envelope::Integrity;

/// Why a store operation did not complete.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A test crash point stopped the operation; the store must be reopened.
    #[error("crashed at step {0}")]
    Crashed(String),
    /// An I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A value had no canonical JSON form, or a record did not parse.
    #[error("serialization failed: {0}")]
    Serde(String),
    /// A record failed its integrity check.
    #[error("record at line {line} failed integrity: {reason:?}")]
    Integrity {
        /// Zero-based line.
        line: usize,
        /// Why.
        reason: Integrity,
    },
    /// The journal is corrupt and corruption recovery could not complete (TS-16).
    #[error("recovery blocked: {0}")]
    RecoveryBlocked(String),
    /// The sealed set could not be loaded; recovery fails closed (CN-21).
    #[error("sealed set unavailable")]
    SealedSetUnavailable,
    /// A write carried a fencing token below the minimum accepted token (TS-15).
    #[error("stale fencing token {got}, minimum {min}")]
    StaleToken {
        /// The token presented.
        got: u64,
        /// The minimum accepted.
        min: u64,
    },
    /// The writer fence file is not usable; the host does not start and no write is made
    /// until it is put right (fail closed, never a reset to 1).
    #[error("writer fence file: {0}")]
    Fence(crate::FenceFault),
    /// The reader withheld an entry: an edit's bindings did not match (SE-16 fail closed).
    #[error("entry {0} withheld: redaction failed")]
    RedactionFailed(String),
    /// No such entry at or below the commit watermark.
    #[error("no committed entry {0}")]
    NoEntry(String),
    /// A blob is missing or does not match its content address.
    #[error("blob {0} missing or damaged")]
    BlobMissing(String),
    /// Every read of this blob is withheld (a CN-20 deletion target is pending).
    #[error("blob {0} withheld")]
    BlobWithheld(String),
    /// Encryption or decryption under the owner-scoped key failed.
    #[error("quarantine crypto failed")]
    Crypto,
    /// An earlier write to the journal failed part-way; the store accepts no more writes
    /// until it is reopened (and recovers from what is on disk).
    #[error("the journal write failed earlier; reopen the store")]
    Poisoned,
    /// A name or address that would become a path component is not safe (separator, `..`,
    /// empty, or not a content address).
    #[error("{0:?} is not a valid name")]
    BadName(String),
    /// Another opener holds this bot's journal (an exclusive OS-level hold); a second writer
    /// is refused.
    #[error("the journal of bot {0} is held by another opener")]
    Locked(String),
    /// The key file is not usable; the reason never contains key bytes.
    #[error("key file refused: {0}")]
    KeyFile(&'static str),
    /// The operating system's random source could not supply bytes; no key, nonce or id is
    /// made from a weaker source.
    #[error("the operating system's random source failed")]
    Entropy,
    /// A memory item's in-place rewrite failed (CN-20 memory pass).
    #[error("rewrite of memory item {0} failed")]
    MemoryRewriteFailed(String),
    /// Every read of this memory scope is withheld (a quarantine copy's deletion is failing).
    #[error("memory scope {0} withheld")]
    MemoryWithheld(String),
    /// `append_system` was given a change that is not a router system record for this bot.
    #[error("not a router system record")]
    NotSystemRecord,
    /// The same nonce came with a different digest and the acceptance is not flagged (GW-13).
    #[error("nonce reuse")]
    NonceReuse,
    /// An owner command came without an authenticated owner session (CT-67 prune).
    #[error("an authenticated owner session is required")]
    Unauthenticated,
    /// The prune's preconditions do not hold; nothing was changed (CT-67).
    #[error("not prunable: {0}")]
    NotPrunable(String),
    /// A replay cursor lies inside an archived segment: resync from the anchor checkpoint
    /// (CT-67, owner decision 2).
    #[error("cursor archived: resync from sequence {anchor_seq}")]
    CursorArchived {
        /// The anchor checkpoint's commit sequence.
        anchor_seq: u64,
    },
    /// Admission refused a new send: the typed conversation-too-large error (TS-9).
    #[error("conversation too large: {size} bytes over the hard limit {hard_limit}")]
    ConversationTooLarge {
        /// Current size.
        size: u64,
        /// The hard limit.
        hard_limit: u64,
    },
    /// No bot of that id is open on this host.
    #[error("no bot {0}")]
    NoBot(String),
    /// A deletion was refused or failed.
    #[error("deletion of {0} failed")]
    DeleteFailed(String),
    /// The quarantine item's recovery run is in progress or blocked; nothing was deleted
    /// (TS-23 round 4).
    #[error("recovery in progress: run {0}")]
    RecoveryInProgress(String),
    /// No open recovery run of that id.
    #[error("no open recovery run {0}")]
    NoRun(String),
    /// This bot holds no quarantine item of that id.
    #[error("no quarantine item {0}")]
    NoQuarantineItem(String),
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Serde(e.to_string())
    }
}

impl From<bot_proto::canonical::CanonicalError> for Error {
    fn from(e: bot_proto::canonical::CanonicalError) -> Self {
        Self::Serde(e.to_string())
    }
}
