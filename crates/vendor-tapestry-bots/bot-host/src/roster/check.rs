//! The start-time check of the roster against the bot directories (TS-11): what a start found
//! and what it did about it. Split from `roster.rs`; the public paths are unchanged.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use bot_journal::{BotStore, HostKey};
use bot_proto::ids::{AgentId, TimestampMs};

use super::{Op, Roster, RosterError, Standing};

/// What a start found and did about the roster (TS-11). The recovery counter is the sum of
/// the mismatches that needed recovery work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RosterReport {
    /// Bots whose first roster record was written at this start (new directory).
    pub created: Vec<AgentId>,
    /// Bot directories with no roster entry: journal verified, entry added.
    pub adopted: Vec<AgentId>,
    /// Roster entries whose directory was incomplete: rebuilt from what remained.
    pub rebuilt: Vec<AgentId>,
    /// Roster entries with nothing left to rebuild from: the entry was set aside.
    pub quarantined: Vec<AgentId>,
    /// Roster entries for bots the configuration no longer names.
    pub removed: Vec<AgentId>,
    /// What the journals of adopted bots had to recover when they were opened (a torn tail,
    /// an interrupted prepare, a quarantined item).
    pub journal_recoveries: usize,
}

impl RosterReport {
    /// The recovery counter reported to diagnostics: adoptions, rebuilds, quarantines and the
    /// recoveries the adopted journals needed.
    #[must_use]
    pub fn recoveries(&self) -> usize {
        self.adopted.len() + self.rebuilt.len() + self.quarantined.len() + self.journal_recoveries
    }
}

/// How much of a bot directory is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Files {
    /// No journal and no blob directory (a missing directory).
    Nothing,
    /// A blob directory with no blobs and no journal: a store that has not written yet (the
    /// journal file is created by the first append).
    Empty,
    /// Blobs but no journal.
    BlobsOnly,
    /// A journal.
    Journal,
}

/// Directory names under the journal directory that are not bots.
const RESERVED: [&str; 2] = ["quarantine", "memory"];

fn files_of(journal_dir: &Path, bot: &AgentId) -> Files {
    let dir = journal_dir.join(bot.as_str());
    if dir.join("journal.jsonl").is_file() {
        Files::Journal
    } else if let Ok(mut blobs) = fs::read_dir(dir.join("blobs")) {
        if blobs.next().is_some() {
            Files::BlobsOnly
        } else {
            Files::Empty
        }
    } else {
        Files::Nothing
    }
}

fn bot_dirs(journal_dir: &Path) -> Result<BTreeSet<AgentId>, RosterError> {
    let entries = match fs::read_dir(journal_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if RESERVED.contains(&name) || !entry.file_type()?.is_dir() {
            continue;
        }
        if let Ok(bot) = AgentId::new(name)
            && files_of(journal_dir, &bot) != Files::Nothing
        {
            out.insert(bot);
        }
    }
    Ok(out)
}

/// The result of [`check`].
#[derive(Debug)]
pub struct Checked {
    /// The opened store of every configured bot.
    pub stores: BTreeMap<AgentId, BotStore>,
    /// What was found and done.
    pub report: RosterReport,
}

/// Checks the roster against the bot directories under `journal_dir` and repairs the roster
/// (TS-11). `open` opens one bot's store (running its recovery); it is called for every
/// configured bot and for every unconfigured directory that has no roster entry, to verify
/// its journal. Nothing on disk is deleted. A store that cannot be verified fails the start
/// with [`RosterError::Store`] before its bot is adopted.
///
/// # Errors
///
/// [`RosterError::Store`] when a journal cannot be verified, [`RosterError::Io`] for a file
/// failure.
pub fn check(
    roster: &mut Roster,
    journal_dir: &Path,
    configured: &[AgentId],
    key: &HostKey,
    at: TimestampMs,
    open: &mut dyn FnMut(&AgentId) -> Result<BotStore, bot_journal::Error>,
) -> Result<Checked, RosterError> {
    let mut report = RosterReport::default();
    let dirs = bot_dirs(journal_dir)?;
    let configured_set: BTreeSet<&AgentId> = configured.iter().collect();

    for bot in roster.active() {
        if !configured_set.contains(&bot) {
            roster.append(Op::Remove, &bot, at, key)?;
            report.removed.push(bot);
            continue;
        }
        match files_of(journal_dir, &bot) {
            Files::Journal | Files::Empty => {}
            Files::BlobsOnly => report.rebuilt.push(bot),
            Files::Nothing => {
                roster.append(Op::Quarantine, &bot, at, key)?;
                report.quarantined.push(bot);
            }
        }
    }

    let mut stores = BTreeMap::new();
    for bot in configured {
        let store = open(bot).map_err(|e| RosterError::Store {
            bot: bot.clone(),
            reason: e.to_string(),
        })?;
        if roster.standing(bot) != Some(Standing::Active) {
            roster.append(Op::Create, bot, at, key)?;
            if dirs.contains(bot) {
                report.journal_recoveries += store.report().recoveries();
                report.adopted.push(bot.clone());
            } else {
                report.created.push(bot.clone());
            }
        }
        stores.insert(bot.clone(), store);
    }

    for bot in &dirs {
        let known = matches!(
            roster.standing(bot),
            Some(Standing::Active | Standing::Removed)
        );
        if configured_set.contains(bot) || known {
            continue;
        }
        // An unconfigured directory with no roster entry: verify its journal, then adopt it.
        let verified = open(bot).map_err(|e| RosterError::Store {
            bot: bot.clone(),
            reason: e.to_string(),
        })?;
        report.journal_recoveries += verified.report().recoveries();
        drop(verified);
        roster.append(Op::Create, bot, at, key)?;
        report.adopted.push(bot.clone());
    }
    Ok(Checked { stores, report })
}
