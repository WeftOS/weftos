//! The chain journal record (decisions C1 and C2; TS-18, TS-22, GW-13, TR-27, SB-18, RT-18).
//!
//! The journal is the authority: every transition that matters for exactly-once behavior is
//! **one** JSONL record, made durable before anyone is told it happened. In particular
//! acceptance plus enqueue is one [`JournalChange::Accepted`] record holding both the
//! acceptance record and the queue record, appended before the client gets its reply (GW-13).
//!
//! Each record carries its durable id, its sequence number, the previous record's digest, its
//! own canonical-JSON digest, the lease fencing token and a step (prepare or commit), plus the
//! owner principal and the acting bot id (TS-22, D6). Records the system writes itself use
//! [`AgentId::system`] as the actor and still name the owner (TR-28).
//!
//! Types and pure checks only: this crate does no I/O. Writing, fsync and recovery are M2.
//! Where the journal lives is still open (see [`crate::entry::TranscriptStore`]).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::approval::Surface;
use crate::canonical::{self, CanonicalError};
use crate::directory::SendToAgent;
use crate::error::ErrorCode;
use crate::ids::{
    AcceptanceId, AgentId, ApprovalId, AttemptId, CompletionId, DeliveryId, Digest, EntryId, Epoch,
    FenceToken, FireId, Generation, Nonce, OperationId, PrincipalId, RecordId, RoutineId, Seq,
    TimestampMs, TurnId, WakeId, WorkId,
};
use crate::lane::{Lane, QueueItem};
use crate::policy::Principals;
use crate::routine::FireState;
use crate::send::SendPrompt;
use crate::task::TaskKind;
use crate::wire_enum;

/// What was accepted (GW-13). Attachments and reply context are part of the input, so every
/// accepted shape can be resumed from the record (TR-9, GW-17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum AcceptedInput {
    /// An owner send (`mesh.bot.send`).
    Send {
        /// The send, as received.
        prompt: SendPrompt,
    },
    /// A message from another bot (`mesh.bot.agent.send`).
    AgentMessage {
        /// The message, as received.
        message: SendToAgent,
    },
    /// A revival turn and the completions it carries. Accepting it is the delivery commit
    /// point for those completions (SB-18): each is revived at most once.
    Revival {
        /// The completions, oldest first.
        completions: Vec<CompletionId>,
    },
}

/// The acceptance record of one input (GW-13, C1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptanceRecord {
    /// The durable acceptance id; the client's reply carries it.
    pub id: AcceptanceId,
    /// The human the input acts for.
    pub principal: PrincipalId,
    /// The bot that will run it.
    pub actor_bot: AgentId,
    /// The client's nonce, for owner and agent sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<Nonce>,
    /// The canonical-JSON digest of the normalized input (GW-13).
    pub digest: Digest,
    /// The lane it is queued on.
    pub lane: Lane,
    /// The input.
    pub input: AcceptedInput,
    /// Set for an owner message in the 1:1: the user-message epoch begins here, at acceptance,
    /// not when the turn starts (TR-20, AR-9). Revivals never start an epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<Epoch>,
    /// The transcript echo entry derived from this record; recovery writes it if missing.
    pub echo: EntryId,
    /// When it was accepted.
    pub accepted_at: TimestampMs,
}

impl Principals for AcceptanceRecord {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("acceptance.principal", &self.principal)];
        match &self.input {
            AcceptedInput::Send { prompt } => out.push(("input.principal", &prompt.principal)),
            AcceptedInput::AgentMessage { message } => {
                out.push(("input.principal", &message.principal));
            }
            AcceptedInput::Revival { .. } => {}
        }
        out
    }
}

wire_enum! {
    /// A side-effecting operation kind (TR-27, AR-19).
    pub enum OperationKind {
        /// A delivery to the owner or a room.
        Delivery = "delivery",
        /// A gated action on one of the governed surfaces; the intent names it.
        GatedAction = "gated_action",
        /// A memory write (ME-23).
        MemoryWrite = "memory_write",
        /// A routine fire report to the scheduler (RT-18).
        FireReport = "fire_report",
    }
}

/// The recorded result of an operation (TR-27).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum OperationResult {
    /// Done. For a delivery, the output now counts as accepted and is never delivered again.
    Done,
    /// Failed with a code; nothing happened at the destination.
    Failed {
        /// Why.
        code: ErrorCode,
    },
}

wire_enum! {
    /// Why a run was interrupted (spec 15 state machine; TR-9, TR-20, GW-16).
    #[non_exhaustive]
    pub enum InterruptCause {
        /// An owner message in the 1:1 superseded it; resumed through TR-9.
        Superseded = "superseded",
        /// Cancelled explicitly; never redriven.
        Cancelled = "cancelled",
        /// Quiesced for an upgrade; resumed after start (GW-17).
        Quiesced = "quiesced",
        /// The host stopped without a clean end.
        Crashed = "crashed",
        /// The watchdog stopped it as stuck; its generation is fenced (GW-16).
        Zombie = "zombie",
    }
}

impl InterruptCause {
    /// Whether the interrupted turn may be resumed (TR-9): every cause but an explicit cancel.
    #[must_use]
    pub const fn resumable(self) -> bool {
        !matches!(self, InterruptCause::Cancelled)
    }
}

/// The change one journal record makes (C2: one durable append per transition).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum JournalChange {
    /// Acceptance plus enqueue, as one append, durable before the client's reply (GW-13).
    Accepted {
        /// The acceptance record.
        acceptance: Box<AcceptanceRecord>,
        /// The queue record.
        queue: QueueItem,
    },
    /// A rejection, recorded with its reason before the reply (GW-13).
    Rejected {
        /// The client's nonce.
        nonce: Nonce,
        /// The input digest.
        digest: Digest,
        /// Why.
        code: ErrorCode,
    },
    /// A turn started from an acceptance record.
    TurnStarted {
        /// The turn.
        turn: TurnId,
        /// The input it runs.
        acceptance: AcceptanceId,
        /// Its first attempt.
        attempt: AttemptId,
    },
    /// A run was interrupted (supersede, cancel, quiesce, crash or watchdog).
    Interrupted {
        /// The turn.
        turn: TurnId,
        /// The attempt that stopped.
        attempt: AttemptId,
        /// Why.
        cause: InterruptCause,
    },
    /// The intent to perform a side effect, persisted before it is performed (TR-27).
    Intent {
        /// The operation.
        op: OperationId,
        /// The attempt performing it.
        attempt: AttemptId,
        /// What kind.
        kind: OperationKind,
        /// The delivery, when `kind` is `delivery`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<DeliveryId>,
        /// The canonical digest of what will be done (the AR-19 fingerprint for gated actions).
        fingerprint: Digest,
    },
    /// The outcome of a side effect, persisted after it (TR-27). An intent with no outcome is
    /// uncertain after a restart and is reconciled at the destination by `op` before any retry.
    Outcome {
        /// The operation.
        op: OperationId,
        /// What happened.
        result: OperationResult,
    },
    /// An approval was consumed by the start of the identical action, atomically with the
    /// side-effect generation bump (AR-7, AR-18).
    ApprovalConsumed {
        /// The approval.
        approval: ApprovalId,
        /// The surface.
        surface: Surface,
        /// The action fingerprint it was bound to.
        fingerprint: Digest,
        /// The side-effect generation after the bump.
        generation: Generation,
        /// The operation the action runs as.
        op: OperationId,
    },
    /// The pending-wake marker, persisted before the work launches (SB-15, SB-18).
    WakeMarked {
        /// The wake.
        wake: WakeId,
        /// The work.
        work: WorkId,
        /// The work kind.
        kind: TaskKind,
    },
    /// The launch outcome of marked work (SB-18).
    Launched {
        /// The work.
        work: WorkId,
        /// Whether it started.
        started: bool,
    },
    /// A completion, persisted when observed (SB-18).
    CompletionObserved {
        /// The completion.
        completion: CompletionId,
    },
    /// A routine fire moved to a new state (RT-18). Receive and de-duplicate are this record
    /// with state `received`, keyed by fire id.
    Fire {
        /// The fire.
        fire: FireId,
        /// Its routine.
        routine: RoutineId,
        /// The new state.
        state: FireState,
    },
}

/// The two steps of a journal write (TS-18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum RecordStep {
    /// The change, appended and made durable before the index is touched.
    Prepare {
        /// The change.
        change: JournalChange,
    },
    /// Names the prepare it commits; only after this is success reported.
    Commit {
        /// The prepare record.
        prepare: RecordId,
        /// The prepare record's digest.
        prepare_digest: Digest,
    },
}

/// One chain-journal record: one JSONL line (TS-18, TS-22).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalRecord {
    /// The durable id, assigned when the record is prepared and never reused.
    pub id: RecordId,
    /// Position in the bot's journal; strictly increasing by one.
    pub seq: Seq,
    /// The previous record's digest; absent only for the first record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<Digest>,
    /// SHA-256 over this record's canonical JSON with the `digest` field left out.
    pub digest: Digest,
    /// The lease fencing token of the writer (GW-15).
    pub fence: FenceToken,
    /// The owner principal.
    pub principal: PrincipalId,
    /// The acting bot, or [`AgentId::system`] for system records (TR-28).
    pub actor_bot: AgentId,
    /// When it was written.
    pub at: TimestampMs,
    /// Prepare or commit.
    pub step: RecordStep,
}

/// Why a journal record does not check out (TS-17, TS-18).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JournalError {
    /// The stored digest is not the digest of the record.
    #[error("record {id} digest does not match its content")]
    DigestMismatch {
        /// The record.
        id: RecordId,
    },
    /// The sequence does not follow the previous record.
    #[error("record {id} has sequence {got}, expected {want}")]
    SeqGap {
        /// The record.
        id: RecordId,
        /// Its sequence.
        got: Seq,
        /// The sequence it should have.
        want: Seq,
    },
    /// The previous-digest link is broken.
    #[error("record {id} does not link to the previous record's digest")]
    BrokenLink {
        /// The record.
        id: RecordId,
    },
    /// A fencing token went backwards: a stale lease holder wrote (GW-15).
    #[error("record {id} carries a fencing token older than the previous record's")]
    StaleFence {
        /// The record.
        id: RecordId,
    },
    /// A commit names a prepare it does not match.
    #[error("commit {id} does not match its prepare")]
    CommitMismatch {
        /// The commit record.
        id: RecordId,
    },
    /// The record has no canonical form.
    #[error(transparent)]
    Canonical(#[from] CanonicalError),
}

impl JournalRecord {
    /// The digest this record should carry: SHA-256 over its canonical JSON without `digest`.
    ///
    /// # Errors
    ///
    /// Fails if the record has no canonical form.
    pub fn compute_digest(&self) -> Result<Digest, CanonicalError> {
        let mut v = serde_json::to_value(self)?;
        if let Value::Object(map) = &mut v {
            map.remove("digest");
        }
        Ok(canonical::sha256(
            canonical::value_to_canonical(&v)?.as_bytes(),
        ))
    }

    /// Sets `digest` from the content.
    ///
    /// # Errors
    ///
    /// Fails if the record has no canonical form.
    pub fn seal(mut self) -> Result<Self, CanonicalError> {
        self.digest = self.compute_digest()?;
        Ok(self)
    }

    /// Checks the record's own digest.
    ///
    /// # Errors
    ///
    /// Returns [`JournalError::DigestMismatch`] if it does not match.
    pub fn verify(&self) -> Result<(), JournalError> {
        if self.compute_digest()? == self.digest {
            Ok(())
        } else {
            Err(JournalError::DigestMismatch {
                id: self.id.clone(),
            })
        }
    }

    /// Checks that this record validly follows `prev`: its own digest, the next sequence
    /// number, the previous-digest link, a fencing token that never goes backwards, and, for
    /// a commit naming `prev`, the prepare's id and digest.
    ///
    /// # Errors
    ///
    /// Returns the first [`JournalError`] found.
    pub fn follows(&self, prev: &JournalRecord) -> Result<(), JournalError> {
        self.verify()?;
        let want = prev.seq.next();
        if self.seq != want {
            return Err(JournalError::SeqGap {
                id: self.id.clone(),
                got: self.seq,
                want,
            });
        }
        if self.prev.as_ref() != Some(&prev.digest) {
            return Err(JournalError::BrokenLink {
                id: self.id.clone(),
            });
        }
        if self.fence < prev.fence {
            return Err(JournalError::StaleFence {
                id: self.id.clone(),
            });
        }
        if let RecordStep::Commit {
            prepare,
            prepare_digest,
        } = &self.step
            && *prepare == prev.id
            && (*prepare_digest != prev.digest || !matches!(prev.step, RecordStep::Prepare { .. }))
        {
            return Err(JournalError::CommitMismatch {
                id: self.id.clone(),
            });
        }
        Ok(())
    }
}

impl Principals for JournalRecord {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("principal", &self.principal)];
        if let RecordStep::Prepare {
            change: JournalChange::Accepted { acceptance, queue },
        } = &self.step
        {
            out.extend(acceptance.principals());
            out.push(("queue.principal", &queue.principal));
        }
        out
    }
}
