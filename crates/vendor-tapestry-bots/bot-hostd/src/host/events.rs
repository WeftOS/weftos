//! The host's side of the event stream (GW-2, GW-18): what it emits besides transcript
//! changes, and the pump that pushes the hub's events to subscribed connections.
//!
//! Transcript events are published from the journal by `Commands::publish_transcript`. This
//! module adds the run's own events: a turn's `lifecycle` started and ended, and the bot's
//! `agent_state` (queued, running, idle), so a client can show "composing" and clear it
//! without reading the transcript.

use bot_host::commands::Answer;
use bot_host::events::Emit;
use bot_host::transport::Scope;
use bot_proto::event::EventBody;
use bot_proto::ids::{AgentId, DurationMs, RequestId, Seq};
use bot_proto::lane::LaneDepths;
use bot_proto::roster::{AgentStatus, DataAge, RunState};
use bot_proto::turn::{Activity, Lifecycle};

use super::{Host, HostError, Request, Work, driver, now};

impl Host {
    /// Emits the events of a newly accepted work: its turn started, its bot queued or
    /// running.
    pub(super) fn note_started(&mut self, work: &Work) {
        let Ok(request) = RequestId::new(work.id()) else {
            return;
        };
        let body = EventBody::Lifecycle(Lifecycle::Started {
            request,
            actor_bot: work.bot.clone(),
        });
        self.emit_event(
            &work.bot,
            format!("lifecycle:{}:started", work.id()),
            1,
            body,
        );
        self.note_state(&work.bot);
    }

    /// Emits a work's turn ended and its bot's new state.
    pub(super) fn note_ended(&mut self, work: &Work) {
        let Ok(request) = RequestId::new(work.id()) else {
            return;
        };
        let body = EventBody::Lifecycle(Lifecycle::Ended {
            request,
            actor_bot: work.bot.clone(),
            interrupted: None,
        });
        self.emit_event(&work.bot, format!("lifecycle:{}:ended", work.id()), 1, body);
        self.note_state(&work.bot);
    }

    /// Emits `bot`'s run state as the run book has it.
    pub(super) fn note_state(&mut self, bot: &AgentId) {
        let run_state = self.commands.runs().run_state_of(bot);
        let activity = match run_state {
            RunState::Running => Activity::Thinking,
            _ => Activity::Idle,
        };
        let at = now();
        let body = EventBody::AgentState(AgentStatus {
            actor_bot: bot.clone(),
            run_state,
            activity,
            holds: Vec::new(),
            lanes: LaneDepths::default(),
            data_age: DataAge {
                age: DurationMs(0),
                as_of: at,
            },
        });
        self.state_version += 1;
        let version = self.state_version;
        self.emit_event(bot, format!("agent_state:{bot}"), version, body);
    }

    fn emit_event(&mut self, bot: &AgentId, entity: String, version: u64, body: EventBody) {
        let emit = Emit::upsert(bot.clone(), entity, version, body, Scope::Read);
        self.commands.events_mut().emit(emit, now());
    }

    /// Starts pushing the subscription an answered `subscribe` with `push` opened, on the
    /// connection `req` came from.
    pub(super) fn start_push(&mut self, req: &Request, answer: &Answer) -> Result<(), HostError> {
        let Answer::Pushed(opened) = answer else {
            return Ok(());
        };
        let feed = req.events.attach(self.cfg.events.queue).map_err(driver)?;
        // A replay that holds no events means the client is caught up: start at the head.
        let after = opened.push_after().unwrap_or_else(|| {
            match self
                .commands
                .events_mut()
                .poll_from(opened.id(), Seq(u64::MAX), 0)
            {
                bot_host::events::Polled::Events { head, .. } => head,
                _ => Seq(0),
            }
        });
        self.pushers
            .register(req.events.id(), feed, opened.id().clone(), after, now().0);
        Ok(())
    }

    /// Pushes what the hub logged since each connection's cursor. Cheap when nothing is
    /// pushed to.
    pub(super) fn pump_events(&mut self) {
        if self.pushers.is_empty() {
            return;
        }
        let owner = self.cfg.owner.clone();
        self.pushers.pump(self.commands.events_mut(), &owner, now());
    }
}
