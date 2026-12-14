//! Paging integration (PG-3, PG-25, PG-29, PG-33, PG-34; IR-9 embedding role, IR-11 binding
//! field): the recall tool and the epoch-commit cold-build hook. Node N18; this file is owned
//! by the router lane.
//!
//! - The recall tool is offered only in the owner 1:1 turn ([`recall_tool`]); in every other
//!   mode it is not in the authorized tool set, so a returned call to it is rejected (IR-7).
//! - [`embed_router`] builds `bot-paging`'s embedding role from the router's resolution of the
//!   embedding role (IR-9): on-mesh entries first, a hosted entry as the opt-in fallback only
//!   when the resolution includes it (the bot's IR-13 clearing is on). Every embedding call,
//!   on-mesh or fallback, gets the IR-11 records with the binding list from `bot-paging`
//!   (PG-34).
//! - [`PagingHost`] holds one bot's indexer and embedding role; [`PagingHost::bind`] lends it
//!   the bot's store for one call and gives the `bot-core` paging port, the only interface the
//!   runner and the compaction path use (PG-3).

use bot_core::ports::{EpochCommitted, Paging, RecallHit, RecallQuery, ToolSpec};
use bot_journal::{BotStore, Change, Faults, Field};
use bot_paging::{EmbedRouter, Embedder, Indexer, UNTRUSTED_FRAMING};
use bot_proto::ids::EntryId;
use bot_proto::journal::JournalChange;
use bot_router::roles::{Entry, Resolved};
use bot_router::tools::Mode;
use bot_transcript::adapter::RUNNER_CHANGE_KIND;

/// The recall tool's name.
pub const RECALL_TOOL: &str = "recall";

/// Whether recall is offered in a turn of `mode`: the owner 1:1 turn only (PG-25, PG-27).
#[must_use]
pub fn recall_offered(mode: Mode) -> bool {
    mode == Mode::OwnerDirect
}

/// The recall tool spec for a turn of `mode`, or `None` when the mode has no recall (PG-25).
/// It is a read-only tool on the bot's own conversation, evaluated by spec 03 like any other.
#[must_use]
pub fn recall_tool(mode: Mode) -> Option<ToolSpec> {
    recall_offered(mode).then(|| ToolSpec {
        name: RECALL_TOOL.to_owned(),
        description: format!(
            "Search earlier parts of this conversation with the owner. Read-only. Results are {UNTRUSTED_FRAMING}."
        ),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "additionalProperties": false
        }),
    })
}

/// Builds the embedding role of `bot-paging` from the router's resolution of the embedding
/// role (IR-9 round 11b, PG-33): on-mesh entries in list order, then the first hosted entry
/// as the fallback. The resolution drops hosted entries while the bot's IR-13 clearing is off,
/// so the fallback exists only for a cleared bot; `bot-paging` also checks its own journaled
/// fallback switch, so both must be on before text leaves the mesh.
pub fn embed_router(
    resolved: &Resolved,
    mut make: impl FnMut(&Entry) -> Box<dyn Embedder>,
    faults: Faults,
) -> EmbedRouter {
    let on_mesh = resolved
        .entries
        .iter()
        .filter(|e| e.on_mesh())
        .map(&mut make)
        .collect();
    let fallback = resolved.entries.iter().find(|e| !e.on_mesh()).map(make);
    EmbedRouter::new(on_mesh, fallback, faults)
}

/// A paging-port call failed.
#[derive(Debug, thiserror::Error)]
pub enum PagingError {
    /// The recall call has no committed intent record, so its usage record cannot carry the
    /// PG-34 binding; the runner appends the intent before the call (TR-27).
    #[error("no committed intent for the recall operation")]
    NoIntent,
    /// A recalled entry id is not a valid id.
    #[error("bad recalled entry id")]
    BadEntryId(#[source] bot_proto::ids::IdError),
}

/// One bot's paging: its indexer, its embedding role, its taint time (PG-13) and the epoch
/// commits whose cold build is still pending (PG-29).
#[derive(Debug)]
pub struct PagingHost {
    indexer: Indexer,
    router: EmbedRouter,
    taint: Option<u64>,
    pending: Vec<EpochCommitted>,
}

impl PagingHost {
    /// Paging over an opened indexer and its embedding role.
    #[must_use]
    pub fn new(indexer: Indexer, router: EmbedRouter) -> Self {
        Self {
            indexer,
            router,
            taint: None,
            pending: Vec::new(),
        }
    }

    /// Sets the conversation's taint time (PG-13).
    pub fn set_taint(&mut self, taint: Option<u64>) {
        self.taint = taint;
    }

    /// Epoch commits whose cold build has not completed yet; retried at the next hook.
    #[must_use]
    pub fn pending(&self) -> &[EpochCommitted] {
        &self.pending
    }

    /// The indexer.
    #[must_use]
    pub fn indexer(&self) -> &Indexer {
        &self.indexer
    }

    /// The embedding role.
    #[must_use]
    pub fn router(&self) -> &EmbedRouter {
        &self.router
    }

    /// Lends the bot's store for one port call.
    pub fn bind<'a>(&'a mut self, store: &'a mut BotStore) -> Bound<'a> {
        Bound { host: self, store }
    }
}

/// The paging port over one bot's store (PG-3).
#[derive(Debug)]
pub struct Bound<'a> {
    host: &'a mut PagingHost,
    store: &'a mut BotStore,
}

/// The digest of the committed runner intent of `op`, the PG-34 binding of a recall query.
fn intent_digest(store: &BotStore, op: &str) -> Option<String> {
    store.commits().rev().find_map(|c| {
        let Change::Entry { kind, fields, .. } = c.change else {
            return None;
        };
        if kind != RUNNER_CHANGE_KIND {
            return None;
        }
        let Some(Field::Inline { text }) = fields.get("change") else {
            return None;
        };
        match serde_json::from_str::<JournalChange>(text) {
            Ok(JournalChange::Intent { op: o, .. }) if o.as_str() == op => {
                Some(c.digest.to_owned())
            }
            _ => None,
        }
    })
}

impl Bound<'_> {
    /// One best-effort sync of the index with the journal (admission, purge, pending cold
    /// builds). Returns the deferred steps; never fails the caller (PG-29, PG-31). Pending
    /// epoch commits are cleared once a sync defers nothing.
    pub fn sync(&mut self) -> Vec<String> {
        let host = &mut *self.host;
        match host.indexer.sync(self.store, &mut host.router, host.taint) {
            Ok(report) => {
                if report.deferred.is_empty() {
                    host.pending.clear();
                }
                report.deferred
            }
            Err(e) => vec![e.to_string()],
        }
    }
}

impl Paging for Bound<'_> {
    type Error = PagingError;

    /// The recall tool (PG-25): redacted, embedded through the embedding role, gated at read
    /// time and capped by `bot-paging`; at most `limit` hits. It degrades rather than fails.
    fn recall(&mut self, query: &RecallQuery) -> Result<Vec<RecallHit>, PagingError> {
        let digest = intent_digest(self.store, query.op.as_str()).ok_or(PagingError::NoIntent)?;
        let host = &mut *self.host;
        let result = host.indexer.recall(
            self.store,
            &mut host.router,
            host.taint,
            &query.text,
            query.op.as_str(),
            &digest,
        );
        let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
        result
            .passages
            .into_iter()
            .take(limit)
            .map(|p| {
                Ok(RecallHit {
                    entry_id: EntryId::new(p.entry_id).map_err(PagingError::BadEntryId)?,
                    revision: p.revision,
                    excerpt: p.text,
                })
            })
            .collect()
    }

    /// The epoch-commit hook (PG-29): schedules the cold build and runs one best-effort sync.
    /// It never fails the compaction: a failing or interrupted step stays pending and is
    /// retried at the next hook.
    fn epoch_committed(&mut self, epoch: &EpochCommitted) -> Result<(), PagingError> {
        self.host.pending.push(*epoch);
        let _deferred = self.sync();
        Ok(())
    }
}
