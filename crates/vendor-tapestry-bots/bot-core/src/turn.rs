//! The turn state machine (TR-19), generation-gated checkpoints, the lifecycle outcome table
//! and the waits by kind and mode (TR-31). Node N03 (lane A).

use bot_proto::ids::Generation;
use bot_proto::turn::{MAX_STEPS, TurnStage};

use crate::completion::Stop;
use crate::ports::{Appended, Gate, GateOutcome, Journal, JournalWrite};
use crate::prompt::{GatedAction, Mode};

/// The state pointer that gates checkpoint writes (TR-19).
pub const RUN_POINTER: &str = "run";

/// Why an input was not accepted (TR-19 first two rows). Neither lifecycle event fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotAccepted {
    /// Empty text with no attachments.
    Empty,
    /// The conversation is over the hard size limit at admission (TS-9, GW-13).
    OverSizeLimit,
    /// The runner is quiescing: the input stays queued.
    Quiesced,
}

/// The size check made once at admission (TR-19); never repeated later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    /// Within the hard limit.
    Within,
    /// Over it.
    Over,
}

/// Whether the runner is quiescing for an upgrade (TR-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Runner {
    /// Running normally.
    Live,
    /// Quiescing.
    Quiescing,
}

/// The input of a turn, as admission sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The prompt text (trimmed before the check).
    pub text: String,
    /// Number of attachments.
    pub attachments: usize,
}

/// What stops an attempt after a checkpoint (TR-19 stage 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AfterCheckpoint {
    /// Keep streaming.
    Continue,
    /// A widget question is pending: stop intentionally, waiting on the owner's choice.
    StopForChoice,
    /// A pending approval parks an owner 1:1 turn (TR-31).
    StopForApproval,
    /// The host is quiescing: mark quiesced and stop intentionally.
    StopForQuiesce,
    /// The step cap was reached: fail the turn.
    StepCap,
}

/// What is pending when a checkpoint lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pending {
    /// A widget question delivery was recorded.
    pub widget: bool,
    /// An approval parks this turn (owner 1:1 user-lane only).
    pub parking_approval: bool,
    /// The host is quiescing.
    pub quiescing: bool,
}

/// One row of the TR-19 lifecycle outcome table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Row {
    /// Rejected at admission.
    Rejected,
    /// Quiescing before acceptance.
    QuiescedBeforeAcceptance,
    /// A preparation step failed.
    PreparationFailed,
    /// Cancelled before dispatch: a clean cancel.
    CancelledBeforeDispatch,
    /// Cancelled or superseded after dispatch.
    InterruptedAfterDispatch,
    /// Quiesced after dispatch.
    QuiescedAfterDispatch,
    /// Stopped to wait for a widget choice.
    WaitingOnChoice,
    /// Stopped to wait for a pending approval (owner 1:1).
    WaitingOnOwner,
    /// Waiting with the tool call open: the attempt stays alive.
    WaitingOpen,
    /// Settled (success or error).
    Settled,
}

/// Cleanup that runs for a row (TR-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cleanup {
    /// Close the local-tool-permission turn.
    ClosePermissionTurn,
    /// Keep the partial or full checkpoint.
    KeepCheckpoint,
    /// Cancel foreground children bound to the attempt (TR-20).
    CancelForegroundChildren,
    /// Expire pending approvals with the upgrade cause (TR-7).
    ExpireApprovalsForUpgrade,
    /// Keep the widget card open.
    KeepCardOpen,
    /// Park the approval with no TTL.
    ParkApproval,
    /// Hand recovery to TR-29.
    Recover,
    /// Persist final state, then `ended`, then extraction if completed.
    FinalPersist,
}

/// The result flags (spec 01 outputs, plus the v1 waiting-on-owner flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Flags {
    /// Aborted.
    pub aborted: bool,
    /// A clean cancel before dispatch.
    pub clean_cancel: bool,
    /// Stopped for a host update.
    pub stopped_for_update: bool,
    /// Waiting on a widget choice.
    pub waiting_on_choice: bool,
    /// Waiting on the owner for an approval.
    pub waiting_on_owner: bool,
    /// The stream emitted anything.
    pub produced_output: bool,
    /// Failed (a step named or the step cap).
    pub failed: bool,
}

/// How a turn left the machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// The row.
    pub row: Row,
    /// `started` events emitted (0 or 1).
    pub started: u8,
    /// `ended` events emitted (0 or 1).
    pub ended: u8,
    /// Flags.
    pub flags: Flags,
    /// Cleanup to run.
    pub cleanup: Vec<Cleanup>,
    /// The failing step, for a preparation failure.
    pub failed_step: Option<String>,
    /// Whether memory extraction may start (only after `ended`, only for a completed turn).
    pub extract: bool,
}

/// Admission of a new input (TR-19): non-empty, under the size limit, runner not quiescing.
///
/// # Errors
///
/// The input is not accepted; no lifecycle event fires.
pub fn admit(input: &Input, size: Size, runner: Runner) -> Result<(), NotAccepted> {
    if runner == Runner::Quiescing {
        return Err(NotAccepted::Quiesced);
    }
    if input.text.trim().is_empty() && input.attachments == 0 {
        return Err(NotAccepted::Empty);
    }
    if size == Size::Over {
        return Err(NotAccepted::OverSizeLimit);
    }
    Ok(())
}

/// One attempt of a turn moving through the six stages (TR-19). `started` is emitted at
/// acceptance; `ended` is emitted exactly once by [`Turn::end`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    stage: TurnStage,
    steps: u32,
    max_steps: u32,
    produced_output: bool,
    ended: bool,
}

impl Turn {
    /// Accepts an admitted input: the turn is in `accepted` and `started` has fired.
    #[must_use]
    pub const fn accept() -> Self {
        Self::with_step_cap(MAX_STEPS)
    }

    /// As [`Turn::accept`] with a different step cap (tunable; a cap must exist).
    #[must_use]
    pub const fn with_step_cap(max_steps: u32) -> Self {
        Self {
            stage: TurnStage::Accepted,
            steps: 0,
            max_steps,
            produced_output: false,
            ended: false,
        }
    }

    /// The current stage.
    #[must_use]
    pub const fn stage(&self) -> TurnStage {
        self.stage
    }

    /// Model steps checkpointed so far.
    #[must_use]
    pub const fn steps(&self) -> u32 {
        self.steps
    }

    /// Enters `preparing`.
    pub fn prepare(&mut self) {
        if self.stage == TurnStage::Accepted {
            self.stage = TurnStage::Preparing;
        }
    }

    /// Enters `dispatched`: from here an interrupt cancels with partial output.
    pub fn dispatch(&mut self) {
        if matches!(self.stage, TurnStage::Accepted | TurnStage::Preparing) {
            self.stage = TurnStage::Dispatched;
        }
    }

    /// Marks stream output (enters `streaming`).
    pub fn output(&mut self) {
        self.produced_output = true;
        if self.stage == TurnStage::Dispatched {
            self.stage = TurnStage::Streaming;
        }
    }

    /// Whether the turn is past dispatch.
    #[must_use]
    pub fn dispatched(&self) -> bool {
        matches!(
            self.stage,
            TurnStage::Dispatched | TurnStage::Streaming | TurnStage::Settling
        )
    }

    /// Counts a checkpointed model step and says what follows (TR-19 stage 4).
    pub fn checkpointed(&mut self, pending: Pending) -> AfterCheckpoint {
        self.steps = self.steps.saturating_add(1);
        if self.stage == TurnStage::Dispatched {
            self.stage = TurnStage::Streaming;
        }
        if pending.widget {
            AfterCheckpoint::StopForChoice
        } else if pending.quiescing {
            AfterCheckpoint::StopForQuiesce
        } else if pending.parking_approval {
            AfterCheckpoint::StopForApproval
        } else if self.steps >= self.max_steps {
            AfterCheckpoint::StepCap
        } else {
            AfterCheckpoint::Continue
        }
    }

    /// Ends the turn with `row`; `None` if it already ended (exactly once). The
    /// [`Row::WaitingOpen`] row emits no `ended`: the attempt stays alive.
    pub fn end(&mut self, row: Row, stop: Stop) -> Option<Exit> {
        if self.ended {
            return None;
        }
        let exit = exit_for(row, stop, self.produced_output);
        if exit.ended == 1 {
            self.ended = true;
            self.stage = TurnStage::Ended;
        }
        Some(exit)
    }

    /// Ends with a preparation failure naming `step`.
    pub fn fail_preparation(&mut self, step: &str) -> Option<Exit> {
        let mut exit = self.end(Row::PreparationFailed, Stop::Failed)?;
        exit.failed_step = Some(step.to_owned());
        Some(exit)
    }

    /// Ends after an owner cancel: a clean cancel before dispatch, an interrupt after.
    pub fn cancel(&mut self) -> Option<Exit> {
        if self.dispatched() {
            self.end(Row::InterruptedAfterDispatch, Stop::OwnerCancel)
        } else {
            self.end(Row::CancelledBeforeDispatch, Stop::OwnerCancel)
        }
    }
}

/// The TR-19 lifecycle effects of a row.
#[must_use]
pub fn exit_for(row: Row, stop: Stop, produced_output: bool) -> Exit {
    let mut flags = Flags {
        produced_output,
        ..Flags::default()
    };
    let (started, ended, cleanup) = match row {
        Row::Rejected | Row::QuiescedBeforeAcceptance => (0, 0, Vec::new()),
        Row::PreparationFailed => {
            flags.failed = true;
            (1, 1, vec![Cleanup::ClosePermissionTurn])
        }
        Row::CancelledBeforeDispatch => {
            flags.aborted = true;
            flags.clean_cancel = true;
            (1, 1, vec![Cleanup::ClosePermissionTurn])
        }
        Row::InterruptedAfterDispatch => {
            flags.aborted = true;
            (
                1,
                1,
                vec![
                    Cleanup::KeepCheckpoint,
                    Cleanup::CancelForegroundChildren,
                    Cleanup::Recover,
                ],
            )
        }
        Row::QuiescedAfterDispatch => {
            flags.stopped_for_update = true;
            (
                1,
                1,
                vec![
                    Cleanup::KeepCheckpoint,
                    Cleanup::ExpireApprovalsForUpgrade,
                    Cleanup::Recover,
                ],
            )
        }
        Row::WaitingOnChoice => {
            flags.waiting_on_choice = true;
            (1, 1, vec![Cleanup::KeepCheckpoint, Cleanup::KeepCardOpen])
        }
        Row::WaitingOnOwner => {
            flags.waiting_on_owner = true;
            (1, 1, vec![Cleanup::KeepCheckpoint, Cleanup::ParkApproval])
        }
        Row::WaitingOpen => (1, 0, Vec::new()),
        Row::Settled => {
            flags.failed = stop == Stop::Failed;
            (1, 1, vec![Cleanup::FinalPersist])
        }
    };
    let extract = row == Row::Settled && stop == Stop::Normal;
    Exit {
        row,
        started,
        ended,
        flags,
        cleanup,
        failed_step: None,
        extract,
    }
}

/// A checkpoint write refused because the run generation moved (TR-19: a stale generation
/// never writes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StaleCheckpoint {
    /// The pointer's current generation.
    pub current: Generation,
}

/// Writes a checkpoint gated by the run generation (TR-19).
///
/// # Errors
///
/// The journal failed; a stale generation is `Ok(Err(StaleCheckpoint))`.
pub fn write_checkpoint<J: Journal>(
    journal: &mut J,
    expected: Generation,
    write: &JournalWrite,
) -> Result<Result<(Appended, Generation), StaleCheckpoint>, J::Error> {
    let gate = Gate {
        pointer: RUN_POINTER.to_owned(),
        expected,
    };
    Ok(match journal.append_gated(&gate, write)? {
        GateOutcome::Committed {
            appended,
            generation,
        } => Ok((appended, generation)),
        GateOutcome::Stale { current } => Err(StaleCheckpoint { current }),
    })
}

/// A wait on the owner (TR-31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OwnerWait {
    /// A widget choice.
    Widget,
    /// A pending approval of a gated action.
    Approval(GatedAction),
    /// A gated action queued behind another pending approval (D4).
    Queued(GatedAction),
    /// A secret request.
    SecretRequest,
}

/// How long a wait with an open tool call may last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ttl {
    /// No TTL (owner 1:1 user-lane turn).
    None,
    /// The approval's TTL (spec 03 AR-8).
    Approval,
    /// The waiting record's TTL (spec 03 AR-23).
    Queue,
    /// Until the card is terminal (a child's secret request).
    UntilTerminal,
}

/// What a wait does to the attempt (TR-31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaitRule {
    /// The attempt stops intentionally at the next checkpoint and the turn ends with `row`.
    Stop(Row),
    /// The tool call stays open and the attempt stays alive with no lifecycle event; the wait
    /// counts as watchdog progress.
    HoldOpen(Ttl),
    /// No wait: the turn continues and may end.
    NoWait,
    /// Room work: evaluated at once, never queued or carded.
    Immediate,
    /// Refused (rooms never wait; the widget tool is absent there).
    Refused,
}

/// The wait rule for `wait` in `mode` (TR-31).
#[must_use]
pub const fn wait_rule(mode: Mode, wait: OwnerWait) -> WaitRule {
    use OwnerWait as W;
    let room = matches!(mode, Mode::RoomMember | Mode::CrossOwner);
    let one_to_one = matches!(mode, Mode::OwnerOneToOne);
    match wait {
        W::Approval(GatedAction::RoomPost) | W::Queued(GatedAction::RoomPost) => {
            WaitRule::Immediate
        }
        W::Widget => match mode {
            Mode::OwnerOneToOne | Mode::Background | Mode::AgentMessage | Mode::Routine => {
                WaitRule::Stop(Row::WaitingOnChoice)
            }
            _ => WaitRule::Refused,
        },
        W::SecretRequest => match mode {
            Mode::Child => WaitRule::HoldOpen(Ttl::UntilTerminal),
            _ if room => WaitRule::Refused,
            _ => WaitRule::NoWait,
        },
        W::Approval(action) => {
            if matches!(mode, Mode::CrossOwner)
                || (room && !matches!(action, GatedAction::BotMessage))
            {
                WaitRule::Immediate
            } else if one_to_one {
                WaitRule::Stop(Row::WaitingOnOwner)
            } else {
                WaitRule::HoldOpen(Ttl::Approval)
            }
        }
        W::Queued(action) => {
            if matches!(mode, Mode::CrossOwner)
                || (room && !matches!(action, GatedAction::BotMessage))
            {
                WaitRule::Immediate
            } else if one_to_one {
                WaitRule::HoldOpen(Ttl::None)
            } else {
                WaitRule::HoldOpen(Ttl::Queue)
            }
        }
    }
}
