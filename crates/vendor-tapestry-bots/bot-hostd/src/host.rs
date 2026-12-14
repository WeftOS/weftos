//! The assembled host: start-up (lock, journals, ledger, grants), the command loop, and the
//! turn worker that runs each accepted send to a terminal outcome.
//!
//! One thread owns every piece of state. Transport threads hand it request lines over a
//! channel ([`Request`]); between requests it runs queued turns, and while a turn streams it
//! keeps serving requests, so an owner message for the same bot supersedes the running turn
//! (TR-20).
//!
//! A turn is one logical work per accepted send (work id `turn-<entry id>`). Each pass runs
//! attempts through the retry loop (TR-8, TR-8a, TR-24), checkpoints the produced text, and
//! delivers it as an intent, perform, outcome operation on the bot's outbox (TR-27, TR-30).
//! The completion table decides what follows (TR-2, TR-21): settle, one redrive pass, the
//! unanswered notice or the failure notice. Every step is a journal record, so a restart
//! resumes the work from what is durable: a delivery intent is reconciled by lookup, a
//! checkpoint is delivered without calling the model again (TR-8f), and a settled work is
//! never run twice.
//!
//! A restart follows the TR-29 owner-turn row (owner ruling 2026-12-11). After a crash an
//! interrupted turn with a later accepted input is carried into that input's turn; with none it
//! is report and stop: the owner gets an interrupted notice, nothing runs, and the owner's
//! recovery send (TR-9) continues it from its checkpoint once. An upgrade or quiesce restart
//! (declared by the `restart-cause` marker) continues it. A delivery already on its way is
//! looked up first and never decided about (TR-27).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use bot_core::completion::{self, Class, Ending, FollowUp, Obligation, Redriven, Silence, Stop};
use bot_core::control::{Arrival, Effect, Running, arrival_effect};
use bot_core::epoch::Writer;
use bot_core::ports::{MessageRole, ModelRequest, PromptMessage, StreamEvent, StreamPoll, Trust};
use bot_core::redacted::Redacted;
use bot_core::retry::{
    AttemptFailure, BackoffWait, Eligibility, RetryDecision, RetryLoop, SeededJitter, WaitPoll,
    policy_for,
};
use bot_host::commands::{
    Answer, AwaitState, CommandError, Commands, HostServices, NodeReport, Probe, ProbeAnswer,
    ProbeReason, ServiceError,
};
use bot_host::events::{EventHub, JsonRedactor, ReplayWindow};
use bot_host::journal_adapter::{JournalStores, SETTLED_KIND as SETTLED_ENTRY_KIND};
use bot_host::ledger::{
    AcceptStore, Ledger, LedgerConfig, LedgerState, RecoveryDecision, RecoveryView, Reply,
    Retained, SendOutcome, TurnFate, recovery_decision,
};
use bot_host::lock::{HostLock, ProcessIdentity, ProcessTable, SystemProcesses, Takeover};
use bot_host::roster::{Roster, RosterError, RosterReport, check as check_roster};
use bot_host::runs::{
    CLASS_CANCELLED, CLASS_CANCELLED_BEFORE_RUN, Terminal, work_id as run_work_id,
};
use bot_host::transport::{Grant, Grants, Restriction, Scope, TokenRef};
use bot_journal::{BotStore, Change, Field, HostContext, HostKeys, KeyRegistry, StoreRedactor};
use bot_proto::directory::{AgentPurpose, AgentSummary};
use bot_proto::entry::{EntryPage, TranscriptQuery};
use bot_proto::ids::{
    AcceptanceId, AgentId, AttemptId, EntryId, OperationId, PrincipalId, TimestampMs, TurnId,
};
use bot_proto::journal::{OperationKind, OperationResult};
use bot_proto::lane::{Lane, RequestSource};
use bot_runner::driver::{
    ATTEMPT_KIND, Attempt, CHECKPOINT_KIND, Operation, Performed, Reconciled, read_intents,
    reconcile, standing,
};
use bot_runner::lookup::{FingerprintTool, IntentState, Reconciliation, fingerprint};
use bot_runner::recovery as tr29;
use bot_transcript::adapter::StoreJournal;
use bot_transcript::redact::HostRedactor;
use serde_json::Value;

use crate::config::Config;
use crate::crash::{
    CrashPoints, DELIVERY_AFTER_OUTCOME, SEND_AFTER_ACCEPT, SETTLE_BEFORE_RECORD,
    TURN_AFTER_ATTEMPT_START, TURN_AFTER_CHECKPOINT, TURN_MID_STREAM,
};
use crate::model::{Models, Pass, now};
use crate::outbox::Outbox;
use crate::pump::Pushers;
use crate::server::{Feed, Sink};
use crate::wire;

mod control;
mod events;
mod notices;

/// The entry kind of a pass's completion decision.
pub const DECISION_KIND: &str = "turn_decision";
/// The entry kind of a work's settle record: the work is never run again.
pub const SETTLED_KIND: &str = SETTLED_ENTRY_KIND;
/// The entry kind of a bot's delivery on the transcript (GW-18, TS-2).
pub const DELIVERY_ENTRY_KIND: &str = "delivery";
/// The checkpoint field holding a pass's produced text.
pub const REPLY_FIELD: &str = "reply";
/// The text of the unanswered notice (TR-2).
pub const UNANSWERED_NOTICE: &str = "The bot ended this turn without answering.";
/// The text of the failure notice (TR-21 row 4).
pub const FAILURE_NOTICE: &str = "The bot could not finish this turn.";
/// The interrupted notice of a crash restart (TR-29): the turn is stopped and reported, and
/// no checkpoint exists to resume from.
pub const INTERRUPTED_NOTICE: &str = "This turn was interrupted by a restart before it finished.";
/// The interrupted notice when a checkpoint exists: it carries the resume affordance (TR-9).
pub const INTERRUPTED_RESUMABLE_NOTICE: &str = "This turn was interrupted by a restart before it finished. Send a resume for it to continue from where it stopped.";

/// How long the idle loop waits for a request.
const IDLE_WAIT: Duration = Duration::from_millis(100);
/// Capability tokens issued at start are valid this long.
const TOKEN_LIFETIME_MS: u64 = 365 * 24 * 3_600 * 1_000;

/// One request line from a transport thread, and where its reply line goes.
#[derive(Debug)]
pub struct Request {
    /// The request line.
    pub line: String,
    /// The reply channel.
    pub reply: Sender<String>,
    /// The connection's write side, for a subscribe that asks to be pushed events.
    pub events: Sink,
}

/// A fatal host failure.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// An I/O failure.
    #[error("i/o: {0}")]
    Io(#[from] io::Error),
    /// The single-host lock was refused (GW-10).
    #[error("single-host lock: {0}")]
    Lock(#[from] bot_host::lock::LockError),
    /// A journal store failed.
    #[error("journal: {0}")]
    Store(#[from] bot_journal::Error),
    /// The turn driver failed.
    #[error("turn driver: {0}")]
    Driver(String),
    /// An id was not valid.
    #[error("id: {0}")]
    Id(#[from] bot_proto::ids::IdError),
    /// A bot's store is missing.
    #[error("no store for bot {0}")]
    NoStore(AgentId),
    /// The ledger could not open.
    #[error("ledger: {0}")]
    Ledger(String),
    /// The roster is torn, unsigned or broken, or a bot's journal could not be verified
    /// against it (TS-11). Nothing was changed; the start stops.
    #[error("{0}")]
    Roster(#[from] RosterError),
    /// The key file is missing although the journals already hold data signed under it;
    /// minting new keys would make every journal unreadable.
    #[error("key file missing but journal data exists: restore the key file")]
    KeysMissing,
}

fn driver(e: impl std::fmt::Display) -> HostError {
    HostError::Driver(e.to_string())
}

/// The host services the command surface reads.
#[derive(Debug, Clone)]
struct Services {
    owner: PrincipalId,
    cos: AgentId,
    bots: BTreeSet<AgentId>,
    queued: BTreeMap<AgentId, usize>,
    /// What became of each accepted input's turn, for the recovery send (TR-9).
    fates: BTreeMap<AcceptanceId, (AgentId, TurnFate)>,
    /// Stopped turns that a later input of the same conversation has been accepted after.
    later: BTreeSet<AcceptanceId>,
}

impl Services {
    fn new(cfg: &Config) -> Self {
        Self {
            owner: cfg.owner.clone(),
            cos: cfg.cos.clone(),
            bots: cfg.bots.iter().cloned().collect(),
            queued: BTreeMap::new(),
            fates: BTreeMap::new(),
            later: BTreeSet::new(),
        }
    }

    /// Records the fate of `acceptance`'s turn. An owner resume is final: once a turn was
    /// continued its fate stays "continued", so a second recovery send starts nothing.
    fn set_fate(&mut self, acceptance: &AcceptanceId, bot: &AgentId, fate: TurnFate) {
        match self.fates.get_mut(acceptance) {
            Some((_, TurnFate::Continued { .. })) => {}
            Some(slot) => *slot = (bot.clone(), fate),
            None => {
                self.fates.insert(acceptance.clone(), (bot.clone(), fate));
            }
        }
    }

    /// An input of `bot`'s conversation was accepted: every stopped turn before it is no longer
    /// resumable (TR-9: no later accepted input).
    fn input_accepted(&mut self, bot: &AgentId) {
        let stopped: Vec<_> = self
            .fates
            .iter()
            .filter(|(_, (b, fate))| b == bot && matches!(fate, TurnFate::ReportAndStop { .. }))
            .map(|(a, _)| a.clone())
            .collect();
        self.later.extend(stopped);
    }
}

impl RecoveryView for Services {
    fn conversation_of(&self, acceptance: &AcceptanceId) -> Option<AgentId> {
        self.fates.get(acceptance).map(|(bot, _)| bot.clone())
    }

    fn fate(&self, acceptance: &AcceptanceId) -> TurnFate {
        self.fates
            .get(acceptance)
            .map_or(TurnFate::Live, |(_, fate)| fate.clone())
    }

    fn later_input_accepted(&self, acceptance: &AcceptanceId) -> bool {
        self.later.contains(acceptance)
    }
}

impl HostServices for Services {
    fn cos(&self) -> AgentId {
        self.cos.clone()
    }

    fn directory(&self) -> Vec<AgentSummary> {
        self.bots
            .iter()
            .map(|bot| {
                AgentSummary::new(
                    bot.clone(),
                    self.owner.clone(),
                    bot.as_str().to_owned(),
                    "",
                    AgentPurpose::General,
                )
            })
            .collect()
    }

    fn owns(&self, bot: &AgentId) -> bool {
        self.bots.contains(bot)
    }

    fn lane_depth(&self, bot: &AgentId, lane: Lane) -> usize {
        match lane {
            Lane::User => self.queued.get(bot).copied().unwrap_or(0),
            _ => 0,
        }
    }

    fn report(&self, _bot: &AgentId) -> Option<NodeReport> {
        None
    }

    fn transcript(&self, _query: &TranscriptQuery) -> Result<EntryPage, ServiceError> {
        // The N11 projection is not served by this host yet (progress file, requests).
        Err(ServiceError::NotFound)
    }

    fn probe(&self, _probe: Probe, now: TimestampMs) -> ProbeAnswer {
        ProbeAnswer {
            unavailable: Some(ProbeReason::NotConfigured),
            checked_at: now,
        }
    }

    fn recovery(&self, bot: &AgentId, acceptance: &AcceptanceId) -> RecoveryDecision {
        recovery_decision(bot, acceptance, self)
    }
}

type Cmds = Commands<JournalStores, Services, JsonRedactor<HostRedactor>>;

/// One accepted send to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    bot: AgentId,
    entry: EntryId,
    acceptance: AcceptanceId,
    text: String,
}

impl Work {
    /// The logical work id.
    #[must_use]
    pub fn id(&self) -> String {
        work_id(&self.entry)
    }
}

/// The logical work id of the owner send `entry`.
#[must_use]
pub fn work_id(entry: &EntryId) -> String {
    run_work_id(entry)
}

/// The work id of pass work `pw` (a pass work id is the work id, a redrive or notice suffix
/// after it).
fn work_of(pw: &str) -> String {
    pw.split('~').next().unwrap_or(pw).to_owned()
}

fn pass_work(work: &str, pass: Pass) -> String {
    match pass {
        Pass::First => work.to_owned(),
        Pass::Redrive => format!("{work}~redrive"),
    }
}

/// One committed entry, with its inline fields.
/// One committed entry as the host reads it: borrowed from the store, inline fields only.
struct Seen<'a> {
    entry_id: &'a str,
    kind: &'a str,
    fields: BTreeMap<&'a str, &'a str>,
}

fn seen(store: &BotStore) -> impl DoubleEndedIterator<Item = Seen<'_>> {
    store.commits().filter_map(|c| match c.change {
        Change::Entry {
            entry_id,
            kind,
            fields,
            ..
        } => Some(Seen {
            entry_id,
            kind,
            fields: fields
                .iter()
                .filter_map(|(k, v)| match v {
                    Field::Inline { text } => Some((k.as_str(), text.as_str())),
                    Field::Blob { .. } => None,
                })
                .collect(),
        }),
        _ => None,
    })
}

fn field<'a>(s: &Seen<'a>, name: &str) -> Option<&'a str> {
    s.fields.get(name).copied()
}

/// Runs `f` on `bot`'s store wrapped as the journal port, then puts the store back.
fn with_journal<T>(
    commands: &mut Cmds,
    clock: &bot_journal::Clock,
    owner: &PrincipalId,
    bot: &AgentId,
    f: impl FnOnce(&mut StoreJournal) -> T,
) -> Result<T, HostError> {
    clock.set(now().0 / 1_000);
    let stores = commands.ledger_mut().store_mut();
    let store = stores
        .take(bot)
        .ok_or_else(|| HostError::NoStore(bot.clone()))?;
    let mut journal = StoreJournal::new(store, owner.clone(), bot.clone()).map_err(driver)?;
    let out = f(&mut journal);
    stores.insert(bot.clone(), journal.into_store());
    // Whatever `f` wrote is now committed: publish its transcript changes (GW-18).
    commands.publish_transcript(bot, now()).map_err(driver)?;
    Ok(out)
}

/// How one pass ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PassEnd {
    stop: Stop,
    accepted: u32,
    tool_calls: u32,
}

/// What a pass came to: an ending, or a supersede by the named newer work.
enum PassOutcome {
    Ended(PassEnd),
    Superseded(String),
    /// The pass's delivery has no known outcome and could not be looked up (TR-30): nothing
    /// is retried and the owner is told the outcome is unknown.
    DeliveryUnknown,
    /// A delivery lookup could not answer yet; look again at the next start.
    DeliveryPending,
    /// The owner cancelled the running turn (GW-19): nothing is delivered and the work settles
    /// `cancelled`.
    Cancelled,
}

/// What recovery decided for one accepted, unsettled work.
enum Recovery {
    /// Run it (first attempt, continue, or a delivery to finish).
    Run,
    /// Report and stop: told to the owner, nothing runs. `resumable` when the owner can
    /// resume it from a checkpoint (TR-9).
    Stopped { resumable: bool },
    /// Carried into a later input's turn and settled superseded.
    Carried,
}

/// The earliest later accepted input of the same conversation.
struct Later {
    acceptance: AcceptanceId,
    work: String,
    /// Whether that later input already settled.
    settled: bool,
}

/// Whether resuming a recorded delivery may perform it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Perform {
    /// Look up and record only; a delivery found not performed is reported, not performed.
    Never,
    /// A delivery found not performed is performed once more under its operation id (TR-30).
    IfNotFound,
}

/// What resuming a recorded delivery found.
enum Resumed {
    /// The destination does not have it: it never ran. Only reported under
    /// [`Perform::Never`].
    NotFound,
    /// The delivery is settled; the count is the number it accepted.
    Done(u32),
    /// Its outcome is recorded unknown, or a late answer attached to the unknown record. It is
    /// never performed again and never redriven (TR-30).
    Unknown,
    /// The lookup did not answer yet.
    Pending,
}

/// The assembled host.
pub struct Host {
    cfg: Config,
    commands: Cmds,
    clock: bot_journal::Clock,
    models: Models,
    crash: CrashPoints,
    queue: VecDeque<Work>,
    settled: BTreeSet<String>,
    /// Turns left in report and stop, by acceptance: what an owner resume continues (TR-9).
    stopped: BTreeMap<AcceptanceId, Work>,
    carried: BTreeMap<AgentId, Vec<String>>,
    /// Await calls held until their run ends: the reply channel of each (GW-19).
    waiters: BTreeMap<AcceptanceId, Vec<Sender<String>>>,
    /// The owner's redactor: every text the host persists or delivers passes it first.
    redactor: HostRedactor,
    rx: Receiver<Request>,
    jitter: SeededJitter,
    idle_logged: bool,
    /// The connections the event stream is pushed to.
    pushers: Pushers<Feed>,
    /// The version of the newest `agent_state` event (the hub keeps the highest per bot).
    state_version: u64,
    _lock: HostLock,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("queued", &self.queue.len())
            .field("settled", &self.settled.len())
            .finish_non_exhaustive()
    }
}

fn identity() -> ProcessIdentity {
    let pid = std::process::id();
    SystemProcesses.identity(pid).unwrap_or(ProcessIdentity {
        pid,
        start_time: String::new(),
        command: "bot-hostd".to_owned(),
    })
}

/// The published conformance keys (owner key from the all-0x02 seed, signing key from the
/// published all-0x01 seed). Anyone can forge signatures with them: only a test passes them to
/// [`Host::start_with_keys`]; [`Host::start`] never calls this.
#[must_use]
pub fn conformance_test_keys() -> HostKeys {
    HostKeys::new(
        bot_journal::OwnerKey::from_test_seed([0x02; 32]),
        bot_journal::HostKey::from_test_seed("hostd-conformance-test-key", [0x01; 32]),
    )
}

/// Loads the owner and host signing keys from the key file, creating it on the first start.
/// A missing key file next to existing journal data is refused: new keys could not verify or
/// open what the old ones wrote.
fn load_keys(cfg: &Config) -> Result<HostKeys, HostError> {
    let path = cfg.key_path();
    // The signed roster counts as data too: new keys could not verify it.
    if !path.exists() && (journals_hold_data(&cfg.journal_dir()) || cfg.roster_path().exists()) {
        return Err(HostError::KeysMissing);
    }
    let keys = HostKeys::load_or_create(&path)?;
    crate::log(&format!("keys loaded id={}", keys.host.id()));
    Ok(keys)
}

/// Whether any bot journal or the sealed set already has content.
fn journals_hold_data(journal_dir: &std::path::Path) -> bool {
    if journal_dir.join("sealed-set.bin").exists() {
        return true;
    }

    fs::read_dir(journal_dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|e| fs::metadata(e.path().join("journal.jsonl")).is_ok_and(|m| m.len() > 0))
    })
}

/// Logs what the roster check did; the recovery counter is the number diagnostics read.
fn log_roster(report: &RosterReport) {
    let names = |bots: &[AgentId]| {
        bots.iter()
            .map(AgentId::as_str)
            .collect::<Vec<_>>()
            .join(",")
    };
    for (what, bots) in [
        ("created", &report.created),
        ("adopted", &report.adopted),
        ("rebuilt", &report.rebuilt),
        ("quarantined", &report.quarantined),
        ("removed", &report.removed),
    ] {
        if !bots.is_empty() {
            crate::log(&format!("roster-{what} bots={}", names(bots)));
        }
    }
    crate::log(&format!("roster recoveries={}", report.recoveries()));
}

/// The bot an accepted send acts for. The command layer requires `acting_bot` on every
/// envelope before it accepts a send, so a body without one here is a host bug: fail closed
/// rather than guess a bot.
fn accepted_bot(body: &Value) -> Result<AgentId, HostError> {
    let name = body
        .get("acting_bot")
        .and_then(Value::as_str)
        .ok_or_else(|| HostError::Driver("an accepted send carries no acting_bot".to_owned()))?;
    Ok(AgentId::new(name)?)
}

/// A fresh random capability token, read from the system's random source.
fn random_token() -> io::Result<String> {
    let mut bytes = [0u8; 24];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().fold(String::with_capacity(48), |mut out, b| {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
        out
    }))
}

/// Reads the persisted ledger state. A file that does not parse is renamed to
/// `ledger-state.json.corrupt` (kept for inspection) and the second value is `true`, so the
/// caller starts a fresh state and records the corrupt reset instead of refusing to start.
fn load_ledger_state(cfg: &Config) -> Result<(LedgerState, bool), HostError> {
    let path = cfg.ledger_state_path();
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((LedgerState::new(), false)),
        Err(e) => return Err(e.into()),
    };
    match serde_json::from_slice(&bytes) {
        Ok(state) => Ok((state, false)),
        Err(e) => {
            crate::log(&format!(
                "ledger-state unreadable ({e}); starting a new epoch"
            ));
            let mut kept = path.clone().into_os_string();
            kept.push(".corrupt");
            bot_journal::rename_synced(&path, Path::new(&kept))?;
            Ok((LedgerState::new(), true))
        }
    }
}

/// Writes `text` to `path` readable by the owner only.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    bot_journal::rename_synced(&tmp, path).map_err(io::Error::other)
}

impl Host {
    /// Starts the host: takes the single-host lock (GW-10), opens every bot's journal (which
    /// recovers it, TS-18), opens the ledger over them (GW-5), issues the owner token, and
    /// queues every accepted send that has not settled.
    ///
    /// # Errors
    ///
    /// The [`HostError`] that stopped the start.
    pub fn start(
        cfg: Config,
        crash: CrashPoints,
        rx: Receiver<Request>,
    ) -> Result<Self, HostError> {
        let lock = Self::take_lock(&cfg)?;
        let keys = load_keys(&cfg)?;
        Self::assemble(cfg, crash, rx, lock, keys)
    }

    /// [`Host::start`] with keys the caller supplies instead of the key file.
    ///
    /// # Errors
    ///
    /// The [`HostError`] that stopped the start.
    pub fn start_with_keys(
        cfg: Config,
        crash: CrashPoints,
        rx: Receiver<Request>,
        keys: HostKeys,
    ) -> Result<Self, HostError> {
        let lock = Self::take_lock(&cfg)?;
        Self::assemble(cfg, crash, rx, lock, keys)
    }

    /// Whether the data directory already holds writes made under an earlier fence token.
    fn has_earlier_writes(cfg: &Config) -> bool {
        journals_hold_data(&cfg.journal_dir()) || cfg.roster_path().exists()
    }

    fn take_lock(cfg: &Config) -> Result<HostLock, HostError> {
        fs::create_dir_all(&cfg.data_dir)?;
        let (lock, how) = HostLock::acquire(
            &cfg.lock_path(),
            identity(),
            &mut SystemProcesses,
            &Takeover::default(),
            thread::sleep,
        )?;
        crate::log(&format!("lock {how:?}"));
        Ok(lock)
    }

    fn assemble(
        cfg: Config,
        crash: CrashPoints,
        rx: Receiver<Request>,
        lock: HostLock,
        keys: HostKeys,
    ) -> Result<Self, HostError> {
        let HostKeys { owner, host: key } = keys;
        let mut registry = KeyRegistry::default();
        registry.trust(cfg.owner.as_str(), &key);
        let clock = bot_journal::Clock::at(now().0 / 1_000);
        // The writer fence: this host's token is the next one in the data directory, claimed
        // now that the single-host lock is held. A missing or damaged file stops the start.
        let fence_file = cfg.fence_path();
        let fencing_token = bot_journal::claim_fence(
            &fence_file,
            bot_journal::PriorWrites::found(Self::has_earlier_writes(&cfg)),
        )?;
        crate::log(&format!("writer fence token {fencing_token}"));
        let ctx = HostContext {
            clock: clock.clone(),
            faults: bot_journal::Faults::default(),
            key,
            registry,
            owner,
            fencing_token,
        };
        // TS-11: the signed roster is checked against the bot directories before any bot runs.
        let mut roster = Roster::open(&cfg.roster_path(), &ctx.registry, &cfg.owner)?;
        let journal_dir = cfg.journal_dir();
        let checked = check_roster(
            &mut roster,
            &journal_dir,
            &cfg.bots,
            &ctx.key,
            now(),
            &mut |bot| {
                BotStore::open(
                    &journal_dir,
                    bot_journal::StoreConfig {
                        fence_file: Some(fence_file.clone()),
                        ..bot_journal::StoreConfig::new(cfg.owner.as_str(), bot.as_str())
                    },
                    ctx.clone(),
                )
            },
        )?;
        log_roster(&checked.report);
        let quarantined = checked.report.quarantined.clone();
        let mut stores = JournalStores::new();
        // H-9: a transcript row left out of a read or an event is logged, one line per drop.
        stores.on_dropped_row(|d| {
            crate::log(&format!(
                "transcript-row-dropped bot={} entry={} kind={} seq={}",
                d.bot, d.entry, d.kind, d.seq.0
            ));
        });
        for (bot, store) in checked.stores {
            stores.insert(bot, store);
        }
        let (state, corrupt) = load_ledger_state(&cfg)?;
        let ledger_cfg = LedgerConfig::new(cfg.owner.clone(), cfg.bots.iter().cloned())
            .with_clock_skew_ms(cfg.ledger.clock_skew_ms)
            .map_err(|e| HostError::Ledger(e.to_string()))?;
        let mut ledger = Ledger::open(ledger_cfg, stores, state)
            .map_err(|e| HostError::Ledger(e.to_string()))?;
        if corrupt {
            // GW-5: the state file was unreadable. Start at the next ledger epoch with the
            // corrupt-reset time recorded; the journals themselves are untouched.
            ledger.record_corrupt_reset(now());
            let bytes = serde_json::to_vec(ledger.state()).map_err(io::Error::other)?;
            bot_journal::write_synced_replace(
                &cfg.ledger_state_path().with_extension("tmp"),
                &cfg.ledger_state_path(),
                &bytes,
            )?;
        }

        let token = random_token()?;
        let mut grants = Grants::new();
        grants.issue(
            TokenRef::new(token.clone()),
            Grant {
                principal: cfg.owner.clone(),
                scopes: Scope::ALL.iter().copied().collect(),
                restriction: Restriction::AllOwned,
                expires_at: now().plus(bot_proto::ids::DurationMs(TOKEN_LIFETIME_MS)),
            },
        );
        write_private(&cfg.token_path(), &token)?;

        let redactor = HostRedactor::new(StoreRedactor::new(&journal_dir, ctx.owner.clone()));
        let services = Services::new(&cfg);
        let commands = Commands::new(
            cfg.owner.clone(),
            grants,
            ledger,
            services,
            // Subscription ids carry the start time: the hub is in memory, so a restart must
            // not reissue an id a client still holds.
            EventHub::new(ReplayWindow::default(), JsonRedactor::new(redactor.clone()))
                .with_epoch(&format!("{:x}", now().0)),
        );
        let pump = crate::pump::PumpConfig::from(&cfg.events);
        let models = match (cfg.gateway(), &cfg.roles) {
            (Some(addr), Some(roles)) => Models::Gateway {
                addr,
                roles: roles.clone(),
            },
            _ => Models::Script,
        };
        let mut host = Self {
            cfg,
            commands,
            clock,
            models,
            crash,
            queue: VecDeque::new(),
            settled: BTreeSet::new(),
            stopped: BTreeMap::new(),
            carried: BTreeMap::new(),
            waiters: BTreeMap::new(),
            redactor,
            rx,
            jitter: SeededJitter::new(now().0),
            idle_logged: false,
            pushers: Pushers::new(pump),
            state_version: 0,
            _lock: lock,
        };
        host.post_data_missing_notices(&quarantined)?;
        host.recover()?;
        Ok(host)
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    fn store(&self, bot: &AgentId) -> Result<&BotStore, HostError> {
        self.commands
            .ledger()
            .store()
            .get(bot)
            .ok_or_else(|| HostError::NoStore(bot.clone()))
    }

    /// Rebuilds the settled set and the fate of every accepted input, and applies the TR-29
    /// recovery rule to each accepted, unsettled one, oldest first.
    fn recover(&mut self) -> Result<(), HostError> {
        self.commands.restore_runs().map_err(driver)?;
        let mut classes = BTreeMap::new();
        for bot in self.cfg.bots.clone() {
            let settled: Vec<(String, String)> = seen(self.store(&bot)?)
                .filter(|s| s.kind == SETTLED_KIND)
                .filter_map(|s| {
                    let w = field(&s, "work")?;
                    Some((w.to_owned(), field(&s, "class").unwrap_or("").to_owned()))
                })
                .collect();
            for (w, class) in settled {
                self.settled.insert(w.clone());
                classes.insert(w, class);
            }
        }
        let accepted: Vec<(AgentId, AcceptanceId, EntryId)> = self
            .commands
            .ledger()
            .store()
            .retained_all()
            .map_err(driver)?
            .into_iter()
            .filter_map(|row| match row.retained {
                Retained::Accepted {
                    acceptance_id,
                    entry_id,
                    ..
                } => Some((row.bot, acceptance_id, entry_id)),
                _ => None,
            })
            .collect();
        let cause = self.take_restart_cause();
        for (i, (bot, acceptance, entry)) in accepted.iter().enumerate() {
            let id = work_id(entry);
            let later = accepted[i + 1..]
                .iter()
                .find(|(b, ..)| b == bot)
                .map(|(_, acc, e)| Later {
                    acceptance: acc.clone(),
                    work: work_id(e),
                    settled: self.settled.contains(&work_id(e)),
                });
            if let Some(attempt) = self.owner_resumed_attempt(bot, &id)? {
                self.commands.services_mut().set_fate(
                    acceptance,
                    bot,
                    TurnFate::Continued { attempt },
                );
            }
            if self.settled.contains(&id) {
                let fate = fate_of_class(classes.get(&id).map_or("", String::as_str));
                self.commands.services_mut().set_fate(acceptance, bot, fate);
                continue;
            }
            let work = Work {
                bot: bot.clone(),
                entry: entry.clone(),
                acceptance: acceptance.clone(),
                text: self.input_text(bot, entry)?,
            };
            self.commands
                .services_mut()
                .set_fate(acceptance, bot, TurnFate::Live);
            match self.recover_work(&work, later.as_ref(), cause)? {
                Recovery::Run => self.enqueue(work),
                Recovery::Stopped { resumable } => {
                    let services = self.commands.services_mut();
                    services.set_fate(
                        acceptance,
                        bot,
                        TurnFate::ReportAndStop {
                            checkpoint: resumable,
                        },
                    );
                    if later.is_some() {
                        services.later.insert(acceptance.clone());
                    }
                    self.commands.runs_mut().set_stopped(acceptance);
                    self.stopped.insert(acceptance.clone(), work);
                }
                Recovery::Carried => {
                    self.commands
                        .services_mut()
                        .set_fate(acceptance, bot, TurnFate::Carried);
                }
            }
        }
        self.publish_transcripts()?;
        crate::log(&format!(
            "recovered settled={} queued={} stopped={}",
            self.settled.len(),
            self.queue.len(),
            self.stopped.len()
        ));
        Ok(())
    }

    /// Why this start follows an interruption: a crash unless the operator left the restart
    /// cause marker (`restart-cause`: `upgrade` or `quiesce`) before stopping the host. The
    /// marker is consumed here, so it describes exactly one restart.
    fn take_restart_cause(&self) -> tr29::Cause {
        let path = self.cfg.restart_cause_path();
        let cause = match fs::read_to_string(&path).as_deref().map(str::trim) {
            Ok("upgrade") => tr29::Cause::Upgrade,
            Ok("quiesce") => tr29::Cause::Quiesce,
            _ => tr29::Cause::Crash,
        };
        // A marker that cannot be removed would describe the next restart too; a failed
        // removal is therefore logged and the start goes on as a crash restart next time.
        if path.exists()
            && let Err(e) = fs::remove_file(&path)
        {
            crate::log(&format!("restart-cause marker not removed: {e}"));
        }
        cause
    }

    /// The attempt an owner resume (TR-9) started for `work`, if one was recorded.
    fn owner_resumed_attempt(
        &self,
        bot: &AgentId,
        work: &str,
    ) -> Result<Option<AttemptId>, HostError> {
        Ok(self
            .recovery_decisions(bot, work)?
            .into_iter()
            .rev()
            .find(|d| d.cause == tr29::Cause::OwnerResume.tag() && d.new_attempt.is_some())
            .and_then(|d| d.new_attempt))
    }

    /// Applies the TR-29 recovery rule to one accepted, unsettled work found at start. A work
    /// that never started an attempt is a first attempt. Otherwise one decision record is
    /// written per interrupted attempt and a later restart reads it back. After a crash an
    /// owner turn with no later accepted input is report and stop: the owner is told, nothing
    /// runs, and an owner resume (TR-9) may continue it from its checkpoint. With a later
    /// input it is carried into that input's turn. An upgrade or quiesce restart continues.
    fn recover_work(
        &mut self,
        work: &Work,
        later: Option<&Later>,
        cause: tr29::Cause,
    ) -> Result<Recovery, HostError> {
        let id = work.id();
        let attempts = self.attempts_of(&work.bot, &id)?;
        let Some((pw, interrupted)) = attempts.last().cloned() else {
            return Ok(Recovery::Run);
        };
        let interrupted = AttemptId::new(interrupted)?;
        let prior = self.recovery_decisions(&work.bot, &id)?;
        let outcome = match prior.iter().rev().find(|d| d.interrupted == interrupted) {
            Some(read_back) => read_back.outcome.clone(),
            None => {
                // Reconcile first (TR-27, TR-29): a delivery already on its way is looked up,
                // never decided about. Only a delivery that was never performed falls to
                // the table.
                match self.resume_delivery(work, &pw, Perform::Never, None)? {
                    None | Some(Resumed::NotFound) => {}
                    Some(_) => return Ok(Recovery::Run),
                }
                self.decide_recovery(work, &pw, &interrupted, &prior, cause, later)?
            }
        };
        if outcome == tr29::Outcome::ReportAndStop.tag() {
            let resumable = self.resumable(work, &pw, &prior)?;
            crate::log(&format!(
                "recovery-stop work={id} interrupted={interrupted} resumable={resumable}"
            ));
            let notice = if resumable {
                INTERRUPTED_RESUMABLE_NOTICE
            } else if self.recovery_attempts(&prior) >= tr29::RECOVERY_BOUND {
                FAILURE_NOTICE
            } else {
                INTERRUPTED_NOTICE
            };
            self.deliver_notice(work, notice)?;
            return Ok(Recovery::Stopped { resumable });
        }
        let carried = tr29::Outcome::Carried {
            into: work.acceptance.clone(),
        };
        if outcome == carried.tag() {
            if let Some(later) = later {
                self.carry(work, &pw, later)?;
                return Ok(Recovery::Carried);
            }
            // A carried decision names a later input; without one nothing can be carried.
            return Ok(Recovery::Stopped { resumable: false });
        }
        Ok(Recovery::Run)
    }

    /// How many attempts recovery has started for a work, from its decisions.
    fn recovery_attempts(&self, prior: &[tr29::Decision]) -> u32 {
        prior
            .iter()
            .filter(|d| d.new_attempt.is_some())
            .count()
            .try_into()
            .unwrap_or(u32::MAX)
    }

    /// Whether a stopped work can be resumed (TR-9): its checkpoint exists, the recovery bound
    /// is not used up, and no owner resume was recorded for it before.
    fn resumable(
        &self,
        work: &Work,
        pw: &str,
        prior: &[tr29::Decision],
    ) -> Result<bool, HostError> {
        let (_, checkpointed) = self.pass_facts(&work.bot, pw)?;
        let resumed = prior
            .iter()
            .any(|d| d.cause == tr29::Cause::OwnerResume.tag());
        Ok(checkpointed.is_some()
            && !resumed
            && self.recovery_attempts(prior) < tr29::RECOVERY_BOUND)
    }

    /// Carries an interrupted owner turn into the later input's turn (TR-29, supersede row):
    /// one continuation record, the request handed to the receiving turn, the work settled
    /// superseded. A later input that already settled has nothing left to receive it.
    fn carry(&mut self, work: &Work, pw: &str, later: &Later) -> Result<(), HostError> {
        let checkpoint = seen(self.store(&work.bot)?)
            .rfind(|s| s.kind == CHECKPOINT_KIND && field(s, "work") == Some(pw))
            .map(|s| EntryId::new(s.entry_id))
            .transpose()?;
        let writer = self.writer(&work.bot);
        let (carried, into) = (work.acceptance.clone(), later.acceptance.clone());
        self.journal(&work.bot, |j| {
            tr29::record_continuation(j, &writer, &carried, &into, checkpoint.as_ref())
        })?
        .map_err(driver)?;
        if !later.settled {
            self.carried
                .entry(work.bot.clone())
                .or_default()
                .push(work.text.clone());
        }
        crate::log(&format!("carried work={} into={}", work.id(), later.work));
        self.settle(work, "superseded", Some(&later.work))
    }

    /// Decides and records TR-29 for `interrupted`; returns the outcome tag. The work is an
    /// owner 1:1 turn: the table's row for it is the one that applies.
    fn decide_recovery(
        &mut self,
        work: &Work,
        pw: &str,
        interrupted: &AttemptId,
        prior: &[tr29::Decision],
        cause: tr29::Cause,
        later: Option<&Later>,
    ) -> Result<String, HostError> {
        let (attempts, checkpointed) = self.pass_facts(&work.bot, pw)?;
        let outcome = tr29::decide(&tr29::Situation {
            work: tr29::WorkType::OwnerTurn,
            cause,
            checkpoint: if checkpointed.is_some() {
                tr29::Checkpoint::Present
            } else {
                tr29::Checkpoint::Missing
            },
            later_owner_input: later.map(|l| l.acceptance.clone()),
            recovery_attempts: self.recovery_attempts(prior),
        });
        self.record_recovery(work, pw, interrupted, cause, &outcome, attempts)
    }

    /// Writes the one recovery decision of (work, interrupted attempt) and returns its
    /// outcome tag (a decision already recorded for it is read back, not replaced).
    fn record_recovery(
        &mut self,
        work: &Work,
        pw: &str,
        interrupted: &AttemptId,
        cause: tr29::Cause,
        outcome: &tr29::Outcome,
        attempts: u32,
    ) -> Result<String, HostError> {
        let new_attempt = if outcome.starts_attempt() {
            Some(AttemptId::new(format!(
                "{pw}-a{}",
                attempts.saturating_add(1)
            ))?)
        } else {
            None
        };
        let decision = tr29::Decision {
            work: work.id(),
            interrupted: interrupted.clone(),
            cause: cause.tag().to_owned(),
            outcome: outcome.tag().to_owned(),
            new_attempt,
        };
        let writer = self.writer(&work.bot);
        let recorded = self
            .journal(&work.bot, |j| tr29::record_decision(j, &writer, decision))?
            .map_err(driver)?;
        Ok(match recorded {
            tr29::Recorded::Fresh(d) | tr29::Recorded::Existing(d) => d.outcome,
        })
    }

    /// The owner's resume of a stopped turn (TR-9): one recovery decision (cause owner
    /// resume) that replaces the report-and-stop decision once, then the turn continues from
    /// its checkpoint under a new attempt and delivers once.
    fn resume(&mut self, acceptance: &AcceptanceId) -> Result<(), HostError> {
        let Some(work) = self.stopped.get(acceptance).cloned() else {
            return Ok(());
        };
        let id = work.id();
        let attempts = self.attempts_of(&work.bot, &id)?;
        let Some((pw, interrupted)) = attempts.last().cloned() else {
            return Ok(());
        };
        let interrupted = AttemptId::new(interrupted)?;
        let prior = self.recovery_decisions(&work.bot, &id)?;
        let (started, checkpointed) = self.pass_facts(&work.bot, &pw)?;
        let outcome = tr29::decide(&tr29::Situation {
            work: tr29::WorkType::OwnerTurn,
            cause: tr29::Cause::OwnerResume,
            checkpoint: if checkpointed.is_some() {
                tr29::Checkpoint::Present
            } else {
                tr29::Checkpoint::Missing
            },
            later_owner_input: None,
            recovery_attempts: self.recovery_attempts(&prior),
        });
        let tag = self.record_recovery(
            &work,
            &pw,
            &interrupted,
            tr29::Cause::OwnerResume,
            &outcome,
            started,
        )?;
        if tag != tr29::Outcome::Continue.tag() {
            crate::log(&format!("resume-refused work={id} outcome={tag}"));
            return Ok(());
        }
        let attempt = self.owner_resumed_attempt(&work.bot, &id)?;
        if let Some(attempt) = attempt {
            self.commands.services_mut().set_fate(
                acceptance,
                &work.bot,
                TurnFate::Continued { attempt },
            );
        }
        self.stopped.remove(acceptance);
        self.commands.runs_mut().set_queued(acceptance);
        crate::log(&format!("resume work={id}"));
        self.enqueue(work);
        Ok(())
    }

    /// Every attempt started for `work` over both passes, oldest first, as (pass work id,
    /// attempt id).
    fn attempts_of(&self, bot: &AgentId, work: &str) -> Result<Vec<(String, String)>, HostError> {
        let redrive = pass_work(work, Pass::Redrive);
        Ok(seen(self.store(bot)?)
            .filter(|s| s.kind == ATTEMPT_KIND)
            .filter_map(|s| {
                let pw = field(&s, "work")?;
                (pw == work || pw == redrive)
                    .then(|| Some((pw.to_owned(), field(&s, "attempt")?.to_owned())))?
            })
            .collect())
    }

    /// The recovery decisions recorded for `work`, oldest first.
    fn recovery_decisions(
        &self,
        bot: &AgentId,
        work: &str,
    ) -> Result<Vec<tr29::Decision>, HostError> {
        Ok(seen(self.store(bot)?)
            .filter(|s| s.kind == tr29::DECISION_KIND && field(s, "work") == Some(work))
            .filter_map(|s| {
                Some(tr29::Decision {
                    work: work.to_owned(),
                    interrupted: AttemptId::new(field(&s, "interrupted")?).ok()?,
                    cause: field(&s, "cause")?.to_owned(),
                    outcome: field(&s, "outcome")?.to_owned(),
                    new_attempt: field(&s, "new_attempt").and_then(|a| AttemptId::new(a).ok()),
                })
            })
            .collect())
    }

    fn input_text(&self, bot: &AgentId, entry: &EntryId) -> Result<String, HostError> {
        let read = self.store(bot)?.read_entry(entry.as_str())?;
        Ok(read.fields.get("text").cloned().unwrap_or_default())
    }

    fn enqueue(&mut self, work: Work) {
        *self
            .commands
            .services_mut()
            .queued
            .entry(work.bot.clone())
            .or_insert(0) += 1;
        self.queue.push_back(work);
    }

    fn dequeue(&mut self) -> Option<Work> {
        let work = self.queue.pop_front()?;
        if let Some(n) = self.commands.services_mut().queued.get_mut(&work.bot) {
            *n = n.saturating_sub(1);
        }
        Some(work)
    }

    /// Runs the host until every transport thread has gone.
    ///
    /// # Errors
    ///
    /// A fatal [`HostError`].
    pub fn run(mut self) -> Result<(), HostError> {
        loop {
            self.pump(None)?;
            if let Some(work) = self.dequeue() {
                self.idle_logged = false;
                self.run_work(work)?;
                continue;
            }
            if !self.idle_logged {
                crate::log(&format!(
                    "idle settled={} stopped={}",
                    self.settled.len(),
                    self.stopped.len()
                ));
                self.idle_logged = true;
            }
            match self.rx.recv_timeout(IDLE_WAIT) {
                Ok(req) => {
                    self.handle(req)?;
                }
                Err(RecvTimeoutError::Timeout) => self.pump_events(),
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Serves every waiting request. While `running` names a bot whose turn streams, returns
    /// the newest work an owner message queued for it (a supersede, TR-20).
    fn pump(&mut self, running: Option<&AgentId>) -> Result<Option<String>, HostError> {
        self.pump_events();
        let mut superseding = None;
        loop {
            match self.rx.try_recv() {
                Ok(req) => {
                    if let Some(work) = self.handle(req)?
                        && running == Some(&work.bot)
                        && arrival_effect(Arrival::OwnerDirect, Running::OneToOne)
                            == Effect::Supersede
                    {
                        superseding = Some(work.id());
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Ok(superseding),
            }
        }
    }

    /// Handles one request; returns the work a newly accepted send queued.
    fn handle(&mut self, req: Request) -> Result<Option<Work>, HostError> {
        let call = match wire::parse_call(&req.line, &self.cfg.owner) {
            Ok(call) => call,
            Err(e) => {
                // The client may have gone; its reply is best effort.
                let _ = req.reply.send(wire::error_line(&e));
                return Ok(None);
            }
        };
        self.clock.set(now().0 / 1_000);
        let gaps_before = self.commands.ledger().state().gaps.clone();
        let result = self.commands.handle(&call, now());
        if self.commands.ledger().state().gaps != gaps_before {
            // A degraded window opened or closed: keep it across a restart. The store may be
            // the thing that failed, so a failed save is logged, not fatal.
            if let Err(e) = self.save_ledger_state() {
                crate::log(&format!("ledger-state not saved: {e}"));
            }
        }
        let mut queued = None;
        if let Ok(Answer::Resume { acceptance, .. }) = &result {
            self.resume(acceptance)?;
        }
        if let Ok(Answer::Send(Reply {
            outcome:
                SendOutcome::Accepted {
                    acceptance_id,
                    entry_id,
                    replayed: false,
                },
            ..
        })) = &result
        {
            self.save_ledger_state()?;
            let bot = accepted_bot(&call.body)?;
            let text = self.input_text(&bot, entry_id)?;
            let work = Work {
                bot,
                entry: entry_id.clone(),
                acceptance: acceptance_id.clone(),
                text,
            };
            let services = self.commands.services_mut();
            services.input_accepted(&work.bot);
            services.set_fate(acceptance_id, &work.bot, TurnFate::Live);
            crate::log(&format!("accepted work={}", work.id()));
            self.enqueue(work.clone());
            // The owner's entry reaches the stream before the turn's own events.
            self.publish_transcripts()?;
            self.note_started(&work);
            queued = Some(work);
            self.crash.reach(SEND_AFTER_ACCEPT);
        }
        let result = match result {
            Ok(answer @ Answer::Pushed(_)) => match self.start_push(&req, &answer) {
                Ok(()) => Ok(answer),
                Err(e) => {
                    crate::log(&format!("events: no push feed: {e}"));
                    Err(CommandError::Internal)
                }
            },
            other => other,
        };
        if let Ok(Answer::Await {
            acceptance,
            state: AwaitState::Pending,
        }) = &result
        {
            // GW-19: the answer waits for the run to end; the connection thread keeps waiting
            // on its reply channel.
            self.waiters
                .entry(acceptance.clone())
                .or_default()
                .push(req.reply);
        } else {
            let heartbeat = self.cfg.events.heartbeat_ms;
            let _ = req.reply.send(wire::push_reply_line(&result, heartbeat));
        }
        self.apply_cancels()?;
        self.publish_transcripts()?;
        self.flush_waiters();
        self.pump_events();
        Ok(queued)
    }

    fn save_ledger_state(&self) -> Result<(), HostError> {
        let bytes = serde_json::to_vec(self.commands.ledger().state()).map_err(io::Error::other)?;
        let path = self.cfg.ledger_state_path();
        let tmp = path.with_extension("tmp");
        // Synced temp file, rename, directory sync: a crash leaves the old state or the new.
        bot_journal::write_synced_replace(&tmp, &path, &bytes)?;
        Ok(())
    }

    fn writer(&self, bot: &AgentId) -> Writer {
        Writer {
            principal: self.cfg.owner.clone(),
            actor_bot: bot.clone(),
        }
    }

    fn journal<T>(
        &mut self,
        bot: &AgentId,
        f: impl FnOnce(&mut StoreJournal) -> T,
    ) -> Result<T, HostError> {
        with_journal(&mut self.commands, &self.clock, &self.cfg.owner, bot, f)
    }

    /// Runs one work to a terminal outcome (or to a supersede).
    fn run_work(&mut self, work: Work) -> Result<(), HostError> {
        let id = work.id();
        if self.settled.contains(&id) {
            return Ok(());
        }
        let decisions = self.decisions(&work.bot, &id)?;
        for pass in [Pass::First, Pass::Redrive] {
            let follow = match decisions.get(&pass_work(&id, pass)) {
                Some(recorded) => recorded.clone(),
                None => {
                    let end = match self.run_pass(&work, pass)? {
                        PassOutcome::Ended(end) => end,
                        PassOutcome::Superseded(by) => {
                            return self.settle(&work, "superseded", Some(&by));
                        }
                        PassOutcome::DeliveryUnknown => {
                            // TR-30 tells the owner. The only destination here is the one
                            // that did not answer, so the notice waits for the client surface
                            // (M3); until then this log line and the settle record are it.
                            crate::log(&format!("delivery-unknown work={id}"));
                            return self.settle(&work, "delivery_unknown", None);
                        }
                        PassOutcome::Cancelled => {
                            return self.settle(&work, CLASS_CANCELLED, None);
                        }
                        PassOutcome::DeliveryPending => {
                            // Not settled: the next start looks the delivery up again.
                            crate::log(&format!("delivery-pending work={id}"));
                            return Ok(());
                        }
                    };
                    let decision = completion::decide(&Ending {
                        obligation: Obligation::Delivery,
                        stop: end.stop,
                        accepted: end.accepted,
                        rejected: 0,
                        reacted: false,
                        tool_calls: end.tool_calls,
                        private_text: false,
                        unfinished_after_ack: false,
                        child_report: false,
                        silence: Silence::NotAllowed,
                        redriven: match pass {
                            Pass::First => Redriven::No,
                            Pass::Redrive => Redriven::Yes,
                        },
                    });
                    let follow = follow_name(decision.follow_up, decision.class);
                    self.record_decision(&work, pass, &follow)?;
                    follow
                }
            };
            match follow.as_str() {
                "redrive" => {}
                "unanswered_notice" => {
                    self.deliver_notice(&work, UNANSWERED_NOTICE)?;
                    return self.settle(&work, "unanswered_notice", None);
                }
                "failure_notice" => {
                    self.deliver_notice(&work, FAILURE_NOTICE)?;
                    return self.settle(&work, "failed", None);
                }
                other => return self.settle(&work, other, None),
            }
        }
        // A redrive pass never asks for another redrive (TR-21).
        self.settle(&work, "answered", None)
    }

    /// The recorded follow-up of each pass of `work`.
    fn decisions(&self, bot: &AgentId, work: &str) -> Result<BTreeMap<String, String>, HostError> {
        Ok(seen(self.store(bot)?)
            .filter(|s| s.kind == DECISION_KIND && field(s, "work") == Some(work))
            .filter_map(|s| {
                Some((
                    field(&s, "pass_work")?.to_owned(),
                    field(&s, "follow_up")?.to_owned(),
                ))
            })
            .collect())
    }

    fn record_decision(&mut self, work: &Work, pass: Pass, follow: &str) -> Result<(), HostError> {
        let id = work.id();
        let pw = pass_work(&id, pass);
        let res = self.journal(&work.bot, |j| {
            j.store_mut().append_entry(
                &format!("decision-{pw}"),
                DECISION_KIND,
                &[("work", &id), ("pass_work", &pw), ("follow_up", follow)],
                Some(&format!("decision:{pw}")),
            )
        })?;
        res?;
        Ok(())
    }

    fn settle(&mut self, work: &Work, class: &str, by: Option<&str>) -> Result<(), HostError> {
        let id = work.id();
        self.crash.reach(SETTLE_BEFORE_RECORD);
        let by = by.unwrap_or("");
        let res = self.journal(&work.bot, |j| {
            j.store_mut().append_entry(
                &format!("settled-{id}"),
                SETTLED_KIND,
                &[("work", &id), ("class", class), ("by", by)],
                Some(&format!("settle:{id}")),
            )
        })?;
        res?;
        self.settled.insert(id.clone());
        self.commands
            .services_mut()
            .set_fate(&work.acceptance, &work.bot, fate_of_class(class));
        self.commands
            .runs_mut()
            .end(&work.acceptance, Terminal::of_class(class));
        self.note_ended(work);
        self.flush_waiters();
        if by.is_empty() {
            crate::log(&format!("settled work={id} class={class}"));
        } else {
            crate::log(&format!("settled work={id} class={class} by={by}"));
        }
        Ok(())
    }

    /// Facts about one pass: attempts started and the last checkpointed text.
    fn pass_facts(&self, bot: &AgentId, pw: &str) -> Result<(u32, Option<String>), HostError> {
        let mut attempts = 0u32;
        let mut reply = None;
        for s in seen(self.store(bot)?) {
            if field(&s, "work") != Some(pw) {
                continue;
            }
            if s.kind == ATTEMPT_KIND {
                attempts += 1;
            } else if s.kind == CHECKPOINT_KIND
                && let Some(r) = field(&s, REPLY_FIELD)
            {
                reply = Some(r.to_owned());
            }
        }
        Ok((attempts, reply))
    }

    fn start_attempt(
        &mut self,
        bot: &AgentId,
        pw: &str,
        turn: &TurnId,
    ) -> Result<Attempt, HostError> {
        let (attempts, _) = self.pass_facts(bot, pw)?;
        let n = attempts.saturating_add(1);
        let id = AttemptId::new(format!("{pw}-a{n}"))?;
        let writer = self.writer(bot);
        let started = self
            .journal(bot, |j| Attempt::start(j, &writer, pw, turn.clone(), id))?
            .map_err(driver)?;
        let attempt = started.map_err(|f| driver(format!("attempt fenced at {:?}", f.current)))?;
        self.crash.reach(TURN_AFTER_ATTEMPT_START);
        Ok(attempt)
    }

    /// Resolves a delivery recorded for `pw` before a crash, if any. A delivery whose outcome
    /// stays uncertain is reported as [`Resumed::Unknown`] or [`Resumed::Pending`], never as
    /// "nothing accepted": the caller must not redrive it (TR-30).
    fn resume_delivery(
        &mut self,
        work: &Work,
        pw: &str,
        perform: Perform,
        notice: Option<&str>,
    ) -> Result<Option<Resumed>, HostError> {
        let resumed = self.resume_recorded(work, pw, perform)?;
        if let Some((Resumed::Done(accepted), op)) = &resumed
            && *accepted > 0
        {
            self.mirror_delivery(work, pw, op, notice)?;
        }
        Ok(resumed.map(|(r, _)| r))
    }

    /// Writes the transcript entry of a delivery that reached its destination, if it is not
    /// there yet: the text is the pass's checkpoint, or the notice text for a notice pass. The
    /// entry id and operation key come from the delivery operation, so a repeat writes
    /// nothing (GW-18).
    fn mirror_delivery(
        &mut self,
        work: &Work,
        pw: &str,
        op: &OperationId,
        notice: Option<&str>,
    ) -> Result<(), HostError> {
        let text = match notice {
            Some(t) => t.to_owned(),
            None => match self.pass_facts(&work.bot, pw)?.1 {
                Some(t) => t,
                None => return Ok(()),
            },
        };
        self.record_delivery_entry(&work.bot, &work.id(), op, &text)
    }

    fn record_delivery_entry(
        &mut self,
        bot: &AgentId,
        work: &str,
        op: &OperationId,
        text: &str,
    ) -> Result<(), HostError> {
        self.journal(bot, |j| {
            j.store_mut().append_entry(
                &format!("delivery-{op}"),
                DELIVERY_ENTRY_KIND,
                &[("content", text), ("work", work)],
                Some(&format!("transcript:{op}")),
            )
        })?
        .map_err(driver)?;
        Ok(())
    }

    /// Looks up or finishes the delivery recorded for `pw`, with the operation it ran under.
    fn resume_recorded(
        &mut self,
        work: &Work,
        pw: &str,
        perform: Perform,
    ) -> Result<Option<(Resumed, OperationId)>, HostError> {
        let bot = work.bot.clone();
        let intents = self.journal(&bot, |j| read_intents(j))?.map_err(driver)?;
        let Some(intent) = intents.into_iter().rev().find(|i| i.work == pw) else {
            return Ok(None);
        };
        let op = intent.op.clone();
        let done = |r: &OperationResult| u32::from(*r == OperationResult::Done);
        let state = match &intent.state {
            IntentState::Settled(r) => return Ok(Some((Resumed::Done(done(r)), op))),
            IntentState::Unknown => return Ok(Some((Resumed::Unknown, op))),
            IntentState::Uncertain => {
                let writer = self.writer(&bot);
                let dir = self.cfg.outbox_dir();
                let crash = &mut self.crash;
                let rec = Reconciliation::new(
                    bot_runner::lookup::DestinationClass::LookupCapable,
                    standing(&intent),
                    now(),
                );
                with_journal(
                    &mut self.commands,
                    &self.clock,
                    &self.cfg.owner,
                    &bot,
                    |j| {
                        let mut outbox = Outbox::new(&dir, &bot, pw, crash);
                        reconcile(j, &writer, &mut outbox, &intent, &rec, now())
                    },
                )?
                .map_err(driver)?
            }
            IntentState::NotFound => Reconciled::NotFound,
        };
        match state {
            Reconciled::Recorded(r) => Ok(Some((Resumed::Done(done(&r)), op))),
            Reconciled::NotFound if perform == Perform::Never => Ok(Some((Resumed::NotFound, op))),
            Reconciled::NotFound => {
                // Perform once more under the same operation id (TR-30), with the text the
                // checkpoint holds.
                let (_, reply) = self.pass_facts(&bot, pw)?;
                let text = self
                    .redact(&reply.unwrap_or_default())
                    .ok_or_else(|| driver("the redactor failed; the checkpoint was withheld"))?;
                let turn = TurnId::new(work.id())?;
                let mut attempt = self.start_attempt(&bot, pw, &turn)?;
                let writer = self.writer(&bot);
                let dir = self.cfg.outbox_dir();
                let crash = &mut self.crash;
                let perform_op = op.clone();
                let performed = with_journal(
                    &mut self.commands,
                    &self.clock,
                    &self.cfg.owner,
                    &bot,
                    |j| {
                        let mut outbox = Outbox::new(&dir, &bot, pw, crash);
                        attempt.perform_recorded(j, &writer, &mut outbox, perform_op, &text)
                    },
                )?
                .map_err(driver)?;
                Ok(Some((Resumed::Done(self.performed(performed)?), op)))
            }
            Reconciled::Pending(_) => Ok(Some((Resumed::Pending, op))),
            Reconciled::Unknown | Reconciled::Late => Ok(Some((Resumed::Unknown, op))),
        }
    }

    fn performed(&mut self, performed: Performed) -> Result<u32, HostError> {
        match performed {
            Performed::Done(r) => {
                self.crash.reach(DELIVERY_AFTER_OUTCOME);
                Ok(u32::from(r == OperationResult::Done))
            }
            Performed::Fenced(f) => Err(driver(format!("delivery fenced at {:?}", f.current))),
            // The outcome is uncertain: the next start reconciles it by lookup.
            Performed::Uncertain(op) => Err(driver(format!("delivery {op} uncertain"))),
        }
    }

    /// Delivers `text` for pass work `pw` under `attempt` (intent, perform, outcome).
    fn deliver(
        &mut self,
        bot: &AgentId,
        pw: &str,
        attempt: &mut Attempt,
        text: &Redacted,
    ) -> Result<u32, HostError> {
        let op = attempt.next_op()?;
        let mirrored = op.clone();
        let fp = fingerprint(bot.as_str(), bot, FingerprintTool::Delivery, &text.as_str())
            .map_err(driver)?;
        let writer = self.writer(bot);
        let dir = self.cfg.outbox_dir();
        let crash = &mut self.crash;
        let performed = with_journal(&mut self.commands, &self.clock, &self.cfg.owner, bot, |j| {
            let mut outbox = Outbox::new(&dir, bot, pw, crash);
            attempt.perform(
                j,
                &writer,
                &mut outbox,
                Operation {
                    op,
                    kind: OperationKind::Delivery,
                    fingerprint: fp,
                },
                text,
            )
        })?
        .map_err(driver)?;
        let accepted = self.performed(performed)?;
        if accepted > 0 {
            self.record_delivery_entry(bot, &work_of(pw), &mirrored, text.as_str())?;
        }
        Ok(accepted)
    }

    fn deliver_notice(&mut self, work: &Work, text: &'static str) -> Result<(), HostError> {
        let pw = format!("{}~notice", work.id());
        if self
            .resume_delivery(work, &pw, Perform::IfNotFound, Some(text))?
            .is_some()
        {
            // Settled, unknown or still pending: a notice is never delivered twice.
            return Ok(());
        }
        let turn = TurnId::new(work.id())?;
        let mut attempt = self.start_attempt(&work.bot, &pw, &turn)?;
        // A notice is fixed program text: it carries no run-time secret.
        self.deliver(&work.bot, &pw, &mut attempt, &Redacted::literal(text))?;
        Ok(())
    }

    /// `text` through the owner's redactor, or `None` when the redactor failed: the text is
    /// withheld (logged) and the caller ends the work failed rather than persist or deliver it.
    fn redact(&self, text: &str) -> Option<Redacted> {
        match Redacted::through(&self.redactor, text) {
            Ok(clean) => Some(clean),
            Err(_) => {
                crate::log("redaction-failed: the text was withheld");
                None
            }
        }
    }

    fn checkpoint(
        &mut self,
        bot: &AgentId,
        attempt: &mut Attempt,
        text: &Redacted,
    ) -> Result<(), HostError> {
        let writer = self.writer(bot);
        let state = BTreeMap::from([(REPLY_FIELD.to_owned(), text.as_str().to_owned())]);
        self.journal(bot, |j| attempt.checkpoint(j, &writer, state))?
            .map_err(driver)?
            .map_err(|f| driver(format!("checkpoint fenced at {:?}", f.current)))?;
        self.crash.reach(TURN_AFTER_CHECKPOINT);
        Ok(())
    }

    /// Runs one pass: resumes a recorded delivery or checkpoint, or streams new attempts
    /// through the retry loop.
    fn run_pass(&mut self, work: &Work, pass: Pass) -> Result<PassOutcome, HostError> {
        let id = work.id();
        let pw = pass_work(&id, pass);
        let bot = work.bot.clone();
        let normal = |accepted, tool_calls| {
            PassOutcome::Ended(PassEnd {
                stop: Stop::Normal,
                accepted,
                tool_calls,
            })
        };
        match self.resume_delivery(work, &pw, Perform::IfNotFound, None)? {
            Some(Resumed::Done(accepted)) => return Ok(normal(accepted, 0)),
            Some(Resumed::Unknown) => return Ok(PassOutcome::DeliveryUnknown),
            Some(Resumed::Pending) => return Ok(PassOutcome::DeliveryPending),
            Some(Resumed::NotFound) | None => {}
        }
        let turn = TurnId::new(id.clone())?;
        let (_, checkpointed) = self.pass_facts(&bot, &pw)?;
        if let Some(text) = checkpointed {
            // Resume after output (TR-8f): the checkpoint holds the text; the model is not
            // called again.
            crate::log(&format!("resume-from-checkpoint work={pw}"));
            let Some(text) = self.redact(&text) else {
                return Ok(failed_pass(0));
            };
            let mut attempt = self.start_attempt(&bot, &pw, &turn)?;
            let accepted = self.deliver(&bot, &pw, &mut attempt, &text)?;
            return Ok(normal(accepted, 0));
        }

        let mut retry =
            RetryLoop::with_stall_base(policy_for(RequestSource::User), self.cfg.turn.stall_base());
        let carried = self.carried.remove(&bot).unwrap_or_default();
        // Owner steers taken at a model-call boundary stay with the pass: a retry sends them
        // again (SB-17), and the text a steer interrupted is the prior text of the next call.
        let mut steers: Vec<String> = Vec::new();
        let mut prior: Option<String> = None;
        loop {
            let mut attempt = self.start_attempt(&bot, &pw, &turn)?;
            self.commands
                .runs_mut()
                .set_running(&work.acceptance, attempt.id().clone());
            self.note_state(&bot);
            let boundary = self.commands.runs_mut().boundary(&work.acceptance);
            if boundary.abort {
                return Ok(self.cancelled_pass(&bot, &carried));
            }
            steers.extend(boundary.inject);
            let (attempts, _) = self.pass_facts(&bot, &pw)?;
            let made = self
                .models
                .make(&bot, &work.text, pass, attempts, &steers)
                .map_err(driver)?;
            crate::log(&format!(
                "model-start work={pw} attempt={attempts} model={}",
                made.label
            ));
            let mut model = made.model;
            let mut messages: Vec<PromptMessage> = carried
                .iter()
                .chain(std::iter::once(&work.text))
                .map(|t| PromptMessage {
                    role: MessageRole::User,
                    text: t.clone(),
                    trust: Trust::Trusted,
                    reminder: false,
                    tool_call: None,
                })
                .collect();
            if let Some(text) = &prior {
                messages.push(prompt_message(MessageRole::Assistant, text, Trust::Trusted));
            }
            messages.extend(
                steers
                    .iter()
                    .map(|t| prompt_message(MessageRole::User, t, Trust::Trusted)),
            );
            if pass == Pass::Redrive {
                messages.push(PromptMessage {
                    role: MessageRole::System,
                    text: "Your previous turn ended without answering the owner. Answer now."
                        .to_owned(),
                    trust: Trust::Trusted,
                    reminder: true,
                    tool_call: None,
                });
            }
            let request = ModelRequest {
                attempt: attempt.id().clone(),
                role: "chat".to_owned(),
                system: format!("You are the bot {}.", bot.as_str()),
                messages,
                tools: Vec::new(),
            };
            let mut text = String::new();
            let mut tool_calls = 0u32;
            let mut produced = false;
            let failure = match model.start(&request) {
                Err(f) => Some(AttemptFailure::Provider(f)),
                Ok(()) => {
                    let mut deadline = retry.arm(now());
                    loop {
                        if let Some(by) = self.pump(Some(&bot))? {
                            model.cancel(attempt.id());
                            let mut all = carried.clone();
                            all.push(work.text.clone());
                            self.carried.insert(bot.clone(), all);
                            return Ok(PassOutcome::Superseded(by));
                        }
                        if self.commands.runs().abort_requested(&work.acceptance) {
                            model.cancel(attempt.id());
                            return Ok(self.cancelled_pass(&bot, &carried));
                        }
                        match model.poll(attempt.id()) {
                            StreamPoll::Event(StreamEvent::TextDelta { text: t }) => {
                                deadline.activity(now());
                                let first = text.is_empty();
                                text.push_str(&t);
                                produced = true;
                                if first {
                                    self.crash.reach(TURN_MID_STREAM);
                                }
                            }
                            StreamPoll::Event(StreamEvent::ToolCall { .. }) => {
                                deadline.activity(now());
                                tool_calls += 1;
                                produced = true;
                            }
                            StreamPoll::Event(_) => deadline.activity(now()),
                            StreamPoll::Pending => {
                                if deadline.expired(now()) {
                                    model.cancel(attempt.id());
                                    crate::log(&format!("stall work={pw} attempt={attempts}"));
                                    break Some(AttemptFailure::Stall);
                                }
                                thread::sleep(Duration::from_millis(self.cfg.turn.poll_ms));
                            }
                            StreamPoll::Finished => break None,
                            StreamPoll::Failed(f) => break Some(AttemptFailure::Provider(f)),
                        }
                    }
                }
            };
            let Some(failure) = failure else {
                // The model-call boundary (SB-17): an owner cancel ends the attempt, and
                // steers that arrived while it streamed are answered by a further call that
                // sees what was said so far.
                let boundary = self.commands.runs_mut().boundary(&work.acceptance);
                if boundary.abort {
                    return Ok(self.cancelled_pass(&bot, &carried));
                }
                if !boundary.inject.is_empty() {
                    steers.extend(boundary.inject);
                    prior = Some(text);
                    continue;
                }
                if text.is_empty() {
                    return Ok(normal(0, tool_calls));
                }
                // Redact once: the checkpoint and the delivery hold the same clean text, so a
                // delivery recovered from the checkpoint is byte for byte the first one.
                let Some(text) = self.redact(&text) else {
                    return Ok(failed_pass(tool_calls));
                };
                self.checkpoint(&bot, &mut attempt, &text)?;
                let accepted = self.deliver(&bot, &pw, &mut attempt, &text)?;
                return Ok(normal(accepted, tool_calls));
            };
            let eligibility = Eligibility {
                output_produced: produced,
                ..Eligibility::default()
            };
            match retry.decide(&eligibility, &failure, &mut self.jitter) {
                RetryDecision::Retry(report) => {
                    crate::log(&format!(
                        "retry work={pw} attempt={} delay_ms={} reason={}",
                        report.attempt, report.delay.0, report.reason
                    ));
                    let wait = BackoffWait::begin(now(), report.delay);
                    while let WaitPoll::Waiting { .. } = wait.poll(now(), None) {
                        if let Some(by) = self.pump(Some(&bot))? {
                            let mut all = carried.clone();
                            all.push(work.text.clone());
                            self.carried.insert(bot.clone(), all);
                            return Ok(PassOutcome::Superseded(by));
                        }
                        if self.commands.runs().abort_requested(&work.acceptance) {
                            return Ok(self.cancelled_pass(&bot, &carried));
                        }
                        thread::sleep(Duration::from_millis(self.cfg.turn.poll_ms));
                    }
                }
                RetryDecision::GiveUp(report) => {
                    crate::log(&format!(
                        "give-up work={pw} attempt={} reason={}",
                        report.attempt, report.reason
                    ));
                    return Ok(PassOutcome::Ended(PassEnd {
                        stop: Stop::Failed,
                        accepted: 0,
                        tool_calls,
                    }));
                }
            }
        }
    }
}

fn prompt_message(role: MessageRole, text: &str, trust: Trust) -> PromptMessage {
    PromptMessage {
        role,
        text: text.to_owned(),
        trust,
        reminder: false,
        tool_call: None,
    }
}

/// The fate a settle class gives an accepted input's turn.
fn fate_of_class(class: &str) -> TurnFate {
    match class {
        "superseded" => TurnFate::Carried,
        CLASS_CANCELLED | CLASS_CANCELLED_BEFORE_RUN => TurnFate::Cancelled,
        _ => TurnFate::Completed,
    }
}

/// A pass that ended failed: nothing delivered; the owner gets the failure notice.
fn failed_pass(tool_calls: u32) -> PassOutcome {
    PassOutcome::Ended(PassEnd {
        stop: Stop::Failed,
        accepted: 0,
        tool_calls,
    })
}

/// The name a follow-up is recorded under.
fn follow_name(follow: FollowUp, class: Class) -> String {
    match follow {
        FollowUp::Redrive => "redrive".to_owned(),
        FollowUp::UnansweredNotice => "unanswered_notice".to_owned(),
        FollowUp::FailureNotice { .. } => "failure_notice".to_owned(),
        FollowUp::None => match class {
            Class::Answered => "answered".to_owned(),
            other => format!("{other:?}").to_lowercase(),
        },
    }
}

#[cfg(test)]
mod accepted_bot_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_accepted_send_names_its_bot_or_fails_closed() {
        let named = accepted_bot(&json!({"acting_bot": "bot-test"})).expect("named");
        assert_eq!(named.as_str(), "bot-test");
        assert!(matches!(
            accepted_bot(&json!({})),
            Err(HostError::Driver(_))
        ));
        assert!(matches!(
            accepted_bot(&json!({"acting_bot": 7})),
            Err(HostError::Driver(_))
        ));
        assert!(matches!(
            accepted_bot(&json!({"acting_bot": ""})),
            Err(HostError::Id(_))
        ));
    }
}
