//! Interrupts and control (TR-6, TR-7, TR-20, with the Q5 and Q6 owner answers): send,
//! supersede, steer, cancel and quiesce. Node N06 (lane A).
//!
//! The v1 supersede rule lives here: an owner message in the 1:1 supersedes only a running
//! chat turn (the 1:1 turn or a room-member turn). `bot_proto::control::arrival_effect` is the
//! M1 reference rule and lets it supersede anything; see request R-A4 in the lane A progress
//! file.

use bot_proto::control::{ChildKind, ControlEffect, ControlOp, settle_batch};
use bot_proto::ids::{AttemptId, Generation};

/// What a bot is running when something arrives (TR-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Running {
    /// Nothing.
    Idle,
    /// A turn of the owner's 1:1 (user lane): a chat turn.
    OneToOne,
    /// A room-member turn: a chat turn.
    RoomMember,
    /// An agent-message wake (agent lane).
    AgentMessage,
    /// A routine turn.
    Routine,
    /// A background or revival wake (background lane).
    Background,
}

/// What arrives at a bot (TR-20, CA-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arrival {
    /// An owner message in the bot's 1:1.
    OwnerDirect,
    /// An owner post in a room the bot is a member of.
    OwnerRoomPost,
    /// A priority agent message in the bot's 1:1.
    PriorityAgentDirect,
    /// Any other agent message, a bot's room post, or a routine fire.
    Agent,
    /// A completion or wake for background work.
    Background,
}

/// What an arrival does to the running work (TR-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    /// Accepted into the ledger first, then queued on its lane; the running work goes on.
    Queue,
    /// The running attempt is cancelled at once, its partial checkpoint kept, and the arrival
    /// runs first.
    Supersede,
}

/// The v1 interrupt rule (TR-20): an owner 1:1 message supersedes only a chat turn; a
/// priority agent message supersedes only background-lane work; nothing else interrupts.
#[must_use]
pub const fn arrival_effect(arrival: Arrival, running: Running) -> Effect {
    match (arrival, running) {
        (Arrival::OwnerDirect, Running::OneToOne | Running::RoomMember)
        | (Arrival::PriorityAgentDirect, Running::Background) => Effect::Supersede,
        _ => Effect::Queue,
    }
}

/// What becomes of superseded work (TR-20, TR-29, Q5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FollowUp {
    /// A 1:1 turn: carried into the new turn by one internal continuation record that
    /// references its acceptance id; never re-sent and never through TR-9.
    Carry,
    /// A room-member turn, or (Q5) an agent-message turn: redriven later under its own id.
    Redrive,
    /// A background wake: continued as the same logical revival under a new attempt.
    Rearm,
}

/// What becomes of `running` when it is superseded, or `None` when it is never superseded.
#[must_use]
pub const fn follow_up(running: Running) -> Option<FollowUp> {
    match running {
        Running::OneToOne => Some(FollowUp::Carry),
        Running::RoomMember | Running::AgentMessage => Some(FollowUp::Redrive),
        Running::Background => Some(FollowUp::Rearm),
        Running::Idle | Running::Routine => None,
    }
}

/// The children a supersede or cancel of the parent's attempt stops: foreground drivers bound
/// to the attempt; background executors and shells keep running (TR-6, TR-20).
#[must_use]
pub fn children_to_stop(children: &[ChildKind]) -> Vec<usize> {
    children
        .iter()
        .enumerate()
        .filter(|(_, c)| c.stopped_with_parent())
        .map(|(i, _)| i)
        .collect()
}

/// What an explicit cancel does (TR-20): abort the attempt and its foreground children, mark
/// the run interrupted, never redrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cancelled {
    /// Indexes of children to stop.
    pub stop_children: Vec<usize>,
    /// Always `false`: a cancel is never redriven.
    pub redrive: bool,
}

/// Applies an explicit cancel.
#[must_use]
pub fn cancel(children: &[ChildKind]) -> Cancelled {
    Cancelled {
        stop_children: children_to_stop(children),
        redrive: false,
    }
}

/// The per-bot serial control queue (TR-20, SB-17): steer, cancel and settlement races are
/// serialized; cancel wins over steer; a settlement from a superseded attempt is ignored by
/// attempt id. Steers apply at the next model-call boundary without aborting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlQueue {
    pending: Vec<ControlOp>,
}

/// What the runner does at a model-call boundary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Boundary {
    /// Texts to inject, in arrival order.
    pub inject: Vec<String>,
    /// The attempt is aborted.
    pub abort: bool,
    /// The attempt's settlement is accepted.
    pub settle: bool,
}

impl ControlQueue {
    /// An empty queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues an op.
    pub fn push(&mut self, op: ControlOp) {
        self.pending.push(op);
    }

    /// Moves every queued op that names attempt `from` to attempt `to`.
    ///
    /// A host whose model call is retried under a new attempt id keeps the owner's queued
    /// steers and cancel for the same logical turn: the retry is not a superseded attempt.
    pub fn retarget(&mut self, from: &AttemptId, to: &AttemptId) {
        for op in &mut self.pending {
            let attempt = match op {
                ControlOp::Steer { attempt, .. }
                | ControlOp::Cancel { attempt }
                | ControlOp::Settle { attempt } => attempt,
            };
            if attempt == from {
                attempt.clone_from(to);
            }
        }
    }

    /// Whether a cancel for `attempt` is queued.
    #[must_use]
    pub fn cancel_queued(&self, attempt: &AttemptId) -> bool {
        self.pending
            .iter()
            .any(|op| matches!(op, ControlOp::Cancel { attempt: a } if a == attempt))
    }

    /// Settles the queued ops against the `current` attempt at a boundary.
    pub fn boundary(&mut self, current: &AttemptId) -> Boundary {
        let ops = std::mem::take(&mut self.pending);
        let mut out = Boundary::default();
        for effect in settle_batch(current, &ops) {
            match effect {
                ControlEffect::Inject { text } => out.inject.push(text),
                ControlEffect::Abort => out.abort = true,
                ControlEffect::Settle => out.settle = true,
                ControlEffect::Discard => {}
            }
        }
        out
    }
}

/// Why a pending approval expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpiryCause {
    /// The host update caused it, not the owner: the model retries instead of treating it as
    /// a refusal (TR-7).
    HostUpdate,
    /// A newer accepted owner input (redirect).
    Redirect,
    /// A restart (AR-10).
    Restart,
}

/// The approval epoch and host generation an approval was granted under (TR-20, AR-9, AR-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Grant {
    /// The user-message epoch, written on the acceptance record.
    pub epoch: Generation,
    /// The host generation.
    pub host: Generation,
}

impl Grant {
    /// Whether the approval still authorizes under the current epoch and host generation.
    /// After a quiesce and restart the host generation moves, so the retried action needs a
    /// fresh approval (TR-7, AR-18); a recovered record never restores authority.
    #[must_use]
    pub fn valid_under(&self, current: &Grant) -> bool {
        self == current
    }
}

/// What a quiesce for upgrade does (TR-7): stop at the next checkpoint, keep the turn
/// resumable (TR-29 upgrade row, never TR-9), and expire pending approvals with the
/// host-update cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Quiesce {
    /// Stop at the next checkpoint.
    pub stop_at_checkpoint: bool,
    /// The expiry cause for pending approvals.
    pub expiry: ExpiryCause,
}

/// The quiesce rule.
pub const QUIESCE: Quiesce = Quiesce {
    stop_at_checkpoint: true,
    expiry: ExpiryCause::HostUpdate,
};

/// The epoch a turn adopts: the one recorded on its acceptance record (TR-20). Preparation
/// never starts an epoch, so an approval created between acceptance and the turn's start is
/// not expired when the turn starts.
#[must_use]
pub const fn adopt_epoch(on_acceptance: Generation) -> Generation {
    on_acceptance
}

/// Whether a pending approval survives a turn's start: only an approval from an older epoch
/// than the turn's adopted one is expired (with the redirect cause).
#[must_use]
pub fn survives_turn_start(approval_epoch: Generation, turn_epoch: Generation) -> bool {
    approval_epoch >= turn_epoch
}
