//! Admission: which entries may be embedded, and in which text (PG-10 to PG-13).
//!
//! Everything here is computed from journals alone (through the reader), so a rebuild is
//! deterministic (PG-22). Live context in this build: an entry leaves live context at the
//! first `compaction_epoch` entry committed after it (TR-23 epoch commit); the entries after
//! the latest epoch are the recent window.

use std::collections::{BTreeMap, BTreeSet};

use bot_journal::{BotStore, Change, OWNER_SEND_KINDS};

/// The settle window (PG-12): 120 s, always strictly greater than the CN-20 60 s bound.
pub const SETTLE_SECS: u64 = 120;
/// The entry kind of a delivery of this bot.
pub const DELIVERY: &str = "delivery";
/// The entry kind of a compaction epoch summary (TR-23).
pub const EPOCH: &str = "compaction_epoch";
/// The entry kind the runner's epoch commit writes (`bot_core::epoch::EPOCH_KIND`). The paging
/// index treats it as an epoch commit too, so a real compaction triggers the cold build; the
/// kind is spelled here because `bot-paging` does not depend on `bot-core`.
pub const EPOCH_RECORD: &str = "epoch";

/// Whether an entry kind is an epoch commit record (either spelling).
#[must_use]
pub fn is_epoch(kind: &str) -> bool {
    kind == EPOCH || kind == EPOCH_RECORD
}
/// The entry kind of a message from another bot's conversation (agent to agent).
pub const AGENT_MESSAGE: &str = "agent_message";

/// Who wrote an admitted entry (the passage provenance of PG-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Speaker {
    /// The owner (a user message).
    Owner,
    /// This bot (a delivery).
    Bot,
}

/// An entry admission accepts, with its fields in corrected form (the chunk source; each
/// chunk passes the redactor last). The texts live only in memory (PG-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eligible {
    /// Entry id.
    pub entry_id: String,
    /// Speaker.
    pub speaker: Speaker,
    /// Current revision.
    pub revision: u64,
    /// TS-25 digest of the original entry's record.
    pub digest: String,
    /// Commit sequence of the entry.
    pub commit_seq: u64,
    /// Commit time.
    pub commit_secs: u64,
    /// The epoch (1-based) in which it left live context; `None` while it is live.
    pub epoch: Option<usize>,
    /// Corrected form per field.
    pub fields: BTreeMap<String, String>,
}

/// Why an entry is kept out (PG-31: any doubt keeps it out until a later attempt).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exclusion {
    /// Not an admitted kind (PG-10).
    Kind,
    /// Inside the settle window until the given time (PG-12 (1), (4)).
    Settling(u64),
    /// Named by a pending-correction record without a done marker (PG-12 (2)).
    PendingCorrection,
    /// The CN-20 restart check has not completed since the start (PG-12 (3)).
    RestartCheck,
    /// A delivery at or after the conversation's taint time (PG-13).
    Tainted,
    /// The reader withheld it, or the redactor failed (PG-11).
    Withheld,
}

/// The admission decision over one journal.
#[derive(Debug, Clone, Default)]
pub struct Admission {
    /// Eligible entries, in journal order.
    pub eligible: Vec<Eligible>,
    /// Excluded entries of an admitted kind, or any entry while the restart check is open.
    pub excluded: Vec<(String, Exclusion)>,
    /// Committed compaction epochs.
    pub epochs: usize,
    /// The commit sequence and digest of the last committed change (the head a manifest
    /// covers).
    pub head: (u64, String),
}

fn admitted_kind(kind: &str) -> Option<Speaker> {
    if OWNER_SEND_KINDS.contains(&kind) {
        Some(Speaker::Owner)
    } else if kind == DELIVERY {
        Some(Speaker::Bot)
    } else {
        None
    }
}

/// Evaluates admission for `store` at time `now`, with the conversation's taint time (from
/// [`taint_map`]).
#[must_use]
pub fn evaluate(store: &BotStore, taint: Option<u64>, now: u64, settle: u64) -> Admission {
    let head = store.commits().next_back().map_or((0, String::new()), |c| {
        (c.commit_seq, c.commit_digest.to_owned())
    });
    let mut out = Admission {
        head,
        ..Admission::default()
    };
    let done: BTreeSet<&str> = store
        .commits()
        .filter_map(|c| match c.change {
            Change::DoneMarker { pending, .. } => Some(pending.as_str()),
            _ => None,
        })
        .collect();
    let pending: BTreeSet<&str> = store
        .commits()
        .filter_map(|c| match c.change {
            Change::PendingCorrection { items, .. } if !done.contains(c.record_id) => Some(items),
            _ => None,
        })
        .flatten()
        .map(|i| i.entry_id.as_str())
        .collect();
    let mut last_correction: BTreeMap<&str, u64> = BTreeMap::new();
    for c in store.commits() {
        if let Change::Correction { entry_id, .. } = c.change {
            last_correction.insert(entry_id.as_str(), c.commit_secs);
        }
    }
    let epoch_seqs: Vec<u64> = store
        .commits()
        .filter(|c| matches!(c.change, Change::Entry { kind, .. } if is_epoch(kind)))
        .map(|c| c.commit_seq)
        .collect();
    out.epochs = epoch_seqs.len();
    let restart_done = store.restart_check_done();
    for c in store.commits() {
        let Change::Entry { entry_id, kind, .. } = c.change else {
            continue;
        };
        let Some(speaker) = admitted_kind(kind) else {
            continue;
        };
        let id = entry_id.clone();
        if !restart_done {
            out.excluded.push((id, Exclusion::RestartCheck));
            continue;
        }
        if pending.contains(entry_id.as_str()) {
            out.excluded.push((id, Exclusion::PendingCorrection));
            continue;
        }
        if speaker == Speaker::Bot && taint.is_some_and(|t| c.commit_secs >= t) {
            out.excluded.push((id, Exclusion::Tainted));
            continue;
        }
        let base = last_correction
            .get(entry_id.as_str())
            .copied()
            .unwrap_or(c.commit_secs)
            .max(c.commit_secs);
        if now < base + settle {
            out.excluded.push((id, Exclusion::Settling(base + settle)));
            continue;
        }
        let Ok(read) = store.read_entry(entry_id) else {
            out.excluded.push((id, Exclusion::Withheld));
            continue;
        };
        // Pointers address the corrected form (PG-9), so chunks are cut from it, and the
        // redactor runs again on each chunk as the last transform. An entry whose corrected
        // form the redactor would still change (a value registered or a secret added with no
        // correction committed yet, PG-21) is kept out until its correction exists: a chunk
        // boundary could otherwise split a value the per-chunk pass then misses.
        let clean = read
            .fields
            .iter()
            .all(|(name, text)| store.redact(name, text).is_ok_and(|t| t == *text));
        let fields = read.fields;
        if !clean {
            out.excluded.push((id, Exclusion::Withheld));
            continue;
        }
        let epoch = epoch_seqs
            .iter()
            .position(|&s| s > c.commit_seq)
            .map(|i| i + 1);
        out.eligible.push(Eligible {
            entry_id: id,
            speaker,
            revision: read.revision,
            digest: c.digest.to_owned(),
            commit_seq: c.commit_seq,
            commit_secs: c.commit_secs,
            epoch,
            fields,
        });
    }
    out
}

/// The taint time of every given conversation (PG-13): its own (the earliest acceptance of an
/// owner send a pending-correction record names), or the arrival of a message from a
/// conversation already tainted at or before that arrival, whichever is earlier.
#[must_use]
pub fn taint_map(stores: &[&BotStore]) -> BTreeMap<String, u64> {
    let mut taint: BTreeMap<String, u64> = stores
        .iter()
        .filter_map(|s| s.taint_since().map(|t| (s.bot().to_owned(), t)))
        .collect();
    let arrivals: Vec<(String, String, u64)> = stores
        .iter()
        .flat_map(|s| {
            s.commits()
                .filter_map(|c| match c.change {
                    Change::Entry { kind, entry_id, .. } if kind == AGENT_MESSAGE => {
                        let from = s
                            .read_entry(entry_id)
                            .ok()
                            .and_then(|r| r.fields.get("from_bot").cloned())?;
                        Some((s.bot().to_owned(), from, c.commit_secs))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    loop {
        let mut changed = false;
        for (to, from, at) in &arrivals {
            if taint.get(from).is_some_and(|t| t <= at) && taint.get(to).is_none_or(|t| t > at) {
                taint.insert(to.clone(), *at);
                changed = true;
            }
        }
        if !changed {
            return taint;
        }
    }
}
