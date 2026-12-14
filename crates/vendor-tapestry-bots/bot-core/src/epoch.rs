//! Compaction epochs (TR-14, TR-18, TR-23, TS-10): thresholds, the generation-checked epoch
//! commit, explicit refresh, frozen memory and profile snapshots, and the 90 s summarization
//! deadline. Node N05 (lane A). The paging hook on epoch commit is N18 (lane B), through the
//! [`crate::ports::Paging`] port.

use std::collections::{BTreeMap, BTreeSet};

use bot_proto::ids::{AgentId, DurationMs, EntryId, Generation, PrincipalId, TimestampMs};

use crate::ports::{Appended, EntryRead, EntryWrite, Gate, GateOutcome, Journal, JournalWrite};
use crate::retry::IntentionalStop;

/// The state pointer of the conversation's epoch.
pub const EPOCH_POINTER: &str = "epoch";
/// The entry kind of an epoch record.
pub const EPOCH_KIND: &str = "epoch";
/// The summarization deadline from detection of context exhaustion (TR-23, tunable; it must
/// stay below the watchdog flag period).
pub const SUMMARY_DEADLINE: DurationMs = DurationMs::secs(90);

/// Compaction thresholds (TR-18, limits table; tunable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Thresholds {
    /// Start summarizing when unused context falls under this many tokens...
    pub start_tokens: u64,
    /// ...or under this percent of the window.
    pub start_percent: u64,
    /// Persist the summary when unused context falls under this many tokens...
    pub persist_tokens: u64,
    /// ...or under this percent.
    pub persist_percent: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            start_tokens: 10_000,
            start_percent: 10,
            persist_tokens: 5_000,
            persist_percent: 5,
        }
    }
}

/// What the compaction thresholds call for (TR-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Compaction {
    /// Nothing.
    Idle,
    /// Start a background summarization.
    Start,
    /// Persist the summary mid-loop.
    Persist,
}

impl Thresholds {
    /// The stage for `used` tokens of a `window`-token context.
    #[must_use]
    pub fn stage(&self, used: u64, window: u64) -> Compaction {
        let unused = window.saturating_sub(used);
        let under = |tokens: u64, percent: u64| {
            unused < tokens || unused.saturating_mul(100) < window.saturating_mul(percent)
        };
        if under(self.persist_tokens, self.persist_percent) {
            Compaction::Persist
        } else if under(self.start_tokens, self.start_percent) {
            Compaction::Start
        } else {
            Compaction::Idle
        }
    }
}

/// Whether the next model call fits the context window; if not, that call is not sent
/// (context exhaustion, TR-23).
#[must_use]
pub const fn fits(next_call_tokens: u64, window: u64) -> bool {
    next_call_tokens <= window
}

/// The three explicit refresh triggers (TR-23, D2 round 2). Nothing else changes the frozen
/// blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refresh {
    /// The owner asked.
    OwnerRequest,
    /// A privacy-driven deletion, including a newly known secret (spec 06 ME-6).
    PrivacyDeletion,
    /// A project-access change.
    ProjectAccess,
}

impl Refresh {
    const fn tag(self) -> &'static str {
        match self {
            Refresh::OwnerRequest => "owner_request",
            Refresh::PrivacyDeletion => "privacy_deletion",
            Refresh::ProjectAccess => "project_access",
        }
    }
}

/// The frozen snapshots of one epoch (TR-14): restored, never recomputed, after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Epoch {
    generation: Generation,
    memory: String,
    profile: String,
    summary: Option<String>,
    archives: u64,
    announced: BTreeSet<u64>,
}

/// A summarization in progress: it records the generation it started under (TR-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Summarization {
    /// The epoch generation at its start.
    pub started_under: Generation,
}

/// The new snapshots an epoch transition stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshots {
    /// The new frozen memory block.
    pub memory: String,
    /// The new profile snapshot.
    pub profile: String,
}

/// Who an epoch record is written for (TR-28).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    /// The owner principal.
    pub principal: PrincipalId,
    /// The conversation's bot.
    pub actor_bot: AgentId,
}

/// The answer to an epoch transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    /// Committed: the new epoch. User info is re-rendered from it (TR-18).
    Committed {
        /// The new epoch.
        epoch: Epoch,
        /// The append.
        appended: Appended,
    },
    /// Discarded as stale: the epoch moved since the summary started. Nothing changed.
    Stale {
        /// The current generation.
        current: Generation,
    },
}

impl Epoch {
    /// The first epoch of a conversation (generation 0) with its initial snapshots.
    #[must_use]
    pub fn initial(snapshots: Snapshots) -> Self {
        Self {
            generation: Generation(0),
            memory: snapshots.memory,
            profile: snapshots.profile,
            summary: None,
            archives: 0,
            announced: BTreeSet::new(),
        }
    }

    /// The generation.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// The frozen memory block: byte-identical for every turn of the epoch.
    #[must_use]
    pub fn memory(&self) -> &str {
        &self.memory
    }

    /// The profile snapshot.
    #[must_use]
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// The committed summary, if this epoch came from a compaction.
    #[must_use]
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Summary archives so far; settle persists only when it changed (TR-18).
    #[must_use]
    pub const fn archives(&self) -> u64 {
        self.archives
    }

    /// Starts a summarization under this epoch.
    #[must_use]
    pub const fn summarize(&self) -> Summarization {
        Summarization {
            started_under: self.generation,
        }
    }

    /// Whether a profile edit `revision` should be announced now: once, never again (TR-14).
    /// Announcements carry into later epoch records, so a restart restores them; the runner
    /// journals an announcement made mid-epoch and replays it with
    /// [`Epoch::mark_announced`].
    pub fn announce(&mut self, revision: u64) -> bool {
        self.announced.insert(revision)
    }

    /// Records an announcement already made (when replaying the journal after a restart).
    pub fn mark_announced(&mut self, revision: u64) {
        self.announced.insert(revision);
    }

    fn record(
        &self,
        writer: &Writer,
        generation: Generation,
        snapshots: &Snapshots,
        summary: Option<&str>,
        cause: &str,
    ) -> JournalWrite {
        let mut fields = BTreeMap::from([
            ("generation".to_owned(), generation.0.to_string()),
            ("memory".to_owned(), snapshots.memory.clone()),
            ("profile".to_owned(), snapshots.profile.clone()),
            ("cause".to_owned(), cause.to_owned()),
            (
                "archives".to_owned(),
                (self.archives + u64::from(summary.is_some())).to_string(),
            ),
        ]);
        if let Some(summary) = summary {
            fields.insert("summary".to_owned(), summary.to_owned());
        }
        let announced: Vec<String> = self.announced.iter().map(u64::to_string).collect();
        fields.insert("announced".to_owned(), announced.join(","));
        JournalWrite::Entry(EntryWrite {
            entry_id: epoch_entry(generation),
            kind: EPOCH_KIND.to_owned(),
            principal: writer.principal.clone(),
            actor_bot: writer.actor_bot.clone(),
            fields,
            op: None,
        })
    }

    fn transition<J: Journal>(
        &self,
        journal: &mut J,
        expected: Generation,
        writer: &Writer,
        snapshots: Snapshots,
        summary: Option<String>,
        cause: &str,
    ) -> Result<Transition, J::Error> {
        let next = expected.next();
        let write = self.record(writer, next, &snapshots, summary.as_deref(), cause);
        let gate = Gate {
            pointer: EPOCH_POINTER.to_owned(),
            expected,
        };
        Ok(match journal.append_gated(&gate, &write)? {
            GateOutcome::Committed {
                appended,
                generation,
            } => Transition::Committed {
                epoch: Epoch {
                    generation,
                    memory: snapshots.memory,
                    profile: snapshots.profile,
                    archives: self.archives + u64::from(summary.is_some()),
                    summary,
                    announced: self.announced.clone(),
                },
                appended,
            },
            GateOutcome::Stale { current } => Transition::Stale { current },
        })
    }

    /// Commits a compaction (TR-23): one atomic, generation-checked append storing the
    /// summary, the new memory and profile snapshots and the new generation. It commits only
    /// if the epoch is still the one the summary started under.
    ///
    /// # Errors
    ///
    /// The journal failed; nothing was half-applied.
    pub fn commit<J: Journal>(
        &self,
        journal: &mut J,
        summarization: Summarization,
        summary: String,
        writer: &Writer,
        snapshots: Snapshots,
    ) -> Result<Transition, J::Error> {
        self.transition(
            journal,
            summarization.started_under,
            writer,
            snapshots,
            Some(summary),
            "compaction",
        )
    }

    /// An explicit refresh (TR-23): the same atomic transition without a summary.
    ///
    /// # Errors
    ///
    /// The journal failed.
    pub fn refresh<J: Journal>(
        &self,
        journal: &mut J,
        trigger: Refresh,
        writer: &Writer,
        snapshots: Snapshots,
    ) -> Result<Transition, J::Error> {
        self.transition(
            journal,
            self.generation,
            writer,
            snapshots,
            None,
            trigger.tag(),
        )
    }

    /// Restores an epoch from its journal record after a restart: the snapshots are read back
    /// byte-identical, never recomputed. `None` if the entry is not an epoch record.
    #[must_use]
    pub fn restore(entry: &EntryRead) -> Option<Self> {
        if entry.kind != EPOCH_KIND {
            return None;
        }
        let field = |k: &str| entry.fields.get(k);
        Some(Self {
            generation: Generation(field("generation")?.parse().ok()?),
            memory: field("memory")?.clone(),
            profile: field("profile")?.clone(),
            summary: field("summary").cloned(),
            archives: field("archives")?.parse().ok()?,
            announced: field("announced")
                .map(|list| {
                    list.split(',')
                        .filter(|s| !s.is_empty())
                        .filter_map(|s| s.parse().ok())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// The entry id of the epoch record of `generation`.
///
/// # Panics
///
/// Never: the id is a fixed ASCII prefix and a number.
#[must_use]
pub fn epoch_entry(generation: Generation) -> EntryId {
    #[expect(
        clippy::expect_used,
        reason = "a fixed prefix plus digits is always a valid entry id"
    )]
    EntryId::new(format!("epoch-{}", generation.0)).expect("valid entry id")
}

/// Where a summarization stands, as the waiting turn sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SummaryState {
    /// Still running.
    Running,
    /// Committed at `at`.
    Committed {
        /// When it committed.
        at: TimestampMs,
    },
    /// Failed or discarded as stale.
    Failed,
}

/// The answer to one poll of the exhaustion wait (TR-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExhaustionPoll {
    /// Keep waiting (counts as watchdog progress).
    Waiting,
    /// The summary committed in time: the same attempt continues from its last checkpoint in
    /// the new epoch.
    Continue,
    /// It failed, went stale or the deadline passed: the turn ends with the context-overflow
    /// dead end and the owner is told. A later commit still advances the epoch for the next
    /// turn.
    ContextOverflow,
    /// A cancel, supersede or quiesce ended the wait at once; the summarization keeps running.
    Interrupted(IntentionalStop),
}

/// The bounded wait for a summarization after context exhaustion (TR-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExhaustionWait {
    deadline: TimestampMs,
}

impl ExhaustionWait {
    /// Starts the wait at the moment exhaustion is detected.
    #[must_use]
    pub const fn detected(at: TimestampMs) -> Self {
        Self {
            deadline: at.plus(SUMMARY_DEADLINE),
        }
    }

    /// When the wait gives up.
    #[must_use]
    pub const fn deadline(&self) -> TimestampMs {
        self.deadline
    }

    /// Polls the wait.
    #[must_use]
    pub fn poll(
        &self,
        now: TimestampMs,
        state: SummaryState,
        stop: Option<IntentionalStop>,
    ) -> ExhaustionPoll {
        if let Some(stop) = stop {
            return ExhaustionPoll::Interrupted(stop);
        }
        match state {
            SummaryState::Committed { at } if at < self.deadline => ExhaustionPoll::Continue,
            SummaryState::Committed { .. } | SummaryState::Failed => {
                ExhaustionPoll::ContextOverflow
            }
            SummaryState::Running if now >= self.deadline => ExhaustionPoll::ContextOverflow,
            SummaryState::Running => ExhaustionPoll::Waiting,
        }
    }
}
