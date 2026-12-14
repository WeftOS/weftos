//! Reaching a running bot: send, supersede, steer and cancel (spec 01 TR-20, decision D1).
//!
//! Four distinct operations reach a running bot:
//!
//! - **send** (`mesh.bot.send`, [`crate::send::SendPrompt`]): accepted into the ledger first
//!   (GW-13), then queued on its lane. The lane picker never preempts.
//! - **supersede**: the only implicit interrupt. An owner message in the 1:1 supersedes
//!   whatever that bot is running. A priority agent message in a 1:1 may supersede
//!   background-lane work only. Nothing else interrupts. See [`arrival_effect`].
//! - **steer** (`mesh.bot.steer`, [`SteerRequest`]): explicit; injects text at the next
//!   model-call boundary without aborting.
//! - **cancel** (`mesh.bot.cancel`, [`CancelRequest`]): explicit; aborts the attempt and its
//!   foreground children, never redriven.
//!
//! The new user-message epoch (AR-9) begins when the owner's message is **accepted** by the
//! ledger, not when its turn starts: the acceptance record carries it
//! ([`crate::journal::AcceptanceRecord::epoch`]).
//!
//! Steer, cancel and completion races are serialized per bot (SB-17): [`settle_batch`] is the
//! reference rule. Everything here is pure; the runner is M2 and M3.

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;
use crate::ids::{AcceptanceId, AgentId, AttemptId, PrincipalId, TurnId, WorkId};
use crate::policy::Principals;
use crate::wire_enum;

/// What a steer or cancel names (GW-19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunRef {
    /// A running or finished turn.
    Turn {
        /// The turn.
        turn: TurnId,
    },
    /// A child run, background shell or delegated workload.
    Child {
        /// The work.
        work: WorkId,
    },
    /// An input that is accepted but still queued. Cancelling it removes it from its lane and
    /// records it as cancelled (GW-19).
    Queued {
        /// The acceptance record.
        acceptance: AcceptanceId,
    },
}

/// `mesh.bot.steer`: inject text into a running turn or child at its next model-call
/// boundary, without aborting it (TR-20). Follow-ups to running executors use it (TK-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteerRequest {
    /// The human steering.
    pub principal: PrincipalId,
    /// The bot addressed.
    pub actor_bot: AgentId,
    /// What to steer.
    pub target: RunRef,
    /// The text to inject.
    pub text: String,
}

impl Principals for SteerRequest {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// The answer to a steer (GW-19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SteerReply {
    /// Queued for the target's next model-call boundary, on this attempt.
    Accepted {
        /// The attempt the steer applies to. If that attempt is cancelled first, the steer is
        /// discarded (SB-17).
        attempt: AttemptId,
    },
    /// The target is not running; nothing was injected.
    NotRunning,
}

impl SteerReply {
    /// The wire error code a client sees for a refusal, if this is one.
    #[must_use]
    pub const fn error_code(&self) -> Option<ErrorCode> {
        match self {
            SteerReply::Accepted { .. } => None,
            SteerReply::NotRunning => Some(ErrorCode::NotRunning),
        }
    }
}

/// `mesh.bot.cancel`: abort an attempt and its foreground children; mark the run interrupted;
/// never redriven (TR-20).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelRequest {
    /// The human cancelling.
    pub principal: PrincipalId,
    /// The bot addressed.
    pub actor_bot: AgentId,
    /// What to cancel.
    pub target: RunRef,
}

impl Principals for CancelRequest {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// The answer to a cancel (GW-19).
    pub enum CancelReply {
        /// Cancelled now (or removed from its lane, for a queued input).
        Cancelled = "cancelled",
        /// It had already ended; nothing changed.
        AlreadyEnded = "already_ended",
    }
}

/// `mesh.bot.await`: wait for the terminal outcome of an accepted input (GW-19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwaitRequest {
    /// The human waiting.
    pub principal: PrincipalId,
    /// The bot addressed.
    pub actor_bot: AgentId,
    /// The acceptance record.
    pub acceptance: AcceptanceId,
}

impl Principals for AwaitRequest {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// The terminal outcome of an accepted input's run (GW-19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RunOutcome {
    /// The run completed.
    Completed,
    /// The run was cancelled explicitly; it is not redriven.
    Cancelled,
    /// The run was superseded and later resumed to completion (TR-9).
    SupersededAndResumed,
    /// The run failed.
    Failed {
        /// Why.
        code: ErrorCode,
    },
}

wire_enum! {
    /// What a bot is running when something arrives (TR-20).
    pub enum RunningWork {
        /// Nothing.
        Idle = "idle",
        /// A turn of the owner's 1:1 (user lane).
        DirectTurn = "direct_turn",
        /// A room-member turn (agent lane).
        RoomTurn = "room_turn",
        /// Another agent-lane turn: an agent message or routine work.
        AgentTurn = "agent_turn",
        /// A background wake or hidden turn (background lane).
        BackgroundWake = "background_wake",
    }
}

wire_enum! {
    /// What arrives at a bot (TR-20).
    pub enum Arrival {
        /// An owner message in the bot's 1:1.
        OwnerDirect = "owner_direct",
        /// An owner post in a room the bot is a member of.
        OwnerRoomPost = "owner_room_post",
        /// A priority agent message in the bot's 1:1 (CA-3).
        PriorityAgentDirect = "priority_agent_direct",
        /// Any other agent message, room post by a bot, or routine fire.
        Agent = "agent",
        /// A completion or wake for background work.
        Background = "background",
    }
}

wire_enum! {
    /// What happens to the running work when something arrives (TR-20).
    pub enum ArrivalEffect {
        /// The arrival is queued; the running work goes on. Lanes never preempt.
        Queue = "queue",
        /// The running attempt is cancelled at once with its partial checkpoint kept, and the
        /// arrival runs first.
        Supersede = "supersede",
    }
}

wire_enum! {
    /// What becomes of superseded work (TR-20).
    pub enum SupersedeFollowUp {
        /// A 1:1 turn: its unfinished request is carried into the new turn through the
        /// recovery path (TR-9), never as a duplicate request.
        CarryIntoNewTurn = "carry_into_new_turn",
        /// A room turn: redriven later with the room's note (GR-10).
        Redrive = "redrive",
        /// A background wake: re-armed with the same completion ids (SB-18).
        Rearm = "rearm",
    }
}

/// The interrupt rule (TR-20, GW-6 v1, CA-3). Only an owner message in the 1:1 supersedes,
/// and it supersedes anything; a priority agent message in a 1:1 supersedes background-lane
/// work only; every other arrival queues.
#[must_use]
pub const fn arrival_effect(arrival: Arrival, running: RunningWork) -> ArrivalEffect {
    match (arrival, running) {
        (_, RunningWork::Idle) => ArrivalEffect::Queue,
        (Arrival::OwnerDirect, _) | (Arrival::PriorityAgentDirect, RunningWork::BackgroundWake) => {
            ArrivalEffect::Supersede
        }
        _ => ArrivalEffect::Queue,
    }
}

/// What becomes of `running` when it is superseded, or `None` if nothing was running.
///
/// An agent-lane turn other than a room turn is redriven like a room turn; the spec does not
/// name its follow-up (see m1 spec question Q5).
#[must_use]
pub const fn supersede_follow_up(running: RunningWork) -> Option<SupersedeFollowUp> {
    match running {
        RunningWork::Idle => None,
        RunningWork::DirectTurn => Some(SupersedeFollowUp::CarryIntoNewTurn),
        RunningWork::RoomTurn | RunningWork::AgentTurn => Some(SupersedeFollowUp::Redrive),
        RunningWork::BackgroundWake => Some(SupersedeFollowUp::Rearm),
    }
}

wire_enum! {
    /// Which children a supersede or cancel stops (TR-20, SB-17).
    pub enum ChildKind {
        /// A desktop driver bound to the attempt: foreground, stopped.
        DesktopDriver = "desktop_driver",
        /// A browser driver bound to the attempt: foreground, stopped.
        BrowserDriver = "browser_driver",
        /// A background executor: keeps running.
        BackgroundExecutor = "background_executor",
        /// A background shell: keeps running.
        BackgroundShell = "background_shell",
    }
}

impl ChildKind {
    /// Whether a supersede or cancel of the parent's attempt stops this child.
    #[must_use]
    pub const fn stopped_with_parent(self) -> bool {
        matches!(self, ChildKind::DesktopDriver | ChildKind::BrowserDriver)
    }
}

/// One command on a bot's serial queue (SB-17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ControlOp {
    /// Inject text into this attempt at its next model-call boundary.
    Steer {
        /// The attempt.
        attempt: AttemptId,
        /// The text.
        text: String,
    },
    /// Abort this attempt.
    Cancel {
        /// The attempt.
        attempt: AttemptId,
    },
    /// A settlement or completion reported by this attempt.
    Settle {
        /// The attempt that reported.
        attempt: AttemptId,
    },
}

/// What the serial queue did with one op (SB-17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum ControlEffect {
    /// The steer applies at the next model-call boundary, in arrival order.
    Inject {
        /// The text.
        text: String,
    },
    /// The attempt is aborted.
    Abort,
    /// The settlement is accepted.
    Settle,
    /// The op is discarded: a steer for an attempt cancelled in the same batch, an op for an
    /// attempt that is not current (for example a superseded one), or a second cancel.
    Discard,
}

/// Settles one batch of a bot's serial queue against its `current` attempt (SB-17): ops are
/// taken in arrival order; cancel wins over steer, so a steer still queued for an attempt
/// cancelled in the same batch is discarded; two steers apply in arrival order; anything
/// naming an attempt other than `current` is ignored. Returns one effect per op, in order.
#[must_use]
pub fn settle_batch(current: &AttemptId, ops: &[ControlOp]) -> Vec<ControlEffect> {
    let cancelled = ops
        .iter()
        .any(|op| matches!(op, ControlOp::Cancel { attempt } if attempt == current));
    let mut aborted = false;
    ops.iter()
        .map(|op| match op {
            ControlOp::Steer { attempt, text } if attempt == current && !cancelled => {
                ControlEffect::Inject { text: text.clone() }
            }
            ControlOp::Cancel { attempt } if attempt == current && !aborted => {
                aborted = true;
                ControlEffect::Abort
            }
            ControlOp::Settle { attempt } if attempt == current && !aborted => {
                ControlEffect::Settle
            }
            _ => ControlEffect::Discard,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_in_the_direct_chat_supersedes_a_direct_turn() {
        for a in Arrival::ALL {
            let want = if *a == Arrival::OwnerDirect {
                ArrivalEffect::Supersede
            } else {
                ArrivalEffect::Queue
            };
            assert_eq!(arrival_effect(*a, RunningWork::DirectTurn), want, "{a}");
        }
    }

    #[test]
    fn nothing_interrupts_idle() {
        for a in Arrival::ALL {
            assert_eq!(arrival_effect(*a, RunningWork::Idle), ArrivalEffect::Queue);
        }
    }

    #[test]
    fn only_foreground_children_stop() {
        assert!(ChildKind::BrowserDriver.stopped_with_parent());
        assert!(!ChildKind::BackgroundShell.stopped_with_parent());
    }
}
