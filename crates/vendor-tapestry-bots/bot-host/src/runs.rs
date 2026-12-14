//! The run book: where each accepted input's run stands, and the per-bot control queue
//! that steer and cancel go through (GW-19, TR-20, SB-17).
//!
//! Every accepted input is one run, named by its acceptance id. A run is queued, stopped
//! (left in report and stop, TR-29), running under an attempt, or ended with a terminal
//! outcome. Steer and cancel of a running attempt go through `bot_core::control::ControlQueue`,
//! the SB-17 reference rule: cancel wins over steer, steers apply in arrival order at the
//! next model-call boundary, and an op naming another attempt is ignored.
//!
//! The book holds no I/O. The durable record of a cancel is written by the command layer
//! through the ledger store; the book only mirrors it.

use std::collections::{BTreeMap, BTreeSet};

use bot_core::control::{Boundary, ControlQueue};
use bot_proto::control::{ControlOp, RunOutcome, SteerReply};
use bot_proto::error::ErrorCode;
use bot_proto::ids::{AcceptanceId, AgentId, AttemptId, EntryId};
use bot_proto::roster::RunState;
use serde_json::{Value, json};

/// The settle class of an input cancelled while it was queued (GW-19).
pub const CLASS_CANCELLED_BEFORE_RUN: &str = "cancelled_before_run";
/// The settle class of a run cancelled by the owner (TR-20).
pub const CLASS_CANCELLED: &str = "cancelled";

/// The logical work id of the owner send `entry`: one run per accepted send.
#[must_use]
pub fn work_id(entry: &EntryId) -> String {
    format!("turn-{}", entry.as_str())
}

/// How an accepted input's run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminal {
    /// The run ended with this outcome.
    Run(RunOutcome),
    /// The input was cancelled while queued and never ran (GW-19).
    CancelledBeforeRun,
}

impl Terminal {
    /// The terminal outcome of a work settled with `class`. An unknown class counts as
    /// completed: the work is settled and never runs again.
    #[must_use]
    pub fn of_class(class: &str) -> Self {
        match class {
            CLASS_CANCELLED_BEFORE_RUN => Terminal::CancelledBeforeRun,
            CLASS_CANCELLED => Terminal::Run(RunOutcome::Cancelled),
            "superseded" => Terminal::Run(RunOutcome::SupersededAndResumed),
            "failed" | "delivery_unknown" => Terminal::Run(RunOutcome::Failed {
                code: ErrorCode::Internal,
            }),
            _ => Terminal::Run(RunOutcome::Completed),
        }
    }

    /// The wire form: the run outcome's own tagged form, or `cancelled_before_run`.
    #[must_use]
    pub fn to_json(&self, acceptance: &AcceptanceId) -> Value {
        let mut out = match self {
            Terminal::Run(outcome) => serde_json::to_value(outcome).unwrap_or(Value::Null),
            Terminal::CancelledBeforeRun => json!({"outcome": "cancelled_before_run"}),
        };
        if let Value::Object(map) = &mut out {
            map.insert("acceptance_id".to_owned(), json!(acceptance.as_str()));
        }
        out
    }
}

/// Where a run stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Accepted and waiting on its lane.
    Queued,
    /// Left in report and stop by a restart; the owner may resume or cancel it.
    Stopped,
    /// Running under `attempt`.
    Running {
        /// The current attempt.
        attempt: AttemptId,
    },
    /// Over.
    Ended(Terminal),
}

#[derive(Debug, Clone)]
struct Run {
    bot: AgentId,
    work: String,
    phase: Phase,
}

/// One run, as the command layer reads it.
#[derive(Debug, Clone, Copy)]
pub struct RunView<'a> {
    /// The bot whose conversation it is.
    pub bot: &'a AgentId,
    /// The logical work id.
    pub work: &'a str,
    /// Where it stands.
    pub phase: &'a Phase,
}

/// A cancel the command layer accepted, for the host to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cancelled {
    /// The bot.
    pub bot: AgentId,
    /// The acceptance.
    pub acceptance: AcceptanceId,
    /// The work id.
    pub work: String,
    /// What the run was doing when the cancel was accepted.
    pub was: Was,
}

/// What a cancelled run was doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Was {
    /// Queued: now ended, never to run.
    Queued,
    /// Stopped: now ended.
    Stopped,
    /// Running: the attempt is told to abort and the host ends the run.
    Running,
}

/// The runs of one host, and the control queue of each bot.
#[derive(Debug, Default)]
pub struct RunBook {
    runs: BTreeMap<AcceptanceId, Run>,
    by_work: BTreeMap<String, AcceptanceId>,
    queues: BTreeMap<AgentId, ControlQueue>,
    aborting: BTreeSet<AcceptanceId>,
    cancelled: Vec<Cancelled>,
}

impl RunBook {
    /// An empty book.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts tracking an accepted input as queued. A run already tracked is left as it is.
    pub fn track(&mut self, bot: AgentId, acceptance: AcceptanceId, work: String) {
        if self.runs.contains_key(&acceptance) {
            return;
        }
        self.by_work.insert(work.clone(), acceptance.clone());
        self.runs.insert(
            acceptance,
            Run {
                bot,
                work,
                phase: Phase::Queued,
            },
        );
    }

    /// The run of `acceptance`.
    #[must_use]
    pub fn get(&self, acceptance: &AcceptanceId) -> Option<RunView<'_>> {
        self.runs.get(acceptance).map(|r| RunView {
            bot: &r.bot,
            work: &r.work,
            phase: &r.phase,
        })
    }

    /// The acceptance of the run whose work id is `work` (the turn id of GW-19).
    #[must_use]
    pub fn acceptance_of_work(&self, work: &str) -> Option<&AcceptanceId> {
        self.by_work.get(work)
    }

    /// Marks the run as left in report and stop.
    pub fn set_stopped(&mut self, acceptance: &AcceptanceId) {
        self.set(acceptance, Phase::Stopped);
    }

    /// Marks the run as waiting on its lane again (an owner resume, TR-9).
    pub fn set_queued(&mut self, acceptance: &AcceptanceId) {
        self.set(acceptance, Phase::Queued);
    }

    /// Marks the run as running under `attempt`. Ops queued for the run's earlier attempt
    /// move to this one: a retry is the same turn, not a superseded attempt.
    pub fn set_running(&mut self, acceptance: &AcceptanceId, attempt: AttemptId) {
        let Some(run) = self.runs.get_mut(acceptance) else {
            return;
        };
        if matches!(run.phase, Phase::Ended(_)) {
            return;
        }
        if let Phase::Running { attempt: old } = &run.phase
            && let Some(queue) = self.queues.get_mut(&run.bot)
        {
            queue.retarget(old, &attempt);
        }
        run.phase = Phase::Running { attempt };
    }

    /// Ends the run. Ops still queued for it are dropped. A run that already ended keeps its
    /// first outcome. Returns whether this call ended it.
    pub fn end(&mut self, acceptance: &AcceptanceId, terminal: Terminal) -> bool {
        let Some(run) = self.runs.get_mut(acceptance) else {
            return false;
        };
        if matches!(run.phase, Phase::Ended(_)) {
            return false;
        }
        if let Phase::Running { attempt } = &run.phase
            && let Some(queue) = self.queues.get_mut(&run.bot)
        {
            let _dropped = queue.boundary(attempt);
        }
        run.phase = Phase::Ended(terminal);
        self.aborting.remove(acceptance);
        true
    }

    fn set(&mut self, acceptance: &AcceptanceId, phase: Phase) {
        if let Some(run) = self.runs.get_mut(acceptance)
            && !matches!(run.phase, Phase::Ended(_))
        {
            run.phase = phase;
        }
    }

    /// `mesh.bot.steer`: queues `text` for the running attempt's next model-call boundary.
    /// A run that is not running takes nothing.
    pub fn steer(&mut self, acceptance: &AcceptanceId, text: &str) -> SteerReply {
        let Some(run) = self.runs.get(acceptance) else {
            return SteerReply::NotRunning;
        };
        let Phase::Running { attempt } = &run.phase else {
            return SteerReply::NotRunning;
        };
        let attempt = attempt.clone();
        self.queues
            .entry(run.bot.clone())
            .or_default()
            .push(ControlOp::Steer {
                attempt: attempt.clone(),
                text: text.to_owned(),
            });
        SteerReply::Accepted { attempt }
    }

    /// `mesh.bot.cancel`: what the run was doing, or `None` when it already ended or is not
    /// tracked. A queued or stopped run ends now as cancelled; a running one is told to abort
    /// and the host ends it. The cancel is also noted for the host ([`RunBook::take_cancelled`]).
    pub fn cancel(&mut self, acceptance: &AcceptanceId) -> Option<Was> {
        let run = self.runs.get(acceptance)?;
        let (bot, work, phase) = (run.bot.clone(), run.work.clone(), run.phase.clone());
        let was = match phase {
            Phase::Ended(_) => return None,
            Phase::Queued => Was::Queued,
            Phase::Stopped => Was::Stopped,
            Phase::Running { attempt } => {
                self.aborting.insert(acceptance.clone());
                self.queues
                    .entry(bot.clone())
                    .or_default()
                    .push(ControlOp::Cancel { attempt });
                Was::Running
            }
        };
        match was {
            Was::Queued => {
                self.end(acceptance, Terminal::CancelledBeforeRun);
            }
            Was::Stopped => {
                self.end(acceptance, Terminal::Run(RunOutcome::Cancelled));
            }
            Was::Running => {}
        }
        self.cancelled.push(Cancelled {
            bot,
            acceptance: acceptance.clone(),
            work,
            was,
        });
        Some(was)
    }

    /// What `bot` is doing now, for a roster row: running when one of its runs runs, queued
    /// when one waits, otherwise idle.
    #[must_use]
    pub fn run_state_of(&self, bot: &AgentId) -> RunState {
        let mut state = RunState::Idle;
        for run in self.runs.values().filter(|r| &r.bot == bot) {
            match run.phase {
                Phase::Running { .. } => return RunState::Running,
                Phase::Queued => state = RunState::Queued,
                Phase::Stopped | Phase::Ended(_) => {}
            }
        }
        state
    }

    /// Whether an owner cancel of the running attempt of `acceptance` is waiting for the
    /// host to abort it.
    #[must_use]
    pub fn abort_requested(&self, acceptance: &AcceptanceId) -> bool {
        self.aborting.contains(acceptance)
    }

    /// The model-call boundary of the running attempt of `acceptance` (SB-17): the steers to
    /// inject in arrival order, and whether the attempt is aborted. A run that is not running
    /// has an empty boundary.
    pub fn boundary(&mut self, acceptance: &AcceptanceId) -> Boundary {
        let Some(run) = self.runs.get(acceptance) else {
            return Boundary::default();
        };
        let Phase::Running { attempt } = &run.phase else {
            return Boundary::default();
        };
        let attempt = attempt.clone();
        let mut out = self
            .queues
            .entry(run.bot.clone())
            .or_default()
            .boundary(&attempt);
        if self.aborting.contains(acceptance) {
            out.abort = true;
            out.inject.clear();
        }
        out
    }

    /// The cancels accepted since the last call, oldest first.
    pub fn take_cancelled(&mut self) -> Vec<Cancelled> {
        std::mem::take(&mut self.cancelled)
    }

    /// The acceptances that are queued on `bot`'s lane.
    pub fn queued_for<'a>(&'a self, bot: &'a AgentId) -> impl Iterator<Item = &'a AcceptanceId> {
        self.runs
            .iter()
            .filter(move |(_, r)| &r.bot == bot && r.phase == Phase::Queued)
            .map(|(a, _)| a)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn acc(s: &str) -> AcceptanceId {
        AcceptanceId::new(s).unwrap()
    }
    fn bot() -> AgentId {
        AgentId::new("bot-a").unwrap()
    }
    fn attempt(s: &str) -> AttemptId {
        AttemptId::new(s).unwrap()
    }

    #[test]
    fn a_bots_run_state_is_running_over_queued_over_idle() {
        let mut book = RunBook::new();
        assert_eq!(book.run_state_of(&bot()), RunState::Idle);
        book.track(bot(), acc("acc-1"), "turn-1".into());
        book.track(bot(), acc("acc-2"), "turn-2".into());
        assert_eq!(book.run_state_of(&bot()), RunState::Queued);
        book.set_running(&acc("acc-1"), attempt("a1"));
        assert_eq!(book.run_state_of(&bot()), RunState::Running);
        book.end(&acc("acc-1"), Terminal::Run(RunOutcome::Completed));
        assert_eq!(book.run_state_of(&bot()), RunState::Queued);
        book.end(&acc("acc-2"), Terminal::Run(RunOutcome::Completed));
        assert_eq!(book.run_state_of(&bot()), RunState::Idle);
        assert_eq!(
            book.run_state_of(&AgentId::new("bot-z").unwrap()),
            RunState::Idle
        );
    }

    #[test]
    fn a_queued_run_takes_no_steer_and_a_queued_cancel_ends_it_before_run() {
        let mut book = RunBook::new();
        book.track(bot(), acc("acc-1"), "turn-1".into());
        assert_eq!(book.steer(&acc("acc-1"), "x"), SteerReply::NotRunning);
        assert_eq!(book.cancel(&acc("acc-1")), Some(Was::Queued));
        assert_eq!(
            book.get(&acc("acc-1")).unwrap().phase,
            &Phase::Ended(Terminal::CancelledBeforeRun)
        );
        assert_eq!(book.cancel(&acc("acc-1")), None, "already ended");
        assert_eq!(book.take_cancelled().len(), 1);
    }

    #[test]
    fn cancel_wins_over_a_queued_steer_and_a_retry_keeps_both() {
        let mut book = RunBook::new();
        book.track(bot(), acc("acc-1"), "turn-1".into());
        book.set_running(&acc("acc-1"), attempt("a1"));
        assert!(matches!(
            book.steer(&acc("acc-1"), "one"),
            SteerReply::Accepted { .. }
        ));
        book.set_running(&acc("acc-1"), attempt("a2"));
        let b = book.boundary(&acc("acc-1"));
        assert_eq!(b.inject, vec!["one".to_owned()], "kept across the retry");
        book.steer(&acc("acc-1"), "two");
        assert_eq!(book.cancel(&acc("acc-1")), Some(Was::Running));
        assert!(book.abort_requested(&acc("acc-1")));
        let b = book.boundary(&acc("acc-1"));
        assert!(b.abort && b.inject.is_empty(), "the steer was discarded");
    }

    #[test]
    fn the_first_terminal_outcome_stays() {
        let mut book = RunBook::new();
        book.track(bot(), acc("acc-1"), "turn-1".into());
        assert!(book.end(&acc("acc-1"), Terminal::Run(RunOutcome::Completed)));
        assert!(!book.end(&acc("acc-1"), Terminal::Run(RunOutcome::Cancelled)));
        assert_eq!(
            book.get(&acc("acc-1")).unwrap().phase,
            &Phase::Ended(Terminal::Run(RunOutcome::Completed))
        );
    }
}
