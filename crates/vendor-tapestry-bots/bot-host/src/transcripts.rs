//! The transcript read side of the host over the real journals (GW-18, GW-19, TS-3, TS-20,
//! TS-27).
//!
//! Each bot's [`Projection`] is built from its journal once and then caught up incrementally;
//! it holds only committed records, so a read and an event never show a change above the
//! bot's commit watermark. Rows are shown as wire [`Entry`] values: the journal entry kinds
//! the host writes (`owner_send`, `delivery`, `system`, ...) map to the entry bodies of spec 14.
//! A row whose fields do not fit its body (for example a card that does not parse) is left out
//! of reads and events rather than shown wrong. It is not left out silently (H-9): a read
//! counts the rows it left out in `dropped_rows`, and each drop is reported to the sink set
//! with [`JournalStores::on_dropped_row`].

use std::collections::BTreeMap;
use std::ops::Range;

use bot_journal::BotStore;
use bot_proto::card::Card;
use bot_proto::delivery::Delivery;
use bot_proto::directory::Priority;
use bot_proto::entry::{
    AttachmentRef, Entry, EntryBody, EntryPage, ToolStatus, TranscriptQuery, TranscriptRead,
};
use bot_proto::ids::{AgentId, EntryId, PrincipalId, Seq, TimestampMs};
use bot_transcript::adapter::StoreJournal;
use bot_transcript::projection::{ChangeEvent, EntryKind, Projection, Row, View};

use crate::journal_adapter::{AdapterError, JournalStores};
use crate::ledger::{TranscriptChange, TranscriptServed, TranscriptSync};

/// A transcript row the host left out because its fields do not fit its body (H-9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedRow {
    /// The bot whose transcript holds the row.
    pub bot: AgentId,
    /// The row's entry id.
    pub entry: EntryId,
    /// The journal kind of the row (`card`, `delivery`, ...).
    pub kind: &'static str,
    /// The row's entry sequence.
    pub seq: Seq,
}

/// What a [`DropSink`] calls for each dropped row.
type DropFn = Box<dyn FnMut(&DroppedRow) + Send>;

/// Where each [`DroppedRow`] is reported. Absent by default: the drop is still counted.
#[derive(Default)]
pub struct DropSink(Option<DropFn>);

impl std::fmt::Debug for DropSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "DropSink(set)"
        } else {
            "DropSink(none)"
        })
    }
}

impl DropSink {
    pub(crate) fn set(&mut self, sink: impl FnMut(&DroppedRow) + Send + 'static) {
        self.0 = Some(Box::new(sink));
    }

    fn report(&mut self, drops: &[DroppedRow]) {
        if let Some(sink) = self.0.as_mut() {
            drops.iter().for_each(sink);
        }
    }
}

/// One bot's projection and the last commit of its journal the projection was brought up to.
#[derive(Debug, Default)]
pub struct Cache {
    projection: Projection,
    /// The newest commit sequence of the store seen at the last catch-up.
    seen: u64,
}

fn text(row: &Row, name: &str) -> Option<String> {
    row.fields.get(name).cloned()
}

fn body_of(row: &Row) -> Option<EntryBody> {
    Some(match row.kind {
        EntryKind::UserMessage => EntryBody::UserMessage {
            text: text(row, "text")?,
            rich_text: text(row, "rich_text"),
            attachments: Vec::new(),
        },
        EntryKind::Delivery => EntryBody::Delivery {
            delivery: Delivery::Text {
                content: text(row, "content")?,
                images: Vec::new(),
                channel: None,
                reply_to: None,
            },
        },
        EntryKind::System => EntryBody::SystemNotice {
            text: text(row, "text")?,
        },
        EntryKind::UserAttachment => EntryBody::UserAttachment {
            attachment: AttachmentRef {
                url: text(row, "url")?,
                name: text(row, "name"),
                blob: None,
            },
        },
        EntryKind::AgentMessage => EntryBody::AgentMessage {
            from: AgentId::new(text(row, "from")?).ok()?,
            to: AgentId::new(text(row, "to")?).ok()?,
            text: text(row, "text")?,
            images: Vec::new(),
            priority: text(row, "priority").map_or(Some(Priority::Normal), |p| p.parse().ok())?,
        },
        EntryKind::ToolCall => EntryBody::ToolActivity {
            call: text(row, "call")?.parse().ok()?,
            tool: text(row, "tool")?,
            status: text(row, "status").map_or(Some(ToolStatus::Running), |s| s.parse().ok())?,
            summary: text(row, "summary"),
        },
        EntryKind::Card => EntryBody::Card {
            card: serde_json::from_str::<Card>(&text(row, "card")?).ok()?,
        },
    })
}

/// The commit time of the record at `seq`, in milliseconds.
fn commit_ms(store: &BotStore, seq: Seq) -> Option<TimestampMs> {
    store
        .commits_after(seq.0.saturating_sub(1))
        .next()
        .filter(|c| c.commit_seq == seq.0)
        .map(|c| TimestampMs(c.commit_secs.saturating_mul(1_000)))
}

/// The wire entry of `row`, or `None` when its fields do not fit its kind.
fn entry_of(store: &BotStore, row: &Row) -> Option<Entry> {
    Some(Entry {
        id: row.entry_id.clone(),
        seq: row.seq,
        at: commit_ms(store, row.seq).unwrap_or(TimestampMs(0)),
        principal: row.principal.clone(),
        actor_bot: row.actor_bot.clone(),
        address: None,
        reply_to: None,
        branched: row.branched,
        streaming: row.streaming,
        updated_at: (row.changed != row.seq)
            .then(|| commit_ms(store, row.changed))
            .flatten(),
        revision: Some(row.changed.0),
        body: body_of(row)?,
    })
}

/// The wire entries of `rows`, and the rows that did not fit their body.
fn entries_of<'a>(
    store: &BotStore,
    bot: &AgentId,
    rows: impl IntoIterator<Item = &'a Row>,
) -> (Vec<Entry>, Vec<DroppedRow>) {
    let mut entries = Vec::new();
    let mut dropped = Vec::new();
    for row in rows {
        match entry_of(store, row) {
            Some(entry) => entries.push(entry),
            None => dropped.push(dropped_row(bot, row)),
        }
    }
    (entries, dropped)
}

fn dropped_row(bot: &AgentId, row: &Row) -> DroppedRow {
    DroppedRow {
        bot: bot.clone(),
        entry: row.entry_id.clone(),
        kind: row.kind.as_str(),
        seq: row.seq,
    }
}

fn view_of(query: &TranscriptQuery) -> View {
    if query.window_index {
        View::Window
    } else {
        View::Main
    }
}

/// Rows of `view` whose entry sequence is in `range`: the newest `limit` of them, oldest
/// first, and whether older ones exist.
fn newest_in(p: &Projection, view: View, range: Range<Seq>, limit: usize) -> (Vec<&Row>, bool) {
    let mut rows = p.page(view, range);
    let has_more = rows.len() > limit;
    let skip = rows.len().saturating_sub(limit);
    rows.drain(..skip);
    (rows, has_more)
}

fn page_of(
    store: &BotStore,
    p: &Projection,
    query: &TranscriptQuery,
) -> Option<(EntryPage, Vec<DroppedRow>)> {
    let view = view_of(query);
    let (rows, has_more, live_after) = match &query.read {
        TranscriptRead::Page { before, limit } => {
            let end = before.unwrap_or(Seq(u64::MAX));
            let (rows, more) = newest_in(p, view, Seq(0)..end, *limit as usize);
            (rows, more, None)
        }
        TranscriptRead::Window { from, to } => {
            let end = Seq(to.0.saturating_add(1));
            (p.page(view, *from..end), false, None)
        }
        TranscriptRead::Tail { limit } | TranscriptRead::Open { limit } => {
            let n = *limit as usize;
            let mut rows = p.tail(view, n.saturating_add(1));
            let more = rows.len() > n;
            let skip = rows.len().saturating_sub(n);
            rows.drain(..skip);
            let live = matches!(query.read, TranscriptRead::Open { .. }).then(|| p.through());
            (rows, more, live)
        }
        // Entries carry no message address in this host yet, so no thread root can be found.
        TranscriptRead::Thread { .. } => return None,
    };
    let (entries, dropped) = entries_of(store, &query.actor_bot, rows);
    let page = EntryPage {
        entries,
        has_more,
        live_after,
        dropped_rows: u32::try_from(dropped.len()).unwrap_or(u32::MAX),
    };
    Some((page, dropped))
}

impl JournalStores {
    /// Runs `f` on `bot`'s store and its transcript cache, brought up to the journal first
    /// (the store is wrapped as the journal port for the catch-up and put back after).
    fn with_transcript<T>(
        &mut self,
        owner: &PrincipalId,
        bot: &AgentId,
        f: impl FnOnce(&BotStore, &mut Cache, Vec<ChangeEvent>) -> T,
    ) -> Result<T, AdapterError> {
        let mut cache = self.transcripts.remove(bot).unwrap_or_default();
        let result = self.catch_up(owner, bot, &mut cache);
        let out = result.and_then(|changes| {
            let store = self
                .stores
                .get(bot)
                .ok_or_else(|| AdapterError::NoBot(bot.clone()))?;
            Ok(f(store, &mut cache, changes))
        });
        self.transcripts.insert(bot.clone(), cache);
        out
    }

    /// Applies every journal record the cache has not seen. A cache already at the store's
    /// newest commit costs one comparison.
    fn catch_up(
        &mut self,
        owner: &PrincipalId,
        bot: &AgentId,
        cache: &mut Cache,
    ) -> Result<Vec<ChangeEvent>, AdapterError> {
        let store = self
            .stores
            .get(bot)
            .ok_or_else(|| AdapterError::NoBot(bot.clone()))?;
        let newest = store.commits().next_back().map_or(0, |c| c.commit_seq);
        if newest <= cache.seen {
            return Ok(Vec::new());
        }
        let store = self
            .stores
            .remove(bot)
            .ok_or_else(|| AdapterError::NoBot(bot.clone()))?;
        let journal = StoreJournal::new(store, owner.clone(), bot.clone());
        let journal = match journal {
            Ok(j) => j,
            Err(e) => return Err(AdapterError::Transcript(e.to_string())),
        };
        let applied = cache.projection.catch_up(&journal);
        self.stores.insert(bot.clone(), journal.into_store());
        let changes = applied.map_err(|e| AdapterError::Transcript(e.to_string()))?;
        cache.seen = newest;
        Ok(changes)
    }

    /// Answers a transcript read from `bot`'s journal projection. A bot this host holds no
    /// journal for, and a thread read, are not found.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn read_transcript(
        &mut self,
        owner: &PrincipalId,
        query: &TranscriptQuery,
    ) -> Result<TranscriptServed, AdapterError> {
        if !self.stores.contains_key(&query.actor_bot) {
            return Ok(TranscriptServed::NotFound);
        }
        let served = self.with_transcript(owner, &query.actor_bot, |store, cache, _| {
            page_of(store, &cache.projection, query)
        })?;
        Ok(match served {
            Some((page, dropped)) => {
                self.dropped_rows.report(&dropped);
                TranscriptServed::Page(page)
            }
            None => TranscriptServed::NotFound,
        })
    }

    /// The transcript changes of `bot` since the last call, and its commit watermark (TS-27).
    /// One change per entry: the entry as it stands, at the sequence of its latest change.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    pub fn sync_transcript(
        &mut self,
        owner: &PrincipalId,
        bot: &AgentId,
    ) -> Result<TranscriptSync, AdapterError> {
        if !self.stores.contains_key(bot) {
            return Ok(TranscriptSync::default());
        }
        let (sync, dropped) = self.with_transcript(owner, bot, |store, cache, events| {
            // One change per entry: the entry as it stands, at its latest change sequence.
            let mut latest: BTreeMap<EntryId, Seq> = BTreeMap::new();
            for event in events {
                latest.insert(event.entry_id, event.seq);
            }
            let mut changes = Vec::new();
            let mut dropped = Vec::new();
            for (id, position) in latest {
                let Some(row) = cache.projection.row(&id) else {
                    continue;
                };
                match entry_of(store, row) {
                    Some(entry) => changes.push(TranscriptChange {
                        entry,
                        position,
                        revision: row.revision,
                    }),
                    None => dropped.push(dropped_row(bot, row)),
                }
            }
            changes.sort_by_key(|c| c.position);
            let sync = TranscriptSync {
                watermark: Seq(store.watermark()),
                changes,
            };
            (sync, dropped)
        })?;
        self.dropped_rows.report(&dropped);
        Ok(sync)
    }
}
