//! Steer, cancel and await by acceptance id (GW-19, TR-20, SB-17).
//!
//! The run book (`crate::runs`) knows where each accepted input's run stands. These handlers
//! resolve the named run, check it belongs to the acting bot inside the token's restriction
//! (anything else is the same not-found as an absent record, GW-14), and answer.
//!
//! A cancel writes its record before it answers: one settle record in the bot's journal
//! (spec 13 TS-18), so a cancelled queued item never runs, also after a restart.

use bot_proto::control::{CancelReply, RunRef, SteerReply};
use bot_proto::ids::AcceptanceId;
use serde::Deserialize;

use super::{
    Answer, AwaitState, CommandError, Commands, Envelope, HostServices, Redactor, parse_args,
    validation,
};
use crate::ledger::{AcceptStore, Retained, SendOutcome};
use crate::runs::{CLASS_CANCELLED, CLASS_CANCELLED_BEFORE_RUN, Phase, Terminal, work_id};
use crate::transport::Grant;

/// The longest steer text, in Unicode scalar values. The spec names no bound for a steer; this
/// is the 8,000-character bound every other free text a bot or owner sends to a bot uses
/// (GR-13). See the host-surface progress file, OPEN CHOICE 1.
pub const STEER_TEXT_MAX: usize = 8_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerArgs {
    target: RunRef,
    text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelArgs {
    target: RunRef,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AwaitArgs {
    acceptance: AcceptanceId,
}

impl<S: AcceptStore, H: HostServices, R: Redactor> Commands<S, H, R> {
    /// Rebuilds the run book from the journals: every accepted input is tracked, and every
    /// settle record ends its run. A host calls this once after [`Commands::new`], before it
    /// serves a request.
    ///
    /// # Errors
    ///
    /// [`CommandError::Internal`] when a journal could not be read.
    pub fn restore_runs(&mut self) -> Result<(), CommandError> {
        let rows = self
            .ledger
            .store()
            .retained_all()
            .map_err(|_| CommandError::Internal)?;
        for row in rows {
            if let Retained::Accepted {
                acceptance_id,
                entry_id,
                ..
            } = row.retained
            {
                self.runs.track(row.bot, acceptance_id, work_id(&entry_id));
            }
        }
        let settled = self
            .ledger
            .store()
            .settled_all()
            .map_err(|_| CommandError::Internal)?;
        for s in settled {
            if let Some(acceptance) = self.runs.acceptance_of_work(&s.work).cloned() {
                self.runs.end(&acceptance, Terminal::of_class(&s.class));
            }
        }
        Ok(())
    }

    /// The acceptance a [`RunRef`] names, if it is a run of the acting bot inside the grant.
    fn resolve(
        &self,
        env: &Envelope,
        grant: &Grant,
        target: &RunRef,
    ) -> Result<AcceptanceId, CommandError> {
        let acceptance = match target {
            RunRef::Queued { acceptance } => Some(acceptance),
            RunRef::Turn { turn } => self.runs.acceptance_of_work(turn.as_str()),
            // No child runs exist in this host yet (spec 02, M5).
            RunRef::Child { .. } => None,
        };
        acceptance
            .filter(|a| {
                self.runs
                    .get(a)
                    .is_some_and(|r| r.bot == &env.acting_bot && grant.covers(r.bot))
            })
            .cloned()
            .ok_or(CommandError::NotFound)
    }

    pub(super) fn steer(&mut self, env: &Envelope, grant: &Grant) -> Result<Answer, CommandError> {
        let args: SteerArgs = parse_args(&env.args)?;
        if args.text.trim().is_empty() || args.text.chars().count() > STEER_TEXT_MAX {
            return Err(validation("args.text"));
        }
        let acceptance = self.resolve(env, grant, &args.target)?;
        match self.runs.steer(&acceptance, &args.text) {
            SteerReply::NotRunning => Err(CommandError::NotRunning),
            accepted => Ok(Answer::Steer(accepted)),
        }
    }

    pub(super) fn cancel(&mut self, env: &Envelope, grant: &Grant) -> Result<Answer, CommandError> {
        let args: CancelArgs = parse_args(&env.args)?;
        let acceptance = self.resolve(env, grant, &args.target)?;
        let (bot, work, phase) = {
            let run = self.runs.get(&acceptance).ok_or(CommandError::NotFound)?;
            (run.bot.clone(), run.work.to_owned(), run.phase.clone())
        };
        let class = match phase {
            Phase::Ended(_) => return Ok(Answer::Cancel(CancelReply::AlreadyEnded)),
            // A second cancel of a run already told to abort is the same cancel.
            Phase::Running { .. } if self.runs.abort_requested(&acceptance) => {
                return Ok(Answer::Cancel(CancelReply::Cancelled));
            }
            Phase::Queued => CLASS_CANCELLED_BEFORE_RUN,
            Phase::Stopped | Phase::Running { .. } => CLASS_CANCELLED,
        };
        self.ledger
            .store_mut()
            .record_settled(&bot, &work, class)
            .map_err(|_| CommandError::Internal)?;
        // The run was not ended a moment ago, so the cancel is noted for the host.
        self.runs.cancel(&acceptance);
        Ok(Answer::Cancel(CancelReply::Cancelled))
    }

    pub(super) fn await_run(&self, env: &Envelope, grant: &Grant) -> Result<Answer, CommandError> {
        let args: AwaitArgs = parse_args(&env.args)?;
        let target = RunRef::Queued {
            acceptance: args.acceptance,
        };
        let acceptance = self.resolve(env, grant, &target)?;
        let state = match self.runs.get(&acceptance).map(|r| r.phase) {
            Some(Phase::Ended(terminal)) => AwaitState::Done(terminal.clone()),
            _ => AwaitState::Pending,
        };
        Ok(Answer::Await { acceptance, state })
    }

    /// Reports a run cancelled while queued as such, in place of the acceptance the ledger
    /// retained for its nonce (GW-19 round 4).
    pub(super) fn overlay(&self, outcome: SendOutcome) -> SendOutcome {
        let SendOutcome::Accepted { acceptance_id, .. } = &outcome else {
            return outcome;
        };
        match self.runs.get(acceptance_id).map(|r| r.phase) {
            Some(Phase::Ended(Terminal::CancelledBeforeRun)) => SendOutcome::CancelledBeforeRun {
                acceptance_id: acceptance_id.clone(),
            },
            _ => outcome,
        }
    }
}
