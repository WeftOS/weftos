//! The host roster (TS-11): which bots this host has, as a signed file that is checked against
//! the files on disk at every start.
//!
//! The roster is `roster.jsonl` in the host data directory: one record per bot creation,
//! removal or quarantine, each signed with the host signing key and chained to the record
//! before it (so a deleted or reordered record is detected). It is replaced whole with a
//! synced temporary file, rename and directory sync whenever a record is added, so a crash
//! leaves the old roster or the new one, never a torn one. A roster that does not parse or
//! verify is an error that fails closed: [`Roster::open`] refuses it and nothing is deleted.
//!
//! [`check`] compares the roster with the bot directories:
//!
//! * a bot directory with no roster entry: its journal is verified (the store is opened, which
//!   runs recovery), then the bot is adopted into the roster and reported;
//! * a roster entry with no directory: the bot is rebuilt from the blob store and journal when
//!   either exists, otherwise the entry is quarantined and reported;
//! * a roster entry for a bot the configuration no longer names is marked removed (its data is
//!   left alone).
//!
//! The recovery counter of the report is what diagnostics read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bot_journal::{HostKey, KeyRegistry};
use bot_proto::ids::{AgentId, PrincipalId, TimestampMs};
use serde::{Deserialize, Serialize};

/// The roster file's name inside the host data directory.
pub const ROSTER_FILE: &str = "roster.jsonl";

/// The signing domain of roster records.
const DOMAIN: &str = "bot-host-roster-v1";

/// What a roster record says happened to a bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Op {
    /// The bot was created, or adopted from files that had no entry.
    Create,
    /// The bot was removed from the host's configuration. Its data is kept.
    Remove,
    /// The entry's files were gone and could not be rebuilt: the entry is set aside.
    Quarantine,
}

impl Op {
    const fn tag(self) -> &'static str {
        match self {
            Op::Create => "create",
            Op::Remove => "remove",
            Op::Quarantine => "quarantine",
        }
    }
}

/// One signed roster record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// 1-based position in the roster.
    pub seq: u64,
    /// What happened.
    pub op: Op,
    /// The bot.
    pub bot: AgentId,
    /// When, in milliseconds since the Unix epoch.
    pub at: u64,
    /// The signature of the record before this one (empty for the first).
    pub prev: String,
    /// The signing key id.
    pub key: String,
    /// The signature, hex.
    pub sig: String,
}

impl Record {
    fn message(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.seq,
            self.op.tag(),
            self.bot.as_str(),
            self.at,
            self.prev,
            self.key
        )
    }
}

/// Why a roster could not be read or written. A roster error never deletes anything.
#[derive(Debug)]
#[non_exhaustive]
pub enum RosterError {
    /// The file could not be read or written.
    Io(io::Error),
    /// The file is cut short or holds a line that is not a roster record.
    Torn {
        /// The 1-based line.
        line: usize,
    },
    /// A record's signature does not verify, or its key is not trusted.
    Unsigned {
        /// The 1-based line.
        line: usize,
    },
    /// The records do not form the chain (a missing, repeated or reordered record).
    Broken {
        /// The 1-based line.
        line: usize,
    },
    /// A bot directory's journal could not be verified.
    Store {
        /// The bot.
        bot: AgentId,
        /// What the store said.
        reason: String,
    },
}

impl fmt::Display for RosterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RosterError::Io(e) => write!(f, "roster i/o: {e}"),
            RosterError::Torn { line } => {
                write!(
                    f,
                    "roster is torn at line {line}; restore it, nothing was changed"
                )
            }
            RosterError::Unsigned { line } => write!(
                f,
                "roster record at line {line} is not signed by a trusted host key; nothing was changed"
            ),
            RosterError::Broken { line } => write!(
                f,
                "roster record at line {line} breaks the chain; nothing was changed"
            ),
            RosterError::Store { bot, reason } => {
                write!(f, "journal of bot {bot} could not be verified: {reason}")
            }
        }
    }
}

impl std::error::Error for RosterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RosterError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for RosterError {
    fn from(e: io::Error) -> Self {
        RosterError::Io(e)
    }
}

/// Where a bot stands in the roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The latest record is a create.
    Active,
    /// The latest record is a remove.
    Removed,
    /// The latest record is a quarantine.
    Quarantined,
}

/// The roster file, loaded and verified.
#[derive(Debug)]
pub struct Roster {
    path: PathBuf,
    records: Vec<Record>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn unhex(text: &str) -> Option<[u8; 64]> {
    if text.len() != 128 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 64];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl Roster {
    /// Reads and verifies the roster at `path`. A missing file is an empty roster (a host
    /// that predates the roster, or a first start).
    ///
    /// # Errors
    ///
    /// [`RosterError::Torn`], [`RosterError::Unsigned`] or [`RosterError::Broken`] for a file
    /// that is not a whole, signed, unbroken chain; [`RosterError::Io`] for a read failure.
    pub fn open(
        path: &Path,
        registry: &KeyRegistry,
        principal: &PrincipalId,
    ) -> Result<Self, RosterError> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    path: path.to_owned(),
                    records: Vec::new(),
                });
            }
            Err(e) => return Err(e.into()),
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| RosterError::Torn { line: 1 })?;
        let mut records: Vec<Record> = Vec::new();
        let ends_whole = text.ends_with('\n');
        for (i, line) in text.lines().enumerate() {
            let n = i + 1;
            let rec: Record =
                serde_json::from_str(line).map_err(|_| RosterError::Torn { line: n })?;
            let expected_prev = records.last().map_or("", |r| r.sig.as_str());
            if rec.seq != u64::try_from(n).unwrap_or(u64::MAX) || rec.prev != expected_prev {
                return Err(RosterError::Broken { line: n });
            }
            let sig = unhex(&rec.sig).ok_or(RosterError::Unsigned { line: n })?;
            if !registry.verify_message(
                principal.as_str(),
                &rec.key,
                DOMAIN,
                rec.message().as_bytes(),
                &sig,
            ) {
                return Err(RosterError::Unsigned { line: n });
            }
            records.push(rec);
        }
        if !ends_whole || records.is_empty() {
            return Err(RosterError::Torn {
                line: records.len() + 1,
            });
        }
        Ok(Self {
            path: path.to_owned(),
            records,
        })
    }

    /// Every record, oldest first.
    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// Where `bot` stands, or `None` when the roster has never heard of it.
    #[must_use]
    pub fn standing(&self, bot: &AgentId) -> Option<Standing> {
        self.records
            .iter()
            .rev()
            .find(|r| &r.bot == bot)
            .map(|r| match r.op {
                Op::Create => Standing::Active,
                Op::Remove => Standing::Removed,
                Op::Quarantine => Standing::Quarantined,
            })
    }

    /// The bots whose latest record is a create.
    #[must_use]
    pub fn active(&self) -> BTreeSet<AgentId> {
        let mut latest: BTreeMap<&AgentId, Op> = BTreeMap::new();
        for r in &self.records {
            latest.insert(&r.bot, r.op);
        }
        latest
            .into_iter()
            .filter(|(_, op)| *op == Op::Create)
            .map(|(bot, _)| bot.clone())
            .collect()
    }

    /// Adds one signed record and replaces the file (synced temporary file, rename, directory
    /// sync). The record is part of the roster in memory only after the file holds it.
    ///
    /// # Errors
    ///
    /// [`RosterError::Io`] when the file could not be replaced.
    pub fn append(
        &mut self,
        op: Op,
        bot: &AgentId,
        at: TimestampMs,
        key: &HostKey,
    ) -> Result<(), RosterError> {
        let mut rec = Record {
            seq: u64::try_from(self.records.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1),
            op,
            bot: bot.clone(),
            at: at.0,
            prev: self
                .records
                .last()
                .map(|r| r.sig.clone())
                .unwrap_or_default(),
            key: key.id().to_owned(),
            sig: String::new(),
        };
        rec.sig = hex(&key.sign_message(DOMAIN, rec.message().as_bytes()));
        let mut text = String::new();
        for r in self.records.iter().chain(std::iter::once(&rec)) {
            text.push_str(&serde_json::to_string(r).map_err(io::Error::other)?);
            text.push('\n');
        }
        let tmp = self.path.with_extension("jsonl.tmp");
        bot_journal::write_synced_replace(&tmp, &self.path, text.as_bytes())
            .map_err(|e| RosterError::Io(io::Error::other(e)))?;
        self.records.push(rec);
        Ok(())
    }
}

mod check;

pub use check::{Checked, RosterReport, check};
