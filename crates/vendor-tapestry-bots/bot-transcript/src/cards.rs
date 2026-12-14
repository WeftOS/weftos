//! The start-up card sweep (TS-12). Node N13.
//!
//! On start the host sweeps the pending cards of a bot's transcript. A card whose turn, host
//! generation or epoch no longer exists is expired, and the outcome is recorded on the journal
//! as an update of the card entry. Every waiting approval record (spec 03 AR-23) is removed
//! with the restart cause. Restart never re-arms a card or restores the authority it carried:
//! the sweep only ever moves a card to `expired` and a waiting record to `removed`.
//!
//! Card entries are `card` entries with the fields [`STATE`], [`TURN`], [`HOST_GENERATION`]
//! and [`EPOCH`]; waiting approval records are `system` entries with [`RECORD`] set to
//! [`WAITING_APPROVAL`].

use std::collections::{BTreeMap, BTreeSet};

use bot_core::ports::{Appended, Journal};
use bot_proto::card::CardState;
use bot_proto::ids::{Epoch, Generation, TurnId};

use crate::projection::{EntryKind, Projection, Row};
use crate::transcript::{Streaming, Transcript, TranscriptError};

/// Card field: the card state (`open`, `answered`, `dismissed`, `expired`).
pub const STATE: &str = "state";
/// Card field: the turn that raised it.
pub const TURN: &str = "turn";
/// Card field: the host generation it was raised under.
pub const HOST_GENERATION: &str = "host_generation";
/// Card field: the epoch it was raised in.
pub const EPOCH: &str = "epoch";
/// Field holding an expiry or removal cause.
pub const CAUSE: &str = "cause";
/// System-entry field naming the record type.
pub const RECORD: &str = "record";
/// Record type of a waiting approval record (AR-23).
pub const WAITING_APPROVAL: &str = "approval_waiting";
/// State of a waiting approval record still in force.
pub const WAITING: &str = "waiting";
/// State of a waiting approval record the sweep removed.
pub const REMOVED: &str = "removed";

/// Why the sweep expired a card or removed a waiting record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Cause {
    /// The card's turn no longer exists.
    TurnGone,
    /// The card was raised under an older host generation (AR-9).
    HostGeneration,
    /// The card was raised in an older epoch (AR-9).
    Epoch,
    /// A waiting approval record removed at restart (AR-23).
    Restart,
    /// The card's identifying fields are missing or unreadable: it cannot be proven live.
    Unreadable,
}

impl Cause {
    /// The cause as recorded.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Cause::TurnGone => "turn_gone",
            Cause::HostGeneration => "host_generation",
            Cause::Epoch => "epoch",
            Cause::Restart => "restart",
            Cause::Unreadable => "unreadable",
        }
    }
}

/// What exists now, after the restart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Liveness {
    /// Turns that still exist.
    pub turns: BTreeSet<TurnId>,
    /// The current host generation.
    pub host_generation: Generation,
    /// The current epoch.
    pub epoch: Epoch,
}

/// What a sweep decided, before anything is written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sweep {
    /// Cards to expire, with their cause.
    pub expire: Vec<(Row, Cause)>,
    /// Waiting approval records to remove.
    pub remove: Vec<Row>,
}

fn field<'r>(row: &'r Row, name: &str) -> Option<&'r str> {
    row.fields.get(name).map(String::as_str)
}

fn card_cause(row: &Row, now: &Liveness) -> Option<Cause> {
    let turn = field(row, TURN).and_then(|t| TurnId::new(t).ok());
    let generation = field(row, HOST_GENERATION).and_then(|g| g.parse().ok());
    let epoch = field(row, EPOCH).and_then(|e| e.parse().ok());
    let (Some(turn), Some(generation), Some(epoch)) = (turn, generation, epoch) else {
        return Some(Cause::Unreadable);
    };
    if !now.turns.contains(&turn) {
        Some(Cause::TurnGone)
    } else if Generation(generation) != now.host_generation {
        Some(Cause::HostGeneration)
    } else if Epoch(epoch) != now.epoch {
        Some(Cause::Epoch)
    } else {
        None
    }
}

/// Plans the sweep over a projection (TS-12). Only `open` cards and `waiting` records are
/// considered; a card already answered, dismissed or expired is left alone.
#[must_use]
pub fn plan(projection: &Projection, now: &Liveness) -> Sweep {
    let mut sweep = Sweep::default();
    let rows = projection
        .view(crate::projection::View::Window)
        .chain(projection.view(crate::projection::View::Branched));
    for row in rows {
        match row.kind {
            EntryKind::Card if field(row, STATE) == Some(CardState::Open.as_str()) => {
                if let Some(cause) = card_cause(row, now) {
                    sweep.expire.push((row.clone(), cause));
                }
            }
            EntryKind::System
                if field(row, RECORD) == Some(WAITING_APPROVAL)
                    && field(row, STATE) == Some(WAITING) =>
            {
                sweep.remove.push(row.clone());
            }
            _ => {}
        }
    }
    sweep
}

/// Records a planned sweep on the journal: one update per expired card and per removed
/// waiting record, each carrying its cause. Returns the appends.
///
/// # Errors
///
/// The first failed write; earlier outcomes stay recorded and a re-run of the sweep skips them.
pub fn apply<J: Journal>(
    transcript: &mut Transcript<J>,
    sweep: &Sweep,
) -> Result<Vec<Appended>, TranscriptError<J::Error>> {
    let mut out = Vec::new();
    let expired = sweep
        .expire
        .iter()
        .map(|(row, cause)| (row, CardState::Expired.as_str(), *cause));
    let removed = sweep
        .remove
        .iter()
        .map(|row| (row, REMOVED, Cause::Restart));
    for (row, state, cause) in expired.chain(removed) {
        let fields = BTreeMap::from([
            (STATE.to_owned(), state.to_owned()),
            (CAUSE.to_owned(), cause.as_str().to_owned()),
        ]);
        out.push(transcript.update(&row.entry_id, row.revision + 1, fields, Streaming::Final)?);
    }
    Ok(out)
}
