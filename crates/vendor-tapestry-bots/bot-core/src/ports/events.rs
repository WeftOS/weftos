//! The event sink port: what the core emits toward the transport and the watchdog.

use bot_proto::event::EventBody;
use bot_proto::ids::{AgentId, AttemptId};

/// A wait during which a run makes no stream activity but is still alive (TR-24, TR-31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaitKind {
    /// The first-token or inactivity deadline is running (TR-8a).
    FirstToken,
    /// A backoff wait before a scheduled retry (TR-8d, TR-8e).
    Backoff,
    /// An approval wait (TR-31).
    Approval,
    /// A widget choice wait (TR-31).
    Widget,
    /// A child's secret request (TR-31).
    SecretRequest,
    /// A found-running lookup wait (TR-30).
    Lookup,
    /// The summarization-deadline wait (TR-23).
    Summarization,
}

/// Progress the watchdog counts (TR-24, GW-16): a run that reports progress is never declared
/// a zombie while the reported wait's own deadline is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Progress {
    /// Any runner event.
    Activity,
    /// A wait began.
    WaitBegan(WaitKind),
    /// A wait ended.
    WaitEnded(WaitKind),
}

/// One event the core emits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoreEvent {
    /// An event for subscribers (GW-2). The host assigns the stream and sequence, passes the
    /// body through the redactor and drops runner updates of hidden turns.
    Wire {
        /// The bot the event is about (GW-20).
        actor_bot: AgentId,
        /// The body (boxed: event bodies are large, progress events are small).
        body: Box<EventBody>,
    },
    /// Progress for the run-level watchdog; never sent to subscribers.
    Progress {
        /// The bot.
        actor_bot: AgentId,
        /// The attempt making progress.
        attempt: AttemptId,
        /// What happened.
        progress: Progress,
    },
}

/// Where the core's events go: the host's event stream and watchdog (GW-2, GW-16, TR-8g,
/// TR-19).
pub trait EventSink {
    /// An emit failure. Lifecycle events must still be emitted exactly once (TR-19), so the
    /// caller reports a failure and carries on.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Emits one event, in order.
    ///
    /// # Errors
    ///
    /// The event could not be taken.
    fn emit(&mut self, event: CoreEvent) -> Result<(), Self::Error>;
}
