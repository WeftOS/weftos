//! Projections over the chain journal (TS-1 to TS-6, TS-8, TS-20, TS-22): entry kinds, main
//! transcript and dividers, state pointers, checkpoint records, generation gate, rebuild and
//! replay. Node N11.
//!
//! The journal is the authority (TS-20). A [`Projection`] is built by replaying committed
//! records through [`Projection::apply`]; a rebuild from the journal equals the live
//! projection. Rows hold entries in their current, corrected form (read through
//! [`Journal::read_entry`]); an update record raises an entry's revision and the highest
//! revision wins.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::str::FromStr;

use bot_core::ports::{Committed, EntryWrite, Journal, JournalWrite};
use bot_proto::ids::{AgentId, EntryId, PrincipalId, Seq};

/// The kind of an update record: it names an earlier entry and a revision (TS-20 updates).
pub const UPDATE_KIND: &str = "entry_update";
/// The kind of a correction (CN-20) as the adapter presents it: an update with no fields.
pub const CORRECTION_KIND: &str = "correction";
/// Field of an update record naming the entry it updates.
pub const TARGET_FIELD: &str = "_target";
/// Field of an update record holding its revision.
pub const REVISION_FIELD: &str = "_revision";
/// Field marking an entry branched (value `true`).
pub const BRANCHED_FIELD: &str = "_branched";
/// Field marking an entry still streaming (value `true`); a final revision clears it.
pub const STREAMING_FIELD: &str = "_streaming";
/// Prefix of the fields this crate reserves; they are never shown as entry content.
pub const RESERVED_PREFIX: char = '_';

/// An entry kind (TS-2, TS-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryKind {
    /// A message from the owner (an owner send included).
    UserMessage,
    /// A message the agent sends.
    Delivery,
    /// A message between agents.
    AgentMessage,
    /// A file the owner attached.
    UserAttachment,
    /// A tool call.
    ToolCall,
    /// A system entry.
    System,
    /// A card (approval, form, secret request).
    Card,
}

impl EntryKind {
    /// Every kind.
    pub const ALL: [EntryKind; 7] = [
        EntryKind::UserMessage,
        EntryKind::Delivery,
        EntryKind::AgentMessage,
        EntryKind::UserAttachment,
        EntryKind::ToolCall,
        EntryKind::System,
        EntryKind::Card,
    ];

    /// The kind's name on the journal.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            EntryKind::UserMessage => "user_message",
            EntryKind::Delivery => "delivery",
            EntryKind::AgentMessage => "agent_message",
            EntryKind::UserAttachment => "user_attachment",
            EntryKind::ToolCall => "tool_call",
            EntryKind::System => "system",
            EntryKind::Card => "card",
        }
    }

    /// The window holds the kind (TS-20), unless the entry is branched.
    #[must_use]
    pub const fn in_window(self) -> bool {
        !matches!(self, EntryKind::ToolCall)
    }

    /// The main transcript holds the kind (TS-20), unless the entry is branched.
    #[must_use]
    pub const fn in_main(self) -> bool {
        matches!(
            self,
            EntryKind::UserMessage
                | EntryKind::Delivery
                | EntryKind::AgentMessage
                | EntryKind::UserAttachment
        )
    }

    /// The kind can start a "since you last looked" divider (TS-3, TS-20).
    #[must_use]
    pub const fn is_divider_anchor(self) -> bool {
        matches!(self, EntryKind::Delivery | EntryKind::AgentMessage)
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A journal kind that is not a transcript entry kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a transcript entry kind")]
pub struct UnknownKindError(pub String);

impl FromStr for EntryKind {
    type Err = UnknownKindError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "owner_send" {
            return Ok(EntryKind::UserMessage);
        }
        EntryKind::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| UnknownKindError(s.to_owned()))
    }
}

/// One projected entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The entry.
    pub entry_id: EntryId,
    /// Its kind.
    pub kind: EntryKind,
    /// The entry sequence: the commit sequence of the entry's first record (the paging
    /// cursor, TS-20).
    pub seq: Seq,
    /// The change sequence of the latest change to it (the subscription position, TS-27).
    pub changed: Seq,
    /// The highest revision seen; corrections and updates both raise it.
    pub revision: u64,
    /// Branched entries leave the window and the main transcript.
    pub branched: bool,
    /// The entry is still streaming.
    pub streaming: bool,
    /// The owner principal (TS-22).
    pub principal: PrincipalId,
    /// The acting bot (TS-22).
    pub actor_bot: AgentId,
    /// Content fields in current (corrected) form; reserved fields removed.
    pub fields: BTreeMap<String, String>,
}

/// A projection view (TS-2, TS-3, TS-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Everything except tool calls and branched entries.
    Window,
    /// Branched entries only.
    Branched,
    /// The main transcript shown to the owner.
    Main,
    /// Entries that can start a divider.
    DividerAnchors,
}

impl View {
    /// Whether `row` belongs to the view.
    #[must_use]
    pub fn holds(self, row: &Row) -> bool {
        match self {
            View::Window => !row.branched && row.kind.in_window(),
            View::Branched => row.branched,
            View::Main => !row.branched && row.kind.in_main(),
            View::DividerAnchors => !row.branched && row.kind.is_divider_anchor(),
        }
    }
}

/// A transcript change, as a subscriber receives it (TS-20 subscribing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeEvent {
    /// The change sequence of its commit.
    pub seq: Seq,
    /// The entry.
    pub entry_id: EntryId,
    /// The entry's revision after the change.
    pub revision: u64,
    /// `true` for the entry's first record, `false` for an update.
    pub created: bool,
}

/// A projection failure.
#[derive(Debug, thiserror::Error)]
pub enum ProjectionError<E: std::error::Error + 'static> {
    /// The journal could not be read.
    #[error("journal read failed")]
    Journal(#[source] E),
    /// A committed record names an entry the journal cannot read back.
    #[error("entry `{0}` cannot be read back")]
    Missing(EntryId),
}

/// The projections of one bot's transcript, rebuilt from its journal (TS-20).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projection {
    rows: BTreeMap<EntryId, Row>,
    order: BTreeMap<Seq, EntryId>,
    through: Seq,
}

fn flag(fields: &BTreeMap<String, String>, name: &str) -> Option<bool> {
    fields.get(name).map(|v| v == "true")
}

fn content(fields: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    fields
        .iter()
        .filter(|(k, _)| !k.starts_with(RESERVED_PREFIX))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

impl Projection {
    /// An empty projection.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuilds every projection from the journal (TS-1, TS-20).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn rebuild<J: Journal>(journal: &J) -> Result<Self, ProjectionError<J::Error>> {
        let mut p = Self::new();
        p.catch_up(journal)?;
        Ok(p)
    }

    /// Applies every record committed after the last one applied; returns the changes.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn catch_up<J: Journal>(
        &mut self,
        journal: &J,
    ) -> Result<Vec<ChangeEvent>, ProjectionError<J::Error>> {
        let records = journal
            .since(self.through)
            .map_err(ProjectionError::Journal)?;
        let mut out = Vec::new();
        for c in &records {
            out.extend(self.apply(journal, c)?);
        }
        Ok(out)
    }

    /// Applies one committed record. Non-entry records (runner changes, system records) only
    /// advance the position.
    ///
    /// # Errors
    ///
    /// The entry cannot be read back in corrected form.
    pub fn apply<J: Journal>(
        &mut self,
        journal: &J,
        c: &Committed,
    ) -> Result<Option<ChangeEvent>, ProjectionError<J::Error>> {
        // The position advances only once the record is applied, so a failed read is retried
        // by the next catch-up instead of being skipped for good.
        let event = self.apply_record(journal, c)?;
        self.through = self.through.max(c.seq);
        Ok(event)
    }

    fn apply_record<J: Journal>(
        &mut self,
        journal: &J,
        c: &Committed,
    ) -> Result<Option<ChangeEvent>, ProjectionError<J::Error>> {
        let JournalWrite::Entry(e) = &c.write else {
            return Ok(None);
        };
        if e.kind == UPDATE_KIND || e.kind == CORRECTION_KIND {
            return self.update(journal, c.seq, e);
        }
        let Ok(kind) = e.kind.parse::<EntryKind>() else {
            return Ok(None);
        };
        if self.rows.contains_key(&e.entry_id) {
            return Ok(None);
        }
        let read = journal
            .read_entry(&e.entry_id)
            .map_err(ProjectionError::Journal)?
            .ok_or_else(|| ProjectionError::Missing(e.entry_id.clone()))?;
        let row = Row {
            entry_id: e.entry_id.clone(),
            kind,
            seq: c.seq,
            changed: c.seq,
            revision: read.revision,
            branched: flag(&read.fields, BRANCHED_FIELD).unwrap_or(false),
            streaming: flag(&read.fields, STREAMING_FIELD).unwrap_or(false),
            principal: read.principal,
            actor_bot: read.actor_bot,
            fields: content(&read.fields),
        };
        self.order.insert(c.seq, e.entry_id.clone());
        self.rows.insert(e.entry_id.clone(), row);
        Ok(Some(ChangeEvent {
            seq: c.seq,
            entry_id: e.entry_id.clone(),
            revision: read.revision,
            created: true,
        }))
    }

    fn update<J: Journal>(
        &mut self,
        journal: &J,
        seq: Seq,
        e: &EntryWrite,
    ) -> Result<Option<ChangeEvent>, ProjectionError<J::Error>> {
        let Some(target) = e
            .fields
            .get(TARGET_FIELD)
            .and_then(|t| EntryId::new(t.clone()).ok())
        else {
            return Ok(None);
        };
        let revision: u64 = e
            .fields
            .get(REVISION_FIELD)
            .and_then(|r| r.parse().ok())
            .unwrap_or(0);
        let Some(row) = self.rows.get_mut(&target) else {
            return Ok(None);
        };
        if revision <= row.revision {
            // Highest revision wins: a stale or repeated update changes nothing.
            return Ok(None);
        }
        let fields = if e.kind == CORRECTION_KIND {
            journal
                .read_entry(&target)
                .map_err(ProjectionError::Journal)?
                .ok_or_else(|| ProjectionError::Missing(target.clone()))?
                .fields
        } else {
            let mut merged = row.fields.clone();
            let update = journal
                .read_entry(&e.entry_id)
                .map_err(ProjectionError::Journal)?
                .ok_or_else(|| ProjectionError::Missing(e.entry_id.clone()))?;
            merged.extend(update.fields);
            merged
        };
        if let Some(b) = flag(&fields, BRANCHED_FIELD) {
            row.branched = b;
        }
        row.streaming = flag(&fields, STREAMING_FIELD).unwrap_or(false);
        row.fields = content(&fields);
        row.revision = revision;
        row.changed = seq;
        Ok(Some(ChangeEvent {
            seq,
            entry_id: target,
            revision,
            created: false,
        }))
    }

    /// The change sequence the projection has applied through.
    #[must_use]
    pub fn through(&self) -> Seq {
        self.through
    }

    /// One entry.
    #[must_use]
    pub fn row(&self, entry: &EntryId) -> Option<&Row> {
        self.rows.get(entry)
    }

    /// The rows of a view, oldest first.
    pub fn view(&self, view: View) -> impl Iterator<Item = &Row> {
        self.order
            .values()
            .filter_map(|id| self.rows.get(id))
            .filter(move |r| view.holds(r))
    }

    /// A page of a view: entries whose entry sequence is in the half-open `range` (TS-20).
    #[must_use]
    pub fn page(&self, view: View, range: Range<Seq>) -> Vec<&Row> {
        self.order
            .range(range)
            .filter_map(|(_, id)| self.rows.get(id))
            .filter(|r| view.holds(r))
            .collect()
    }

    /// The newest `n` entries of a view, oldest first (TS-3 tail query).
    #[must_use]
    pub fn tail(&self, view: View, n: usize) -> Vec<&Row> {
        let mut newest: Vec<&Row> = self
            .order
            .values()
            .rev()
            .filter_map(|id| self.rows.get(id))
            .filter(|r| view.holds(r))
            .take(n)
            .collect();
        newest.reverse();
        newest
    }
}

/// What a subscriber gets (TS-20 subscribing and reconnecting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subscription {
    /// Every change after the subscriber's cursor, with no gap and no duplicate.
    Resume(Vec<ChangeEvent>),
    /// The cursor is older than the retained replay window: a fresh snapshot up to the change
    /// sequence `at`, after which the subscriber resumes from `at`.
    Snapshot {
        /// The snapshot's change sequence (at or below the commit watermark).
        at: Seq,
        /// The snapshot.
        projection: Box<Projection>,
    },
}

/// The retained replay window: changes newer than `oldest` can be replayed (TS-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayWindow {
    /// The oldest change sequence still replayable; a cursor below it gets a snapshot.
    pub oldest: Seq,
}

/// Answers a subscriber at `cursor` (a change sequence) against `journal`.
///
/// # Errors
///
/// The journal could not be read.
pub fn subscribe<J: Journal>(
    journal: &J,
    cursor: Seq,
    window: ReplayWindow,
) -> Result<Subscription, ProjectionError<J::Error>> {
    let full = Projection::rebuild(journal)?;
    if cursor < window.oldest {
        return Ok(Subscription::Snapshot {
            at: full.through,
            projection: Box::new(full),
        });
    }
    // Replay through a projection rebuilt up to the cursor, so updates to old entries after the
    // cursor are replayed by change sequence, never by entry sequence.
    let mut p = Projection::new();
    for c in journal
        .since(Seq(0))
        .map_err(ProjectionError::Journal)?
        .iter()
        .filter(|c| c.seq <= cursor)
    {
        p.apply(journal, c)?;
    }
    Ok(Subscription::Resume(p.catch_up(journal)?))
}
