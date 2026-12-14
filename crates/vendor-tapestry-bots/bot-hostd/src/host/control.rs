//! The host's side of steer, cancel and await (GW-19, TR-20, SB-17): cancels the command
//! surface accepted take effect on the queue, and awaits whose run ended are answered.

use bot_host::runs::{Cancelled, Was};
use bot_proto::ids::AgentId;

use super::{Host, HostError, PassOutcome, wire};
use bot_host::runs::Phase;

impl Host {
    /// Applies the cancels accepted since the last call. A queued or stopped work leaves its
    /// queue now: its settle record is already written, so it never runs. A running work is
    /// ended by its own attempt loop, which sees the abort request.
    pub(super) fn apply_cancels(&mut self) -> Result<(), HostError> {
        for Cancelled {
            bot,
            acceptance,
            work,
            was,
        } in self.commands.runs_mut().take_cancelled()
        {
            match was {
                Was::Queued => self.drop_queued(&bot, &work),
                Was::Stopped => {
                    self.stopped.remove(&acceptance);
                }
                Was::Running => continue,
            }
            self.settled.insert(work.clone());
            self.commands.services_mut().set_fate(
                &acceptance,
                &bot,
                bot_host::ledger::TurnFate::Cancelled,
            );
            crate::log(&format!("cancelled work={work} was={was:?}"));
        }
        Ok(())
    }

    /// Publishes the transcript changes every bot's journal has committed since the last call
    /// (GW-18): what the command surface wrote (accepted sends, cancels) reaches the events.
    pub(super) fn publish_transcripts(&mut self) -> Result<(), HostError> {
        let at = super::now();
        for bot in self.cfg.bots.clone() {
            self.commands
                .publish_transcript(&bot, at)
                .map_err(super::driver)?;
        }
        Ok(())
    }

    fn drop_queued(&mut self, bot: &AgentId, work: &str) {
        let before = self.queue.len();
        self.queue.retain(|w| !(w.bot == *bot && w.id() == work));
        let removed = before - self.queue.len();
        if let Some(n) = self.commands.services_mut().queued.get_mut(bot) {
            *n = n.saturating_sub(removed);
        }
    }

    /// Answers every held await whose run has ended.
    pub(super) fn flush_waiters(&mut self) {
        let ended: Vec<_> = self
            .waiters
            .keys()
            .filter(|a| {
                matches!(
                    self.commands.runs().get(a).map(|r| r.phase),
                    Some(Phase::Ended(_))
                )
            })
            .cloned()
            .collect();
        for acceptance in ended {
            let Some(senders) = self.waiters.remove(&acceptance) else {
                continue;
            };
            let Some(Phase::Ended(terminal)) = self
                .commands
                .runs()
                .get(&acceptance)
                .map(|r| r.phase.clone())
            else {
                continue;
            };
            let line = wire::await_line(&acceptance, &terminal);
            for sender in senders {
                // The caller may have gone; its reply is best effort.
                let _ = sender.send(line.clone());
            }
        }
    }

    /// The pass outcome of an owner cancel: older carried inputs go back for the next turn,
    /// the cancelled input's own text is dropped.
    pub(super) fn cancelled_pass(&mut self, bot: &AgentId, carried: &[String]) -> PassOutcome {
        if !carried.is_empty() {
            self.carried.insert(bot.clone(), carried.to_vec());
        }
        PassOutcome::Cancelled
    }
}
