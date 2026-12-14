//! The paging port: recall over the conversation's paging index and the epoch-commit hook
//! (amendment 01).

use bot_proto::ids::{EntryId, Generation, OperationId, Seq};

/// A recall query: the recall tool's call in the owner 1:1 turn (PG-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallQuery {
    /// The recall call's operation id; the embedding usage record binds to it (PG-34, TR-27).
    pub op: OperationId,
    /// The query text, already redacted.
    pub text: String,
    /// The most hits wanted.
    pub limit: u32,
}

/// One recall hit: a pointer into the journal, never a copy that outlives it (PG-29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallHit {
    /// The entry.
    pub entry_id: EntryId,
    /// The entry revision the hit was indexed at.
    pub revision: u64,
    /// The matched text, in corrected form.
    pub excerpt: String,
}

/// A committed compaction epoch, reported to the paging index (PG-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpochCommitted {
    /// The new epoch generation (TR-23).
    pub generation: Generation,
    /// The journal sequence the epoch covers.
    pub through: Seq,
}

/// The conversation paging index of one bot (amendment 01: PG-3, PG-25, PG-29, PG-33, PG-34).
pub trait Paging {
    /// A paging failure. Recall failures are reported to the model as a failed tool call;
    /// cold-build failures change nothing (best effort, PG-25).
    type Error: std::error::Error + Send + Sync + 'static;

    /// Runs a recall query (PG-3). Only the owner 1:1 turn offers the recall tool.
    ///
    /// # Errors
    ///
    /// The index could not answer.
    fn recall(&mut self, query: &RecallQuery) -> Result<Vec<RecallHit>, Self::Error>;

    /// Tells the index an epoch committed, so it may schedule a cold build (PG-25).
    ///
    /// # Errors
    ///
    /// The build could not be scheduled; the caller reports it and carries on.
    fn epoch_committed(&mut self, epoch: &EpochCommitted) -> Result<(), Self::Error>;
}
