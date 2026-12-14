//! Exactly-once lookup-by-id for side effects (TR-27, TR-30). Node N15.
//!
//! Every side effect is written as intent, perform, outcome. After a restart an intent with
//! no outcome is uncertain; it is reconciled here at its destination by operation id before
//! anything is retried or continued. A call the model regenerates after a resume keeps the
//! operation id of the recorded intent it corresponds to.

use std::collections::BTreeSet;

use bot_proto::canonical::{CanonicalError, digest_of};
use bot_proto::ids::{AgentId, Digest, DurationMs, OperationId, Seq, TimestampMs};
use bot_proto::journal::OperationResult;
use serde::Serialize;

/// How often a found-running operation is looked up again (TR-30, tunable).
pub const LOOKUP_INTERVAL: DurationMs = DurationMs::secs(5);
/// The found-running wait bound (TR-30, tunable; the only deadline for every destination).
pub const FOUND_RUNNING_BOUND: DurationMs = DurationMs::secs(60);

/// A destination's class, declared in its own spec (TR-30).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DestinationClass {
    /// Answers a lookup by operation id.
    LookupCapable,
    /// Declared non-idempotent: an uncertain operation is never retried automatically.
    NonIdempotent,
    /// Declared read-only: outside the rule.
    ReadOnly,
}

impl DestinationClass {
    /// The class of a destination from its declaration: none is non-idempotent (TR-30).
    #[must_use]
    pub fn declared(declaration: Option<DestinationClass>) -> Self {
        declaration.unwrap_or(DestinationClass::NonIdempotent)
    }
}

/// A destination's answer to a lookup by operation id (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupAnswer {
    /// It ran; here is the outcome.
    FoundDone(OperationResult),
    /// It is still running.
    FoundRunning,
    /// It never ran, and a delayed copy of the original call is refused or runs at most once.
    NotFound,
    /// Anything else: an error, a malformed answer, the destination's own inconclusive answer.
    Inconclusive(String),
}

/// Why an outcome is unknown (TR-30): no automatic retry follows any of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unknown {
    /// The destination is declared non-idempotent or has no declaration.
    Unsupported,
    /// The lookup could not reach the destination.
    Unreachable,
    /// The destination answered inconclusively or malformed.
    Inconclusive,
    /// Still running at the found-running bound.
    StillRunning,
}

impl Unknown {
    /// The record tag.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Unknown::Unsupported => "unsupported",
            Unknown::Unreachable => "unreachable",
            Unknown::Inconclusive => "inconclusive",
            Unknown::StillRunning => "still_running",
        }
    }
}

/// Where an operation stands in the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// An intent with no outcome: reconcile it.
    Uncertain,
    /// Recorded unknown: it stays unknown across every later restart (TR-30, round 6).
    RecordedUnknown,
}

/// One step of a reconciliation (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Record this outcome; perform nothing; give the model this result.
    Record(OperationResult),
    /// Look up again at this time.
    LookAgainAt(TimestampMs),
    /// It never ran: it may be performed again, only under the same operation id (and, for a
    /// gated action, only after a fresh gate decision).
    PerformUnderSameId,
    /// Record the outcome unknown, tell the owner and tell the model not to assume either way.
    RecordUnknown(Unknown),
    /// An answer for an operation already recorded unknown: journal it as late on the unknown
    /// record and show it to the owner; never a tool result, never a perform.
    Late(LookupAnswer),
}

/// Reconciles one uncertain operation (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconciliation {
    class: DestinationClass,
    standing: Standing,
    started: TimestampMs,
}

impl Reconciliation {
    /// Starts reconciling at `now`.
    #[must_use]
    pub const fn new(class: DestinationClass, standing: Standing, now: TimestampMs) -> Self {
        Self {
            class,
            standing,
            started: now,
        }
    }

    /// Whether a lookup is worth making: not for a non-idempotent or read-only destination.
    #[must_use]
    pub const fn can_look_up(&self) -> bool {
        matches!(self.class, DestinationClass::LookupCapable)
    }

    /// Decides from a lookup answer at `now`; `None` means the lookup was unreachable.
    #[must_use]
    pub fn step(&self, now: TimestampMs, answer: Option<LookupAnswer>) -> Step {
        if self.standing == Standing::RecordedUnknown {
            return match answer {
                Some(answer) => Step::Late(answer),
                None => Step::RecordUnknown(Unknown::Unreachable),
            };
        }
        if !self.can_look_up() {
            return Step::RecordUnknown(Unknown::Unsupported);
        }
        match answer {
            None => Step::RecordUnknown(Unknown::Unreachable),
            Some(LookupAnswer::FoundDone(result)) => Step::Record(result),
            Some(LookupAnswer::NotFound) => Step::PerformUnderSameId,
            Some(LookupAnswer::Inconclusive(_)) => Step::RecordUnknown(Unknown::Inconclusive),
            Some(LookupAnswer::FoundRunning) => {
                let bound = self.started.plus(FOUND_RUNNING_BOUND);
                if now >= bound {
                    Step::RecordUnknown(Unknown::StillRunning)
                } else {
                    let next = now.plus(LOOKUP_INTERVAL);
                    Step::LookAgainAt(if next > bound { bound } else { next })
                }
            }
        }
    }
}

/// The tool of a delivery-path fingerprint (TR-30, round 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FingerprintTool {
    /// A delivery.
    Delivery,
    /// A reaction.
    Reaction,
}

#[derive(Serialize)]
struct FingerprintInput<'a, T: Serialize> {
    conversation: &'a str,
    bot: &'a AgentId,
    tool: FingerprintTool,
    input: &'a T,
}

/// The fingerprint of a delivery or reaction (TR-30): SHA-256 over the canonical JSON of the
/// conversation id, the bot id, the tool and its complete normalized input. Room posts and
/// gated actions use the spec 03 AR-19 fingerprint instead.
///
/// # Errors
///
/// The input has no canonical form.
pub fn fingerprint<T: Serialize>(
    conversation: &str,
    bot: &AgentId,
    tool: FingerprintTool,
    input: &T,
) -> Result<Digest, CanonicalError> {
    digest_of(&FingerprintInput {
        conversation,
        bot,
        tool,
        input,
    })
}

/// What a recorded intent's operation came to, as far as the journal knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentState {
    /// Intent only, not yet reconciled.
    Uncertain,
    /// The outcome is recorded.
    Settled(OperationResult),
    /// Reconciled as not-found: never ran.
    NotFound,
    /// Recorded unknown.
    Unknown,
}

/// A recorded operation intent, as the regenerated-call matcher sees it (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedIntent {
    /// The operation.
    pub op: OperationId,
    /// The logical work id it belongs to.
    pub work: String,
    /// Its fingerprint.
    pub fingerprint: Digest,
    /// Where it sits in the journal.
    pub seq: Seq,
    /// What it came to.
    pub state: IntentState,
}

/// The intents a new attempt may match: one logical work after a cutoff (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// The logical work id (own work, or work carried into this turn).
    pub work: String,
    /// Intents at or before this sequence are not matchable: the resumed checkpoint, or the
    /// start of the work's first attempt when none was resumed, or a carried work's last
    /// checkpoint.
    pub after: Seq,
}

/// What a regenerated call gets (TR-30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Correspondence {
    /// No corresponding intent: a new operation with a new operation id.
    New,
    /// Found-done earlier: return the recorded result; perform nothing.
    Recorded {
        /// The intent's operation id.
        op: OperationId,
        /// The recorded result.
        result: OperationResult,
    },
    /// Reconciled not-found: perform under the intent's operation id.
    PerformUnder(OperationId),
    /// Uncertain or unknown: do not perform; tell the model the outcome is unknown.
    OutcomeUnknown(OperationId),
}

/// Matches regenerated calls to recorded intents (TR-30): same logical work (or carried), after
/// the cutoff, not yet matched in this attempt, equal fingerprint; the earliest in journal
/// order wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matcher {
    intents: Vec<RecordedIntent>,
    matched: BTreeSet<OperationId>,
}

impl Matcher {
    /// The matchable intents of a new attempt.
    #[must_use]
    pub fn new(intents: impl IntoIterator<Item = RecordedIntent>, scopes: &[Scope]) -> Self {
        let mut intents: Vec<RecordedIntent> = intents
            .into_iter()
            .filter(|i| scopes.iter().any(|s| s.work == i.work && i.seq > s.after))
            .collect();
        intents.sort_by_key(|i| i.seq);
        Self {
            intents,
            matched: BTreeSet::new(),
        }
    }

    /// Matches one call by its fingerprint.
    pub fn correspond(&mut self, fingerprint: &Digest) -> Correspondence {
        let Some(intent) = self
            .intents
            .iter()
            .find(|i| &i.fingerprint == fingerprint && !self.matched.contains(&i.op))
        else {
            return Correspondence::New;
        };
        self.matched.insert(intent.op.clone());
        let op = intent.op.clone();
        match &intent.state {
            IntentState::Settled(result) => Correspondence::Recorded {
                op,
                result: result.clone(),
            },
            IntentState::NotFound => Correspondence::PerformUnder(op),
            IntentState::Uncertain | IntentState::Unknown => Correspondence::OutcomeUnknown(op),
        }
    }

    /// Every intent in scope, matched or not: when this turn is superseded before a checkpoint
    /// records them they are carried onward under their original operation ids (TR-30,
    /// rounds 5 and 6).
    #[must_use]
    pub fn in_scope(&self) -> &[RecordedIntent] {
        &self.intents
    }
}
