//! The transcript writer of one bot: entries and updates, compare-and-set state pointers, the
//! generation gate with its fencing token, checkpoint records and consistent copies (TS-1,
//! TS-4, TS-5, TS-6, TS-8, TS-22).
//!
//! Every write names the owner principal and the acting bot; a write naming a second
//! principal, or the system id in place of a bot, is refused (TS-22). Every gated write
//! records the writer's fencing token, and a writer whose token is older than one already
//! recorded is refused even when its generation matches (TS-6).

use std::collections::BTreeMap;

use bot_core::ports::{Appended, Committed, EntryWrite, Gate, GateOutcome, Journal, JournalWrite};
use bot_proto::ids::{AgentId, EntryId, FenceToken, Generation, OperationId, PrincipalId, Seq};

use crate::projection::{REVISION_FIELD, STREAMING_FIELD, TARGET_FIELD, UPDATE_KIND};

/// Field of a gated write holding the writer's fencing token.
pub const FENCE_FIELD: &str = "_fence";
/// Kind of a state-pointer record.
pub const POINTER_KIND: &str = "state_pointer";
/// Kind of a checkpoint record (TS-5).
pub const CHECKPOINT_KIND: &str = "checkpoint";
/// The state pointer that gates checkpoint persistence (TS-6, TR-19).
pub const CHECKPOINT_POINTER: &str = "checkpoint";

/// Who writes: the owner principal and the acting bot (TS-22), and the writer's lease fencing
/// token (TS-6; a constant until the M7 lease exists).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    /// The owner principal.
    pub principal: PrincipalId,
    /// The acting bot: the bot responsible for the work, also for system-originated records.
    pub bot: AgentId,
    /// The fencing token.
    pub token: FenceToken,
}

/// A refused or failed transcript write.
#[derive(Debug, thiserror::Error)]
pub enum TranscriptError<E: std::error::Error + 'static> {
    /// The journal failed.
    #[error("journal failed")]
    Journal(#[source] E),
    /// The write names a principal other than the owner (TS-22).
    #[error("record names a second principal `{0}`")]
    SecondPrincipal(PrincipalId),
    /// The write names the system id or another bot as acting bot (TS-22 round 5).
    #[error("record names `{0}` as acting bot")]
    WrongActor(AgentId),
    /// A newer fencing token has written (TS-6).
    #[error("fencing token {mine} is older than {newest}")]
    StaleToken {
        /// This writer's token.
        mine: FenceToken,
        /// The newest token recorded.
        newest: FenceToken,
    },
}

/// The answer to a compare-and-set (TS-4) or a gated write (TS-6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cas {
    /// The write committed and the pointer moved to `generation`.
    Done {
        /// The append.
        appended: Appended,
        /// The new generation.
        generation: Generation,
    },
    /// The pointer moved since the caller read it; nothing was written.
    Conflict {
        /// The pointer's current generation.
        current: Generation,
    },
}

/// One model step's checkpoint (TS-5): human-readable lines only, never secrets (they pass
/// the redactor before the write, TS-19).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkpoint {
    /// The step's role text (`assistant`, `tool`).
    pub role: String,
    /// The visible text.
    pub text: String,
    /// The reasoning text.
    pub thinking: String,
    /// Tool calls made, by name.
    pub tool_calls: Vec<String>,
    /// Tool results received, by tool name.
    pub tool_results: Vec<String>,
}

/// A consistent copy of a journal: every record up to a committed one (TS-8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    /// The last committed record the copy holds.
    pub through: Seq,
    /// The records, in commit order.
    pub records: Vec<Committed>,
}

/// The transcript writer of one bot over its journal.
#[derive(Debug)]
pub struct Transcript<J> {
    journal: J,
    writer: Writer,
}

type Result<T, E> = std::result::Result<T, TranscriptError<E>>;

impl<J: Journal> Transcript<J> {
    /// A writer over `journal`. Recreating a transcript over the same journal keeps every
    /// generation: they live in the journal, never in this value (TS-6).
    pub fn new(journal: J, writer: Writer) -> Self {
        Self { journal, writer }
    }

    /// The journal.
    pub fn journal(&self) -> &J {
        &self.journal
    }

    /// The journal, mutably (for the runner's own record writes).
    pub fn journal_mut(&mut self) -> &mut J {
        &mut self.journal
    }

    /// Gives the journal back.
    pub fn into_journal(self) -> J {
        self.journal
    }

    /// The writer.
    pub fn writer(&self) -> &Writer {
        &self.writer
    }

    /// Checks a write's principal and acting bot (TS-22).
    ///
    /// # Errors
    ///
    /// [`TranscriptError::SecondPrincipal`] or [`TranscriptError::WrongActor`].
    pub fn check(&self, e: &EntryWrite) -> Result<(), J::Error> {
        if e.principal != self.writer.principal {
            return Err(TranscriptError::SecondPrincipal(e.principal.clone()));
        }
        if e.actor_bot != self.writer.bot {
            return Err(TranscriptError::WrongActor(e.actor_bot.clone()));
        }
        Ok(())
    }

    fn entry(&self, id: EntryId, kind: &str, fields: BTreeMap<String, String>) -> EntryWrite {
        EntryWrite {
            entry_id: id,
            kind: kind.to_owned(),
            principal: self.writer.principal.clone(),
            actor_bot: self.writer.bot.clone(),
            fields,
            op: None,
        }
    }

    /// Appends an entry (TS-1, TS-2).
    ///
    /// # Errors
    ///
    /// A refused principal or acting bot, or a journal failure.
    pub fn append(&mut self, entry: &EntryWrite) -> Result<Appended, J::Error> {
        self.check(entry)?;
        self.journal
            .append(&JournalWrite::Entry(entry.clone()))
            .map_err(TranscriptError::Journal)
    }

    /// Appends an entry built from parts; `op` makes it lookup-capable (TS-18).
    ///
    /// # Errors
    ///
    /// A journal failure.
    pub fn append_new(
        &mut self,
        id: EntryId,
        kind: &str,
        fields: BTreeMap<String, String>,
        op: Option<OperationId>,
    ) -> Result<Appended, J::Error> {
        let mut e = self.entry(id, kind, fields);
        e.op = op;
        self.append(&e)
    }

    /// Updates an existing entry to `revision` (TS-20 updates and streaming): the highest
    /// revision wins in every projection; `streaming` keeps the streaming flag set.
    ///
    /// # Errors
    ///
    /// A journal failure.
    pub fn update(
        &mut self,
        target: &EntryId,
        revision: u64,
        mut fields: BTreeMap<String, String>,
        streaming: Streaming,
    ) -> Result<Appended, J::Error> {
        fields.insert(TARGET_FIELD.to_owned(), target.as_str().to_owned());
        fields.insert(REVISION_FIELD.to_owned(), revision.to_string());
        let open = matches!(streaming, Streaming::Open);
        fields.insert(STREAMING_FIELD.to_owned(), open.to_string());
        let id = EntryId::new(format!("{}~r{revision}", target.as_str()))
            .map_err(|_| TranscriptError::WrongActor(self.writer.bot.clone()))?;
        let e = self.entry(id, UPDATE_KIND, fields);
        self.append(&e)
    }

    /// The newest fencing token recorded on the journal.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn newest_token(&self) -> Result<FenceToken, J::Error> {
        let records = self
            .journal
            .since(Seq(0))
            .map_err(TranscriptError::Journal)?;
        Ok(records
            .iter()
            .filter_map(|c| match &c.write {
                JournalWrite::Entry(e) => e.fields.get(FENCE_FIELD)?.parse().ok(),
                JournalWrite::Change(_) => None,
            })
            .map(FenceToken)
            .max()
            .unwrap_or_default())
    }

    /// A write gated on `pointer` being at `expected` and on this writer's token being the
    /// newest (TS-4, TS-6).
    ///
    /// # Errors
    ///
    /// [`TranscriptError::StaleToken`], a refused principal or a journal failure. A moved
    /// pointer is [`Cas::Conflict`], not an error.
    pub fn gated(
        &mut self,
        pointer: &str,
        expected: Generation,
        mut entry: EntryWrite,
    ) -> Result<Cas, J::Error> {
        self.check(&entry)?;
        let newest = self.newest_token()?;
        if self.writer.token < newest {
            return Err(TranscriptError::StaleToken {
                mine: self.writer.token,
                newest,
            });
        }
        entry
            .fields
            .insert(FENCE_FIELD.to_owned(), self.writer.token.0.to_string());
        let gate = Gate {
            pointer: pointer.to_owned(),
            expected,
        };
        let out = self
            .journal
            .append_gated(&gate, &JournalWrite::Entry(entry))
            .map_err(TranscriptError::Journal)?;
        Ok(match out {
            GateOutcome::Committed {
                appended,
                generation,
            } => Cas::Done {
                appended,
                generation,
            },
            GateOutcome::Stale { current } => Cas::Conflict { current },
        })
    }

    /// The current generation of `pointer` (persisted; never reset, TS-6).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn generation(&self, pointer: &str) -> Result<Generation, J::Error> {
        self.journal
            .generation(pointer)
            .map_err(TranscriptError::Journal)
    }

    /// Sets a state pointer to `value` if it is still at `expected` (TS-4): of two writers
    /// that read the same generation, exactly one succeeds and the other gets
    /// [`Cas::Conflict`].
    ///
    /// # Errors
    ///
    /// As [`Transcript::gated`].
    pub fn set_pointer(
        &mut self,
        pointer: &str,
        expected: Generation,
        value: &str,
    ) -> Result<Cas, J::Error> {
        let id = EntryId::new(format!("ptr-{pointer}-{}", expected.next().0))
            .map_err(|_| TranscriptError::WrongActor(self.writer.bot.clone()))?;
        let fields = BTreeMap::from([
            ("pointer".to_owned(), pointer.to_owned()),
            ("value".to_owned(), value.to_owned()),
        ]);
        let e = self.entry(id, POINTER_KIND, fields);
        self.gated(pointer, expected, e)
    }

    /// The value of a state pointer: the value of its newest committed record.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn pointer(&self, pointer: &str) -> Result<Option<String>, J::Error> {
        let records = self
            .journal
            .since(Seq(0))
            .map_err(TranscriptError::Journal)?;
        Ok(records.iter().rev().find_map(|c| match &c.write {
            JournalWrite::Entry(e)
                if e.kind == POINTER_KIND
                    && e.fields.get("pointer").map(String::as_str) == Some(pointer) =>
            {
                e.fields.get("value").cloned()
            }
            _ => None,
        }))
    }

    /// Persists one model step's checkpoint (TS-5), gated on the checkpoint generation the
    /// runner read (TS-6, TR-19): a stale runner never overwrites newer state.
    ///
    /// # Errors
    ///
    /// As [`Transcript::gated`].
    pub fn checkpoint(
        &mut self,
        id: EntryId,
        expected: Generation,
        step: &Checkpoint,
    ) -> Result<Cas, J::Error> {
        let fields = BTreeMap::from([
            ("role".to_owned(), step.role.clone()),
            ("text".to_owned(), step.text.clone()),
            ("thinking".to_owned(), step.thinking.clone()),
            ("tool_calls".to_owned(), step.tool_calls.join("\n")),
            ("tool_results".to_owned(), step.tool_results.join("\n")),
        ]);
        let e = self.entry(id, CHECKPOINT_KIND, fields);
        self.gated(CHECKPOINT_POINTER, expected, e)
    }

    /// A consistent copy (TS-8): every committed record up to the commit watermark, so the
    /// copy ends at a committed record even while writes are in progress.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn copy(&self) -> Result<Copy, J::Error> {
        let through = self.journal.watermark();
        let records = self
            .journal
            .since(Seq(0))
            .map_err(TranscriptError::Journal)?
            .into_iter()
            .filter(|c| c.seq <= through)
            .collect();
        Ok(Copy { through, records })
    }
}

/// Whether an update leaves the entry streaming (TS-20 streaming).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Streaming {
    /// More revisions follow.
    Open,
    /// The final revision: clears the streaming flag.
    Final,
}
