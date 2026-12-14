//! The owner's gateway on one host: every bot store of the owner, the memory scope stores and
//! the one sealed set, so a CN-20 registration covers every bot journal, every blob store and
//! every memory scope of the owner on the host before it is acknowledged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::keys::random_suffix;
use crate::memory::MemoryStore;
use crate::sealed::{HARD_CAP_SECS, MemoryHold, Notice, NoticeKind, SOFT_BOUND_SECS, retry_delay};
use crate::{
    BotStore, Error, HostContext, Quarantine, RegValue, RegistrationAck, SealedSet, StoreConfig,
};

/// The gateway of one owner on one host.
#[derive(Debug)]
pub struct Gateway {
    host_dir: PathBuf,
    ctx: HostContext,
    bots: BTreeMap<String, BotStore>,
    memory: MemoryStore,
    quarantine: Quarantine,
    events: Vec<String>,
}

impl Gateway {
    /// Opens the gateway: the sealed set must load (fail closed); due memory quarantines and
    /// deletions run before any memory read; the restart check repeats the memory pass; then
    /// each bot store opens (blob cleanup, recovery, blob scan and corrections).
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`], crash, I/O or a bot store's open error.
    pub fn open(host_dir: &Path, cfgs: &[StoreConfig], ctx: HostContext) -> Result<Self, Error> {
        SealedSet::load(host_dir, &ctx.owner)?;
        let memory = MemoryStore::open(&host_dir.join("memory"), ctx.faults.clone())?;
        let quarantine = Quarantine::open(
            &host_dir.join("quarantine"),
            ctx.owner.clone(),
            ctx.faults.clone(),
        )?;
        let mut g = Self {
            host_dir: host_dir.to_path_buf(),
            ctx,
            bots: BTreeMap::new(),
            memory,
            quarantine,
            events: Vec::new(),
        };
        if g.memory_tick()? {
            g.events.push("memory-cleanup".into());
        }
        g.memory_pass(None)?;
        g.memory_tick()?;
        g.events.push("memory-pass".into());
        for cfg in cfgs {
            let store = BotStore::open(host_dir, cfg.clone(), g.ctx.clone())?;
            g.bots.insert(cfg.bot.clone(), store);
        }
        g.events.push("online".into());
        Ok(g)
    }

    /// What `open` did, in order.
    #[must_use]
    pub fn events(&self) -> &[String] {
        &self.events
    }

    /// One bot's store.
    ///
    /// # Errors
    ///
    /// [`Error::NoBot`].
    pub fn bot(&self, id: &str) -> Result<&BotStore, Error> {
        self.bots.get(id).ok_or_else(|| Error::NoBot(id.to_owned()))
    }

    /// One bot's store, mutable.
    ///
    /// # Errors
    ///
    /// [`Error::NoBot`].
    pub fn bot_mut(&mut self, id: &str) -> Result<&mut BotStore, Error> {
        self.bots
            .get_mut(id)
            .ok_or_else(|| Error::NoBot(id.to_owned()))
    }

    fn sealed(&self) -> Result<SealedSet, Error> {
        SealedSet::load(&self.host_dir, &self.ctx.owner)
    }

    fn save(&self, set: &SealedSet) -> Result<(), Error> {
        set.save(&self.host_dir, &self.ctx.owner)
    }

    /// The sealed set as stored now.
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`].
    pub fn sealed_set(&self) -> Result<SealedSet, Error> {
        self.sealed()
    }

    /// The owner notices recorded so far (each holds no value and no text).
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`].
    pub fn owner_notices(&self) -> Result<Vec<Notice>, Error> {
        Ok(self.sealed()?.notices)
    }

    /// A matcher registration (CN-20): the sealed-set update is made durable, the memory pass
    /// rewrites every item changed since the value's receipt, the blob scan runs over every
    /// bot's blob store, and every bot journal holding an affected entry gets its
    /// pending-correction record, corrections and done marker. The acknowledgement is returned
    /// only after all of that is durable. A registration with no affected entry appends nothing.
    ///
    /// Crash points: `reg.after_set`, `reg.after_memory`, `reg.after_scan`, and those of the
    /// bot stores.
    ///
    /// # Errors
    ///
    /// Crash, I/O, crypto or [`Error::SealedSetUnavailable`].
    pub fn register(
        &mut self,
        registration: &str,
        receipt: u64,
        values: &[RegValue],
    ) -> Result<RegistrationAck, Error> {
        let mut set = self.sealed()?;
        set.add(&self.ctx.owner, registration, receipt, values);
        self.save(&set)?;
        self.ctx.faults.hit("reg.after_set")?;
        self.memory_pass(Some(registration))?;
        self.ctx.faults.hit("reg.after_memory")?;
        let mut ack = RegistrationAck {
            registration: registration.to_owned(),
            ..RegistrationAck::default()
        };
        for bot in self.bots.values_mut() {
            bot.registration_scan(&mut ack)?;
        }
        self.ctx.faults.hit("reg.after_scan")?;
        for bot in self.bots.values_mut() {
            bot.registration_corrections(registration, &mut ack)?;
        }
        Ok(ack)
    }

    /// The timers: the memory-rewrite deadline and every bot's blob-cleanup deadline.
    ///
    /// # Errors
    ///
    /// Crash, I/O, crypto or [`Error::SealedSetUnavailable`].
    pub fn tick(&mut self) -> Result<(), Error> {
        self.memory_tick()?;
        for bot in self.bots.values_mut() {
            bot.cleanup_tick()?;
        }
        Ok(())
    }

    /// Ends sealed-set entries whose 24 h window has passed, except those with a pending
    /// deletion target, quarantine copy or failed memory rewrite. Returns how many left.
    ///
    /// # Errors
    ///
    /// I/O, crypto or [`Error::SealedSetUnavailable`].
    pub fn expire_matcher(&mut self) -> Result<usize, Error> {
        let mut set = self.sealed()?;
        let n = set.expire(self.ctx.clock.now());
        self.save(&set)?;
        Ok(n)
    }

    // ---- memory ------------------------------------------------------------------------

    /// Writes a memory item; the redactor runs last (ME-19).
    ///
    /// # Errors
    ///
    /// Redaction failure (fail closed), I/O.
    pub fn memory_put(&mut self, scope: &str, id: &str, text: &str) -> Result<u64, Error> {
        let set = self.sealed()?;
        let clean = set.redact(&self.ctx.owner, "text", text)?;
        self.memory.put(scope, id, &clean, self.ctx.clock.now())
    }

    /// A memory read (any memory path: injection, extraction, synthesis): items whose CN-20
    /// rewrite has not succeeded are skipped, and a scope whose quarantine copy deletion is
    /// failing is withheld whole. Each text passes the redactor (ME-19).
    ///
    /// # Errors
    ///
    /// [`Error::MemoryWithheld`], [`Error::SealedSetUnavailable`] or a redaction failure.
    pub fn read_memory(&self, scope: &str) -> Result<Vec<(String, String)>, Error> {
        let set = self.sealed()?;
        if set
            .memory_holds
            .iter()
            .any(|h| h.scope == scope && h.scope_withheld)
        {
            return Err(Error::MemoryWithheld(scope.to_owned()));
        }
        let held = |id: &str| {
            set.memory_holds
                .iter()
                .any(|h| h.scope == scope && h.item == id)
        };
        let mut out = Vec::new();
        for (id, item) in self.memory.load(scope)?.items {
            if held(&id) {
                continue;
            }
            let text = set.redact(&self.ctx.owner, "text", &item.text)?;
            out.push((id, text));
        }
        Ok(out)
    }

    /// The CN-20 memory pass: every item created or changed at or after a registered value's
    /// receipt time that holds the value is rewritten in place (redactor last); an item whose
    /// rewrite fails gets a hold, so every memory path skips it and the value stays in the set.
    fn memory_pass(&mut self, only: Option<&str>) -> Result<(), Error> {
        let mut set = self.sealed()?;
        let now = self.ctx.clock.now();
        let mut changed = false;
        for scope in self.memory.scopes()? {
            for (id, item) in self.memory.load(&scope)?.items {
                if set
                    .memory_holds
                    .iter()
                    .any(|h| h.scope == scope && h.item == id)
                {
                    continue;
                }
                let hit = set
                    .find(&self.ctx.owner, item.text.as_bytes())
                    .into_iter()
                    .find(|m| {
                        only.is_none_or(|r| r == m.registration)
                            && set
                                .receipt_of(&m.registration)
                                .is_some_and(|r| item.changed_at >= r)
                    });
                let Some(m) = hit else { continue };
                let clean = set.redact(&self.ctx.owner, "text", &item.text)?;
                if self.memory.rewrite(&scope, &id, &clean, now).is_err() {
                    set.memory_holds.push(MemoryHold {
                        scope: scope.clone(),
                        item: id.clone(),
                        receipt: set.receipt_of(&m.registration).unwrap_or(0),
                        registration: m.registration,
                        attempts: 1,
                        next_retry: now.saturating_add(retry_delay(1)),
                        quarantine_id: None,
                        notice_recorded: false,
                        scope_withheld: false,
                    });
                    changed = true;
                }
            }
        }
        if changed {
            self.save(&set)?;
        }
        Ok(())
    }

    /// One run of the CN-20 memory-rewrite deadline (round 11b), measured from each value's
    /// receipt time: before 1 h a due retry rewrites the item; from 1 h the item is moved to an
    /// encrypted quarantine copy (the owner told once, recorded with the copy) and removed from
    /// the live store; from 24 h the copy (and any live item) is deleted outright, the scope
    /// withheld while that deletion fails. Returns whether anything changed.
    ///
    /// Crash point: `memory.after_copy`.
    fn memory_tick(&mut self) -> Result<bool, Error> {
        let mut set = self.sealed()?;
        let now = self.ctx.clock.now();
        let mut changed = false;
        let mut i = 0;
        while i < set.memory_holds.len() {
            let h = set.memory_holds[i].clone();
            let gone = if now >= h.receipt.saturating_add(HARD_CAP_SECS) {
                let copy_gone = h
                    .quarantine_id
                    .as_ref()
                    .is_none_or(|q| self.quarantine.delete(q).is_ok());
                let live_gone = self.memory.remove(&h.scope, &h.item).is_ok();
                if !copy_gone && !h.scope_withheld {
                    set.memory_holds[i].scope_withheld = true;
                    self.save(&set)?;
                    changed = true;
                }
                copy_gone && live_gone
            } else if now >= h.receipt.saturating_add(SOFT_BOUND_SECS) {
                let live = self.memory.load(&h.scope)?.items.get(&h.item).cloned();
                match (&h.quarantine_id, live) {
                    // Nothing live and no copy: nothing left to clear.
                    (None, None) => true,
                    (None, Some(item)) => {
                        let bytes = serde_json::to_vec(&item)?;
                        let qid = format!("q-{}", random_suffix()?);
                        let rec = Quarantine::item(
                            &qid,
                            &h.scope,
                            &h.registration,
                            now,
                            "cn20-memory-deadline",
                            &bytes,
                        );
                        if self.quarantine.put(rec, &bytes).is_ok() {
                            set.memory_holds[i].quarantine_id = Some(qid.clone());
                            set.memory_holds[i].notice_recorded = true;
                            set.record_notice(NoticeKind::MemoryItemQuarantined, &qid, now);
                            self.save(&set)?;
                            changed = true;
                            self.ctx.faults.hit("memory.after_copy")?;
                            if self.memory.remove(&h.scope, &h.item).is_ok() {
                                changed = true;
                            }
                        }
                        false
                    }
                    (Some(q), Some(_)) => {
                        // Finish an interrupted move: the copy checked first.
                        if self.quarantine.verified(q) {
                            self.memory.remove(&h.scope, &h.item)?;
                        } else {
                            let _ = self.quarantine.delete(q);
                            set.memory_holds[i].quarantine_id = None;
                            self.save(&set)?;
                        }
                        changed = true;
                        false
                    }
                    (Some(_), None) => false,
                }
            } else if now >= h.next_retry {
                match self.memory.load(&h.scope)?.items.get(&h.item) {
                    None => true,
                    Some(item) => {
                        let clean = set.redact(&self.ctx.owner, "text", &item.text)?;
                        if self.memory.rewrite(&h.scope, &h.item, &clean, now).is_ok() {
                            true
                        } else {
                            let hold = &mut set.memory_holds[i];
                            hold.attempts += 1;
                            hold.next_retry = now.saturating_add(retry_delay(hold.attempts));
                            self.save(&set)?;
                            false
                        }
                    }
                }
            } else {
                false
            };
            if gone {
                set.memory_holds.remove(i);
                self.save(&set)?;
                changed = true;
            } else {
                i += 1;
            }
        }
        Ok(changed)
    }

    /// The memory scope stores.
    #[must_use]
    pub fn memory(&self) -> &MemoryStore {
        &self.memory
    }

    /// The host's quarantine.
    #[must_use]
    pub fn quarantine(&self) -> &Quarantine {
        &self.quarantine
    }
}
