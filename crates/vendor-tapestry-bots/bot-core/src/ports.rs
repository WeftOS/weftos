//! The six ports through which the pure core reaches the outside world.
//!
//! `bot-core` does no I/O. The host crates implement these traits: `bot-transcript` and
//! `bot-runner` over `bot-journal` ([`Journal`]), `bot-router` ([`Model`]), `bot-runner` over
//! `bot-paging` ([`Paging`]), and `bot-host` ([`Clock`], [`EventSink`], [`SpillStore`]).
//! In-memory fakes of all six are in [`fakes`] behind the `test-util` feature.
//!
//! The ports are frozen after the N01 scaffold. A change goes through the integrator and lands
//! at a merge point with every implementer updated in the same merge.

mod clock;
mod events;
mod journal;
mod model;
mod paging;
mod spill;

#[cfg(any(test, feature = "test-util"))]
pub mod fakes;

pub use clock::Clock;
pub use events::{CoreEvent, EventSink, Progress, WaitKind};
pub use journal::{
    Appended, ChangeWrite, Committed, EntryRead, EntryWrite, Gate, GateOutcome, Journal,
    JournalWrite,
};
pub use model::{
    Capabilities, Cause, Locality, MessageRole, Model, ModelFailure, ModelRequest, PromptMessage,
    StreamEvent, StreamPoll, ToolSpec, TransientClass, Trust,
};
pub use paging::{EpochCommitted, Paging, RecallHit, RecallQuery};
pub use spill::{SpillName, SpillNameError, SpillRef, SpillStore};
