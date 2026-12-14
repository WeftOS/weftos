//! Corruption-recovery runs (TS-16, TS-26) and the quarantine's retention and owner
//! commands (TS-23).
//!
//! Recovery progress lives in its own signed chain beside the journal
//! (`recovery-progress.jsonl`), never in the journal being recovered. Each run moves through
//! the stages `preserve`, `swap` and `join`; a stage writes `started` with its postcondition
//! before it acts and `completed` after. A restart reads the chain and resumes the one
//! unfinished run: a completed stage is not run again, and a started destructive stage (the
//! swap) is checked against its recorded postcondition instead of being repeated.
//!
//! A quarantine item belongs to a run. While the run is in progress or blocked the item
//! cannot be deleted; once the run has finished (its join completed) or the owner has
//! abandoned it, the item is deleted 30 days after that terminal state, or at once on the
//! owner's command. Every deletion is recorded, value-free, in the quarantine's
//! `deletions.jsonl`. Items of the CN-20 deadlines (`cn20-*` reasons) keep their own 24 h
//! rule and are not expired here.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{HostContext, OwnerSession, StoreConfig};
use crate::clock::{parse_rfc3339, rfc3339};
use crate::envelope::GENESIS_DIGEST;
use crate::keys::random_suffix;
use crate::quarantine::ListedItem;
use crate::{Error, KeyRegistry, Kind, Quarantine, Record};

/// How long a quarantine item of a finished or abandoned recovery run is kept (TS-23).
pub const QUARANTINE_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

/// The run name of items preserved while replaying a torn or invalid tail; such a run ends
/// when the item is made.
const REPLAY_RUN: &str = "replay";

/// Reason-code prefix of the CN-20 deadline items, which follow spec 07's own deadline.
const CN20_REASON_PREFIX: &str = "cn20-";

/// Where one recovery run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunState {
    /// A stage has started and the run has not finished.
    InProgress,
    /// The last record of the run says it could not continue (for example, preservation
    /// failed). The agent stays offline until the run resumes or the owner abandons it.
    Blocked,
    /// The join stage completed at this time (seconds).
    Finished {
        /// When the run reached this state.
        at: u64,
    },
    /// The owner abandoned the run at this time (seconds).
    Abandoned {
        /// When the run reached this state.
        at: u64,
    },
}

impl RunState {
    /// When the run reached a terminal state, if it has.
    #[must_use]
    pub fn ended_at(self) -> Option<u64> {
        match self {
            Self::Finished { at } | Self::Abandoned { at } => Some(at),
            Self::InProgress | Self::Blocked => None,
        }
    }
}

/// One run's progress, folded from the progress chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RunProgress {
    pub(super) run: String,
    started: BTreeSet<String>,
    completed: BTreeSet<String>,
    /// The swap stage's recorded postcondition: the checksum of the journal it writes.
    pub(super) swap_target: Option<String>,
    /// Quarantine ids the completed preserve stage recorded.
    pub(super) preserved: Vec<String>,
    /// The checksum of the damaged journal the preserve stage copied.
    pub(super) preserve_checksum: Option<String>,
    state: RunState,
}

impl RunProgress {
    fn new(run: &str) -> Self {
        Self {
            run: run.to_owned(),
            started: BTreeSet::new(),
            completed: BTreeSet::new(),
            swap_target: None,
            preserved: Vec::new(),
            preserve_checksum: None,
            state: RunState::InProgress,
        }
    }

    pub(super) fn started(&self, stage: &str) -> bool {
        self.started.contains(stage)
    }

    pub(super) fn completed(&self, stage: &str) -> bool {
        self.completed.contains(stage)
    }

    pub(super) fn state(&self) -> RunState {
        self.state
    }

    /// Applies one stage record. `at` is the record's time; a terminal transition whose time
    /// cannot be read is ignored, so the run stays unfinished and its items are never
    /// expired early (fail closed).
    fn apply(&mut self, stage: &str, state: &str, post: &Value, at: Option<u64>) {
        let text = |k: &str| post.get(k).and_then(Value::as_str).map(str::to_owned);
        match state {
            "started" => {
                self.started.insert(stage.to_owned());
                match stage {
                    "swap" => self.swap_target = text("target_checksum"),
                    "preserve" => self.preserve_checksum = text("checksum"),
                    _ => {}
                }
                if !matches!(self.state, RunState::Abandoned { .. }) {
                    self.state = RunState::InProgress;
                }
            }
            "completed" => {
                self.completed.insert(stage.to_owned());
                if stage == "preserve" {
                    self.preserved = post
                        .get("quarantined")
                        .and_then(Value::as_array)
                        .map(|ids| {
                            ids.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                }
                if stage == "join"
                    && let Some(at) = at
                {
                    self.state = RunState::Finished { at };
                }
            }
            "blocked" if self.state == RunState::InProgress => self.state = RunState::Blocked,
            "abandoned" => {
                if let Some(at) = at {
                    self.state = RunState::Abandoned { at };
                }
            }
            _ => {}
        }
    }
}

/// Folds the progress chain into runs, in order of first appearance.
pub(super) fn runs(records: &[Record]) -> Vec<RunProgress> {
    let mut out: Vec<RunProgress> = Vec::new();
    for r in records {
        let field = |k: &str| r.body.get(k).and_then(Value::as_str).unwrap_or_default();
        let run = field("run");
        let at = parse_rfc3339(&r.made_at);
        let idx = if let Some(i) = out.iter().position(|p| p.run == run) {
            i
        } else {
            out.push(RunProgress::new(run));
            out.len() - 1
        };
        let post = r.body.get("postcondition").cloned().unwrap_or(Value::Null);
        out[idx].apply(field("stage"), field("state"), &post, at);
    }
    out
}

/// The run a restart resumes: the latest one that is neither finished nor abandoned.
pub(super) fn unfinished(records: &[Record]) -> Option<RunProgress> {
    runs(records)
        .into_iter()
        .rev()
        .find(|p| p.state().ended_at().is_none())
}

/// Length of the complete lines of `raw`: the bytes after the last newline are a torn
/// append (a crash inside `write_all`), never a record.
fn complete_len(raw: &[u8]) -> usize {
    raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1)
}

/// Reads and verifies the progress chain at `path` (absent: empty). A torn last line is
/// ignored; the next append truncates it.
pub(super) fn read_progress(path: &Path, registry: &KeyRegistry) -> Result<Vec<Record>, Error> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read(path)?;
    let text = String::from_utf8_lossy(&raw[..complete_len(&raw)]);
    text.lines()
        .enumerate()
        .map(|(line, l)| {
            Record::parse_checked(l, registry).map_err(|reason| Error::Integrity { line, reason })
        })
        .collect()
}

/// One stage transition to append to a progress chain.
pub(super) struct Step<'a> {
    pub(super) run: &'a str,
    pub(super) stage: &'a str,
    pub(super) state: &'a str,
    pub(super) post: Value,
}

/// Appends one signed stage record to the progress chain at `path` and syncs it.
pub(super) fn append_progress(
    path: &Path,
    cfg: &StoreConfig,
    ctx: &HostContext,
    step: &Step<'_>,
) -> Result<(), Error> {
    let prev = read_progress(path, &ctx.registry)?;
    let last = prev.last();
    let mut r = Record {
        version: 1,
        id: format!("rp-{}", random_suffix()?),
        seq: last.map_or(1, |l| l.seq + 1),
        prev_digest: last.map_or(GENESIS_DIGEST.to_owned(), |l| l.digest.clone()),
        kind: Kind::RecoveryStage,
        fencing_token: ctx.fencing_token,
        principal: cfg.principal.clone(),
        acting_bot: cfg.bot.clone(),
        made_at: rfc3339(ctx.clock.now()),
        key_id: String::new(),
        body: json!({
            "run": step.run,
            "stage": step.stage,
            "state": step.state,
            "postcondition": step.post,
        }),
        digest: String::new(),
        signature: String::new(),
    };
    r.seal(&ctx.key)?;
    let existed = path.exists();
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    // Drop a torn last line before appending, so the new record starts on its own line.
    let len = f.metadata()?.len();
    if len > 0 {
        let keep = complete_len(&fs::read(path)?) as u64;
        if keep < len {
            f.set_len(keep)?;
        }
    }
    f.write_all(r.to_line()?.as_bytes())?;
    f.sync_all()?;
    crate::durable::sync_if_created(existed, path)
}

/// Why a quarantine item was deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum DeletionCause {
    /// The owner's delete command.
    Owner,
    /// The 30-day retention after the run's terminal state.
    Retention,
}

/// One recorded quarantine deletion. Value-free: ids, codes and times only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deletion {
    /// The quarantine id.
    pub id: String,
    /// The agent the item belonged to.
    pub agent: String,
    /// The item's recovery run.
    pub run: String,
    /// The item's reason code.
    pub reason: String,
    /// Why it was deleted.
    pub cause: DeletionCause,
    /// When (seconds).
    pub deleted_at: u64,
}

/// The owner's view of one bot's recovery runs and quarantine items. It opens without
/// opening the store, so it works while the store is recovery-blocked.
#[derive(Debug)]
pub struct RecoveryAdmin {
    progress_path: PathBuf,
    deletions_path: PathBuf,
    cfg: StoreConfig,
    ctx: HostContext,
    quarantine: Quarantine,
}

impl RecoveryAdmin {
    /// Opens the recovery view of `cfg.bot` under `host_dir`.
    ///
    /// # Errors
    ///
    /// I/O failures opening the quarantine directory.
    pub fn open(host_dir: &Path, cfg: StoreConfig, ctx: HostContext) -> Result<Self, Error> {
        let qdir = host_dir.join("quarantine");
        let quarantine = Quarantine::open(&qdir, ctx.owner.clone(), ctx.faults.clone())?;
        Ok(Self {
            progress_path: host_dir.join(&cfg.bot).join("recovery-progress.jsonl"),
            deletions_path: qdir.join("deletions.jsonl"),
            cfg,
            ctx,
            quarantine,
        })
    }

    /// Every recovery run of this bot and its state, oldest first.
    ///
    /// # Errors
    ///
    /// I/O failures, or a progress record that fails its integrity check.
    pub fn runs(&self) -> Result<Vec<(String, RunState)>, Error> {
        let records = read_progress(&self.progress_path, &self.ctx.registry)?;
        Ok(runs(&records)
            .into_iter()
            .map(|p| (p.run.clone(), p.state()))
            .collect())
    }

    /// The owner abandons an unfinished run: its items become deletable, and the next open
    /// of the store starts a new run instead of resuming this one.
    ///
    /// # Errors
    ///
    /// [`Error::Unauthenticated`] without an authenticated owner session; [`Error::NoRun`]
    /// when the run does not exist or has finished. Abandoning an abandoned run is a no-op.
    pub fn abandon(&self, session: &OwnerSession, run: &str) -> Result<(), Error> {
        let OwnerSession::Authenticated { .. } = session else {
            return Err(Error::Unauthenticated);
        };
        match self.state_of(run)? {
            Some(RunState::InProgress | RunState::Blocked) => append_progress(
                &self.progress_path,
                &self.cfg,
                &self.ctx,
                &Step {
                    run,
                    stage: "run",
                    state: "abandoned",
                    post: json!({}),
                },
            ),
            Some(RunState::Abandoned { .. }) => Ok(()),
            Some(RunState::Finished { .. }) | None => Err(Error::NoRun(run.to_owned())),
        }
    }

    /// The owner deletes one quarantine item of this bot, and the deletion is recorded.
    ///
    /// # Errors
    ///
    /// [`Error::Unauthenticated`] without an authenticated owner session;
    /// [`Error::NoQuarantineItem`] for an id this bot does not hold;
    /// [`Error::RecoveryInProgress`] while the item's run is in progress or blocked (nothing
    /// is deleted); [`Error::DeleteFailed`] when the deletion fails.
    pub fn delete(&self, session: &OwnerSession, id: &str) -> Result<(), Error> {
        let OwnerSession::Authenticated { .. } = session else {
            return Err(Error::Unauthenticated);
        };
        let item = self
            .items()?
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| Error::NoQuarantineItem(id.to_owned()))?;
        if let Some(RunState::InProgress | RunState::Blocked) = self.state_of(&item.run)? {
            return Err(Error::RecoveryInProgress(item.run));
        }
        self.remove(&item, DeletionCause::Owner)
    }

    /// Deletes every item of this bot whose run reached a terminal state at least
    /// [`QUARANTINE_RETENTION_SECS`] ago, and returns their ids. An item whose deletion
    /// fails stays and is tried again on the next call.
    ///
    /// # Errors
    ///
    /// I/O failures reading the quarantine or the progress chain.
    pub fn expire(&self) -> Result<Vec<String>, Error> {
        let records = read_progress(&self.progress_path, &self.ctx.registry)?;
        let runs = runs(&records);
        let now = self.ctx.clock.now();
        let mut deleted = Vec::new();
        for item in self.items()? {
            if item.reason.starts_with(CN20_REASON_PREFIX) {
                continue;
            }
            let ended = if item.run == REPLAY_RUN {
                Some(item.created_at)
            } else {
                runs.iter()
                    .find(|p| p.run == item.run)
                    .and_then(|p| p.state().ended_at())
            };
            if ended.is_none_or(|at| now < at.saturating_add(QUARANTINE_RETENTION_SECS)) {
                continue;
            }
            match self.remove(&item, DeletionCause::Retention) {
                Ok(()) => deleted.push(item.id),
                // The item stays (its deletion is recorded) and is retried on the next call.
                Err(Error::DeleteFailed(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(deleted)
    }

    /// The recorded deletions of every bot on this host, oldest first. A deletion is
    /// recorded before the item goes, so an item whose deletion is still failing is listed
    /// here and still present in the quarantine.
    ///
    /// # Errors
    ///
    /// I/O or parse failures.
    pub fn deletions(&self) -> Result<Vec<Deletion>, Error> {
        if !self.deletions_path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read(&self.deletions_path)?;
        String::from_utf8_lossy(&raw[..complete_len(&raw)])
            .lines()
            .map(|l| serde_json::from_str(l).map_err(Error::from))
            .collect()
    }

    fn items(&self) -> Result<Vec<ListedItem>, Error> {
        Ok(self
            .quarantine
            .list()?
            .into_iter()
            .filter(|i| i.agent == self.cfg.bot)
            .collect())
    }

    fn state_of(&self, run: &str) -> Result<Option<RunState>, Error> {
        let records = read_progress(&self.progress_path, &self.ctx.registry)?;
        Ok(runs(&records)
            .into_iter()
            .find(|p| p.run == run)
            .map(|p| p.state()))
    }

    /// Records the deletion durably, then deletes. A crash between the two leaves a
    /// recorded item that the next call deletes without a second record; a deletion is
    /// therefore never unrecorded.
    fn remove(&self, item: &ListedItem, cause: DeletionCause) -> Result<(), Error> {
        if !self.deletions()?.iter().any(|d| d.id == item.id) {
            let line = serde_json::to_string(&Deletion {
                id: item.id.clone(),
                agent: item.agent.clone(),
                run: item.run.clone(),
                reason: item.reason.clone(),
                cause,
                deleted_at: self.ctx.clock.now(),
            })?;
            let existed = self.deletions_path.exists();
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.deletions_path)?;
            let len = f.metadata()?.len();
            if len > 0 {
                let keep = complete_len(&fs::read(&self.deletions_path)?) as u64;
                if keep < len {
                    f.set_len(keep)?;
                }
            }
            f.write_all(format!("{line}\n").as_bytes())?;
            f.sync_all()?;
            crate::durable::sync_if_created(existed, &self.deletions_path)?;
        }
        self.quarantine.delete(&item.id)
    }
}
