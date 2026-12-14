//! Acceptance ledger and exactly-once send (GW-4, GW-5, GW-13, GW-20, TR-9, TR-27, TR-28).
//! Node N14.
//!
//! The ledger is the set of acceptance and rejection records on each bot's chain journal
//! (GW-5 v1). This module holds the rules; the durable records go through an [`AcceptStore`],
//! whose real implementation is [`crate::journal_adapter::JournalStores`] over `bot-journal`.
//!
//! The order of a send is normative (GW-13):
//! 1. bind the envelope: the principal must be the owner and the target bot one of the
//!    owner's bots (GW-20, TR-28). A refusal here is not recorded against the nonce;
//! 2. look up the retained outcome for (principal, target bot, nonce) before any mutable
//!    admission check: replay an acceptance, repeat a rejection, refuse nonce reuse, or answer
//!    unknown-maybe-lost for a nonce inside a gap (GW-5);
//! 3. only for a new input: empty input, lane capacity and conversation size, each recorded
//!    as a rejection before the reply; otherwise accept in one journal append.

use std::collections::{BTreeSet, VecDeque};

use bot_proto::entry::{Entry, EntryPage, TranscriptQuery};
use bot_proto::error::ErrorCode;
use bot_proto::ids::{
    AcceptanceId, AgentId, Digest, EntryId, Nonce, PrincipalId, Seq, TimestampMs,
};
use bot_proto::policy::{PolicyError, V1Policy};
use bot_proto::send::{
    CREATE_NONCES_REMEMBERED, GapReason, LEDGER_CAPACITY, LedgerGaps, SendPrompt, TimeWindow,
};
use serde::{Deserialize, Serialize};

/// The first ledger epoch (GW-5 round 7).
pub const FIRST_LEDGER_EPOCH: u64 = 1;

/// Lane capacity: 256 items per lane per agent (GW-13 limits table).
pub const LANE_CAPACITY: usize = 256;

/// The default clock-skew allowance: 60 s, in milliseconds (GW-5, spec question Q13). A degraded
/// window is widened at both ends by this much when a nonce's first-send time, read on the
/// client's clock, is compared with it.
pub const DEFAULT_CLOCK_SKEW_MS: u64 = 60_000;

/// The largest clock-skew allowance a host accepts: 10 minutes, in milliseconds. A wider
/// allowance would answer unknown for most fresh sends after any outage.
pub const MAX_CLOCK_SKEW_MS: u64 = 600_000;

/// A retained outcome for one nonce identity, as the durable store holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retained {
    /// An acceptance record (GW-13).
    Accepted {
        /// The durable acceptance id (TR-27).
        acceptance_id: AcceptanceId,
        /// The owner-send entry holding the acceptance.
        entry_id: EntryId,
        /// Callback material was replaced in the input (GW-13 round 5).
        flagged: bool,
    },
    /// A recorded rejection (GW-13).
    Rejected {
        /// The digest of the rejected input.
        digest: Digest,
        /// Why.
        code: ErrorCode,
    },
}

/// A retained outcome with where it belongs, for rebuilding the fast index at start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedRow {
    /// The target bot.
    pub bot: AgentId,
    /// The nonce.
    pub nonce: Nonce,
    /// When the record committed.
    pub recorded_at: TimestampMs,
    /// The outcome.
    pub retained: Retained,
}

/// A settle record read back from a journal: the work of one accepted input ended with
/// `class`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledRow {
    /// The bot.
    pub bot: AgentId,
    /// The logical work id.
    pub work: String,
    /// How it ended (`answered`, `cancelled_before_run`, ...).
    pub class: String,
}

/// What the durable store answers to an acceptance attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreAccept {
    /// Accepted in one append, or the retained acceptance replayed.
    Accepted {
        /// The durable acceptance id.
        acceptance_id: AcceptanceId,
        /// The owner-send entry.
        entry_id: EntryId,
        /// This replays an earlier acceptance of the nonce.
        replayed: bool,
    },
    /// The nonce is retained with another digest and the acceptance is not flagged.
    NonceReuse,
    /// The conversation is over its hard size limit (TS-9).
    TooLarge,
}

/// How a store answered a transcript read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptServed {
    /// The page.
    Page(EntryPage),
    /// The bot, or the thread asked for, is not found.
    NotFound,
    /// The store holds no transcript: ask the host services.
    NotHeld,
}

/// One transcript change ready to publish as an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptChange {
    /// The entry as it now stands.
    pub entry: Entry,
    /// The journal change sequence of its latest change (TS-27).
    pub position: Seq,
    /// The entry's revision.
    pub revision: u64,
}

/// What a store has committed since the last sync.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptSync {
    /// The bot's commit watermark.
    pub watermark: Seq,
    /// The changes, in change-sequence order.
    pub changes: Vec<TranscriptChange>,
}

/// The durable side of the ledger: acceptance and rejection records on each bot's journal.
pub trait AcceptStore {
    /// A store failure. The ledger answers it as a degraded window (GW-5).
    type Error: std::error::Error + Send + Sync + 'static;

    /// The retained outcome for `nonce` on `bot`, if any.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn retained(&self, bot: &AgentId, nonce: &Nonce) -> Result<Option<Retained>, Self::Error>;

    /// Every retained outcome, oldest first (to rebuild the fast index at start).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn retained_all(&self) -> Result<Vec<RetainedRow>, Self::Error>;

    /// Every settle record, oldest first (to rebuild each run's terminal outcome at start).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn settled_all(&self) -> Result<Vec<SettledRow>, Self::Error>;

    /// Records that the work of an accepted input ended with `class`, in one journal append.
    /// Recording the same work twice keeps the first record (GW-19: a cancelled item is never
    /// dispatched, including after a restart).
    ///
    /// # Errors
    ///
    /// The append did not become durable.
    fn record_settled(&mut self, bot: &AgentId, work: &str, class: &str)
    -> Result<(), Self::Error>;

    /// Answers a transcript read from the journals (GW-18, TS-20). A store that holds no
    /// transcript says so with [`TranscriptServed::NotHeld`] and the host services answer.
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn read_transcript(
        &mut self,
        _owner: &PrincipalId,
        _query: &TranscriptQuery,
    ) -> Result<TranscriptServed, Self::Error> {
        Ok(TranscriptServed::NotHeld)
    }

    /// The transcript changes of `bot` committed since the last call, and its commit
    /// watermark (TS-27).
    ///
    /// # Errors
    ///
    /// The journal could not be read.
    fn sync_transcript(
        &mut self,
        _owner: &PrincipalId,
        _bot: &AgentId,
    ) -> Result<TranscriptSync, Self::Error> {
        Ok(TranscriptSync::default())
    }

    /// Whether the store can take a durable write now, without writing a record. The ledger asks
    /// before it keeps answering from an open degraded window (GW-5): a store that can write
    /// again closes the window. The default says yes, for a store with no failure state.
    ///
    /// # Errors
    ///
    /// The store cannot be written now.
    fn writable(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    /// The digest of the normalized input: NFC, then callback material replaced, then the
    /// canonical digest (GW-13 Digest).
    ///
    /// # Errors
    ///
    /// The redactor could not run.
    fn input_digest(&self, prompt: &SendPrompt) -> Result<Digest, Self::Error>;

    /// Accepts the send in one journal append, or replays its retained acceptance.
    ///
    /// # Errors
    ///
    /// The append did not become durable.
    fn accept(&mut self, prompt: &SendPrompt) -> Result<StoreAccept, Self::Error>;

    /// Records a rejection in one journal append, before the reply (GW-13).
    ///
    /// # Errors
    ///
    /// The append did not become durable.
    fn reject(
        &mut self,
        prompt: &SendPrompt,
        digest: &Digest,
        code: ErrorCode,
    ) -> Result<(), Self::Error>;
}

/// A send as it reaches the ledger (`mesh.bot.send`, GW-19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    /// The send; its target is `actor_bot`.
    pub prompt: SendPrompt,
    /// The ledger epoch the client held when it first sent under this nonce (GW-5 round 7).
    pub ledger_epoch: u64,
    /// When the client first sent under this nonce, by its own clock (gap checks, GW-5). A
    /// client that cannot say leaves it out and gets the conservative answer: unknown-maybe-lost
    /// for a nonce with no record while any degraded window is retained or open.
    pub first_sent_at: Option<TimestampMs>,
}

/// The answer to a send or a nonce query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// Accepted; the reply is sent only after the commit is durable (GW-13).
    Accepted {
        /// The durable acceptance id.
        acceptance_id: AcceptanceId,
        /// The owner-send entry (the echo derives from it).
        entry_id: EntryId,
        /// This answer repeats an earlier acceptance of the nonce.
        replayed: bool,
    },
    /// Rejected with a typed reason (recorded, or a nonce-reuse refusal).
    Rejected {
        /// Why.
        code: ErrorCode,
    },
    /// The ledger cannot say; the client asks the owner and never resends blindly (GW-5).
    UnknownMaybeLost {
        /// Why.
        reason: GapReason,
    },
    /// Never received (a nonce query only).
    NotFound,
    /// Accepted, then cancelled while still queued: it never runs (GW-19 round 4).
    CancelledBeforeRun {
        /// The acceptance that was cancelled.
        acceptance_id: AcceptanceId,
    },
}

/// Every send and query reply carries the current ledger epoch (GW-5 round 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The outcome.
    pub outcome: SendOutcome,
    /// The current ledger epoch.
    pub ledger_epoch: u64,
}

/// Why a request was refused without touching the ledger.
#[derive(Debug, thiserror::Error)]
pub enum LedgerError<E: std::error::Error + 'static> {
    /// A principal other than the owner (GW-20, TR-28).
    #[error(transparent)]
    Policy(#[from] PolicyError),
    /// The acting bot is not one of the owner's bots (GW-20).
    #[error("bot {0} is not owned by the principal")]
    NotOwned(AgentId),
    /// A field failed validation; the error names it (GW-5: an epoch above the current one).
    #[error("validation failed: {field}")]
    Validation {
        /// The field.
        field: &'static str,
    },
    /// The input carries attachments: refused, not recorded. Attachments arrive with the
    /// composer, in M3 (owner ruling on M2-Q1, 2026-12-12).
    #[error("attachments arrive with the composer, M3")]
    AttachmentsNotAccepted,
    /// The durable store failed; a degraded window was recorded (GW-5).
    #[error("acceptance store failed: {0}")]
    Store(#[source] E),
}

/// The ledger's gap state, persisted beside the journal (GW-5).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LedgerState {
    /// Eviction horizon, degraded windows and the corrupt-reset time.
    pub gaps: LedgerGaps,
    /// The ledger epoch: starts at 1, raised by one with each corrupt reset (GW-5 round 7).
    pub epoch: u64,
}

impl LedgerState {
    /// A fresh ledger: no gaps, epoch 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            gaps: LedgerGaps::default(),
            epoch: FIRST_LEDGER_EPOCH,
        }
    }
}

/// Ledger configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerConfig {
    /// The one owner v1 admits (TR-28).
    pub owner: PrincipalId,
    /// The owner's bots.
    pub bots: BTreeSet<AgentId>,
    /// Fast-index records (GW-5, minimum 256).
    pub index_capacity: usize,
    /// Items per lane per agent (GW-13).
    pub lane_capacity: usize,
    /// The clock-skew allowance in milliseconds, `0..=`[`MAX_CLOCK_SKEW_MS`], default
    /// [`DEFAULT_CLOCK_SKEW_MS`] (GW-5). Set it with [`LedgerConfig::with_clock_skew_ms`].
    pub clock_skew_ms: u64,
}

/// A clock-skew allowance outside `0..=`[`MAX_CLOCK_SKEW_MS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("clock skew allowance {0} ms is outside 0..={MAX_CLOCK_SKEW_MS} ms")]
pub struct ClockSkewOutOfRange(pub u64);

impl LedgerConfig {
    /// Spec defaults for `owner` and `bots`.
    #[must_use]
    pub fn new(owner: PrincipalId, bots: impl IntoIterator<Item = AgentId>) -> Self {
        Self {
            owner,
            bots: bots.into_iter().collect(),
            index_capacity: LEDGER_CAPACITY,
            lane_capacity: LANE_CAPACITY,
            clock_skew_ms: DEFAULT_CLOCK_SKEW_MS,
        }
    }

    /// Sets the clock-skew allowance (GW-5).
    ///
    /// # Errors
    ///
    /// [`ClockSkewOutOfRange`] when `ms` is above [`MAX_CLOCK_SKEW_MS`].
    pub fn with_clock_skew_ms(mut self, ms: u64) -> Result<Self, ClockSkewOutOfRange> {
        if ms > MAX_CLOCK_SKEW_MS {
            return Err(ClockSkewOutOfRange(ms));
        }
        self.clock_skew_ms = ms;
        Ok(self)
    }
}

/// When a request is handled and the earliest time that matters to it: the host's `now`, or the
/// client's first-send time when that is earlier. A store failure opens its degraded window at
/// the earliest time, because the failing request may have been sent long before it arrived.
#[derive(Debug, Clone, Copy)]
struct Moment {
    now: TimestampMs,
    earliest: TimestampMs,
}

impl Moment {
    fn new(now: TimestampMs, first_sent_at: Option<TimestampMs>) -> Self {
        Self {
            now,
            earliest: first_sent_at.map_or(now, |t| t.min(now)),
        }
    }
}

#[derive(Debug, Clone)]
struct IndexRow {
    bot: AgentId,
    nonce: Nonce,
    recorded_at: TimestampMs,
    retained: Retained,
}

/// The acceptance ledger of one host. Callers serialize access (one `&mut` at a time), which
/// serializes requests with the same nonce identity (GW-13 Serialization).
#[derive(Debug)]
pub struct Ledger<S> {
    cfg: LedgerConfig,
    policy: V1Policy,
    store: S,
    index: VecDeque<IndexRow>,
    state: LedgerState,
}

impl<S: AcceptStore> Ledger<S> {
    /// Opens the ledger over `store`, rebuilding the fast index from the journal's retained
    /// outcomes (the newest `index_capacity`) and applying the persisted gap `state`.
    ///
    /// # Errors
    ///
    /// The store could not be read.
    pub fn open(cfg: LedgerConfig, store: S, state: LedgerState) -> Result<Self, S::Error> {
        let mut ledger = Self {
            policy: V1Policy::new(cfg.owner.clone()),
            cfg,
            store,
            index: VecDeque::new(),
            state,
        };
        for row in ledger.store.retained_all()? {
            ledger.remember(row.bot, row.nonce, row.recorded_at, row.retained);
        }
        Ok(ledger)
    }

    /// The current ledger epoch.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.state.epoch
    }

    /// The gap state to persist.
    #[must_use]
    pub fn state(&self) -> &LedgerState {
        &self.state
    }

    /// The durable store.
    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// The durable store, mutably: the host's turn worker writes turn records to the same
    /// journals. Acceptance and rejection records must still go through [`Ledger::send`], or
    /// the fast index misses them.
    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Records that the ledger could not be written during `window` (GW-5).
    pub fn record_degraded(&mut self, window: TimeWindow) {
        self.state.gaps.add_degraded(window);
    }

    /// Records a corrupt reset at `at` and raises the ledger epoch by one in the same write
    /// (GW-5 round 7). The fast index is cleared: nothing before the reset is trusted.
    pub fn record_corrupt_reset(&mut self, at: TimestampMs) {
        self.state.gaps.corrupt_reset_at = Some(at);
        self.state.epoch = self.state.epoch.saturating_add(1);
        self.index.clear();
    }

    /// Handles `mesh.bot.send` (GW-13). `lane_depth` is the target lane's current depth;
    /// `now` stamps the record.
    ///
    /// # Errors
    ///
    /// A refusal before the ledger is consulted ([`LedgerError::Policy`],
    /// [`LedgerError::NotOwned`], [`LedgerError::Validation`], [`LedgerError::AttachmentsNotAccepted`]),
    /// or a store failure, which is also recorded as a degraded window.
    pub fn send(
        &mut self,
        req: &SendRequest,
        lane_depth: usize,
        now: TimestampMs,
    ) -> Result<Reply, LedgerError<S::Error>> {
        self.bind(&req.prompt.principal, &req.prompt.actor_bot)?;
        self.policy.check(&req.prompt)?;
        self.check_epoch(req.ledger_epoch)?;
        refuse_attachments(&req.prompt)?;
        self.close_open_window_if_writable(now);
        let at = Moment::new(now, req.first_sent_at);
        let outcome = match self.retained_or_gap(req)? {
            Lookup::Retained(retained) => self.answer_retained(&req.prompt, retained, at)?,
            Lookup::Gap(reason) => SendOutcome::UnknownMaybeLost { reason },
            Lookup::New => self.admit_new(&req.prompt, lane_depth, at)?,
        };
        Ok(self.reply(outcome))
    }

    /// Handles the nonce-status query (`mesh.bot.acceptance`, GW-19): the retained outcome,
    /// unknown-maybe-lost inside a gap, or not-found. It never changes the ledger.
    ///
    /// # Errors
    ///
    /// As for [`Ledger::send`], except that nothing is unsupported.
    pub fn status(
        &self,
        principal: &PrincipalId,
        bot: &AgentId,
        nonce: &Nonce,
        ledger_epoch: u64,
        first_sent_at: Option<TimestampMs>,
    ) -> Result<Reply, LedgerError<S::Error>> {
        self.bind(principal, bot)?;
        self.check_epoch(ledger_epoch)?;
        let lookup = self.lookup(bot, nonce, ledger_epoch, first_sent_at)?;
        let outcome = match lookup {
            Lookup::Retained(Retained::Accepted {
                acceptance_id,
                entry_id,
                ..
            }) => SendOutcome::Accepted {
                acceptance_id,
                entry_id,
                replayed: true,
            },
            Lookup::Retained(Retained::Rejected { code, .. }) => SendOutcome::Rejected { code },
            Lookup::Gap(reason) => SendOutcome::UnknownMaybeLost { reason },
            Lookup::New => SendOutcome::NotFound,
        };
        Ok(self.reply(outcome))
    }

    fn reply(&self, outcome: SendOutcome) -> Reply {
        Reply {
            outcome,
            ledger_epoch: self.state.epoch,
        }
    }

    /// Step 1: the envelope names the owner and one of the owner's bots (GW-20, TR-28).
    fn bind(&self, principal: &PrincipalId, bot: &AgentId) -> Result<(), LedgerError<S::Error>> {
        if principal != &self.cfg.owner {
            return Err(LedgerError::Policy(PolicyError::ForeignPrincipal {
                field: "principal",
                principal: principal.clone(),
            }));
        }
        if bot.is_system() || !self.cfg.bots.contains(bot) {
            return Err(LedgerError::NotOwned(bot.clone()));
        }
        Ok(())
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), LedgerError<S::Error>> {
        if epoch > self.state.epoch || epoch < FIRST_LEDGER_EPOCH {
            return Err(LedgerError::Validation {
                field: "ledger_epoch",
            });
        }
        Ok(())
    }

    fn retained_or_gap(&self, req: &SendRequest) -> Result<Lookup, LedgerError<S::Error>> {
        self.lookup(
            &req.prompt.actor_bot,
            &req.prompt.nonce,
            req.ledger_epoch,
            req.first_sent_at,
        )
    }

    /// An open degraded window stays open while the store cannot be written. Each send asks the
    /// store; one that can be written closes the window at `now`, so the window runs from the
    /// earliest failure to the first moment a write is possible again (GW-5). A request first
    /// sent before that moment, whether or not it was lost, is then answered unknown; the next
    /// send, under a new nonce, is not.
    fn close_open_window_if_writable(&mut self, now: TimestampMs) {
        if self.state.gaps.degraded_open_since.is_some() && self.store.writable().is_ok() {
            self.state.gaps.close_degraded(now);
        }
    }

    /// Step 2: the fast index, then the gaps, then the journal (GW-5, GW-13).
    ///
    /// The eviction horizon covers the fast index only; the journal keeps every acceptance
    /// record (GW-5 v1), so a nonce behind the horizon is looked up on the journal first and is
    /// unknown-maybe-lost only when the journal has no record. Corrupt-reset and degraded gaps
    /// still answer before the journal.
    fn lookup(
        &self,
        bot: &AgentId,
        nonce: &Nonce,
        epoch: u64,
        first_sent_at: Option<TimestampMs>,
    ) -> Result<Lookup, LedgerError<S::Error>> {
        if let Some(row) = self
            .index
            .iter()
            .find(|r| &r.bot == bot && &r.nonce == nonce)
        {
            return Ok(Lookup::Retained(row.retained.clone()));
        }
        if epoch < self.state.epoch {
            return Ok(Lookup::Gap(GapReason::CorruptReset));
        }
        let gap = match first_sent_at {
            Some(at) => self.state.gaps.explains_within(at, self.cfg.clock_skew_ms),
            None => self.state.gaps.explains_without_time(),
        };
        if let Some(reason) = gap
            && reason != GapReason::Evicted
        {
            return Ok(Lookup::Gap(reason));
        }
        match self
            .store
            .retained(bot, nonce)
            .map_err(LedgerError::Store)?
        {
            Some(retained) => Ok(Lookup::Retained(retained)),
            None => Ok(gap.map_or(Lookup::New, Lookup::Gap)),
        }
    }

    fn answer_retained(
        &mut self,
        prompt: &SendPrompt,
        retained: Retained,
        at: Moment,
    ) -> Result<SendOutcome, LedgerError<S::Error>> {
        match retained {
            Retained::Accepted { .. } => match self.store_call(at, |s| s.accept(prompt))? {
                StoreAccept::Accepted {
                    acceptance_id,
                    entry_id,
                    replayed,
                } => Ok(SendOutcome::Accepted {
                    acceptance_id,
                    entry_id,
                    replayed,
                }),
                StoreAccept::NonceReuse => Ok(nonce_reuse()),
                // A retained acceptance is never refused for size (GW-13); the store answers
                // a replay before admission, so this arm means the store broke that rule.
                StoreAccept::TooLarge => Ok(SendOutcome::Rejected {
                    code: ErrorCode::Internal,
                }),
            },
            Retained::Rejected { digest, code } => {
                let now_digest = self.store_call(at, |s| s.input_digest(prompt))?;
                if now_digest == digest {
                    Ok(SendOutcome::Rejected { code })
                } else {
                    Ok(nonce_reuse())
                }
            }
        }
    }

    /// Step 3: admission for a genuinely new input, then acceptance (GW-13).
    fn admit_new(
        &mut self,
        prompt: &SendPrompt,
        lane_depth: usize,
        at: Moment,
    ) -> Result<SendOutcome, LedgerError<S::Error>> {
        let refusal = if prompt.is_empty() {
            Some(ErrorCode::EmptyInput)
        } else if lane_depth >= self.cfg.lane_capacity {
            Some(ErrorCode::QueueFull)
        } else {
            None
        };
        if let Some(code) = refusal {
            return self.record_rejection(prompt, code, at);
        }
        match self.store_call(at, |s| s.accept(prompt))? {
            StoreAccept::Accepted {
                acceptance_id,
                entry_id,
                replayed,
            } => {
                self.remember(
                    prompt.actor_bot.clone(),
                    prompt.nonce.clone(),
                    at.now,
                    Retained::Accepted {
                        acceptance_id: acceptance_id.clone(),
                        entry_id: entry_id.clone(),
                        flagged: false,
                    },
                );
                Ok(SendOutcome::Accepted {
                    acceptance_id,
                    entry_id,
                    replayed,
                })
            }
            StoreAccept::TooLarge => {
                self.record_rejection(prompt, ErrorCode::ConversationTooLarge, at)
            }
            StoreAccept::NonceReuse => Ok(nonce_reuse()),
        }
    }

    fn record_rejection(
        &mut self,
        prompt: &SendPrompt,
        code: ErrorCode,
        at: Moment,
    ) -> Result<SendOutcome, LedgerError<S::Error>> {
        let digest = self.store_call(at, |s| s.input_digest(prompt))?;
        self.store_call(at, |s| s.reject(prompt, &digest, code))?;
        self.remember(
            prompt.actor_bot.clone(),
            prompt.nonce.clone(),
            at.now,
            Retained::Rejected { digest, code },
        );
        Ok(SendOutcome::Rejected { code })
    }

    /// Runs a store call. A failure opens a degraded window from the earliest time the failing
    /// request involves; the window stays open until the store can be written again (GW-5).
    fn store_call<T>(
        &mut self,
        at: Moment,
        call: impl FnOnce(&mut S) -> Result<T, S::Error>,
    ) -> Result<T, LedgerError<S::Error>> {
        call(&mut self.store).map_err(|e| {
            self.state.gaps.open_degraded(at.earliest);
            LedgerError::Store(e)
        })
    }

    /// Adds a record to the fast index, evicting the oldest past capacity and moving the
    /// eviction horizon to its time (GW-5).
    fn remember(
        &mut self,
        bot: AgentId,
        nonce: Nonce,
        recorded_at: TimestampMs,
        retained: Retained,
    ) {
        if let Some(row) = self
            .index
            .iter_mut()
            .find(|r| r.bot == bot && r.nonce == nonce)
        {
            row.retained = retained;
            return;
        }
        self.index.push_back(IndexRow {
            bot,
            nonce,
            recorded_at,
            retained,
        });
        while self.index.len() > self.cfg.index_capacity {
            let Some(gone) = self.index.pop_front() else {
                break;
            };
            let horizon = self
                .state
                .gaps
                .eviction_horizon
                .map_or(gone.recorded_at, |h| h.max(gone.recorded_at));
            self.state.gaps.eviction_horizon = Some(horizon);
        }
    }
}

enum Lookup {
    Retained(Retained),
    Gap(GapReason),
    New,
}

fn nonce_reuse() -> SendOutcome {
    SendOutcome::Rejected {
        code: ErrorCode::NonceDigestMismatch,
    }
}

fn refuse_attachments<E: std::error::Error + 'static>(
    prompt: &SendPrompt,
) -> Result<(), LedgerError<E>> {
    if prompt.attachments.is_empty() {
        Ok(())
    } else {
        Err(LedgerError::AttachmentsNotAccepted)
    }
}

// ---------------------------------------------------------------------------------------------
// GW-4: create idempotency.

/// What a create with a nonce answers (GW-4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateOutcome {
    /// Create the agent now; the caller persists [`CreateRecord`] in the same append.
    Create,
    /// The same nonce and parameters: the same agent.
    Same(AgentId),
    /// The original agent was deleted since: its deleted state, and it is not recreated.
    Deleted(AgentId),
    /// The same nonce with other parameters.
    NonceReuse,
    /// The nonce is older than the retention window: unknown (as GW-5).
    Unknown,
}

/// A create's idempotency record, persisted on the journal in the same append as the create
/// (GW-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateRecord {
    /// The principal the nonce is scoped to.
    pub principal: PrincipalId,
    /// The nonce.
    pub nonce: Nonce,
    /// The canonical-JSON digest of the create parameters.
    pub digest: Digest,
    /// The agent created.
    pub agent: AgentId,
    /// When.
    pub created_at: TimestampMs,
    /// Whether the agent has since been deleted.
    pub deleted: bool,
}

/// The create-nonce index: the last 64 creates per host (GW-4), scoped by principal.
#[derive(Debug, Clone, Default)]
pub struct CreateLedger {
    records: VecDeque<CreateRecord>,
    horizon: Option<TimestampMs>,
    capacity: usize,
}

impl CreateLedger {
    /// An index rebuilt from persisted records, oldest first, keeping the last 64.
    #[must_use]
    pub fn restore(records: impl IntoIterator<Item = CreateRecord>) -> Self {
        let mut ledger = Self {
            records: VecDeque::new(),
            horizon: None,
            capacity: CREATE_NONCES_REMEMBERED,
        };
        for r in records {
            ledger.push(r);
        }
        ledger
    }

    /// Checks a create (GW-4). `first_sent_at` is the client's first send time for the nonce.
    #[must_use]
    pub fn check(
        &self,
        principal: &PrincipalId,
        nonce: &Nonce,
        digest: &Digest,
        first_sent_at: TimestampMs,
    ) -> CreateOutcome {
        let found = self
            .records
            .iter()
            .find(|r| &r.principal == principal && &r.nonce == nonce);
        match found {
            Some(r) if &r.digest != digest => CreateOutcome::NonceReuse,
            Some(r) if r.deleted => CreateOutcome::Deleted(r.agent.clone()),
            Some(r) => CreateOutcome::Same(r.agent.clone()),
            None if self.horizon.is_some_and(|h| first_sent_at <= h) => CreateOutcome::Unknown,
            None => CreateOutcome::Create,
        }
    }

    /// Records a create (after its append is durable).
    pub fn record(&mut self, record: CreateRecord) {
        self.push(record);
    }

    /// Marks an agent deleted: a later repeat of its create answers its deleted state.
    pub fn mark_deleted(&mut self, agent: &AgentId) {
        for r in self.records.iter_mut().filter(|r| &r.agent == agent) {
            r.deleted = true;
        }
    }

    fn push(&mut self, record: CreateRecord) {
        self.records.push_back(record);
        while self.records.len() > self.capacity.max(CREATE_NONCES_REMEMBERED) {
            if let Some(gone) = self.records.pop_front() {
                self.horizon = Some(
                    self.horizon
                        .map_or(gone.created_at, |h| h.max(gone.created_at)),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// TR-9: the client-initiated recovery send.

/// What became of the turn of an accepted input, as the runner's records say (TR-29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnFate {
    /// Queued or running: not interrupted.
    Live,
    /// Completed.
    Completed,
    /// Cancelled.
    Cancelled,
    /// Rejected.
    Rejected,
    /// Superseded and carried into a later turn.
    Carried,
    /// Left in report-and-stop by a crash restart or a watchdog stop.
    ReportAndStop {
        /// A resumable checkpoint exists.
        checkpoint: bool,
    },
    /// Already continued by an earlier recovery send; its outcome.
    Continued {
        /// The continuation's attempt.
        attempt: bot_proto::ids::AttemptId,
    },
}

/// The runner's view the recovery decision needs. `bot-runner` implements it (N15).
pub trait RecoveryView {
    /// The acceptance record's conversation, or `None` when it is unknown or evicted.
    fn conversation_of(&self, acceptance: &AcceptanceId) -> Option<AgentId>;
    /// What became of the acceptance's turn.
    fn fate(&self, acceptance: &AcceptanceId) -> TurnFate;
    /// Whether a later user input of the conversation was accepted after `acceptance`.
    fn later_input_accepted(&self, acceptance: &AcceptanceId) -> bool;
}

/// The TR-9 decision for a send that names an acceptance record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// Continue the same logical turn under a new attempt (one recovery-decision record,
    /// cause owner resume); no input record is appended.
    Resume,
    /// An earlier recovery send already continued it: return that outcome, start nothing.
    AlreadyContinued {
        /// The continuation's attempt.
        attempt: bot_proto::ids::AttemptId,
    },
    /// Not a recovery: an ordinary new input.
    NewInput,
    /// The acceptance record is unknown or evicted: the outcome is unknown (GW-5).
    Unknown,
}

/// Decides a recovery send (TR-9 v1). Text equality is never recovery authority; only the
/// named acceptance record and the runner's records decide.
#[must_use]
pub fn recovery_decision(
    bot: &AgentId,
    acceptance: &AcceptanceId,
    view: &impl RecoveryView,
) -> RecoveryDecision {
    match view.conversation_of(acceptance) {
        None => return RecoveryDecision::Unknown,
        Some(conv) if &conv != bot => return RecoveryDecision::NewInput,
        Some(_) => {}
    }
    match view.fate(acceptance) {
        TurnFate::Continued { attempt } => RecoveryDecision::AlreadyContinued { attempt },
        TurnFate::ReportAndStop { checkpoint: true } if !view.later_input_accepted(acceptance) => {
            RecoveryDecision::Resume
        }
        _ => RecoveryDecision::NewInput,
    }
}
