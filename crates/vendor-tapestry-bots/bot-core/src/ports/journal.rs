//! The journal port: one bot's chain journal as the runner and projections see it.

use std::collections::BTreeMap;

use bot_proto::ids::{AgentId, EntryId, Generation, OperationId, PrincipalId, RecordId, Seq};
use bot_proto::journal::JournalChange;

/// A transcript entry to append (TS-1, TS-18): fields are plain text; the journal applies the
/// redactor and moves large fields to side blobs (TS-7, TS-12, TS-19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryWrite {
    /// The entry; unique within the bot's transcript.
    pub entry_id: EntryId,
    /// The entry kind (`user_message`, `delivery`, `tool_call`, `checkpoint`, ...).
    pub kind: String,
    /// The human the record acts for (TR-28).
    pub principal: PrincipalId,
    /// The acting bot, or [`AgentId::system`] for system records (TR-28, TS-22).
    pub actor_bot: AgentId,
    /// Fields by path.
    pub fields: BTreeMap<String, String>,
    /// The operation id of a lookup-capable side effect such as a delivery (TR-27, TR-30,
    /// TS-18). An entry whose operation id is already committed is not written twice.
    pub op: Option<OperationId>,
}

/// A typed runner record to append: acceptance, turn start, interruption, intent, outcome,
/// approval consumption, wake and fire records (TR-27, TR-29, GW-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeWrite {
    /// The human the record acts for (TR-28).
    pub principal: PrincipalId,
    /// The acting bot, or [`AgentId::system`] for system records (TR-28).
    pub actor_bot: AgentId,
    /// The change.
    pub change: JournalChange,
}

/// One append: exactly one durable prepare and commit pair (TS-18, C2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalWrite {
    /// A transcript entry.
    Entry(EntryWrite),
    /// A typed runner record.
    Change(ChangeWrite),
}

/// What an append reports once the write is durable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    /// The commit record's sequence: the replay cursor (TS-27, GW-2).
    pub seq: Seq,
    /// The prepare record's durable id (TS-18).
    pub record_id: RecordId,
    /// The record's TS-25 digest in its wire form. Never pin it in a golden fixture before the
    /// TS-25 golden fix lands.
    pub digest: String,
    /// Set when the entry's operation id was already committed and nothing new was written;
    /// the fields above then describe the earlier record (TS-18 lookup).
    pub replayed: bool,
}

/// A committed record, as replay and lookup return it (at or below the watermark, TS-27).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    /// The commit record's sequence.
    pub seq: Seq,
    /// The prepare record's durable id.
    pub record_id: RecordId,
    /// The record's TS-25 digest in its wire form.
    pub digest: String,
    /// What was written, with entry fields in their stored (redacted) form.
    pub write: JournalWrite,
}

/// One entry in its current, corrected form (TS-20, CN-20).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRead {
    /// The entry.
    pub entry_id: EntryId,
    /// The entry kind.
    pub kind: String,
    /// Number of committed corrections.
    pub revision: u64,
    /// The human the entry acts for.
    pub principal: PrincipalId,
    /// The acting bot.
    pub actor_bot: AgentId,
    /// Corrected fields.
    pub fields: BTreeMap<String, String>,
}

/// A generation precondition on an append: a compare-and-set state pointer (TS-6, TR-19,
/// TR-23). The append commits only when the pointer is still at `expected`; it then moves the
/// pointer to `expected.next()` in the same append.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// The pointer's name, such as `run` or `epoch`.
    pub pointer: String,
    /// The generation the caller read.
    pub expected: Generation,
}

/// The answer to a gated append.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// Committed; the pointer is now at `generation`.
    Committed {
        /// The append.
        appended: Appended,
        /// The pointer's new generation.
        generation: Generation,
    },
    /// Refused: a stale generation never writes (TR-19, TR-23). Nothing was appended.
    Stale {
        /// The pointer's current generation.
        current: Generation,
    },
}

/// One bot's chain journal: the authority for every transition that matters for exactly-once
/// behavior (TS-18, TS-25, TS-27, TR-27, TR-29, TR-30, GW-13).
///
/// Every method that returns has made its effect durable; a crash between calls leaves either
/// the whole append or none of it.
pub trait Journal {
    /// A journal failure: I/O, crash, redaction failure or a refused principal (TR-28).
    type Error: std::error::Error + Send + Sync + 'static;

    /// Appends one record.
    ///
    /// # Errors
    ///
    /// The append did not become durable.
    fn append(&mut self, write: &JournalWrite) -> Result<Appended, Self::Error>;

    /// Appends one record under a generation precondition (TS-6, TR-19, TR-23).
    ///
    /// # Errors
    ///
    /// The append did not become durable. A stale generation is not an error: it is
    /// [`GateOutcome::Stale`].
    fn append_gated(
        &mut self,
        gate: &Gate,
        write: &JournalWrite,
    ) -> Result<GateOutcome, Self::Error>;

    /// The current generation of a state pointer; a pointer never written is at generation 0.
    ///
    /// # Errors
    ///
    /// The pointer could not be read.
    fn generation(&self, pointer: &str) -> Result<Generation, Self::Error>;

    /// The committed entry written under `op`, if any: the lookup-by-id answer of the
    /// transcript and delivery destination (TR-30, TS-18).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn lookup_op(&self, op: &OperationId) -> Result<Option<Committed>, Self::Error>;

    /// One entry in corrected form, or `None` when the entry does not exist.
    ///
    /// # Errors
    ///
    /// The entry exists but could not be read.
    fn read_entry(&self, entry: &EntryId) -> Result<Option<EntryRead>, Self::Error>;

    /// Every committed record with a sequence above `after`, in commit order (replay, GW-2,
    /// TS-27). `Seq(0)` reads from the start.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn since(&self, after: Seq) -> Result<Vec<Committed>, Self::Error>;

    /// The commit watermark: the sequence of the last committed record (TS-27).
    fn watermark(&self) -> Seq;
}
