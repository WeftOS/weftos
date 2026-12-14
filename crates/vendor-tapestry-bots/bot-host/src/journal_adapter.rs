//! The one place `bot-host` calls `bot-journal`.
//!
//! Every call into the journal's public API goes through this module, so a change of that
//! API at the M1 batch-4 merge (X4) is absorbed here and the ledger and event code above it
//! are re-run unchanged.

use std::collections::BTreeMap;

use bot_journal::{BotStore, Change, Field, SendBody};
use bot_proto::entry::TranscriptQuery;
use bot_proto::error::ErrorCode;
use bot_proto::ids::{
    AcceptanceId, AgentId, Digest, EntryId, IdError, Nonce, PrincipalId, TimestampMs,
};
use bot_proto::send::SendPrompt;
use unicode_normalization::UnicodeNormalization;

use crate::ledger::{
    AcceptStore, Retained, RetainedRow, SettledRow, StoreAccept, TranscriptServed, TranscriptSync,
};

/// Entry kind of a recorded send rejection (GW-13).
pub const REJECTION_KIND: &str = "send_rejected";

/// Entry kind of a work's settle record: the work is over and never runs again. The host's turn
/// worker and the cancel of a queued input write the same record.
pub const SETTLED_KIND: &str = "turn_settled";

/// A journal adapter failure.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The journal failed.
    #[error(transparent)]
    Journal(#[from] bot_journal::Error),
    /// No store is open for the bot.
    #[error("no journal open for bot {0}")]
    NoBot(AgentId),
    /// A record on the journal did not have the expected shape.
    #[error("malformed ledger record: {0}")]
    BadRecord(String),
    /// An input had no canonical form.
    #[error("canonical form: {0}")]
    Canonical(#[from] bot_proto::canonical::CanonicalError),
    /// The transcript projection could not be brought up to the journal.
    #[error("transcript projection: {0}")]
    Transcript(String),
}

impl From<IdError> for AdapterError {
    fn from(e: IdError) -> Self {
        Self::BadRecord(e.to_string())
    }
}

/// The owner's open bot journals, one [`BotStore`] per bot.
#[derive(Debug, Default)]
pub struct JournalStores {
    pub(crate) stores: BTreeMap<AgentId, BotStore>,
    /// Each bot's transcript projection, caught up on demand (`crate::transcripts`).
    pub(crate) transcripts: BTreeMap<AgentId, crate::transcripts::Cache>,
    /// Where a transcript row left out of a read or an event is reported (H-9).
    pub(crate) dropped_rows: crate::transcripts::DropSink,
}

impl JournalStores {
    /// No stores.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets where each transcript row the host leaves out of a read or an event is reported
    /// (H-9). A read also counts them in the page's `dropped_rows`.
    pub fn on_dropped_row(
        &mut self,
        sink: impl FnMut(&crate::transcripts::DroppedRow) + Send + 'static,
    ) {
        self.dropped_rows.set(sink);
    }

    /// Adds the open store of `bot`, replacing any earlier one.
    pub fn insert(&mut self, bot: AgentId, store: BotStore) {
        self.stores.insert(bot, store);
    }

    /// Takes the open store of `bot` out, for a caller that wraps it for a while (the turn
    /// driver's journal port) and then puts it back with [`JournalStores::insert`].
    pub fn take(&mut self, bot: &AgentId) -> Option<BotStore> {
        self.stores.remove(bot)
    }

    /// The open store of `bot`.
    #[must_use]
    pub fn get(&self, bot: &AgentId) -> Option<&BotStore> {
        self.stores.get(bot)
    }

    fn store(&self, bot: &AgentId) -> Result<&BotStore, AdapterError> {
        self.stores
            .get(bot)
            .ok_or_else(|| AdapterError::NoBot(bot.clone()))
    }

    fn store_mut(&mut self, bot: &AgentId) -> Result<&mut BotStore, AdapterError> {
        self.stores
            .get_mut(bot)
            .ok_or_else(|| AdapterError::NoBot(bot.clone()))
    }
}

fn inline<'a>(fields: &'a BTreeMap<String, Field>, name: &str) -> Option<&'a str> {
    match fields.get(name) {
        Some(Field::Inline { text }) => Some(text),
        _ => None,
    }
}

/// The retained outcome a committed change holds for some nonce, with that nonce.
fn retained_in(change: &Change) -> Result<Option<(Nonce, Retained)>, AdapterError> {
    let Change::Entry {
        entry_id,
        kind,
        fields,
        acceptance,
        ..
    } = change
    else {
        return Ok(None);
    };
    if let Some(a) = acceptance {
        return Ok(Some((
            Nonce::new(a.nonce.clone())?,
            Retained::Accepted {
                acceptance_id: AcceptanceId::new(a.acceptance_id.clone())?,
                entry_id: EntryId::new(entry_id.clone())?,
                flagged: a.flagged,
            },
        )));
    }
    if kind != REJECTION_KIND {
        return Ok(None);
    }
    let field = |name: &str| {
        inline(fields, name).ok_or_else(|| AdapterError::BadRecord(format!("rejection {name}")))
    };
    let digest: Digest = field("digest")?
        .parse()
        .map_err(|e| AdapterError::BadRecord(format!("rejection digest: {e}")))?;
    let code: ErrorCode = field("code")?
        .parse()
        .map_err(|_| AdapterError::BadRecord("rejection code".into()))?;
    Ok(Some((
        Nonce::new(field("nonce")?)?,
        Retained::Rejected { digest, code },
    )))
}

impl AcceptStore for JournalStores {
    type Error = AdapterError;

    fn retained(&self, bot: &AgentId, nonce: &Nonce) -> Result<Option<Retained>, AdapterError> {
        for view in self.store(bot)?.commits() {
            if let Some((n, retained)) = retained_in(view.change)?
                && &n == nonce
            {
                return Ok(Some(retained));
            }
        }
        Ok(None)
    }

    fn retained_all(&self) -> Result<Vec<RetainedRow>, AdapterError> {
        let mut rows = Vec::new();
        for (bot, store) in &self.stores {
            for view in store.commits() {
                if let Some((nonce, retained)) = retained_in(view.change)? {
                    rows.push(RetainedRow {
                        bot: bot.clone(),
                        nonce,
                        recorded_at: TimestampMs(view.commit_secs.saturating_mul(1_000)),
                        retained,
                    });
                }
            }
        }
        rows.sort_by_key(|r| r.recorded_at);
        Ok(rows)
    }

    fn settled_all(&self) -> Result<Vec<SettledRow>, AdapterError> {
        let mut rows = Vec::new();
        for (bot, store) in &self.stores {
            for view in store.commits() {
                let Change::Entry { kind, fields, .. } = view.change else {
                    continue;
                };
                if kind != SETTLED_KIND {
                    continue;
                }
                if let (Some(work), Some(class)) = (inline(fields, "work"), inline(fields, "class"))
                {
                    rows.push(SettledRow {
                        bot: bot.clone(),
                        work: work.to_owned(),
                        class: class.to_owned(),
                    });
                }
            }
        }
        Ok(rows)
    }

    fn record_settled(
        &mut self,
        bot: &AgentId,
        work: &str,
        class: &str,
    ) -> Result<(), AdapterError> {
        let store = self.store_mut(bot)?;
        store.append_entry(
            &format!("settled-{work}"),
            SETTLED_KIND,
            &[("work", work), ("class", class), ("by", "")],
            Some(&format!("settle:{work}")),
        )?;
        Ok(())
    }

    fn read_transcript(
        &mut self,
        owner: &PrincipalId,
        query: &TranscriptQuery,
    ) -> Result<TranscriptServed, AdapterError> {
        JournalStores::read_transcript(self, owner, query)
    }

    fn sync_transcript(
        &mut self,
        owner: &PrincipalId,
        bot: &AgentId,
    ) -> Result<TranscriptSync, AdapterError> {
        JournalStores::sync_transcript(self, owner, bot)
    }

    fn writable(&mut self) -> Result<(), AdapterError> {
        self.stores
            .values()
            .try_for_each(BotStore::check_writable)
            .map_err(AdapterError::from)
    }

    fn input_digest(&self, prompt: &SendPrompt) -> Result<Digest, AdapterError> {
        let store = self.store(&prompt.actor_bot)?;
        let nfc: String = prompt.text.nfc().collect();
        let replaced = store.redact("text", &nfc)?;
        let rich_text = prompt
            .rich_text
            .as_deref()
            .map(|r| store.redact("rich_text", &r.nfc().collect::<String>()))
            .transpose()?;
        let normalized = SendPrompt {
            text: replaced,
            rich_text,
            ..prompt.clone()
        };
        Ok(normalized.digest()?)
    }

    fn accept(&mut self, prompt: &SendPrompt) -> Result<StoreAccept, AdapterError> {
        let store = self.store_mut(&prompt.actor_bot)?;
        let send = SendBody {
            text: prompt.text.clone(),
            rich_text: prompt.rich_text.clone(),
            reply_to: prompt.reply_to,
            fork: prompt.fork.clone(),
        };
        match store.accept_send(prompt.nonce.as_str(), send) {
            Ok(a) => Ok(StoreAccept::Accepted {
                acceptance_id: AcceptanceId::new(a.acceptance_id)?,
                entry_id: EntryId::new(a.entry_id)?,
                replayed: a.replayed,
            }),
            Err(bot_journal::Error::NonceReuse) => Ok(StoreAccept::NonceReuse),
            Err(bot_journal::Error::ConversationTooLarge { .. }) => Ok(StoreAccept::TooLarge),
            Err(e) => Err(e.into()),
        }
    }

    fn reject(
        &mut self,
        prompt: &SendPrompt,
        digest: &Digest,
        code: ErrorCode,
    ) -> Result<(), AdapterError> {
        let nonce = prompt.nonce.as_str();
        let digest = digest.to_string();
        let code = code.to_string();
        let store = self.store_mut(&prompt.actor_bot)?;
        store.append_entry(
            &format!("rej-{nonce}"),
            REJECTION_KIND,
            &[("nonce", nonce), ("digest", &digest), ("code", &code)],
            Some(&format!("reject:{nonce}")),
        )?;
        Ok(())
    }
}
