//! The durable turn driver (TR-8f, TR-27, TR-29, TR-30, GW-16 durable part): runs the
//! `bot-core` turn logic against the ports, one checkpoint per step. Node N15.
//!
//! Every durable step of an attempt (its start, each checkpoint, each operation intent) is one
//! append gated on the run generation (`bot_core::turn::RUN_POINTER`). Fencing a zombie
//! attempt is one gated append of its interruption, which moves the generation, so every later
//! step of the zombie is refused as stale and it performs nothing (GW-16). Side effects follow
//! intent, perform, outcome (TR-27); an intent with no outcome is reconciled by
//! [`crate::lookup`] before any retry or continuation.

use std::collections::{BTreeMap, BTreeSet};

use bot_core::epoch::Writer;
use bot_core::ports::{ChangeWrite, EntryWrite, Gate, GateOutcome, Journal, JournalWrite};
use bot_core::redacted::Redacted;
use bot_core::turn::RUN_POINTER;
use bot_proto::ids::{AttemptId, Digest, EntryId, Generation, IdError, OperationId, Seq, TurnId};
use bot_proto::journal::{InterruptCause, JournalChange, OperationKind, OperationResult};

use crate::lookup::{
    DestinationClass, IntentState, LookupAnswer, Matcher, Reconciliation, RecordedIntent, Scope,
    Standing, Step,
};

/// The entry kind of an attempt's start record (maps the attempt to its logical work).
pub const ATTEMPT_KIND: &str = "attempt";
/// The entry kind of a checkpoint.
pub const CHECKPOINT_KIND: &str = "checkpoint";
/// The entry kind of an operation recorded unknown (TR-30).
pub const UNKNOWN_KIND: &str = "operation_unknown";
/// The entry kind of a late answer attached to an unknown operation (TR-30).
pub const LATE_KIND: &str = "operation_late";
/// The entry kind of a not-found reconciliation (TR-30).
pub const NOT_FOUND_KIND: &str = "operation_not_found";

/// A side-effect destination (TR-30).
pub trait Destination {
    /// A failure to reach the destination.
    type Error: std::error::Error + Send + Sync + 'static;

    /// The destination's declared class.
    fn class(&self) -> DestinationClass;

    /// Performs the operation under `op`.
    ///
    /// # Errors
    ///
    /// The destination could not be reached; the outcome is then uncertain.
    fn perform(
        &mut self,
        op: &OperationId,
        input: &Redacted,
    ) -> Result<OperationResult, Self::Error>;

    /// Looks the operation up by id.
    ///
    /// # Errors
    ///
    /// The lookup could not reach the destination.
    fn lookup(&mut self, op: &OperationId) -> Result<LookupAnswer, Self::Error>;
}

/// A driver failure.
#[derive(Debug, thiserror::Error)]
pub enum DriverError<J: std::error::Error + Send + Sync + 'static> {
    /// A record id is not a valid id.
    #[error("invalid record id: {0}")]
    Id(#[from] IdError),
    /// The journal failed.
    #[error("journal failed: {0}")]
    Journal(#[source] J),
}

/// The attempt was fenced: a newer generation owns the run, so this attempt is a zombie and
/// its step was not written (GW-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fenced {
    /// The run's current generation.
    pub current: Generation,
}

/// One running attempt of a logical work item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    work: String,
    turn: TurnId,
    id: AttemptId,
    generation: Generation,
    ops: u64,
    checkpoints: u64,
    last_checkpoint: Option<Seq>,
}

/// A side-effecting operation about to be performed: its id, kind and fingerprint (TR-27,
/// TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// The operation id, assigned when its intent is written and never reused.
    pub op: OperationId,
    /// What kind.
    pub kind: OperationKind,
    /// The canonical fingerprint of its complete normalized input.
    pub fingerprint: Digest,
}

/// What performing an operation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Performed {
    /// Performed now, outcome recorded.
    Done(OperationResult),
    /// The intent was refused as stale: this attempt is fenced and nothing was performed.
    Fenced(Fenced),
    /// The destination failed after the intent: the outcome is uncertain until reconciled.
    Uncertain(OperationId),
}

/// A gated step: its sequence and the run's new generation, or the fence that refused it.
type GatedStep = Result<(Seq, Generation), Fenced>;

fn gated<J: Journal>(
    journal: &mut J,
    expected: Generation,
    write: &JournalWrite,
) -> Result<GatedStep, DriverError<J::Error>> {
    let gate = Gate {
        pointer: RUN_POINTER.to_owned(),
        expected,
    };
    Ok(
        match journal
            .append_gated(&gate, write)
            .map_err(DriverError::Journal)?
        {
            GateOutcome::Committed {
                appended,
                generation,
            } => Ok((appended.seq, generation)),
            GateOutcome::Stale { current } => Err(Fenced { current }),
        },
    )
}

fn entry(
    writer: &Writer,
    entry_id: EntryId,
    kind: &str,
    fields: BTreeMap<String, String>,
) -> JournalWrite {
    JournalWrite::Entry(EntryWrite {
        entry_id,
        kind: kind.to_owned(),
        principal: writer.principal.clone(),
        actor_bot: writer.actor_bot.clone(),
        fields,
        op: None,
    })
}

fn change(writer: &Writer, change: JournalChange) -> JournalWrite {
    JournalWrite::Change(ChangeWrite {
        principal: writer.principal.clone(),
        actor_bot: writer.actor_bot.clone(),
        change,
    })
}

impl Attempt {
    /// Starts an attempt: one gated append of its start record at the run's current generation.
    ///
    /// # Errors
    ///
    /// An id is invalid or the journal failed.
    pub fn start<J: Journal>(
        journal: &mut J,
        writer: &Writer,
        work: &str,
        turn: TurnId,
        id: AttemptId,
    ) -> Result<Result<Self, Fenced>, DriverError<J::Error>> {
        let expected = journal
            .generation(RUN_POINTER)
            .map_err(DriverError::Journal)?;
        let fields = BTreeMap::from([
            ("work".to_owned(), work.to_owned()),
            ("turn".to_owned(), turn.to_string()),
            ("attempt".to_owned(), id.to_string()),
        ]);
        let write = entry(
            writer,
            EntryId::new(format!("attempt-{id}"))?,
            ATTEMPT_KIND,
            fields,
        );
        Ok(
            gated(journal, expected, &write)?.map(|(_, generation)| Self {
                work: work.to_owned(),
                turn,
                id,
                generation,
                ops: 0,
                checkpoints: 0,
                last_checkpoint: None,
            }),
        )
    }

    /// The attempt id.
    #[must_use]
    pub fn id(&self) -> &AttemptId {
        &self.id
    }

    /// The logical work id.
    #[must_use]
    pub fn work(&self) -> &str {
        &self.work
    }

    /// The run generation this attempt holds.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// The sequence of this attempt's last checkpoint, if any.
    #[must_use]
    pub const fn last_checkpoint(&self) -> Option<Seq> {
        self.last_checkpoint
    }

    /// A fresh operation id for a new operation of this attempt; never reused.
    ///
    /// # Errors
    ///
    /// The id is invalid.
    pub fn next_op(&mut self) -> Result<OperationId, IdError> {
        self.ops += 1;
        OperationId::new(format!("op-{}-{}", self.id, self.ops))
    }

    /// Writes one checkpoint (one per step), gated on the run generation.
    ///
    /// # Errors
    ///
    /// An id is invalid or the journal failed. A fenced attempt is `Ok(Err(Fenced))`.
    pub fn checkpoint<J: Journal>(
        &mut self,
        journal: &mut J,
        writer: &Writer,
        state: BTreeMap<String, String>,
    ) -> Result<Result<Seq, Fenced>, DriverError<J::Error>> {
        self.checkpoints += 1;
        let mut fields = state;
        fields.insert("work".to_owned(), self.work.clone());
        fields.insert("attempt".to_owned(), self.id.to_string());
        let id = EntryId::new(format!("checkpoint-{}-{}", self.id, self.checkpoints))?;
        let write = entry(writer, id, CHECKPOINT_KIND, fields);
        Ok(
            gated(journal, self.generation, &write)?.map(|(seq, generation)| {
                self.generation = generation;
                self.last_checkpoint = Some(seq);
                seq
            }),
        )
    }

    /// Performs a side effect as intent, perform, outcome (TR-27). The intent is gated, so a
    /// fenced attempt performs nothing.
    ///
    /// # Errors
    ///
    /// The journal failed. A journal failure after the perform leaves the operation uncertain
    /// in the journal, to be reconciled on restart.
    pub fn perform<J: Journal, D: Destination>(
        &mut self,
        journal: &mut J,
        writer: &Writer,
        destination: &mut D,
        operation: Operation,
        input: &Redacted,
    ) -> Result<Performed, DriverError<J::Error>> {
        let Operation {
            op,
            kind,
            fingerprint,
        } = operation;
        let intent = change(
            writer,
            JournalChange::Intent {
                op: op.clone(),
                attempt: self.id.clone(),
                kind,
                delivery: None,
                fingerprint,
            },
        );
        match gated(journal, self.generation, &intent)? {
            Err(fenced) => return Ok(Performed::Fenced(fenced)),
            Ok((_, generation)) => self.generation = generation,
        }
        Self::finish(journal, writer, destination, op, input)
    }

    /// Performs an operation whose intent is already recorded (a not-found reconciliation, or
    /// a regenerated call that corresponds to it), under the same operation id.
    ///
    /// # Errors
    ///
    /// The journal failed.
    pub fn perform_recorded<J: Journal, D: Destination>(
        &mut self,
        journal: &mut J,
        writer: &Writer,
        destination: &mut D,
        op: OperationId,
        input: &Redacted,
    ) -> Result<Performed, DriverError<J::Error>> {
        let current = journal
            .generation(RUN_POINTER)
            .map_err(DriverError::Journal)?;
        if current != self.generation {
            return Ok(Performed::Fenced(Fenced { current }));
        }
        Self::finish(journal, writer, destination, op, input)
    }

    fn finish<J: Journal, D: Destination>(
        journal: &mut J,
        writer: &Writer,
        destination: &mut D,
        op: OperationId,
        input: &Redacted,
    ) -> Result<Performed, DriverError<J::Error>> {
        let Ok(result) = destination.perform(&op, input) else {
            return Ok(Performed::Uncertain(op));
        };
        journal
            .append(&change(
                writer,
                JournalChange::Outcome {
                    op,
                    result: result.clone(),
                },
            ))
            .map_err(DriverError::Journal)?;
        Ok(Performed::Done(result))
    }

    /// A matcher for regenerated calls of this attempt (TR-30): intents of this logical work
    /// after the resumed checkpoint (or after `first_start` when none was resumed), plus any
    /// carried scopes.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn matcher<J: Journal>(
        &self,
        journal: &J,
        resumed: Option<Seq>,
        first_start: Seq,
        carried: &[Scope],
    ) -> Result<Matcher, DriverError<J::Error>> {
        let mut scopes = vec![Scope {
            work: self.work.clone(),
            after: resumed.unwrap_or(first_start),
        }];
        scopes.extend_from_slice(carried);
        Ok(Matcher::new(read_intents(journal)?, &scopes))
    }
}

/// Fences a zombie attempt (GW-16 durable part): one gated append of its interruption with
/// cause `zombie`, which moves the run generation so every later step of the zombie is stale.
///
/// # Errors
///
/// The journal failed. A generation that moved since `expected` is `Ok(Err(Fenced))`.
pub fn fence_zombie<J: Journal>(
    journal: &mut J,
    writer: &Writer,
    turn: TurnId,
    attempt: AttemptId,
    expected: Generation,
) -> Result<Result<Generation, Fenced>, DriverError<J::Error>> {
    let write = change(
        writer,
        JournalChange::Interrupted {
            turn,
            attempt,
            cause: InterruptCause::Zombie,
        },
    );
    Ok(gated(journal, expected, &write)?.map(|(_, generation)| generation))
}

/// Every recorded intent with what it came to, in journal order (TR-30).
///
/// # Errors
///
/// The journal could not be read.
pub fn read_intents<J: Journal>(journal: &J) -> Result<Vec<RecordedIntent>, DriverError<J::Error>> {
    let records = journal.since(Seq(0)).map_err(DriverError::Journal)?;
    let mut work_of: BTreeMap<String, String> = BTreeMap::new();
    let mut outcomes: BTreeMap<OperationId, OperationResult> = BTreeMap::new();
    let mut unknown: BTreeSet<String> = BTreeSet::new();
    let mut not_found: BTreeSet<String> = BTreeSet::new();
    for c in &records {
        match &c.write {
            JournalWrite::Entry(e) if e.kind == ATTEMPT_KIND => {
                if let (Some(a), Some(w)) = (e.fields.get("attempt"), e.fields.get("work")) {
                    work_of.insert(a.clone(), w.clone());
                }
            }
            JournalWrite::Entry(e) if e.kind == UNKNOWN_KIND => {
                unknown.extend(e.fields.get("op").cloned());
            }
            JournalWrite::Entry(e) if e.kind == NOT_FOUND_KIND => {
                not_found.extend(e.fields.get("op").cloned());
            }
            JournalWrite::Change(ch) => {
                if let JournalChange::Outcome { op, result } = &ch.change {
                    outcomes.insert(op.clone(), result.clone());
                }
            }
            JournalWrite::Entry(_) => {}
        }
    }
    Ok(records
        .iter()
        .filter_map(|c| match &c.write {
            JournalWrite::Change(ch) => match &ch.change {
                JournalChange::Intent {
                    op,
                    attempt,
                    fingerprint,
                    ..
                } => {
                    let key = op.to_string();
                    let state = if unknown.contains(&key) {
                        IntentState::Unknown
                    } else if let Some(result) = outcomes.get(op) {
                        IntentState::Settled(result.clone())
                    } else if not_found.contains(&key) {
                        IntentState::NotFound
                    } else {
                        IntentState::Uncertain
                    };
                    Some(RecordedIntent {
                        op: op.clone(),
                        work: work_of.get(attempt.as_str()).cloned().unwrap_or_default(),
                        fingerprint: *fingerprint,
                        seq: c.seq,
                        state,
                    })
                }
                _ => None,
            },
            JournalWrite::Entry(_) => None,
        })
        .collect())
}

/// The operations a restart must reconcile before any retry or continuation (TR-27): intents
/// with no outcome, including those recorded unknown (whose answers are only journaled late).
///
/// # Errors
///
/// The journal could not be read.
pub fn uncertain<J: Journal>(journal: &J) -> Result<Vec<RecordedIntent>, DriverError<J::Error>> {
    Ok(read_intents(journal)?
        .into_iter()
        .filter(|i| matches!(i.state, IntentState::Uncertain | IntentState::Unknown))
        .collect())
}

/// What one reconciliation step did (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconciled {
    /// The outcome is recorded; give the model this result.
    Recorded(OperationResult),
    /// Look up again at the returned step's time.
    Pending(Step),
    /// Recorded not-found: the operation never ran and may be performed under the same id.
    NotFound,
    /// Recorded unknown: the owner is told and the model is told the outcome is unknown.
    Unknown,
    /// A late answer attached to the unknown record; nothing is performed.
    Late,
}

/// Runs one reconciliation step for `intent` against its destination and records what it
/// decides (TR-30). Nothing is ever performed here.
///
/// # Errors
///
/// An id is invalid or the journal failed.
pub fn reconcile<J: Journal, D: Destination>(
    journal: &mut J,
    writer: &Writer,
    destination: &mut D,
    intent: &RecordedIntent,
    reconciliation: &Reconciliation,
    now: bot_proto::ids::TimestampMs,
) -> Result<Reconciled, DriverError<J::Error>> {
    let answer = if reconciliation.can_look_up() || intent.state == IntentState::Unknown {
        destination.lookup(&intent.op).ok()
    } else {
        None
    };
    let step = reconciliation.step(now, answer);
    let op_fields = |extra: &[(&str, String)]| {
        let mut f = BTreeMap::from([("op".to_owned(), intent.op.to_string())]);
        for (k, v) in extra {
            f.insert((*k).to_owned(), v.clone());
        }
        f
    };
    Ok(match step {
        Step::Record(result) => {
            journal
                .append(&change(
                    writer,
                    JournalChange::Outcome {
                        op: intent.op.clone(),
                        result: result.clone(),
                    },
                ))
                .map_err(DriverError::Journal)?;
            Reconciled::Recorded(result)
        }
        Step::LookAgainAt(_) => Reconciled::Pending(step),
        Step::PerformUnderSameId => {
            let id = EntryId::new(format!("not-found-{}", intent.op))?;
            journal
                .append(&entry(writer, id, NOT_FOUND_KIND, op_fields(&[])))
                .map_err(DriverError::Journal)?;
            Reconciled::NotFound
        }
        Step::RecordUnknown(why) => {
            if intent.state != IntentState::Unknown {
                let id = EntryId::new(format!("unknown-{}", intent.op))?;
                journal
                    .append(&entry(
                        writer,
                        id,
                        UNKNOWN_KIND,
                        op_fields(&[("reason", why.tag().to_owned())]),
                    ))
                    .map_err(DriverError::Journal)?;
            }
            Reconciled::Unknown
        }
        Step::Late(answer) => {
            let n = journal.watermark().0;
            let id = EntryId::new(format!("late-{}-{n}", intent.op))?;
            journal
                .append(&entry(
                    writer,
                    id,
                    LATE_KIND,
                    op_fields(&[("answer", format!("{answer:?}"))]),
                ))
                .map_err(DriverError::Journal)?;
            Reconciled::Late
        }
    })
}

/// The standing of an intent for [`Reconciliation::new`].
#[must_use]
pub fn standing(intent: &RecordedIntent) -> Standing {
    if intent.state == IntentState::Unknown {
        Standing::RecordedUnknown
    } else {
        Standing::Uncertain
    }
}
