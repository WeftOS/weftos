//! Recovery by work type (TR-29): one decision record per interrupted attempt. Node N15.
//!
//! The table in spec 01 TR-29 is the single recovery rule of the pack. [`decide`] is that
//! table; [`record_decision`] writes the decision once per (logical work id, interrupted
//! attempt id) and a later restart reads it back instead of deciding again;
//! [`record_continuation`] writes the one continuation record of a carried turn.

use std::collections::BTreeMap;

use bot_core::epoch::Writer;
use bot_core::ports::{EntryWrite, Journal, JournalWrite};
use bot_proto::ids::{AcceptanceId, AttemptId, EntryId, IdError};

/// Recovery starts at most this many attempts for one logical work item (TR-29, tunable).
pub const RECOVERY_BOUND: u32 = 3;
/// The entry kind of a recovery decision.
pub const DECISION_KIND: &str = "recovery_decision";
/// The entry kind of a continuation record.
pub const CONTINUATION_KIND: &str = "continuation";

/// The work types of the TR-29 table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkType {
    /// An owner 1:1 turn.
    OwnerTurn,
    /// An owner 1:1 turn parked waiting for a pending approval (TR-31).
    ParkedTurn,
    /// A background wake (revival).
    Revival,
    /// A todo redrive (spec 11 TK-17).
    TodoRedrive(DeliveryIntent),
    /// An agent-message wake (spec 10 CA-3).
    AgentMessageWake,
    /// A routine fire (spec 04 RT-18).
    RoutineFire,
    /// Owner input accepted but not run.
    AcceptedNotRun,
    /// An in-host child run lost with its host.
    InHostChild,
    /// A background shell or delegated workload whose exit was missed.
    MissedExit,
    /// A room-member turn.
    RoomMember(RoomEpoch),
}

/// Whether a todo redrive's delivery intent is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryIntent {
    /// Not recorded.
    NotRecorded,
    /// Recorded: reconcile that delivery by its operation id.
    Recorded,
}

/// Whether a room's epoch is still the one the member turn ran under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoomEpoch {
    /// Current.
    Current,
    /// Moved on.
    Moved,
}

/// What interrupted the work (TR-29 decision record causes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cause {
    /// Superseded by a newer accepted owner input.
    Supersede,
    /// An upgrade restart, a failed upgrade or a restore of the previous version.
    Upgrade,
    /// A crash restart.
    Crash,
    /// Stopped live by the watchdog (spec 15 GW-16).
    Watchdog,
    /// Quiesced.
    Quiesce,
    /// An owner resume through TR-9.
    OwnerResume,
    /// A parked turn's approval reached a terminal state.
    ApprovalOutcome,
    /// An accepted input whose attachment blob is missing, or no longer matches its content
    /// digest, when the input is to run (TR-29, owner ruling on Q14). It does not run: it ends
    /// failed, decided once per acceptance, and is never redriven, carried or resumed through
    /// TR-9. The owner notice is built with the attachments, in M3.
    AttachmentUnavailable,
}

impl Cause {
    /// The record tag.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Cause::Supersede => "supersede",
            Cause::Upgrade => "upgrade",
            Cause::Crash => "crash",
            Cause::Watchdog => "watchdog",
            Cause::Quiesce => "quiesce",
            Cause::OwnerResume => "owner_resume",
            Cause::ApprovalOutcome => "approval_outcome",
            Cause::AttachmentUnavailable => "attachment_unavailable",
        }
    }
}

/// Whether the interrupted work has a checkpoint (a record the running version cannot read
/// counts as missing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Checkpoint {
    /// Present.
    Present,
    /// Missing.
    Missing,
}

/// Everything the table needs about one interruption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Situation {
    /// The work type.
    pub work: WorkType,
    /// What interrupted it.
    pub cause: Cause,
    /// Its checkpoint.
    pub checkpoint: Checkpoint,
    /// The earliest later accepted owner input in the conversation, if any.
    pub later_owner_input: Option<AcceptanceId>,
    /// Attempts recovery already started for this logical work item.
    pub recovery_attempts: u32,
}

/// The outcome words of TR-29, plus the per-row actions that start no attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Run again from the last checkpoint under a new attempt id.
    Continue,
    /// Run again from the saved input under a new attempt id.
    NewAttempt,
    /// End as superseded; carry the request into this input's turn by one continuation record.
    Carried {
        /// The receiving turn's acceptance id.
        into: AcceptanceId,
    },
    /// Start nothing; record and report the interruption.
    ReportAndStop,
    /// Accepted but never run: run once as the first attempt, in ledger order.
    FirstAttempt,
    /// No attempt starts; the recorded delivery is reconciled by its operation id (TR-30).
    ReconcileDelivery,
    /// Look the work up at its recorded destination by its launch identity.
    LookUpAtDestination,
    /// The room's epoch moved on: cancelled, nothing published.
    Cancelled,
    /// The input ends failed and never runs: the one outcome of cause attachment unavailable.
    /// It starts no attempt, so the recovery bound does not touch it, and a later decision
    /// never replaces it.
    Failed,
}

impl Outcome {
    /// The record tag.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Outcome::Continue => "continue",
            Outcome::NewAttempt => "new_attempt",
            Outcome::Carried { .. } => "carried",
            Outcome::ReportAndStop => "report_and_stop",
            Outcome::FirstAttempt => "first_attempt",
            Outcome::ReconcileDelivery => "reconcile_delivery",
            Outcome::LookUpAtDestination => "look_up_at_destination",
            Outcome::Cancelled => "cancelled",
            Outcome::Failed => "failed",
        }
    }

    /// Whether the outcome starts an attempt of the same logical work.
    #[must_use]
    pub const fn starts_attempt(&self) -> bool {
        matches!(self, Outcome::Continue | Outcome::NewAttempt)
    }
}

fn by_checkpoint(checkpoint: Checkpoint, present: Outcome, missing: Outcome) -> Outcome {
    match checkpoint {
        Checkpoint::Present => present,
        Checkpoint::Missing => missing,
    }
}

fn owner_turn(s: &Situation) -> Outcome {
    if let Some(into) = &s.later_owner_input {
        return Outcome::Carried { into: into.clone() };
    }
    match s.cause {
        // A supersede always names the superseding input; without one nothing can be carried.
        Cause::Supersede | Cause::Crash | Cause::Watchdog => Outcome::ReportAndStop,
        Cause::AttachmentUnavailable => Outcome::Failed,
        Cause::Upgrade | Cause::Quiesce | Cause::OwnerResume | Cause::ApprovalOutcome => {
            by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::ReportAndStop)
        }
    }
}

/// The TR-29 table, with the Bound applied: a further interruption after three recovery
/// attempts is report and stop.
#[must_use]
pub fn decide(s: &Situation) -> Outcome {
    // A missing attachment ends the input failed whatever else is true of it: a later owner
    // input does not carry it, a checkpoint does not continue it and the bound does not apply.
    if s.cause == Cause::AttachmentUnavailable {
        return Outcome::Failed;
    }
    let outcome = match s.work {
        WorkType::OwnerTurn => owner_turn(s),
        WorkType::ParkedTurn => match (s.cause, &s.later_owner_input) {
            (Cause::ApprovalOutcome, None) => {
                by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::ReportAndStop)
            }
            _ => owner_turn(s),
        },
        WorkType::Revival => by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::NewAttempt),
        WorkType::TodoRedrive(DeliveryIntent::Recorded) => Outcome::ReconcileDelivery,
        WorkType::TodoRedrive(DeliveryIntent::NotRecorded) => {
            by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::NewAttempt)
        }
        WorkType::AgentMessageWake => match s.cause {
            Cause::Watchdog => Outcome::ReportAndStop,
            _ => by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::NewAttempt),
        },
        WorkType::RoutineFire | WorkType::InHostChild => {
            by_checkpoint(s.checkpoint, Outcome::Continue, Outcome::ReportAndStop)
        }
        WorkType::AcceptedNotRun => Outcome::FirstAttempt,
        WorkType::MissedExit => Outcome::LookUpAtDestination,
        WorkType::RoomMember(RoomEpoch::Moved) => Outcome::Cancelled,
        WorkType::RoomMember(RoomEpoch::Current) => Outcome::NewAttempt,
    };
    if outcome.starts_attempt() && s.recovery_attempts >= RECOVERY_BOUND {
        Outcome::ReportAndStop
    } else {
        outcome
    }
}

/// One recovery decision, as recorded (TR-29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The logical work id.
    pub work: String,
    /// The interrupted attempt.
    pub interrupted: AttemptId,
    /// The cause tag.
    pub cause: String,
    /// The outcome tag.
    pub outcome: String,
    /// The new attempt, when the outcome starts one.
    pub new_attempt: Option<AttemptId>,
}

/// Whether a decision was written now or read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// Written by this call.
    Fresh(Decision),
    /// Already recorded: a later restart reads it instead of deciding again.
    Existing(Decision),
}

/// A recovery-record failure.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError<E: std::error::Error + Send + Sync + 'static> {
    /// The record id is not a valid id.
    #[error("invalid record id: {0}")]
    Id(#[from] IdError),
    /// The journal failed.
    #[error("journal failed: {0}")]
    Journal(#[source] E),
    /// A stored decision could not be read back.
    #[error("malformed recovery record {0}")]
    Malformed(String),
}

fn decision_entry(work: &str, interrupted: &AttemptId, resume: bool) -> Result<EntryId, IdError> {
    let suffix = if resume { "-resume" } else { "" };
    EntryId::new(format!("decision-{work}-{interrupted}{suffix}"))
}

fn parse_decision(fields: &BTreeMap<String, String>) -> Option<Decision> {
    Some(Decision {
        work: fields.get("work")?.clone(),
        interrupted: AttemptId::new(fields.get("interrupted")?.clone()).ok()?,
        cause: fields.get("cause")?.clone(),
        outcome: fields.get("outcome")?.clone(),
        new_attempt: match fields.get("new_attempt") {
            Some(a) => Some(AttemptId::new(a.clone()).ok()?),
            None => None,
        },
    })
}

fn read_decision<J: Journal>(
    journal: &J,
    entry: &EntryId,
) -> Result<Option<Decision>, RecoveryError<J::Error>> {
    match journal.read_entry(entry).map_err(RecoveryError::Journal)? {
        None => Ok(None),
        Some(read) => parse_decision(&read.fields)
            .map(Some)
            .ok_or_else(|| RecoveryError::Malformed(entry.to_string())),
    }
}

/// Writes one recovery decision once per (logical work id, interrupted attempt id) (TR-29).
/// The one exception is an owner resume through TR-9, which may replace a report-and-stop
/// decision with a continue decision, once; a failed decision (attachment unavailable) is
/// never replaced.
///
/// # Errors
///
/// An id is invalid, the journal failed, or a stored record is malformed.
pub fn record_decision<J: Journal>(
    journal: &mut J,
    writer: &Writer,
    decision: Decision,
) -> Result<Recorded, RecoveryError<J::Error>> {
    let first = decision_entry(&decision.work, &decision.interrupted, false)?;
    let resume = decision.cause == Cause::OwnerResume.tag();
    let entry = if resume {
        match read_decision(journal, &first)? {
            Some(prior) if prior.outcome == Outcome::ReportAndStop.tag() => {
                decision_entry(&decision.work, &decision.interrupted, true)?
            }
            Some(prior) => return Ok(Recorded::Existing(prior)),
            None => first,
        }
    } else {
        first
    };
    if let Some(prior) = read_decision(journal, &entry)? {
        return Ok(Recorded::Existing(prior));
    }
    let mut fields = BTreeMap::from([
        ("work".to_owned(), decision.work.clone()),
        ("interrupted".to_owned(), decision.interrupted.to_string()),
        ("cause".to_owned(), decision.cause.clone()),
        ("outcome".to_owned(), decision.outcome.clone()),
    ]);
    if let Some(a) = &decision.new_attempt {
        fields.insert("new_attempt".to_owned(), a.to_string());
    }
    let write = JournalWrite::Entry(EntryWrite {
        entry_id: entry,
        kind: DECISION_KIND.to_owned(),
        principal: writer.principal.clone(),
        actor_bot: writer.actor_bot.clone(),
        fields,
        op: None,
    });
    journal.append(&write).map_err(RecoveryError::Journal)?;
    Ok(Recorded::Fresh(decision))
}

/// The internal continuation record of a carried turn (TR-29): written once, keyed by the
/// carried work's acceptance id, so a second restart never writes it again. Returns whether it
/// was written by this call.
///
/// # Errors
///
/// An id is invalid or the journal failed.
pub fn record_continuation<J: Journal>(
    journal: &mut J,
    writer: &Writer,
    carried: &AcceptanceId,
    into: &AcceptanceId,
    checkpoint: Option<&EntryId>,
) -> Result<bool, RecoveryError<J::Error>> {
    let entry = EntryId::new(format!("continuation-{carried}"))?;
    if journal
        .read_entry(&entry)
        .map_err(RecoveryError::Journal)?
        .is_some()
    {
        return Ok(false);
    }
    let mut fields = BTreeMap::from([
        ("carried".to_owned(), carried.to_string()),
        ("into".to_owned(), into.to_string()),
    ]);
    match checkpoint {
        Some(c) => fields.insert("checkpoint".to_owned(), c.to_string()),
        None => fields.insert("progress".to_owned(), "none".to_owned()),
    };
    journal
        .append(&JournalWrite::Entry(EntryWrite {
            entry_id: entry,
            kind: CONTINUATION_KIND.to_owned(),
            principal: writer.principal.clone(),
            actor_bot: writer.actor_bot.clone(),
            fields,
            op: None,
        }))
        .map_err(RecoveryError::Journal)?;
    Ok(true)
}
