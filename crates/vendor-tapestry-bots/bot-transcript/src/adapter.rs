//! The one adapter over `bot-journal`: [`StoreJournal`] implements the journal port on a
//! [`BotStore`]. Every call into `bot-journal` from this crate goes through this module, so a
//! change to that crate's API (M1 batch 4) is absorbed here.
//!
//! Mapping:
//! - an entry write is `BotStore::append_entry` (the store redacts every field, moves large
//!   ones to side blobs and keeps operation ids at most once, TS-7, TS-18, TS-19);
//! - a runner change (`JournalChange`) is an entry of kind [`RUNNER_CHANGE_KIND`] holding the
//!   change as canonical JSON in field `change`, until `bot-journal` has a typed variant;
//! - a gated append records the pointer and its new generation in reserved fields
//!   ([`GATE_FIELD`], [`GENERATION_FIELD`]); generations are rebuilt from the journal at open,
//!   so they persist across restarts and recreation (TS-6);
//! - a locality outage record (Q12, kinds in `bot_proto::locality`) is the store's typed
//!   system record (`Change::LocalityUnavailable`, `Change::LocalityServed`), holding the bot
//!   and the role only, and reads back as an entry of the same kind;
//! - a committed correction (CN-20) is presented as an entry of kind
//!   [`crate::projection::CORRECTION_KIND`] naming the corrected entry and its revision.

use std::collections::BTreeMap;

use bot_core::ports::{
    Appended, ChangeWrite, Committed, EntryRead, EntryWrite, Gate, GateOutcome, Journal,
    JournalWrite,
};
use bot_journal::{BotStore, Change, CommitView, Field, Provenance};
use bot_proto::ids::{AgentId, EntryId, Generation, OperationId, PrincipalId, RecordId, Seq};
use bot_proto::journal::JournalChange;
use bot_proto::locality;

use crate::projection::{CORRECTION_KIND, REVISION_FIELD, TARGET_FIELD};

/// Kind of the entry that carries a runner change.
pub const RUNNER_CHANGE_KIND: &str = "runner_change";
/// Reserved field: the pointer a gated append moved.
pub const GATE_FIELD: &str = "_gate";
/// Reserved field: the pointer's generation after the append.
pub const GENERATION_FIELD: &str = "_generation";

/// An adapter failure.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The store failed.
    #[error(transparent)]
    Store(#[from] bot_journal::Error),
    /// The record names a principal or acting bot other than the store's (TS-22, TR-28).
    #[error("record names principal `{principal}` and bot `{bot}`; this store is another's")]
    Refused {
        /// The record's principal.
        principal: String,
        /// The record's acting bot.
        bot: String,
    },
    /// A runner change could not be encoded or decoded.
    #[error("runner change encoding: {0}")]
    Encoding(String),
    /// The store reported a record the port cannot name (an invalid id).
    #[error("invalid id from the store: {0}")]
    BadId(String),
    /// The append committed but its commit could not be found.
    #[error("append committed without a visible commit")]
    LostCommit,
}

/// The journal port over one bot's [`BotStore`].
#[derive(Debug)]
pub struct StoreJournal {
    store: BotStore,
    principal: PrincipalId,
    bot: AgentId,
    generations: BTreeMap<String, Generation>,
}

fn inline(fields: &BTreeMap<String, Field>, name: &str) -> Option<String> {
    match fields.get(name)? {
        Field::Inline { text } => Some(text.clone()),
        Field::Blob { .. } => None,
    }
}

fn bad_id(e: impl std::fmt::Display) -> AdapterError {
    AdapterError::BadId(e.to_string())
}

impl StoreJournal {
    /// Wraps an open store owned by `principal` for `bot`; rebuilds pointer generations from
    /// the journal.
    ///
    /// # Errors
    ///
    /// [`AdapterError::Refused`] when `principal` or `bot` is not the store's.
    pub fn new(
        store: BotStore,
        principal: PrincipalId,
        bot: AgentId,
    ) -> Result<Self, AdapterError> {
        if store.bot() != bot.as_str() {
            return Err(AdapterError::Refused {
                principal: principal.as_str().to_owned(),
                bot: bot.as_str().to_owned(),
            });
        }
        let mut generations = BTreeMap::new();
        for c in store.commits() {
            if let Change::Entry { fields, .. } = &c.change
                && let (Some(p), Some(g)) =
                    (inline(fields, GATE_FIELD), inline(fields, GENERATION_FIELD))
                && let Ok(g) = g.parse()
            {
                generations.insert(p, Generation(g));
            }
        }
        Ok(Self {
            store,
            principal,
            bot,
            generations,
        })
    }

    /// The store.
    #[must_use]
    pub fn store(&self) -> &BotStore {
        &self.store
    }

    /// The store, mutably (for calls the port does not cover).
    pub fn store_mut(&mut self) -> &mut BotStore {
        &mut self.store
    }

    /// Gives the store back.
    #[must_use]
    pub fn into_store(self) -> BotStore {
        self.store
    }

    fn check(&self, principal: &PrincipalId, bot: &AgentId) -> Result<(), AdapterError> {
        if principal != &self.principal || bot != &self.bot {
            return Err(AdapterError::Refused {
                principal: principal.as_str().to_owned(),
                bot: bot.as_str().to_owned(),
            });
        }
        Ok(())
    }

    fn encode(&self, write: &JournalWrite) -> Result<EntryWrite, AdapterError> {
        match write {
            JournalWrite::Entry(e) => {
                self.check(&e.principal, &e.actor_bot)?;
                Ok(e.clone())
            }
            JournalWrite::Change(ChangeWrite {
                principal,
                actor_bot,
                change,
            }) => {
                self.check(principal, actor_bot)?;
                let text = serde_json::to_string(change)
                    .map_err(|e| AdapterError::Encoding(e.to_string()))?;
                let id =
                    EntryId::new(format!("chg-{}", self.store.watermark() + 1)).map_err(bad_id)?;
                Ok(EntryWrite {
                    entry_id: id,
                    kind: RUNNER_CHANGE_KIND.to_owned(),
                    principal: principal.clone(),
                    actor_bot: actor_bot.clone(),
                    fields: BTreeMap::from([("change".to_owned(), text)]),
                    op: None,
                })
            }
        }
    }

    /// A locality outage record (Q12) becomes the store's typed, value-free system record:
    /// the bot and the role, nothing else from the write.
    fn locality(&self, e: &EntryWrite) -> Option<Result<Change, AdapterError>> {
        let served = match e.kind.as_str() {
            locality::UNAVAILABLE_KIND => false,
            locality::SERVED_KIND => true,
            _ => return None,
        };
        let Some(role) = e.fields.get(locality::ROLE_FIELD) else {
            return Some(Err(AdapterError::Encoding(
                "locality record without a role".into(),
            )));
        };
        let bot = self.bot.as_str().to_owned();
        let provenance = Provenance {
            origin: "system".into(),
            job_kind: "locality".into(),
            job_id: bot.clone(),
        };
        let role = role.clone();
        Some(Ok(if served {
            Change::LocalityServed {
                bot,
                role,
                provenance,
            }
        } else {
            Change::LocalityUnavailable {
                bot,
                role,
                provenance,
            }
        }))
    }

    fn write(&mut self, e: &EntryWrite) -> Result<Appended, AdapterError> {
        if let Some(change) = self.locality(e) {
            self.store.append_system(change?)?;
            let view = self
                .store
                .commits()
                .next_back()
                .ok_or(AdapterError::LostCommit)?;
            return Ok(Appended {
                seq: Seq(view.commit_seq),
                record_id: RecordId::new(view.record_id).map_err(bad_id)?,
                digest: view.digest.to_owned(),
                replayed: false,
            });
        }
        let fields: Vec<(&str, &str)> = e
            .fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let before = self.store.watermark();
        let op = e.op.as_ref().map(OperationId::as_str);
        self.store
            .append_entry(e.entry_id.as_str(), &e.kind, &fields, op)?;
        let mut commits = self.store.commits();
        let replayed = self.store.watermark() == before;
        let view = if replayed {
            commits.find(
                |c| matches!(c.change, Change::Entry { op: Some(o), .. } if Some(o.as_str()) == op),
            )
        } else {
            commits.next_back()
        }
        .ok_or(AdapterError::LostCommit)?;
        Ok(Appended {
            seq: Seq(view.commit_seq),
            record_id: RecordId::new(view.record_id).map_err(bad_id)?,
            digest: view.digest.to_owned(),
            replayed,
        })
    }

    fn committed(&self, c: &CommitView<'_>) -> Result<Option<Committed>, AdapterError> {
        let write = match c.change {
            Change::Entry {
                entry_id,
                kind,
                fields,
                op,
                ..
            } => {
                let mut out = BTreeMap::new();
                let mut blob = false;
                for (k, f) in fields {
                    match f {
                        Field::Inline { text } => {
                            out.insert(k.clone(), text.clone());
                        }
                        Field::Blob { .. } => blob = true,
                    }
                }
                if blob {
                    out.extend(self.store.read_entry(entry_id)?.fields);
                }
                if kind == RUNNER_CHANGE_KIND
                    && let Some(text) = out.get("change")
                {
                    let change: JournalChange = serde_json::from_str(text)
                        .map_err(|e| AdapterError::Encoding(e.to_string()))?;
                    JournalWrite::Change(ChangeWrite {
                        principal: self.principal.clone(),
                        actor_bot: self.bot.clone(),
                        change,
                    })
                } else {
                    JournalWrite::Entry(EntryWrite {
                        entry_id: EntryId::new(entry_id.clone()).map_err(bad_id)?,
                        kind: kind.clone(),
                        principal: self.principal.clone(),
                        actor_bot: self.bot.clone(),
                        fields: out,
                        op: op
                            .as_ref()
                            .map(|o| OperationId::new(o.clone()))
                            .transpose()
                            .map_err(bad_id)?,
                    })
                }
            }
            Change::Correction {
                entry_id, revision, ..
            } => JournalWrite::Entry(EntryWrite {
                entry_id: EntryId::new(format!("{entry_id}~c{revision}")).map_err(bad_id)?,
                kind: CORRECTION_KIND.to_owned(),
                principal: self.principal.clone(),
                actor_bot: self.bot.clone(),
                fields: BTreeMap::from([
                    (TARGET_FIELD.to_owned(), entry_id.clone()),
                    (REVISION_FIELD.to_owned(), revision.to_string()),
                ]),
                op: None,
            }),
            Change::LocalityUnavailable { role, .. } | Change::LocalityServed { role, .. } => {
                let kind = if matches!(c.change, Change::LocalityServed { .. }) {
                    locality::SERVED_KIND
                } else {
                    locality::UNAVAILABLE_KIND
                };
                JournalWrite::Entry(EntryWrite {
                    entry_id: EntryId::new(format!("locality-{}", c.commit_seq)).map_err(bad_id)?,
                    kind: kind.to_owned(),
                    principal: self.principal.clone(),
                    actor_bot: self.bot.clone(),
                    fields: BTreeMap::from([(locality::ROLE_FIELD.to_owned(), role.clone())]),
                    op: None,
                })
            }
            _ => return Ok(None),
        };
        Ok(Some(Committed {
            seq: Seq(c.commit_seq),
            record_id: RecordId::new(c.record_id).map_err(bad_id)?,
            digest: c.digest.to_owned(),
            write,
        }))
    }
}

impl Journal for StoreJournal {
    type Error = AdapterError;

    fn append(&mut self, write: &JournalWrite) -> Result<Appended, AdapterError> {
        let e = self.encode(write)?;
        self.write(&e)
    }

    fn append_gated(
        &mut self,
        gate: &Gate,
        write: &JournalWrite,
    ) -> Result<GateOutcome, AdapterError> {
        let current = self.generation(&gate.pointer)?;
        if current != gate.expected {
            return Ok(GateOutcome::Stale { current });
        }
        let mut e = self.encode(write)?;
        let generation = current.next();
        e.fields.insert(GATE_FIELD.to_owned(), gate.pointer.clone());
        e.fields
            .insert(GENERATION_FIELD.to_owned(), generation.0.to_string());
        let appended = self.write(&e)?;
        if !appended.replayed {
            self.generations.insert(gate.pointer.clone(), generation);
        }
        Ok(GateOutcome::Committed {
            appended,
            generation,
        })
    }

    fn generation(&self, pointer: &str) -> Result<Generation, AdapterError> {
        Ok(self.generations.get(pointer).copied().unwrap_or_default())
    }

    fn lookup_op(&self, op: &OperationId) -> Result<Option<Committed>, AdapterError> {
        let found = self
            .store
            .commits()
            .find(|c| matches!(c.change, Change::Entry { op: Some(o), .. } if o == op.as_str()));
        match found {
            Some(c) => self.committed(&c),
            None => Ok(None),
        }
    }

    fn read_entry(&self, entry: &EntryId) -> Result<Option<EntryRead>, AdapterError> {
        match self.store.read_entry(entry.as_str()) {
            Ok(r) => Ok(Some(EntryRead {
                entry_id: entry.clone(),
                kind: r.kind,
                revision: r.revision,
                principal: self.principal.clone(),
                actor_bot: self.bot.clone(),
                fields: r.fields,
            })),
            Err(bot_journal::Error::NoEntry(_)) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn since(&self, after: Seq) -> Result<Vec<Committed>, AdapterError> {
        let mut out = Vec::new();
        for c in self.store.commits_after(after.0) {
            out.extend(self.committed(&c)?);
        }
        Ok(out)
    }

    fn watermark(&self) -> Seq {
        Seq(self.store.watermark())
    }
}
