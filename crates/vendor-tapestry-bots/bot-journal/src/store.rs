//! One bot's chain journal with its blob store, recovery, GC and the CN-20 correction path.

mod prune;
mod recovery;

pub use prune::{OwnerSession, PruneOutcome, StoreStatus};
pub use recovery::{Deletion, DeletionCause, QUARANTINE_RETENTION_SECS, RecoveryAdmin, RunState};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use bot_proto::ids::MessageAddress;
use bot_proto::send::ForkPoint;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::SendBody;
use crate::clock::parse_rfc3339;
use crate::envelope::GENESIS_DIGEST;
use crate::keys::{random_suffix, sha256_hex};
use crate::quarantine::ListedItem;
use crate::reader::{Edit, apply_edits};
use crate::sealed::RegValue;
use crate::{
    BlobRef, BlobStore, Clock, Error, Faults, HostKey, KeyRegistry, Kind, OwnerKey, Quarantine,
    Record, SealedSet, rfc3339,
};

/// TS-7: payloads over this many bytes go to a side blob.
pub const INLINE_MAX_BYTES: usize = 5_000_000;
/// TS-9 soft limit (256 MiB).
pub const SOFT_LIMIT_BYTES: u64 = 256 * 1024 * 1024;
/// TS-9 hard limit (1 GiB).
pub const HARD_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
/// TS-21, TS-28 pending-write grace and GC grace (60 s).
pub const GRACE_SECS: u64 = 60;
/// TS-9 GC interval (at most every 30 minutes).
pub const GC_INTERVAL_SECS: u64 = 30 * 60;

/// Whether GC may run (TS-9 switch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GcSwitch {
    /// GC runs when asked and due.
    #[default]
    On,
    /// GC never runs.
    Off,
}

/// Per-bot store configuration (TS limits are tunable).
#[derive(Debug, Clone)]
pub struct StoreConfig {
    /// Owner principal.
    pub principal: String,
    /// Acting bot id (also the bot's directory name).
    pub bot: String,
    /// Inline payload limit.
    pub inline_max: usize,
    /// Soft size limit.
    pub soft_limit: u64,
    /// Hard size limit.
    pub hard_limit: u64,
    /// GC switch.
    pub gc: GcSwitch,
    /// Grace period.
    pub grace_secs: u64,
    /// GC interval.
    pub gc_interval_secs: u64,
    /// The writer fence file of the host that owns this directory. When set, every append
    /// and writability check reads it and refuses this store's writes with
    /// [`Error::StaleToken`] once a later host has claimed a higher token; a file that cannot
    /// be read fails closed. `None` (the default) checks only the tokens seen in the journal.
    pub fence_file: Option<PathBuf>,
}

impl StoreConfig {
    /// Spec defaults for `principal` and `bot`.
    #[must_use]
    pub fn new(principal: &str, bot: &str) -> Self {
        Self {
            principal: principal.to_owned(),
            bot: bot.to_owned(),
            inline_max: INLINE_MAX_BYTES,
            soft_limit: SOFT_LIMIT_BYTES,
            hard_limit: HARD_LIMIT_BYTES,
            gc: GcSwitch::On,
            grace_secs: GRACE_SECS,
            gc_interval_secs: GC_INTERVAL_SECS,
            fence_file: None,
        }
    }
}

/// What a store borrows from its host: clock, fault plan, keys and lease token.
#[derive(Debug, Clone)]
pub struct HostContext {
    /// The clock.
    pub clock: Clock,
    /// The fault plan.
    pub faults: Faults,
    /// The host signing key.
    pub key: HostKey,
    /// The trusted host-key registry.
    pub registry: KeyRegistry,
    /// The owner-scoped key.
    pub owner: OwnerKey,
    /// This holder's lease fencing token.
    pub fencing_token: u64,
}

/// One owner-controlled or model-written field of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum Field {
    /// Inline text.
    Inline {
        /// The (redacted) text.
        text: String,
    },
    /// A side blob holds the payload (TS-7).
    Blob {
        /// The blob.
        blob: BlobRef,
    },
}

/// The bindings of a correction (CN-20 round 10b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bindings {
    /// The original entry.
    pub entry_id: String,
    /// The TS-25 digest of the record holding it.
    pub entry_digest: String,
    /// The registration that produced the edits.
    pub registration: String,
}

/// System provenance (TS-22 round 5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    /// Always `system`.
    pub origin: String,
    /// The producing job's kind.
    pub job_kind: String,
    /// The producing job's id.
    pub job_id: String,
}

impl Provenance {
    fn registration(id: &str) -> Self {
        Self {
            origin: "system".into(),
            job_kind: "registration".into(),
            job_id: id.to_owned(),
        }
    }
}

/// One send's part of a pending-correction record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingItem {
    /// The entry.
    pub entry_id: String,
    /// This registration's edits for it.
    pub edits: Vec<Edit>,
    /// Bindings.
    pub bindings: Bindings,
}

/// The change a prepare carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Change {
    /// A transcript entry.
    Entry {
        /// Entry id.
        entry_id: String,
        /// Entry kind (`user_message`, `delivery`, `tool_call`, ...).
        kind: String,
        /// Fields by path.
        fields: BTreeMap<String, Field>,
        /// Operation id for lookup-capable side effects (TS-18 round 5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op: Option<String>,
        /// For an owner send: the acceptance record held in the same append (GW-13).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        acceptance: Option<Acceptance>,
    },
    /// The transcript echo of an accepted owner send (GW-13). It holds no text: the echo is
    /// derived from the acceptance record on read.
    Echo {
        /// The acceptance it echoes.
        acceptance_id: String,
        /// The owner-send entry holding the acceptance.
        entry_id: String,
    },
    /// A superseding correction record (CN-20, TS-20).
    Correction {
        /// The corrected entry.
        entry_id: String,
        /// The next revision.
        revision: u64,
        /// Redaction edits only.
        edits: Vec<Edit>,
        /// Bindings.
        bindings: Bindings,
        /// System provenance.
        provenance: Provenance,
    },
    /// A pending-correction record (CN-20).
    PendingCorrection {
        /// The registration.
        registration: String,
        /// One item per affected entry.
        items: Vec<PendingItem>,
        /// System provenance.
        provenance: Provenance,
    },
    /// The done marker of a pending-correction record.
    DoneMarker {
        /// The pending-correction record id.
        pending: String,
        /// Its registration.
        registration: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// A compaction checkpoint (TS-28). It releases no blob.
    Checkpoint {
        /// The journal sequence covered.
        covers_seq: u64,
        /// The digest of the record at `covers_seq`.
        anchor_digest: String,
        /// The root state blob, if any.
        root: Option<String>,
        /// Blobs still referenced by state at `covers_seq`.
        blobs: Vec<String>,
    },
    /// The joining pair after corruption recovery (TS-26).
    Join {
        /// The recovery run.
        run: String,
        /// Final digest of the run's recovery-progress records.
        progress_digest: String,
    },
    /// An IR-11 usage record of the router (one provider attempt), written by the host, never
    /// by the paging index (PG-2, PG-34). It holds no text, no vector and no value.
    Usage {
        /// The attempt id.
        attempt: String,
        /// `open` (before dispatch) or `close`.
        phase: String,
        /// The router role (`embedding`).
        role: String,
        /// Provider of the entry used.
        provider: String,
        /// Model id and version.
        model: String,
        /// `ok`, `failed` or `interrupted` on a close; none on an open.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
        /// What the attempt carried (PG-34): entry pointers with digests, or a recall binding.
        bindings: Vec<UsageBinding>,
        /// System provenance (job kind `embedding`).
        provenance: Provenance,
    },
    /// The owner's per-bot clearing of the on-mesh requirement for one role (IR-13, PG-33).
    Locality {
        /// The router role (`embedding`).
        role: String,
        /// The hosted fallback is now allowed for this bot.
        fallback_on: bool,
        /// The authenticated owner session that made the change.
        session: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// The router's locality-unavailable outcome (IR-13, PG-33, Q12): no on-mesh entry could
    /// serve `role` for `bot` and the fallback is off. Written once per outage; value-free (no
    /// text, no embedding input, no vector, no secret).
    LocalityUnavailable {
        /// The bot whose call could not be served.
        bot: String,
        /// The router role (`embedding`, `memory`).
        role: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// The owner's archive prune started (TS-28, CT-67 step 1). Names the segment and the
    /// blobs to move; holds no text and no value.
    PruneIntent {
        /// The prune run.
        prune: String,
        /// The segment number in the archive.
        segment: u64,
        /// The anchor checkpoint's commit sequence.
        anchor_seq: u64,
        /// The anchor checkpoint's prepare digest.
        anchor_digest: String,
        /// The segment's first record sequence.
        first_seq: u64,
        /// Content addresses of the blobs to move.
        blobs: Vec<String>,
        /// System provenance (job kind `prune`).
        provenance: Provenance,
    },
    /// The prune's copies are in the archive and verified (CT-67 step 4): after this record
    /// the segment is archived and recovery finishes the move.
    PruneCommit {
        /// The prune run.
        prune: String,
        /// SHA-256 of the archived blob list (`blobs.json` of the segment).
        blobs_checksum: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// A prune that stopped before its commit was abandoned at start (CT-67 recovery).
    PruneAbandon {
        /// The prune run.
        prune: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// The first change of a live journal file after a prune: its record links to the
    /// archived segment's last digest (CT-67 step 5).
    SegmentLink {
        /// The archived segment.
        segment: u64,
        /// The archived segment's last record digest.
        archived_last_digest: String,
        /// SHA-256 of the segment's archive manifest line.
        manifest_checksum: String,
        /// System provenance.
        provenance: Provenance,
    },
    /// An on-mesh entry served `role` for `bot` again after a [`Change::LocalityUnavailable`]
    /// record: the outage ended and the next one notifies again (Q12). Value-free.
    LocalityServed {
        /// The bot.
        bot: String,
        /// The router role.
        role: String,
        /// System provenance.
        provenance: Provenance,
    },
}

/// Whether a locality outage of `role` is open on a journal: the latest
/// [`Change::LocalityUnavailable`] or [`Change::LocalityServed`] record of that role is the
/// unavailable one (Q12). The one rule every router writer and the owner notice use.
#[must_use]
pub fn locality_outage_open(changes: &[Change], role: &str) -> bool {
    use bot_proto::locality::{OutageMark, outage_open};
    outage_open(changes.iter().filter_map(|c| match c {
        Change::LocalityUnavailable { role: r, .. } if r == role => Some(OutageMark::Unavailable),
        Change::LocalityServed { role: r, .. } if r == role => Some(OutageMark::Served),
        _ => None,
    }))
}

/// One binding of a usage record (PG-34): pointers and digests only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "binding", rename_all = "snake_case")]
pub enum UsageBinding {
    /// A chunk of an admitted entry.
    Chunk {
        /// Entry id.
        entry_id: String,
        /// Entry revision.
        revision: u64,
        /// Field path.
        field: String,
        /// Byte offset in the corrected form.
        offset: u64,
        /// Byte length.
        len: u64,
        /// The TS-25 digest of the original entry's record.
        entry_digest: String,
    },
    /// A recall query.
    Recall {
        /// The recall tool call's operation id (TR-27).
        op_id: String,
        /// The digest of the runner's intent record for that call.
        intent_digest: String,
    },
}

/// A committed change as the paging index reads it (at or below W). It borrows from the
/// store: reading the whole history copies nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitView<'a> {
    /// The commit record's sequence.
    pub commit_seq: u64,
    /// The commit time (seconds).
    pub commit_secs: u64,
    /// The prepare record's id.
    pub record_id: &'a str,
    /// The prepare record's TS-25 digest (the binding of the entry it holds).
    pub digest: &'a str,
    /// The commit record's TS-25 digest (with `commit_seq`, a chain position, PG-24).
    pub commit_digest: &'a str,
    /// The change.
    pub change: &'a Change,
}

impl Change {
    fn blobs(&self) -> Vec<&BlobRef> {
        match self {
            Self::Entry { fields, .. } => fields
                .values()
                .filter_map(|f| match f {
                    Field::Blob { blob } => Some(blob),
                    Field::Inline { .. } => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// The acceptance record of an owner send (GW-13), held in the send's own append.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    /// The durable acceptance id.
    pub acceptance_id: String,
    /// The client's nonce.
    pub nonce: String,
    /// The canonical digest of the normalized, replaced input.
    pub digest: String,
    /// Callback material was replaced in the input (GW-13 round 5). No value, no hash.
    pub flagged: bool,
    /// The message the send replied to. Absent in a record that has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageAddress>,
    /// The fork point of the send. Absent in a record that has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkPoint>,
}

/// What [`BotStore::accept_send`] answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAccepted {
    /// The durable acceptance id.
    pub acceptance_id: String,
    /// The owner-send entry.
    pub entry_id: String,
    /// The acceptance is flagged.
    pub flagged: bool,
    /// This answer replays an earlier acceptance of the same nonce.
    pub replayed: bool,
}

/// One event of the conversation's event stream, as a subscriber receives it on replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The sequence of the commit record that made the change visible (the cursor).
    pub seq: u64,
    /// `entry`, `entry-updated`, `echo` or the system change type.
    pub kind: String,
    /// The entry the event is about, if any.
    pub entry_id: Option<String>,
    /// The entry's current revision.
    pub revision: u64,
    /// The entry's fields in current (corrected) form; empty for system changes.
    pub fields: BTreeMap<String, String>,
}

/// Entry kinds whose text is owner-controlled (an owner send). Every other entry kind holds
/// model-written text or text the host built from model output.
pub const OWNER_SEND_KINDS: [&str; 2] = ["owner_send", "user_message"];

fn is_owner_send(kind: &str) -> bool {
    OWNER_SEND_KINDS.contains(&kind)
}

/// A committed change, with where it sits.
#[derive(Debug, Clone)]
struct Committed {
    prepare: usize,
    /// Index of the commit record.
    commit: usize,
    commit_seq: u64,
    commit_secs: u64,
    change: Change,
}

/// A refusal at admission (TS-9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The typed conversation-too-large error: a dead end for retry (TR-8).
    ConversationTooLarge {
        /// Current size.
        size: u64,
        /// The hard limit.
        hard_limit: u64,
    },
    /// The size could not be measured (an I/O failure). Not a verdict on the size.
    SizeUnavailable {
        /// What failed.
        reason: String,
    },
}

/// A GC run's outcome (TS-9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcOutcome {
    /// Blobs deleted and still live.
    Collected {
        /// Blobs deleted.
        deleted: Vec<String>,
        /// Bytes deleted.
        deleted_bytes: u64,
        /// Live blobs.
        live: usize,
        /// Live bytes.
        live_bytes: u64,
    },
    /// Not run.
    Skipped {
        /// Why.
        reason: String,
    },
    /// Failed; changed nothing further.
    Failed {
        /// Why.
        reason: String,
    },
}

/// What a registration's acknowledgement reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistrationAck {
    /// The registration.
    pub registration: String,
    /// Orphaned blobs deleted by the scan.
    pub blobs_deleted: Vec<String>,
    /// Deletion targets recorded (deletion failed).
    pub targets_recorded: Vec<String>,
    /// Pending-correction records appended.
    pub pending_records: usize,
    /// Correction records appended.
    pub corrections: usize,
}

/// A read of one entry in corrected form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadEntry {
    /// Entry kind.
    pub kind: String,
    /// Revision (number of committed corrections).
    pub revision: u64,
    /// Corrected fields.
    pub fields: BTreeMap<String, String>,
}

/// What `open` did, in order.
#[derive(Debug, Clone, Default)]
pub struct RecoveryReport {
    /// Ordered step names (`join-finished`, `replay`, `restart-check`, `online`, ...).
    pub events: Vec<String>,
    /// Record ids truncated (bytes preserved first).
    pub truncated: Vec<String>,
    /// Prepare ids rolled forward.
    pub rolled_forward: Vec<String>,
    /// Quarantine ids created.
    pub quarantined: Vec<String>,
    /// Whether corruption recovery ran.
    pub corruption: bool,
    /// Transient failures to read the journal that were retried before the open succeeded
    /// (TS-11). A retried failure is not corruption and quarantines nothing.
    pub open_retries: u32,
    /// Committed prunes whose finish steps were checked again at this open. A prune whose
    /// manifest carries the verified mark is skipped, so this is zero on an ordinary open.
    pub prune_rechecks: u32,
}

impl RecoveryReport {
    /// The recovery counter reported to diagnostics (TS-11): the recovery actions this open
    /// took, namely tails truncated, prepares rolled forward, items quarantined, corruption
    /// recovery, and transient open failures retried.
    #[must_use]
    pub fn recoveries(&self) -> usize {
        self.truncated.len()
            + self.rolled_forward.len()
            + self.quarantined.len()
            + usize::from(self.corruption)
            + self.open_retries as usize
    }
}

/// How many times the journal is read at open before a transient failure is given up on.
const OPEN_ATTEMPTS: u32 = 4;

/// TS-17 salvage result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SalvageReport {
    /// Length of the valid prefix, in records.
    pub valid: usize,
    /// The first failing record and why.
    pub rejected: Option<(usize, String)>,
    /// Missing blobs tolerated because a checkpoint covers them.
    pub missing_blob_tolerances: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GcState {
    pending: BTreeMap<String, u64>,
    first_unreachable: BTreeMap<String, u64>,
    last_run: Option<u64>,
}

/// One bot's journal and stores, held by the lease holder.
#[derive(Debug)]
pub struct BotStore {
    host_dir: PathBuf,
    dir: PathBuf,
    cfg: StoreConfig,
    ctx: HostContext,
    records: Vec<Record>,
    lines: Vec<String>,
    committed: Vec<Committed>,
    outstanding: Option<usize>,
    /// Highest fencing token on any record, kept current so an append does not scan the
    /// journal for it.
    max_token: u64,
    blobs: BlobStore,
    quarantine: Quarantine,
    sealed: SealedSet,
    gc: GcState,
    report: RecoveryReport,
    /// Index of the first record of the live journal file; the records before it were read
    /// from the archive (CT-67).
    live_start: usize,
    archive: prune::Archive,
    /// The OS-level exclusive hold on this bot's journal, kept for the store's lifetime. The
    /// OS drops it with the process, so a killed holder never blocks its successor.
    _hold: fs::File,
    /// Set when a journal write failed part-way: no more writes until the store is reopened.
    poisoned: bool,
}

/// Whether an I/O error may pass on its own: an interrupted call, a busy file, a timeout.
fn is_transient(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    matches!(e.kind(), Interrupted | WouldBlock | TimedOut)
}

/// The outstanding prepare is always the record just before a commit (one outstanding).
fn pending_prepare(prev: Option<&Record>) -> Option<&Record> {
    prev.filter(|p| p.kind == Kind::Prepare)
}

fn body_change(r: &Record) -> Option<Change> {
    serde_json::from_value(r.body.get("change")?.clone()).ok()
}

impl BotStore {
    fn journal_path(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }

    fn progress_path(&self) -> PathBuf {
        self.dir.join("recovery-progress.jsonl")
    }

    /// Opens (or creates) the store of `cfg.bot` under `host_dir`, then recovers: torn or
    /// invalid tail, corruption recovery, an unfinished join first, TS-18 replay of the last
    /// prepare, and the CN-20 restart check. The store is online when this returns.
    ///
    /// # Errors
    ///
    /// [`Error::Crashed`] at an armed step, [`Error::SealedSetUnavailable`] (fail closed), or
    /// [`Error::RecoveryBlocked`].
    pub fn open(host_dir: &Path, cfg: StoreConfig, ctx: HostContext) -> Result<Self, Error> {
        let dir = host_dir.join(crate::durable::path_component(&cfg.bot)?);
        crate::durable::create_dir_all_synced(&dir)?;
        let hold = Self::hold_journal(&dir, &cfg.bot)?;
        let blobs = BlobStore::open(&dir.join("blobs"), ctx.faults.clone())?;
        let quarantine = Quarantine::open(
            &host_dir.join("quarantine"),
            ctx.owner.clone(),
            ctx.faults.clone(),
        )?;
        let sealed = SealedSet::load(host_dir, &ctx.owner)?;
        let (gc, gc_rebuilt) = Self::load_gc(&dir, &blobs, ctx.clock.now())?;
        let dir_for_archive = dir.join("archive");
        let mut s = Self {
            host_dir: host_dir.to_path_buf(),
            dir,
            cfg,
            ctx,
            records: Vec::new(),
            lines: Vec::new(),
            committed: Vec::new(),
            outstanding: None,
            max_token: 0,
            blobs,
            quarantine,
            sealed,
            gc,
            report: RecoveryReport::default(),
            live_start: 0,
            archive: prune::Archive::new(&dir_for_archive),
            _hold: hold,
            poisoned: false,
        };
        if gc_rebuilt {
            s.save_gc()?;
            s.report.events.push("gc-state-rebuilt".into());
        }
        s.load_journal()?;
        // A run that crashed after its swap rename and before recording it: the journal is
        // valid now; the swap's postcondition decides whether the run can go on to its join.
        if s.resume_after_swap()? {
            s.report.events.push("recovery-resumed".into());
        }
        // CN-20 blob-cleanup deadline: due moves and deletions finish before any blob read.
        if s.cleanup_tick()? {
            s.report.events.push("blob-cleanup".into());
        }
        if let Some(run) = s.unfinished_join()? {
            s.finish_join(&run)?;
            s.report.events.push("join-finished".into());
        }
        s.resolve_outstanding()?;
        s.report.events.push("replay".into());
        if s.recover_prune()? {
            s.report.events.push("prune-recovery".into());
        }
        s.write_missing_echoes()?;
        s.restart_check()?;
        s.report.events.push("restart-check".into());
        s.report.events.push("online".into());
        Ok(s)
    }

    /// Takes the exclusive advisory lock on `journal.lock` in the bot's directory (the lock
    /// file never holds data). A second opener, in this process or another, is refused: the
    /// in-memory fence token only compares what one holder loaded, so two writers could
    /// otherwise interleave appends and break the chain.
    fn hold_journal(dir: &Path, bot: &str) -> Result<fs::File, Error> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("journal.lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(fs::TryLockError::WouldBlock) => Err(Error::Locked(bot.to_owned())),
            Err(fs::TryLockError::Error(e)) => Err(Error::Io(e)),
        }
    }

    /// Reads `gc-state.json`. The file is derived state: a missing file is an empty table, and
    /// an unreadable one (a torn write from before the synced replace) is set aside as
    /// `gc-state.json.torn` and rebuilt with every blob on disk in its grace window starting
    /// now, so nothing is deleted early. Returns the state and whether it was rebuilt.
    fn load_gc(dir: &Path, blobs: &BlobStore, now: u64) -> Result<(GcState, bool), Error> {
        let path = dir.join("gc-state.json");
        if !path.exists() {
            return Ok((GcState::default(), false));
        }
        if let Ok(gc) = serde_json::from_slice(&fs::read(&path)?) {
            return Ok((gc, false));
        }
        crate::durable::rename_synced(&path, &dir.join("gc-state.json.torn"))?;
        let pending = blobs.list()?.into_iter().map(|addr| (addr, now)).collect();
        Ok((
            GcState {
                pending,
                ..GcState::default()
            },
            true,
        ))
    }

    // ---- loading and tail handling ------------------------------------------------------

    fn load_journal(&mut self) -> Result<(), Error> {
        let path = self.journal_path();
        let raw = if path.exists() {
            self.read_journal_retrying(&path)?
        } else {
            Vec::new()
        };
        let complete_len = raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        if complete_len < raw.len() {
            // TS-27 torn tail: preserve, then truncate to the last complete line.
            let id = self.preserve("torn-tail", "replay", &raw[complete_len..])?;
            self.report.quarantined.push(id);
            self.rewrite_journal(&raw[..complete_len])?;
        }
        let text = String::from_utf8_lossy(&raw[..complete_len]).into_owned();
        let lines: Vec<&str> = text.lines().collect();
        // Archived segments come first: the chain is verified across the archive and the live
        // file as one (CT-67).
        let (mut records, mut kept) = self.load_archive()?;
        self.live_start = records.len();
        let dropped = self.archived_prefix_len(&kept, &lines);
        let lines: Vec<&str> = lines[dropped..].to_vec();
        let mut outstanding: Option<usize> = None;
        let mut ids: BTreeSet<String> = records.iter().map(|r| r.id.clone()).collect();
        for (i, line) in lines.iter().enumerate() {
            let last = i + 1 == lines.len();
            let verdict = Record::parse_checked(line, &self.ctx.registry)
                .map_err(|r| format!("{r:?}"))
                .and_then(|r| {
                    self.links(records.last(), &r, outstanding, &ids)
                        .map(|()| r)
                });
            match verdict {
                Ok(r) => {
                    ids.insert(r.id.clone());
                    match r.kind {
                        Kind::Prepare => outstanding = Some(records.len()),
                        Kind::Commit => outstanding = None,
                        Kind::RecoveryStage => {}
                    }
                    records.push(r);
                    kept.push((*line).to_owned());
                }
                Err(reason) if last && self.tail_is_truncatable(line, outstanding) => {
                    // An invalid last record: preserved, then truncated (TS-18, TS-27).
                    let id = self.preserve("invalid-tail", "replay", line.as_bytes())?;
                    self.report.quarantined.push(id);
                    self.report.truncated.push(format!("line-{i}:{reason}"));
                }
                Err(_) => {
                    return self.corruption_recovery(&raw, &lines, i, records, kept);
                }
            }
        }
        let truncated_tail = dropped > 0 || kept.len() - self.live_start < lines.len();
        self.records = records;
        self.lines = kept;
        if truncated_tail {
            self.persist_lines()?;
        }
        self.reindex();
        Ok(())
    }

    /// Reads the journal file, retrying a possibly transient access failure a bounded number
    /// of times with a short growing pause (TS-11). Only the digest chain decides a journal is
    /// corrupt; a read that keeps failing is an I/O error and nothing is quarantined.
    fn read_journal_retrying(&mut self, path: &Path) -> Result<Vec<u8>, Error> {
        let mut attempt = 1;
        loop {
            let read = if self.ctx.faults.take_transient_open() {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                fs::read(path)
            };
            match read {
                Ok(raw) => return Ok(raw),
                Err(e) if attempt < OPEN_ATTEMPTS && is_transient(&e) => {
                    self.report.open_retries += 1;
                    self.report.events.push("open-retried".into());
                    std::thread::sleep(std::time::Duration::from_millis(5 * u64::from(attempt)));
                    attempt += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// A failing last line may be truncated unless it is a valid commit naming another record
    /// with no prepare outstanding (that is corruption, TS-27 round 4).
    fn tail_is_truncatable(&self, line: &str, outstanding: Option<usize>) -> bool {
        match Record::parse_checked(line, &self.ctx.registry) {
            Ok(r) => r.kind == Kind::Commit && outstanding.is_some(),
            Err(_) => true,
        }
    }

    fn links(
        &self,
        prev: Option<&Record>,
        r: &Record,
        outstanding: Option<usize>,
        ids: &BTreeSet<String>,
    ) -> Result<(), String> {
        let (want_seq, want_prev) =
            prev.map_or((1, GENESIS_DIGEST), |p| (p.seq + 1, p.digest.as_str()));
        if r.seq != want_seq {
            return Err("sequence".into());
        }
        if r.prev_digest != want_prev {
            return Err("link".into());
        }
        if ids.contains(&r.id) {
            return Err("duplicate-id".into());
        }
        if r.principal != self.cfg.principal || r.acting_bot != self.cfg.bot {
            return Err("principal".into());
        }
        match (r.kind, outstanding) {
            (Kind::Prepare, Some(_)) => Err("second-outstanding-prepare".into()),
            (Kind::Commit, Some(_)) => {
                let Some(prep) = pending_prepare(prev) else {
                    return Err("commit-mismatch".into());
                };
                if r.body.get("id").and_then(Value::as_str) == Some(prep.id.as_str())
                    && r.body.get("digest").and_then(Value::as_str) == Some(prep.digest.as_str())
                {
                    Ok(())
                } else {
                    Err("commit-mismatch".into())
                }
            }
            (Kind::Commit, None) | (Kind::RecoveryStage, _) => Err("commit-without-prepare".into()),
            (Kind::Prepare, None) => Ok(()),
        }
    }

    /// Rebuilds the commit index and the token high-water mark from every record. Used after
    /// a load or a rewrite; a plain append uses `index_last`.
    fn reindex(&mut self) {
        self.committed.clear();
        self.outstanding = None;
        self.max_token = 0;
        for i in 0..self.records.len() {
            self.index_record(i);
        }
    }

    /// Folds the record just pushed into the index (one record of work, not the history).
    fn index_last(&mut self) {
        if let Some(i) = self.records.len().checked_sub(1) {
            self.index_record(i);
        }
    }

    fn index_record(&mut self, i: usize) {
        let r = &self.records[i];
        self.max_token = self.max_token.max(r.fencing_token);
        match r.kind {
            Kind::Prepare => self.outstanding = Some(i),
            Kind::Commit => {
                if let Some(p) = self.outstanding.take()
                    && let Some(change) = body_change(&self.records[p])
                {
                    self.committed.push(Committed {
                        prepare: p,
                        commit: i,
                        commit_seq: r.seq,
                        commit_secs: parse_rfc3339(&r.made_at).unwrap_or(0),
                        change,
                    });
                }
            }
            Kind::RecoveryStage => {}
        }
    }

    fn persist_lines(&self) -> Result<(), Error> {
        let mut bytes = Vec::new();
        for l in &self.lines[self.live_start..] {
            bytes.extend_from_slice(l.as_bytes());
            bytes.push(b'\n');
        }
        self.rewrite_journal(&bytes)
    }

    fn rewrite_journal(&self, bytes: &[u8]) -> Result<(), Error> {
        let tmp = self.dir.join("journal.jsonl.tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        crate::durable::rename_synced(&tmp, &self.journal_path())?;
        Ok(())
    }

    fn preserve(&self, reason: &str, run: &str, bytes: &[u8]) -> Result<String, Error> {
        let id = format!("q-{}", random_suffix()?);
        let item = Quarantine::item(&id, &self.cfg.bot, run, self.ctx.clock.now(), reason, bytes);
        self.quarantine.put(item, bytes)?;
        Ok(id)
    }

    // ---- corruption recovery (TS-16, TS-17, TS-26) --------------------------------------

    fn corruption_recovery(
        &mut self,
        raw: &[u8],
        lines: &[&str],
        bad: usize,
        prefix: Vec<Record>,
        kept: Vec<String>,
    ) -> Result<(), Error> {
        self.report.corruption = true;
        // Resume the unfinished run, if any, rather than start a second one (TS-16).
        let resume = recovery::unfinished(&self.progress_records()?);
        let run = match resume.as_ref() {
            Some(p) => p.run.clone(),
            None => format!("run-{}", random_suffix()?),
        };
        if resume.is_some() {
            self.report.events.push("recovery-resumed".into());
        }
        // Stage 1, preserve: the whole damaged file and the rejected records, each verified.
        // A completed preserve stage whose copies still verify is not run again.
        let raw_checksum = sha256_hex(raw);
        let preserved = resume.as_ref().is_some_and(|p| {
            p.completed("preserve")
                && p.preserve_checksum.as_deref() == Some(raw_checksum.as_str())
                && !p.preserved.is_empty()
                && p.preserved.iter().all(|q| self.quarantine.verified(q))
        });
        if !preserved {
            self.progress(
                &run,
                "preserve",
                "started",
                json!({"checksum": raw_checksum}),
            )?;
            let rejected = lines[bad..].join("\n");
            let ids = match self.preserve_verified(&run, raw, rejected.as_bytes()) {
                Ok(ids) => ids,
                Err(why) => {
                    // Nothing is removed; the run stays blocked until it resumes or the owner
                    // abandons it.
                    self.progress(&run, "preserve", "blocked", json!({"reason": why}))?;
                    return Err(Error::RecoveryBlocked(why));
                }
            };
            self.ctx.faults.hit("recovery.after_preserve")?;
            self.progress(&run, "preserve", "completed", json!({"quarantined": ids}))?;
            self.report.quarantined.extend(ids);
        }
        // Stage 2, swap: the valid prefix replaces the damaged file. The rename has not
        // happened (the file on disk is still the damaged one), so running it is not a repeat.
        self.records = prefix;
        self.lines = kept;
        let mut staged = Vec::new();
        for l in &self.lines[self.live_start..] {
            staged.extend_from_slice(l.as_bytes());
            staged.push(b'\n');
        }
        let target = sha256_hex(&staged);
        let recorded = resume
            .as_ref()
            .is_some_and(|p| p.started("swap") && p.swap_target.as_deref() == Some(&target));
        if !recorded {
            self.progress(
                &run,
                "swap",
                "started",
                json!({"target_len": staged.len(), "target_checksum": target}),
            )?;
        }
        self.ctx.faults.hit("recovery.after_swap_started")?;
        self.rewrite_journal(&staged)?;
        self.ctx.faults.hit("recovery.after_swap")?;
        self.finish_swap(&run)
    }

    /// Preserves the damaged journal and its rejected records, and verifies both copies.
    fn preserve_verified(
        &mut self,
        run: &str,
        raw: &[u8],
        rejected: &[u8],
    ) -> Result<Vec<String>, String> {
        let mut ids = Vec::new();
        for (reason, bytes) in [("corrupt-journal", raw), ("rejected-records", rejected)] {
            let id = self
                .preserve(reason, run, bytes)
                .map_err(|_| "preservation failed".to_owned())?;
            if !self.quarantine.verified(&id) {
                return Err("preservation not verified".into());
            }
            ids.push(id);
        }
        Ok(ids)
    }

    /// Records the swap as done, then runs stage 3 (join).
    fn finish_swap(&mut self, run: &str) -> Result<(), Error> {
        self.progress(run, "swap", "completed", json!({}))?;
        self.reindex();
        self.progress(
            run,
            "join",
            "started",
            json!({"postcondition": "roll-forward commit and joining pair durable"}),
        )?;
        self.ctx.faults.hit("recovery.after_join_started")?;
        self.finish_join(run)
    }

    /// An unfinished run whose swap started while the journal now loads clean: the rename
    /// happened. The swap is complete when the journal matches the recorded target; then only
    /// its record is written, never the rename again. A run whose swap is recorded and whose
    /// join has not started gets its join-started record. The join itself is finished by
    /// the unfinished-join step of `open`. Returns whether a run was resumed.
    fn resume_after_swap(&mut self) -> Result<bool, Error> {
        let Some(p) = recovery::unfinished(&self.progress_records()?) else {
            return Ok(false);
        };
        if !p.started("swap") || p.started("join") {
            return Ok(false);
        }
        if !p.completed("swap") {
            let on_disk = sha256_hex(&fs::read(self.journal_path())?);
            if p.swap_target.as_deref() != Some(on_disk.as_str()) {
                let why = "swap postcondition not met";
                self.progress(&p.run, "swap", "blocked", json!({"reason": why}))?;
                return Err(Error::RecoveryBlocked(why.into()));
            }
            self.progress(&p.run, "swap", "completed", json!({}))?;
        }
        self.progress(
            &p.run,
            "join",
            "started",
            json!({"postcondition": "roll-forward commit and joining pair durable"}),
        )?;
        self.report.corruption = true;
        Ok(true)
    }

    fn progress_records(&self) -> Result<Vec<Record>, Error> {
        recovery::read_progress(&self.progress_path(), &self.ctx.registry)
    }

    fn progress(&mut self, run: &str, stage: &str, state: &str, post: Value) -> Result<(), Error> {
        recovery::append_progress(
            &self.progress_path(),
            &self.cfg,
            &self.ctx,
            &recovery::Step {
                run,
                stage,
                state,
                post,
            },
        )
    }

    /// The unfinished run whose join stage started and did not complete.
    fn unfinished_join(&self) -> Result<Option<String>, Error> {
        Ok(recovery::unfinished(&self.progress_records()?)
            .filter(|p| p.started("join") && !p.completed("join"))
            .map(|p| p.run))
    }

    fn finish_join(&mut self, run: &str) -> Result<(), Error> {
        let joined = |c: &Change| matches!(c, Change::Join { run: r, .. } if r == run);
        if !self.committed.iter().any(|c| joined(&c.change)) {
            let outstanding_is_join = self
                .outstanding
                .and_then(|i| body_change(&self.records[i]))
                .is_some_and(|c| joined(&c));
            if outstanding_is_join {
                // Reuse the durable joining prepare: commit it once (TS-18 idempotency).
                self.commit_outstanding()?;
            } else {
                self.resolve_outstanding()?;
                let digest = sha256_hex(fs::read(self.progress_path())?.as_slice());
                self.commit_change(
                    Change::Join {
                        run: run.to_owned(),
                        progress_digest: digest,
                    },
                    "join",
                )?;
            }
        }
        self.progress(run, "join", "completed", json!({}))
    }

    // ---- appends ------------------------------------------------------------------------

    fn append(&mut self, kind: Kind, body: Value, step: &str) -> Result<Record, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        self.check_token()?;
        let last = self.records.last();
        let mut r = Record {
            version: 1,
            id: format!("rec-{}", random_suffix()?),
            seq: last.map_or(1, |l| l.seq + 1),
            prev_digest: last.map_or(GENESIS_DIGEST.to_owned(), |l| l.digest.clone()),
            kind,
            fencing_token: self.ctx.fencing_token,
            principal: self.cfg.principal.clone(),
            acting_bot: self.cfg.bot.clone(),
            made_at: rfc3339(self.ctx.clock.now()),
            key_id: String::new(),
            body,
            digest: String::new(),
            signature: String::new(),
        };
        r.seal(&self.ctx.key)?;
        let line = r.to_line()?;
        let path = self.journal_path();
        let existed = path.exists();
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        if self.ctx.faults.hit_suffixed(step, "torn").is_err() {
            f.write_all(&line.as_bytes()[..line.len() / 2])?;
            f.sync_all()?;
            return Err(Error::Crashed(format!("{step}.torn")));
        }
        let before = f.metadata()?.len();
        if let Err(e) = self.write_line(&mut f, &line) {
            // A failed write or sync leaves unknown bytes (and, after a failed fsync, unknown
            // page state) on disk: take the partial line back out if possible, and accept no
            // further write until a reopen has recovered from what is really there.
            self.poisoned = true;
            let _ = f.set_len(before);
            return Err(e);
        }
        crate::durable::sync_if_created(existed, &path)?;
        self.lines.push(line.trim_end_matches('\n').to_owned());
        self.records.push(r.clone());
        self.index_last();
        Ok(r)
    }

    /// Writes one journal line and syncs it. Test hook: a half-written line, then an error.
    fn write_line(&self, f: &mut fs::File, line: &str) -> Result<(), Error> {
        if self.ctx.faults.take_append_midwrite() {
            f.write_all(&line.as_bytes()[..line.len() / 2])?;
            return Err(Error::Io(std::io::Error::other("injected write failure")));
        }
        f.write_all(line.as_bytes())?;
        f.sync_all()?;
        Ok(())
    }

    fn commit_outstanding(&mut self) -> Result<(), Error> {
        let Some(i) = self.outstanding else {
            return Ok(());
        };
        let (id, digest) = (self.records[i].id.clone(), self.records[i].digest.clone());
        self.append(Kind::Commit, json!({"id": id, "digest": digest}), "commit")?;
        Ok(())
    }

    /// Writes one change by TS-18: blobs durable, prepare durable, (index), commit durable.
    /// Crash points: `{step}.after_blob`, `{step}.after_prepare`, `{step}.torn`.
    fn commit_change(&mut self, change: Change, step: &str) -> Result<Record, Error> {
        let prepare = self.append(Kind::Prepare, json!({ "change": change }), step)?;
        self.ctx.faults.hit_suffixed(step, "after_prepare")?;
        let (id, digest) = (prepare.id.clone(), prepare.digest.clone());
        self.append(Kind::Commit, json!({"id": id, "digest": digest}), step)?;
        Ok(prepare)
    }

    /// Whether a durable write can be made now, without writing a record: the store is not
    /// poisoned by an earlier failed append, this host's fencing token is not stale, and the
    /// journal file opens for append and syncs.
    ///
    /// # Errors
    ///
    /// [`Error::Poisoned`], [`Error::StaleToken`] or the I/O failure that shows the journal
    /// cannot be written.
    pub fn check_writable(&self) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        self.check_token()?;
        let f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.journal_path())?;
        f.sync_all()?;
        Ok(())
    }

    /// Refuses a write whose fencing token is behind the highest token seen in this journal
    /// or, when a fence file is configured, behind the token the file holds now.
    fn check_token(&self) -> Result<(), Error> {
        let mut min = self.max_token;
        if let Some(path) = &self.cfg.fence_file {
            min = min.max(crate::fence::current(path)?);
        }
        if self.ctx.fencing_token < min {
            return Err(Error::StaleToken {
                got: self.ctx.fencing_token,
                min,
            });
        }
        Ok(())
    }

    fn write_blob(&mut self, bytes: &[u8]) -> Result<BlobRef, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        // A blob with a CN-20 deletion target is never re-adopted as an existing copy.
        if self.sealed.targeted(&sha256_hex(bytes)) {
            return Err(Error::BlobWithheld(sha256_hex(bytes)));
        }
        let b = self.blobs.write(bytes)?;
        self.gc
            .pending
            .entry(b.addr.clone())
            .or_insert(self.ctx.clock.now());
        self.save_gc()?;
        Ok(b)
    }

    /// Replaces `gc-state.json` crash-safely (synced temporary file, rename, directory sync).
    /// Crash point: `gc.before_rename`.
    fn save_gc(&self) -> Result<(), Error> {
        let path = self.dir.join("gc-state.json");
        let tmp = self.dir.join("gc-state.json.tmp");
        crate::durable::write_synced(&tmp, &serde_json::to_vec(&self.gc)?)?;
        self.ctx.faults.hit("gc.before_rename")?;
        crate::durable::rename_synced(&tmp, &path)
    }

    /// Appends a transcript entry. Each field passes the redactor (the sealed set) before it
    /// is written; a field longer than the inline limit becomes a side blob, written and made
    /// durable before the prepare (TS-7, TS-18, TS-19). An `op` already committed is not
    /// written twice: the existing record's digest is returned (TS-18 lookup).
    ///
    /// Crash points: `write.after_blob`, `write.after_prepare`, `write.torn`.
    ///
    /// # Errors
    ///
    /// Crash, I/O or redaction failure.
    pub fn append_entry(
        &mut self,
        entry_id: &str,
        kind: &str,
        fields: &[(&str, &str)],
        op: Option<&str>,
    ) -> Result<String, Error> {
        if let Some(op) = op
            && let Some(c) = self
                .committed
                .iter()
                .find(|c| matches!(&c.change, Change::Entry { op: Some(o), .. } if o == op))
        {
            return Ok(self.records[c.prepare].digest.clone());
        }
        self.reload_sealed()?;
        let out = self.build_fields(kind, fields)?;
        let change = Change::Entry {
            entry_id: entry_id.to_owned(),
            kind: kind.to_owned(),
            fields: out,
            op: op.map(str::to_owned),
            acceptance: None,
        };
        Ok(self.commit_change(change, "write")?.digest)
    }

    /// The SE-16 write path for one entry's fields: for model-written text the echo guard
    /// first, then the redactor last; a field over the inline limit becomes a side blob, which
    /// is written only after both have run (TS-7 round 11b).
    fn build_fields(
        &mut self,
        kind: &str,
        fields: &[(&str, &str)],
    ) -> Result<BTreeMap<String, Field>, Error> {
        let unsettled = if is_owner_send(kind) {
            Vec::new()
        } else {
            self.unsettled_owner_strings()?
        };
        let refs: Vec<&str> = unsettled.iter().map(String::as_str).collect();
        let mut out = BTreeMap::new();
        for (name, text) in fields {
            let guarded = if refs.is_empty() {
                (*text).to_owned()
            } else {
                crate::guard::guard(text, &refs).0
            };
            let clean = self.sealed.redact(&self.ctx.owner, name, &guarded)?;
            let field = if clean.len() > self.cfg.inline_max {
                Field::Blob {
                    blob: self.write_blob(clean.as_bytes())?,
                }
            } else {
                Field::Inline { text: clean }
            };
            out.insert((*name).to_owned(), field);
        }
        if out.values().any(|f| matches!(f, Field::Blob { .. })) {
            self.ctx.faults.hit("write.after_blob")?;
        }
        Ok(out)
    }

    /// Owner-controlled strings of this conversation still inside the CN-20 bound, as accepted
    /// (read from the journal's acceptance times, so the guard stays on through a restart). A
    /// string that cannot be read makes the guard fail closed.
    fn unsettled_owner_strings(&self) -> Result<Vec<String>, Error> {
        let now = self.ctx.clock.now();
        let mut out = Vec::new();
        for c in &self.committed {
            let Change::Entry { kind, fields, .. } = &c.change else {
                continue;
            };
            if !is_owner_send(kind) || now >= c.commit_secs + crate::guard::UNSETTLED_SECS {
                continue;
            }
            for f in fields.values() {
                let bytes = self
                    .field_bytes(f)
                    .map_err(|_| Error::RedactionFailed("echo-guard".into()))?;
                out.push(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        Ok(out)
    }

    /// Reloads the owner's sealed set from disk (the gateway and other bots' writers change it).
    pub(crate) fn reload_sealed(&mut self) -> Result<(), Error> {
        self.sealed = SealedSet::load(&self.host_dir, &self.ctx.owner)?;
        Ok(())
    }

    /// Accepts an owner send (GW-13): every owner-written string (the text and the rich body)
    /// is normalized to NFC, then callback material known to the sealed set is replaced, then
    /// the digest is computed over the whole send: principal, target bot, text, rich body,
    /// reply target and fork point (a part the send does not have adds nothing to the digest,
    /// so a text-only send keeps its earlier digest). A retained acceptance of the same nonce
    /// is answered again (also with a different digest when it is flagged); a new input passes
    /// the size admission and is appended as one prepare/commit pair holding the acceptance
    /// record, followed by its echo marker. The rich body is stored as an entry field, the
    /// reply target and the fork point in the acceptance record.
    ///
    /// Crash points: `send.after_prepare`, `send.after_commit`.
    ///
    /// # Errors
    ///
    /// [`Error::NonceReuse`], [`Error::ConversationTooLarge`], crash, I/O or redaction failure.
    pub fn accept_send(
        &mut self,
        nonce: &str,
        send: impl Into<SendBody>,
    ) -> Result<SendAccepted, Error> {
        let send: SendBody = send.into();
        self.reload_sealed()?;
        let (replaced, text_flagged) = self.normalize_owner_string("text", &send.text)?;
        let rich = send
            .rich_text
            .as_deref()
            .map(|r| self.normalize_owner_string("rich_text", r))
            .transpose()?;
        let flagged = text_flagged || rich.as_ref().is_some_and(|(_, f)| *f);
        let rich = rich.map(|(text, _)| text);
        let mut input = json!({
            "principal": self.cfg.principal,
            "target_bot": self.cfg.bot,
            "text": replaced,
        });
        if let Some(rich) = &rich {
            input["rich_text"] = json!(rich);
        }
        if let Some(reply_to) = &send.reply_to {
            input["reply_to"] = json!(reply_to.to_string());
        }
        if let Some(fork) = &send.fork {
            input["fork"] = json!({ "after": fork.after.to_string() });
        }
        let digest = sha256_hex(&serde_json::to_vec(&input)?);
        let retained = self.committed.iter().find_map(|c| match &c.change {
            Change::Entry {
                entry_id,
                acceptance: Some(a),
                ..
            } if a.nonce == nonce => Some((entry_id.clone(), a.clone())),
            _ => None,
        });
        if let Some((entry_id, a)) = retained {
            if a.digest != digest && !a.flagged {
                return Err(Error::NonceReuse);
            }
            return Ok(SendAccepted {
                acceptance_id: a.acceptance_id,
                entry_id,
                flagged: a.flagged,
                replayed: true,
            });
        }
        match self.admit_send() {
            Ok(()) => {}
            Err(Refusal::ConversationTooLarge { size, hard_limit }) => {
                return Err(Error::ConversationTooLarge { size, hard_limit });
            }
            // Not a dead end: nothing is recorded against the nonce, the caller may retry.
            Err(Refusal::SizeUnavailable { reason }) => {
                return Err(Error::Io(std::io::Error::other(reason)));
            }
        }
        let suffix = random_suffix()?;
        let acceptance = Acceptance {
            acceptance_id: format!("acc-{suffix}"),
            nonce: nonce.to_owned(),
            digest,
            flagged,
            reply_to: send.reply_to,
            fork: send.fork,
        };
        let entry_id = format!("send-{suffix}");
        let mut owner_fields = vec![("text", replaced.as_str())];
        if let Some(rich) = &rich {
            owner_fields.push(("rich_text", rich.as_str()));
        }
        let fields = self.build_fields("owner_send", &owner_fields)?;
        self.commit_change(
            Change::Entry {
                entry_id: entry_id.clone(),
                kind: "owner_send".into(),
                fields,
                op: None,
                acceptance: Some(acceptance.clone()),
            },
            "send",
        )?;
        self.ctx.faults.hit("send.after_commit")?;
        self.commit_change(
            Change::Echo {
                acceptance_id: acceptance.acceptance_id.clone(),
                entry_id: entry_id.clone(),
            },
            "echo",
        )?;
        Ok(SendAccepted {
            acceptance_id: acceptance.acceptance_id,
            entry_id,
            flagged,
            replayed: false,
        })
    }

    /// One owner-controlled string of a send: NFC, then the sealed set's replacements (GW-13
    /// round 6). The flag says a replacement was made.
    fn normalize_owner_string(&self, field: &str, text: &str) -> Result<(String, bool), Error> {
        let nfc: String = text.nfc().collect();
        let replaced = self.sealed.redact(&self.ctx.owner, field, &nfc)?;
        let flagged = replaced != nfc;
        Ok((replaced, flagged))
    }

    /// GW-13 recovery: every committed acceptance without its echo marker gets one.
    fn write_missing_echoes(&mut self) -> Result<(), Error> {
        let echoed: BTreeSet<String> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::Echo { acceptance_id, .. } => Some(acceptance_id.clone()),
                _ => None,
            })
            .collect();
        let missing: Vec<(String, String)> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::Entry {
                    entry_id,
                    acceptance: Some(a),
                    ..
                } if !echoed.contains(&a.acceptance_id) => {
                    Some((a.acceptance_id.clone(), entry_id.clone()))
                }
                _ => None,
            })
            .collect();
        for (acceptance_id, entry_id) in missing {
            self.commit_change(
                Change::Echo {
                    acceptance_id,
                    entry_id,
                },
                "echo",
            )?;
            self.report.events.push("echo-written".into());
        }
        Ok(())
    }

    /// Writes a side blob holding `payload` without redaction and without a prepare: the
    /// crash at TS-18 step 1 that leaves an orphan (a test helper for CN-20 fixtures, which
    /// model a value the guard did not recognise because it was not yet registered).
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn write_orphan_blob(&mut self, payload: &[u8]) -> Result<BlobRef, Error> {
        self.write_blob(payload)
    }

    /// Appends a prepare naming an existing blob as field `field` and stops before its commit
    /// (a crash between TS-18 steps 2 and 4). The store must then be reopened.
    ///
    /// # Errors
    ///
    /// Always [`Error::Crashed`] once the prepare is durable.
    pub fn prepare_only(
        &mut self,
        entry_id: &str,
        kind: &str,
        field: &str,
        blob: BlobRef,
    ) -> Result<(), Error> {
        let mut fields = BTreeMap::new();
        fields.insert(field.to_owned(), Field::Blob { blob });
        let change = Change::Entry {
            entry_id: entry_id.to_owned(),
            kind: kind.to_owned(),
            fields,
            op: None,
            acceptance: None,
        };
        self.append(Kind::Prepare, json!({ "change": change }), "write")?;
        Err(Error::Crashed("write.after_prepare".into()))
    }

    /// Appends an entry whose field is an existing blob (a committed record referencing it).
    ///
    /// # Errors
    ///
    /// Crash or I/O failure.
    pub fn append_blob_entry(
        &mut self,
        entry_id: &str,
        kind: &str,
        field: &str,
        blob: BlobRef,
    ) -> Result<String, Error> {
        let mut fields = BTreeMap::new();
        fields.insert(field.to_owned(), Field::Blob { blob });
        let change = Change::Entry {
            entry_id: entry_id.to_owned(),
            kind: kind.to_owned(),
            fields,
            op: None,
            acceptance: None,
        };
        Ok(self.commit_change(change, "write")?.digest)
    }

    /// Appends a compaction checkpoint covering the last committed record (TS-28). It names
    /// `root` and `blobs`; it releases nothing.
    ///
    /// # Errors
    ///
    /// Crash or I/O failure.
    pub fn checkpoint(&mut self, root: Option<&str>, blobs: &[&str]) -> Result<u64, Error> {
        let Some(last) = self.records.last() else {
            return Ok(0);
        };
        let (covers_seq, anchor_digest) = (last.seq, last.digest.clone());
        self.commit_change(
            Change::Checkpoint {
                covers_seq,
                anchor_digest,
                root: root.map(str::to_owned),
                blobs: blobs.iter().map(|b| (*b).to_owned()).collect(),
            },
            "checkpoint",
        )?;
        Ok(covers_seq)
    }

    // ---- TS-18 replay ---------------------------------------------------------------------

    fn holds_registered_value(&self, change: &Change) -> bool {
        change.blobs().iter().any(|b| {
            self.sealed.targeted(&b.addr)
                || self
                    .blobs
                    .read(&b.addr)
                    .is_ok_and(|bytes| !self.sealed.find(&self.ctx.owner, &bytes).is_empty())
        })
    }

    fn resolve_outstanding(&mut self) -> Result<(), Error> {
        let Some(i) = self.outstanding else {
            return Ok(());
        };
        let rec = self.records[i].clone();
        let change = body_change(&rec);
        let sealed_blob = change
            .as_ref()
            .is_some_and(|c| self.holds_registered_value(c));
        let complete = !sealed_blob
            && change
                .as_ref()
                .is_some_and(|c| c.blobs().iter().all(|b| self.blobs.intact(&b.addr)));
        if complete && !sealed_blob {
            self.commit_outstanding()?;
            self.report.rolled_forward.push(rec.id);
        } else {
            // Truncate back to the last valid commit, bytes preserved first (TS-16, TS-18;
            // CN-20 round 11b for a prepare naming a blob that holds a registered value).
            let reason = if sealed_blob {
                "sealed-value-prepare"
            } else {
                "incomplete-prepare"
            };
            let qid = self.preserve(reason, "replay", self.lines[i].as_bytes())?;
            self.report.quarantined.push(qid);
            self.records.truncate(i);
            self.lines.truncate(i);
            self.persist_lines()?;
            self.reindex();
            self.report.truncated.push(rec.id);
        }
        Ok(())
    }

    // ---- CN-20: registration, blob scan, corrections -----------------------------------

    fn referenced_blobs(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for c in &self.committed {
            for b in c.change.blobs() {
                out.insert(b.addr.clone());
            }
            if let Change::Checkpoint { root, blobs, .. } = &c.change {
                out.extend(root.iter().cloned());
                out.extend(blobs.iter().cloned());
            }
        }
        out
    }

    /// The CN-20 blob scan: every orphaned side blob holding a registered value is deleted;
    /// one whose deletion fails gets a deletion target. A blob any committed record references
    /// is preserved. Crash points: `scan.before_delete`, `scan.after_delete`.
    fn blob_scan(&mut self, ack: &mut RegistrationAck) -> Result<(), Error> {
        let referenced = self.referenced_blobs();
        for addr in self.blobs.list()? {
            if referenced.contains(&addr) || self.sealed.targeted(&addr) {
                continue;
            }
            let Ok(bytes) = self.blobs.read(&addr) else {
                continue;
            };
            let matches = self.sealed.find(&self.ctx.owner, &bytes);
            let Some(first) = matches.first() else {
                continue;
            };
            self.ctx.faults.hit("scan.before_delete")?;
            match self.blobs.delete(&addr) {
                Ok(()) => {
                    self.gc.pending.remove(&addr);
                    self.save_gc()?;
                    ack.blobs_deleted.push(addr);
                    self.ctx.faults.hit("scan.after_delete")?;
                }
                Err(_) => {
                    let receipt = self.receipt_of(&first.registration);
                    let now = self.ctx.clock.now();
                    self.sealed.targets.push(crate::DeletionTarget {
                        bot: self.cfg.bot.clone(),
                        addr: addr.clone(),
                        size: bytes.len() as u64,
                        registration: first.registration.clone(),
                        receipt,
                        quarantine_id: None,
                        notice_recorded: false,
                        attempts: 1,
                        next_retry: now.saturating_add(crate::sealed::retry_delay(1)),
                    });
                    self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                    ack.targets_recorded.push(addr);
                }
            }
        }
        Ok(())
    }

    fn receipt_of(&self, registration: &str) -> u64 {
        self.sealed.receipt_of(registration).unwrap_or(0)
    }

    /// One run of the CN-20 blob-cleanup timer (round 11c) over this bot's deletion targets,
    /// measured from each value's receipt time so a restart never extends a bound: before 1 h a
    /// due retry deletes the blob; from 1 h the blob is moved to an encrypted quarantine copy
    /// (the owner told once, recorded with the copy) and removed; from 24 h the copy and any
    /// orphan left are deleted outright. A target is removed once the blob and its copy are
    /// gone. Runs whether or not GC is enabled. Returns whether anything changed.
    ///
    /// Crash point: `cleanup.after_copy`.
    ///
    /// # Errors
    ///
    /// Crash, I/O, crypto or [`Error::SealedSetUnavailable`].
    pub fn cleanup_tick(&mut self) -> Result<bool, Error> {
        use crate::sealed::{HARD_CAP_SECS, NoticeKind, SOFT_BOUND_SECS, retry_delay};
        self.reload_sealed()?;
        let now = self.ctx.clock.now();
        let mut changed = false;
        let mut i = 0;
        while i < self.sealed.targets.len() {
            let t = self.sealed.targets[i].clone();
            if t.bot != self.cfg.bot {
                i += 1;
                continue;
            }
            let gone = if now >= t.receipt.saturating_add(HARD_CAP_SECS) {
                let copy_gone = t
                    .quarantine_id
                    .as_ref()
                    .is_none_or(|q| self.quarantine.delete(q).is_ok());
                let blob_gone = self.blobs.delete(&t.addr).is_ok();
                copy_gone && blob_gone
            } else if now >= t.receipt.saturating_add(SOFT_BOUND_SECS) {
                if t.quarantine_id.is_none() {
                    match self.blobs.read(&t.addr) {
                        Err(_) if !self.blobs.exists(&t.addr) => {
                            // Already removed: nothing left to preserve.
                            self.sealed.targets.remove(i);
                            self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                            changed = true;
                            continue;
                        }
                        Err(_) => {}
                        Ok(bytes) => {
                            let qid = format!("q-{}", random_suffix()?);
                            let item = Quarantine::item(
                                &qid,
                                &self.cfg.bot,
                                &t.registration,
                                now,
                                "cn20-blob-deadline",
                                &bytes,
                            );
                            // Fail closed: if the copy cannot be made, nothing is removed.
                            if self.quarantine.put(item, &bytes).is_ok() {
                                let tgt = &mut self.sealed.targets[i];
                                tgt.quarantine_id = Some(qid.clone());
                                // The owner is told once, recorded with the first copy (Q9).
                                let first_notice = !tgt.notice_recorded;
                                tgt.notice_recorded = true;
                                // The removal is due at once after the copy.
                                tgt.next_retry = now;
                                if first_notice {
                                    self.sealed.record_notice(
                                        NoticeKind::BlobQuarantined,
                                        &qid,
                                        now,
                                    );
                                }
                                self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                                changed = true;
                                self.ctx.faults.hit("cleanup.after_copy")?;
                            }
                        }
                    }
                }
                // Finish the move: the copy checked first, then the blob removed. A verified
                // copy is kept when the removal fails, and only the removal is retried, on the
                // cleanup timer (Q9, CT-68).
                if let Some(q) = self.sealed.targets[i].quarantine_id.clone()
                    && self.blobs.exists(&t.addr)
                    && now >= self.sealed.targets[i].next_retry
                {
                    if self.quarantine.verified(&q) {
                        if self.blobs.delete(&t.addr).is_ok() {
                            changed = true;
                        } else {
                            let tgt = &mut self.sealed.targets[i];
                            tgt.attempts += 1;
                            tgt.next_retry = now.saturating_add(retry_delay(tgt.attempts));
                            self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                        }
                    } else {
                        let _ = self.quarantine.delete(&q);
                        self.sealed.targets[i].quarantine_id = None;
                        self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                    }
                }
                false
            } else if now >= t.next_retry {
                if self.blobs.delete(&t.addr).is_ok() {
                    true
                } else {
                    let tgt = &mut self.sealed.targets[i];
                    tgt.attempts += 1;
                    tgt.next_retry = now.saturating_add(retry_delay(tgt.attempts));
                    self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                    false
                }
            } else {
                false
            };
            if gone {
                self.sealed.targets.remove(i);
                self.sealed.save(&self.host_dir, &self.ctx.owner)?;
                self.gc.pending.remove(&t.addr);
                self.save_gc()?;
                changed = true;
            } else {
                i += 1;
            }
        }
        Ok(changed)
    }

    /// Original bytes of one field of a committed entry (blob payloads read, never targeted).
    fn field_bytes(&self, f: &Field) -> Result<Vec<u8>, Error> {
        match f {
            Field::Inline { text } => Ok(text.as_bytes().to_vec()),
            Field::Blob { blob } => {
                if self.sealed.targeted(&blob.addr) {
                    return Err(Error::BlobWithheld(blob.addr.clone()));
                }
                self.read_blob(&blob.addr)
            }
        }
    }

    fn existing_edits(&self, entry_id: &str) -> Vec<Edit> {
        let mut out = Vec::new();
        for c in &self.committed {
            match &c.change {
                Change::Correction {
                    entry_id: e, edits, ..
                } if e == entry_id => {
                    out.extend(edits.iter().cloned());
                }
                Change::PendingCorrection { items, .. } => out.extend(
                    items
                        .iter()
                        .filter(|i| i.entry_id == entry_id)
                        .flat_map(|i| i.edits.iter().cloned()),
                ),
                _ => {}
            }
        }
        out
    }

    fn revision(&self, entry_id: &str) -> u64 {
        self.committed
            .iter()
            .filter(
                |c| matches!(&c.change, Change::Correction { entry_id: e, .. } if e == entry_id),
            )
            .count() as u64
    }

    fn append_correction(&mut self, item: &PendingItem) -> Result<(), Error> {
        let revision = self.revision(&item.entry_id) + 1;
        let change = Change::Correction {
            entry_id: item.entry_id.clone(),
            revision,
            edits: item.edits.clone(),
            bindings: item.bindings.clone(),
            provenance: Provenance::registration(&item.bindings.registration),
        };
        self.commit_change(change, "correction")?;
        Ok(())
    }

    /// Finishes every pending-correction record without a done marker, then appends a
    /// pending-correction record (with its corrections and done marker) for every covered
    /// entry committed at or after a sealed value's receipt whose form still holds it.
    fn correct(&mut self, only: Option<&str>, ack: &mut RegistrationAck) -> Result<(), Error> {
        // 1. Unfinished pending-correction records.
        let done: BTreeSet<String> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::DoneMarker { pending, .. } => Some(pending.clone()),
                _ => None,
            })
            .collect();
        let unfinished: Vec<(String, String, Vec<PendingItem>)> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::PendingCorrection {
                    registration,
                    items,
                    ..
                } if !done.contains(&self.records[c.prepare].id) => Some((
                    self.records[c.prepare].id.clone(),
                    registration.clone(),
                    items.clone(),
                )),
                _ => None,
            })
            .collect();
        for (pid, reg, items) in unfinished {
            self.finish_pending(&pid, &reg, &items, ack)?;
        }
        // 2. New matches.
        let mut by_reg: BTreeMap<String, Vec<PendingItem>> = BTreeMap::new();
        let entries: Vec<(usize, u64, Change)> = self
            .committed
            .iter()
            .filter(|c| matches!(c.change, Change::Entry { .. }))
            .map(|c| (c.prepare, c.commit_secs, c.change.clone()))
            .collect();
        for (prep, commit_secs, change) in entries {
            let Change::Entry {
                entry_id, fields, ..
            } = change
            else {
                continue;
            };
            let existing = self.existing_edits(&entry_id);
            let mut new: BTreeMap<String, Vec<Edit>> = BTreeMap::new();
            for (name, f) in &fields {
                let Ok(bytes) = self.field_bytes(f) else {
                    continue;
                };
                for m in self.sealed.find(&self.ctx.owner, &bytes) {
                    if only.is_some_and(|r| r != m.registration)
                        || commit_secs < self.receipt_of(&m.registration)
                    {
                        continue;
                    }
                    let covered = existing.iter().any(|e| {
                        e.field == *name
                            && e.offset <= m.offset
                            && m.offset + m.len <= e.offset + e.len
                    });
                    if !covered {
                        new.entry(m.registration.clone())
                            .or_default()
                            .push(m.into_edit(name));
                    }
                }
            }
            for (reg, edits) in new {
                by_reg.entry(reg.clone()).or_default().push(PendingItem {
                    entry_id: entry_id.clone(),
                    edits,
                    bindings: Bindings {
                        entry_id: entry_id.clone(),
                        entry_digest: self.records[prep].digest.clone(),
                        registration: reg,
                    },
                });
            }
        }
        for (reg, items) in by_reg {
            let p = self.commit_change(
                Change::PendingCorrection {
                    registration: reg.clone(),
                    items: items.clone(),
                    provenance: Provenance::registration(&reg),
                },
                "pending",
            )?;
            ack.pending_records += 1;
            self.ctx.faults.hit("reg.after_pending")?;
            self.finish_pending(&p.id, &reg, &items, ack)?;
        }
        Ok(())
    }

    fn finish_pending(
        &mut self,
        pid: &str,
        reg: &str,
        items: &[PendingItem],
        ack: &mut RegistrationAck,
    ) -> Result<(), Error> {
        for item in items {
            let has = self.committed.iter().any(|c| {
                matches!(&c.change, Change::Correction { entry_id, bindings, .. }
                    if *entry_id == item.entry_id && bindings.registration == reg)
            });
            if !has {
                self.append_correction(item)?;
                ack.corrections += 1;
            }
        }
        self.commit_change(
            Change::DoneMarker {
                pending: pid.to_owned(),
                registration: reg.to_owned(),
                provenance: Provenance::registration(reg),
            },
            "done",
        )?;
        Ok(())
    }

    /// A matcher registration arrives (CN-20): the sealed set is updated and saved, the blob
    /// scan runs, then the pending-correction record, corrections and done marker are
    /// appended. The returned acknowledgement is given only after all of that is durable.
    ///
    /// Crash points: `reg.after_set`, `scan.before_delete`, `scan.after_delete`,
    /// `reg.after_scan`, `reg.after_pending`.
    ///
    /// # Errors
    ///
    /// Crash, I/O or crypto failure.
    pub fn register(
        &mut self,
        registration: &str,
        receipt: u64,
        values: &[RegValue],
    ) -> Result<RegistrationAck, Error> {
        self.reload_sealed()?;
        self.sealed
            .add(&self.ctx.owner, registration, receipt, values);
        self.sealed.save(&self.host_dir, &self.ctx.owner)?;
        self.ctx.faults.hit("reg.after_set")?;
        let mut ack = RegistrationAck {
            registration: registration.to_owned(),
            ..RegistrationAck::default()
        };
        self.registration_scan(&mut ack)?;
        self.ctx.faults.hit("reg.after_scan")?;
        self.registration_corrections(registration, &mut ack)?;
        Ok(ack)
    }

    /// The blob scan of a registration, run by the gateway over every bot of the owner.
    pub(crate) fn registration_scan(&mut self, ack: &mut RegistrationAck) -> Result<(), Error> {
        self.reload_sealed()?;
        self.blob_scan(ack)
    }

    /// The pending-correction append, corrections and done marker of a registration in this
    /// bot's journal.
    pub(crate) fn registration_corrections(
        &mut self,
        registration: &str,
        ack: &mut RegistrationAck,
    ) -> Result<(), Error> {
        self.reload_sealed()?;
        self.correct(Some(registration), ack)
    }

    /// The bot id.
    #[must_use]
    pub fn bot(&self) -> &str {
        &self.cfg.bot
    }

    /// The gateway's sealed-set update for a registration that arrives while this bot's
    /// writer is down: only the set is changed (durably); the blob scan and the corrections run
    /// in the restart check when the writer opens.
    ///
    /// # Errors
    ///
    /// I/O, crypto, or [`Error::SealedSetUnavailable`].
    pub fn register_sealed_only(
        host_dir: &Path,
        owner: &OwnerKey,
        registration: &str,
        receipt: u64,
        values: &[RegValue],
    ) -> Result<(), Error> {
        let mut set = SealedSet::load(host_dir, owner)?;
        set.add(owner, registration, receipt, values);
        set.save(host_dir, owner)
    }

    fn restart_check(&mut self) -> Result<(), Error> {
        let mut ack = RegistrationAck::default();
        self.blob_scan(&mut ack)?;
        self.correct(None, &mut ack)
    }

    /// Ends sealed-set entries whose 24 h window has passed (CN-21), except those with a
    /// pending deletion target. Returns how many left.
    ///
    /// # Errors
    ///
    /// I/O or crypto failure.
    pub fn expire_matcher(&mut self) -> Result<usize, Error> {
        self.reload_sealed()?;
        let n = self.sealed.expire(self.ctx.clock.now());
        self.sealed.save(&self.host_dir, &self.ctx.owner)?;
        Ok(n)
    }

    // ---- reads --------------------------------------------------------------------------

    /// Reads a committed entry in corrected form (CN-20 reader). An edit whose bindings do not
    /// match the entry withholds it.
    ///
    /// # Errors
    ///
    /// [`Error::NoEntry`], [`Error::RedactionFailed`], [`Error::BlobWithheld`] or
    /// [`Error::BlobMissing`].
    pub fn read_entry(&self, entry_id: &str) -> Result<ReadEntry, Error> {
        let Some(c) = self
            .committed
            .iter()
            .find(|c| matches!(&c.change, Change::Entry { entry_id: e, .. } if e == entry_id))
        else {
            return Err(Error::NoEntry(entry_id.to_owned()));
        };
        let Change::Entry { kind, fields, .. } = &c.change else {
            return Err(Error::NoEntry(entry_id.to_owned()));
        };
        let digest = &self.records[c.prepare].digest;
        let mut edits: Vec<Edit> = Vec::new();
        for k in &self.committed {
            if let Change::Correction {
                entry_id: e,
                edits: es,
                bindings,
                ..
            } = &k.change
                && e == entry_id
            {
                if bindings.entry_id != *entry_id || bindings.entry_digest != *digest {
                    return Err(Error::RedactionFailed(entry_id.to_owned()));
                }
                edits.extend(es.iter().cloned());
            }
        }
        let mut out = BTreeMap::new();
        for (name, f) in fields {
            let bytes = self.field_bytes(f)?;
            let mine: Vec<&Edit> = edits.iter().filter(|e| e.field == *name).collect();
            let text = apply_edits(&bytes, &mine)
                .ok_or_else(|| Error::RedactionFailed(entry_id.to_owned()))?;
            out.insert(name.clone(), text);
        }
        Ok(ReadEntry {
            kind: kind.clone(),
            revision: self.revision(entry_id),
            fields: out,
        })
    }

    /// The transcript echo of an acceptance, derived on read from the acceptance record's
    /// entry in its current (corrected) form; never a separately stored copy (GW-13, CT-30).
    ///
    /// # Errors
    ///
    /// [`Error::NoEntry`] when no echo marker or acceptance exists, or a read error.
    pub fn read_echo(&self, acceptance_id: &str) -> Result<ReadEntry, Error> {
        let entry_id = self
            .committed
            .iter()
            .find_map(|c| match &c.change {
                Change::Echo {
                    acceptance_id: a,
                    entry_id,
                } if a == acceptance_id => Some(entry_id.clone()),
                _ => None,
            })
            .ok_or_else(|| Error::NoEntry(acceptance_id.to_owned()))?;
        self.read_entry(&entry_id)
    }

    /// Replays the event stream from a retained cursor: one event per committed change whose
    /// commit sequence is above `cursor`, in order, entries in their current (corrected) form
    /// (TS-20: highest revision wins), so a resumed subscriber is gapless and never receives an
    /// original that a committed correction supersedes.
    ///
    /// # Errors
    ///
    /// A read error (fail closed: a withheld entry stops the replay);
    /// [`Error::CursorArchived`] for a cursor inside an archived segment (below the anchor
    /// checkpoint of the latest prune): the subscriber resyncs from the anchor (CT-67).
    pub fn events_since(&self, cursor: u64) -> Result<Vec<Event>, Error> {
        if let Some(anchor_seq) = self.archive.anchor_seq()
            && cursor < anchor_seq
        {
            return Err(Error::CursorArchived { anchor_seq });
        }
        let mut out = Vec::new();
        for c in self.committed.iter().filter(|c| c.commit_seq > cursor) {
            let (kind, entry_id, read) = match &c.change {
                Change::Entry { entry_id, .. } => {
                    ("entry".to_owned(), Some(entry_id.clone()), true)
                }
                Change::Correction { entry_id, .. } => {
                    ("entry-updated".to_owned(), Some(entry_id.clone()), true)
                }
                Change::Echo { entry_id, .. } => ("echo".to_owned(), Some(entry_id.clone()), true),
                other => (
                    serde_json::to_value(other)?
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("system")
                        .to_owned(),
                    None,
                    false,
                ),
            };
            let (revision, fields) = match (&entry_id, read) {
                (Some(id), true) => {
                    let r = self.read_entry(id)?;
                    (r.revision, r.fields)
                }
                _ => (0, BTreeMap::new()),
            };
            out.push(Event {
                seq: c.commit_seq,
                kind,
                entry_id,
                revision,
                fields,
            });
        }
        Ok(out)
    }

    /// The texts a model-context build of this conversation is given: every entry in its
    /// corrected form, owner sends included (through the reader, never the original).
    ///
    /// # Errors
    ///
    /// A read error (fail closed).
    pub fn model_context(&self) -> Result<Vec<String>, Error> {
        let mut out = Vec::new();
        for id in self.entry_ids() {
            out.extend(self.read_entry(&id)?.fields.into_values());
        }
        Ok(out)
    }

    /// The conversation's taint time for the paging index (PG-13): the earliest acceptance
    /// time of an owner send named by a pending-correction record, if any.
    #[must_use]
    pub fn taint_since(&self) -> Option<u64> {
        let named: BTreeSet<&str> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::PendingCorrection { items, .. } => Some(items),
                _ => None,
            })
            .flatten()
            .map(|i| i.entry_id.as_str())
            .collect();
        self.committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::Entry { entry_id, kind, .. }
                    if is_owner_send(kind) && named.contains(entry_id.as_str()) =>
                {
                    Some(c.commit_secs)
                }
                _ => None,
            })
            .min()
    }

    /// Every committed change at or below W, in commit order, with its commit time and the
    /// digest of its prepare record. The paging index reads the journal only through this
    /// view and [`BotStore::read_entry`] (PG-2). The views borrow from the store.
    pub fn commits(&self) -> impl DoubleEndedIterator<Item = CommitView<'_>> + ExactSizeIterator {
        self.commits_from(0)
    }

    /// The committed changes whose commit sequence is above `after`, in commit order. The
    /// first one is found by binary search (the commit sequence rises along the list), so a
    /// reader that keeps a cursor does not walk the history it has already seen.
    pub fn commits_after(
        &self,
        after: u64,
    ) -> impl DoubleEndedIterator<Item = CommitView<'_>> + ExactSizeIterator {
        let start = self.committed.partition_point(|c| c.commit_seq <= after);
        self.commits_from(start)
    }

    fn commits_from(
        &self,
        start: usize,
    ) -> impl DoubleEndedIterator<Item = CommitView<'_>> + ExactSizeIterator {
        self.committed[start..].iter().map(|c| {
            let prepare = &self.records[c.prepare];
            CommitView {
                commit_seq: c.commit_seq,
                commit_secs: c.commit_secs,
                record_id: &prepare.id,
                digest: &prepare.digest,
                commit_digest: &self.records[c.commit].digest,
                change: &c.change,
            }
        })
    }

    /// Whether the record at `seq` with `digest` lies on the current chain (PG-24).
    #[must_use]
    pub fn on_chain(&self, seq: u64, digest: &str) -> bool {
        seq == 0 && digest.is_empty()
            || self
                .records
                .iter()
                .any(|r| r.seq == seq && r.digest == digest)
    }

    /// Runs the redactor (the owner's sealed set, read fresh from disk) over `text` as the
    /// last transform (SE-16, SE-23). Fails closed.
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`] or [`Error::RedactionFailed`].
    pub fn redact(&self, field: &str, text: &str) -> Result<String, Error> {
        self.redactor().redact(field, text)
    }

    /// A handle on the owner's redactor that outlives and does not borrow this store: the
    /// host gives it to the paths that persist or publish text outside the journal (the
    /// outbox, the event hub, spill files) so they redact with the same sealed set.
    #[must_use]
    pub fn redactor(&self) -> StoreRedactor {
        StoreRedactor::new(&self.host_dir, self.ctx.owner.clone())
    }

    /// The secret-registry revision (ME-25 term, PG-6): a digest of the sorted registration
    /// ids in the sealed set. It names registrations, never values.
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`].
    pub fn registry_revision(&self) -> Result<String, Error> {
        let set = SealedSet::load(&self.host_dir, &self.ctx.owner)?;
        let ids: BTreeSet<&str> = set
            .entries
            .iter()
            .map(|e| e.registration.as_str())
            .collect();
        Ok(sha256_hex(
            ids.into_iter().collect::<Vec<_>>().join("\n").as_bytes(),
        ))
    }

    /// Whether the CN-20 restart check of the sealed set has run to completion since this
    /// store was opened (PG-12 condition 3).
    #[must_use]
    pub fn restart_check_done(&self) -> bool {
        self.report.events.iter().any(|e| e == "restart-check")
    }

    /// Appends a router system record: an IR-11 usage record, an IR-13 locality record, or a
    /// locality-unavailable or locality-served outage record (PG-33, PG-34, Q12). These are
    /// the host's records; the paging index never calls this.
    ///
    /// Crash points: `system.after_prepare`, `system.torn`.
    ///
    /// # Errors
    ///
    /// [`Error::NotSystemRecord`] for any other change kind, or an outage record naming
    /// another bot; crash or I/O failure.
    pub fn append_system(&mut self, change: Change) -> Result<String, Error> {
        match &change {
            Change::Usage { .. } | Change::Locality { .. } => {}
            Change::LocalityUnavailable { bot, .. } | Change::LocalityServed { bot, .. }
                if *bot == self.cfg.bot => {}
            _ => return Err(Error::NotSystemRecord),
        }
        Ok(self.commit_change(change, "system")?.digest)
    }

    /// Entry ids of committed entries, in journal order (the TS-20 projection key set).
    #[must_use]
    pub fn entry_ids(&self) -> Vec<String> {
        self.committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::Entry { entry_id, .. } => Some(entry_id.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether a locality outage of `role` is open: the latest unavailable or served record
    /// of that role is the unavailable one (Q12). Reads the committed changes in place; no
    /// copy of the history is made.
    #[must_use]
    pub fn locality_outage_open(&self, role: &str) -> bool {
        use bot_proto::locality::{OutageMark, outage_open};
        outage_open(self.committed.iter().filter_map(|c| match &c.change {
            Change::LocalityUnavailable { role: r, .. } if r == role => {
                Some(OutageMark::Unavailable)
            }
            Change::LocalityServed { role: r, .. } if r == role => Some(OutageMark::Served),
            _ => None,
        }))
    }

    /// Committed changes in order.
    #[must_use]
    pub fn changes(&self) -> Vec<Change> {
        self.committed.iter().map(|c| c.change.clone()).collect()
    }

    /// The commit watermark W (TS-27).
    #[must_use]
    pub fn watermark(&self) -> u64 {
        match self.outstanding {
            Some(i) => self.records[i].seq - 1,
            None => self.records.last().map_or(0, |r| r.seq),
        }
    }

    /// The journal records.
    #[must_use]
    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// The journal file's bytes.
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn journal_bytes(&self) -> Result<Vec<u8>, Error> {
        let p = self.journal_path();
        Ok(if p.exists() { fs::read(p)? } else { Vec::new() })
    }

    /// What recovery did on open.
    #[must_use]
    pub fn report(&self) -> &RecoveryReport {
        &self.report
    }

    /// The blob store.
    #[must_use]
    pub fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    /// The quarantine.
    #[must_use]
    pub fn quarantine(&self) -> &Quarantine {
        &self.quarantine
    }

    /// The sealed set.
    #[must_use]
    pub fn sealed(&self) -> &SealedSet {
        &self.sealed
    }

    /// The quarantine listing (by id only).
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn quarantine_list(&self) -> Result<Vec<ListedItem>, Error> {
        self.quarantine.list()
    }

    // ---- size, GC, salvage --------------------------------------------------------------

    /// Admission check for a send (TS-9 v1: measured before acceptance).
    ///
    /// # Errors
    ///
    /// [`Refusal::ConversationTooLarge`] above the hard limit; [`Refusal::SizeUnavailable`]
    /// when the size could not be measured (not a verdict on the size: nothing is recorded
    /// against the send and it may be retried).
    pub fn admit_send(&self) -> Result<(), Refusal> {
        let size = self.size_bytes().map_err(|e| Refusal::SizeUnavailable {
            reason: e.to_string(),
        })?;
        if size > self.cfg.hard_limit {
            Err(Refusal::ConversationTooLarge {
                size,
                hard_limit: self.cfg.hard_limit,
            })
        } else {
            Ok(())
        }
    }

    /// The conversation size of TS-9: the blob store plus the live write-ahead log (the
    /// journal file). The prune archive does not count.
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn size_bytes(&self) -> Result<u64, Error> {
        let journal = match fs::metadata(self.journal_path()) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        Ok(self.blobs.total_size()?.saturating_add(journal))
    }

    /// Sets the soft and hard size limits (TS-9: settings can override both).
    pub fn set_limits(&mut self, soft_limit: u64, hard_limit: u64) {
        self.cfg.soft_limit = soft_limit;
        self.cfg.hard_limit = hard_limit;
    }

    /// One GC run (TS-21, TS-28): protects every blob any committed record references
    /// (checkpoints release nothing), the outstanding prepare's blobs and pending writes in
    /// their grace, never touches a blob with a CN-20 deletion target, marks before it sweeps,
    /// and deletes an unreachable blob only after its grace, counted from the mark that first
    /// found it unreachable.
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn gc(&mut self) -> Result<GcOutcome, Error> {
        let now = self.ctx.clock.now();
        if self.cfg.gc == GcSwitch::Off {
            return Ok(GcOutcome::Skipped {
                reason: "disabled".into(),
            });
        }
        if self
            .gc
            .last_run
            .is_some_and(|t| now < t + self.cfg.gc_interval_secs)
        {
            return Ok(GcOutcome::Skipped {
                reason: "interval".into(),
            });
        }
        // The soft limit measures what the store holds on disk: blobs and the live journal.
        if self.size_bytes()? <= self.cfg.soft_limit {
            return Ok(GcOutcome::Skipped {
                reason: "below-soft-limit".into(),
            });
        }
        let mut protected = self.referenced_blobs();
        if let Some(i) = self.outstanding
            && let Some(c) = body_change(&self.records[i])
        {
            protected.extend(c.blobs().into_iter().map(|b| b.addr.clone()));
        }
        let (mut deleted, mut deleted_bytes, mut live, mut live_bytes) = (Vec::new(), 0, 0, 0);
        for addr in self.blobs.list()? {
            if self.sealed.targeted(&addr) {
                continue;
            }
            let size = fs::metadata(self.dir.join("blobs").join(&addr))?.len();
            let pending = self
                .gc
                .pending
                .get(&addr)
                .is_some_and(|t| now < t + self.cfg.grace_secs);
            if protected.contains(&addr) || pending {
                self.gc.first_unreachable.remove(&addr);
                live += 1;
                live_bytes += size;
                continue;
            }
            let first = *self.gc.first_unreachable.entry(addr.clone()).or_insert(now);
            if now >= first + self.cfg.grace_secs {
                if let Err(e) = self.blobs.delete(&addr) {
                    self.gc.last_run = Some(now);
                    self.save_gc()?;
                    return Ok(GcOutcome::Failed {
                        reason: e.to_string(),
                    });
                }
                self.gc.first_unreachable.remove(&addr);
                self.gc.pending.remove(&addr);
                deleted.push(addr);
                deleted_bytes += size;
            } else {
                live += 1;
                live_bytes += size;
            }
        }
        self.gc.last_run = Some(now);
        self.save_gc()?;
        Ok(GcOutcome::Collected {
            deleted,
            deleted_bytes,
            live,
            live_bytes,
        })
    }

    /// Validated salvage over the journal (TS-17, TS-26): digest, signature, link, sequence,
    /// unique record id, and every referenced blob present and matching its address, except
    /// one a committed checkpoint covers (counted as a tolerance).
    #[must_use]
    pub fn salvage(&self) -> SalvageReport {
        let mut rep = SalvageReport::default();
        let mut ids = BTreeSet::new();
        let checkpoints: Vec<u64> = self
            .committed
            .iter()
            .filter_map(|c| match c.change {
                Change::Checkpoint { covers_seq, .. } => Some(covers_seq),
                _ => None,
            })
            .collect();
        for (i, r) in self.records.iter().enumerate() {
            let fail = |why: String| Some((i, why));
            let verdict = if let Err(e) = r.check(&self.ctx.registry) {
                fail(format!("{e:?}"))
            } else if r.seq != i as u64 + 1
                || r.prev_digest
                    != (if i == 0 {
                        GENESIS_DIGEST
                    } else {
                        self.records[i - 1].digest.as_str()
                    })
            {
                fail("link".into())
            } else if !ids.insert(r.id.clone()) {
                fail("duplicate-id".into())
            } else {
                let missing = body_change(r)
                    .map(|c| {
                        c.blobs()
                            .iter()
                            .filter(|b| !self.blob_intact(&b.addr))
                            .count()
                    })
                    .unwrap_or(0);
                if missing > 0 && checkpoints.iter().any(|&c| c >= r.seq) {
                    rep.missing_blob_tolerances += missing;
                    None
                } else if missing > 0 {
                    fail("missing-blob".into())
                } else {
                    None
                }
            };
            if let Some(rej) = verdict {
                rep.rejected = Some(rej);
                return rep;
            }
            rep.valid = i + 1;
        }
        rep
    }

    /// Paths of every file this store and its host directory hold (for disk-scan fixtures).
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn all_files(&self) -> Result<Vec<PathBuf>, Error> {
        fn walk(d: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
            for e in fs::read_dir(d)? {
                let p = e?.path();
                if p.is_dir() {
                    walk(&p, out)?;
                } else {
                    out.push(p);
                }
            }
            Ok(())
        }
        let mut out = Vec::new();
        walk(&self.host_dir, &mut out)?;
        Ok(out)
    }
}

#[cfg(test)]
mod sync_tests {
    //! First-creation directory syncs (review 2026-12-11, item 7). Each test runs on its own
    //! thread, so the per-thread sync counters are exact.

    use super::*;
    use crate::{Clock, HostKey, KeyRegistry, OwnerKey};

    fn open(host: &Path) -> BotStore {
        let key = HostKey::generate("sync-test-key");
        let mut registry = KeyRegistry::default();
        registry.trust("owner-test", &key);
        let ctx = HostContext {
            clock: Clock::at(1_800_000_000),
            faults: crate::Faults::default(),
            key,
            registry,
            owner: OwnerKey::generate(),
            fencing_token: 1,
        };
        BotStore::open(host, StoreConfig::new("owner-test", "bot-test"), ctx).expect("open")
    }

    /// Opening a new store syncs the directories it creates; the first append syncs the
    /// directory that now holds `journal.jsonl`, later appends do not.
    /// Planted defect: no sync after the journal file is created.
    #[test]
    fn journal_creation_syncs_its_directory_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before_open = crate::durable::dir_syncs();
        let mut s = open(dir.path());
        assert!(
            crate::durable::dir_syncs() >= before_open + 2,
            "the bot and blob directories are synced on creation"
        );
        let before = crate::durable::dir_syncs();
        s.accept_send("n-1", "hello").expect("first send");
        let first = crate::durable::dir_syncs() - before;
        assert!(first >= 1, "journal.jsonl creation is synced: {first}");
        // The file exists now: a further send creates nothing, so syncs nothing.
        let before = crate::durable::dir_syncs();
        s.accept_send("n-2", "again").expect("second send");
        assert_eq!(crate::durable::dir_syncs(), before);
    }
}

/// The owner's redactor as a free-standing handle (SE-16): it reads the sealed set from the
/// host directory on each use, so a registration made after the handle was created applies to
/// the next call. It holds the owner key, so it never prints.
#[derive(Debug, Clone)]
pub struct StoreRedactor {
    host_dir: std::path::PathBuf,
    owner: OwnerKey,
}

impl StoreRedactor {
    /// A redactor over the sealed set in `host_dir`, opened with `owner`.
    #[must_use]
    pub fn new(host_dir: &Path, owner: OwnerKey) -> Self {
        Self {
            host_dir: host_dir.to_path_buf(),
            owner,
        }
    }

    /// Replaces every registered value in `text`, in every encoded form the sealed set knows.
    /// Fails closed.
    ///
    /// # Errors
    ///
    /// [`Error::SealedSetUnavailable`] or [`Error::RedactionFailed`].
    pub fn redact(&self, field: &str, text: &str) -> Result<String, Error> {
        SealedSet::load(&self.host_dir, &self.owner)?.redact(&self.owner, field, text)
    }
}
