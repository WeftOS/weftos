//! Retry and stall policy (TR-8, TR-8a to TR-8e, TR-8g, TR-24): first-token inactivity
//! deadline, eligibility, cause-chain precedence, backoff with equal jitter, server pacing,
//! reporting. Node N02 (lane A).
//!
//! Everything here is pure: time arrives as [`TimestampMs`] values read from the clock port by
//! the caller, and randomness comes from a [`Jitter`] source the caller seeds.

use std::fmt;

use bot_proto::event::EventBody;
use bot_proto::ids::{AgentId, AttemptId, DurationMs, TimestampMs};
use bot_proto::lane::RequestSource;
use bot_proto::turn::{
    OVERLOAD_RETRY, ROUTINE_RETRY, RetryOutcome, RetryPolicy, RetryReport, RunnerUpdate,
    SERVER_PACE_CAP, STALL_BASE, stall_deadline,
};

use crate::ports::{Cause, CoreEvent, ModelFailure, Progress, WaitKind};

/// The retry policy for a turn's origin (TR-24): the routine policy for routine-originated
/// turns, the overload policy for every other turn. There is no third policy.
#[must_use]
pub const fn policy_for(source: RequestSource) -> RetryPolicy {
    match source {
        RequestSource::Routine => ROUTINE_RETRY,
        _ => OVERLOAD_RETRY,
    }
}

/// Why a failure is not retryable (TR-8c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Dead {
    /// Flagged terminal.
    Terminal,
    /// Flagged non-retriable.
    NonRetriable,
    /// Flagged action-required.
    ActionRequired,
    /// A denial.
    Denial,
    /// A context-overflow dead end.
    ContextOverflow,
    /// A conversation-size refusal.
    SizeRefusal,
    /// No transient class and no retryable flag anywhere in the chain.
    NotTransient,
}

/// Classifies a failure's cause chain (TR-8c). A dead-end flag anywhere in the chain wins over
/// a transient class or a retryable flag anywhere else; otherwise a transient class or an
/// explicit retryable flag anywhere makes the failure retryable.
///
/// # Errors
///
/// The failure is not retryable; the error names the first dead-end flag in chain order, or
/// [`Dead::NotTransient`] when nothing in the chain is retryable.
pub fn classify(causes: &[Cause]) -> Result<(), Dead> {
    let dead = causes.iter().find_map(|cause| match cause {
        Cause::Terminal => Some(Dead::Terminal),
        Cause::NonRetriable => Some(Dead::NonRetriable),
        Cause::ActionRequired => Some(Dead::ActionRequired),
        Cause::Denial => Some(Dead::Denial),
        Cause::ContextOverflow => Some(Dead::ContextOverflow),
        Cause::SizeRefusal => Some(Dead::SizeRefusal),
        Cause::Transient(_) | Cause::RetryableFlag | Cause::Other(_) => None,
    });
    if let Some(dead) = dead {
        return Err(dead);
    }
    let retryable = causes
        .iter()
        .any(|cause| matches!(cause, Cause::Transient(_) | Cause::RetryableFlag));
    if retryable {
        Ok(())
    } else {
        Err(Dead::NotTransient)
    }
}

/// How an attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptFailure {
    /// The inactivity deadline passed: the attempt was cancelled non-intentionally and is
    /// retryable (TR-8a).
    Stall,
    /// The provider reported a failure.
    Provider(ModelFailure),
}

impl AttemptFailure {
    /// A short, secret-free reason for reports (TR-8g).
    #[must_use]
    pub fn reason(&self) -> String {
        match self {
            Self::Stall => "first-token stall".to_owned(),
            Self::Provider(failure) => format!("provider error: {}", failure.message),
        }
    }

    fn retry_after(&self) -> Option<&str> {
        match self {
            Self::Stall => None,
            Self::Provider(failure) => failure.retry_after.as_deref(),
        }
    }
}

/// An intentional stop: never retried (TR-8b) and ends any wait at once (TR-24, TR-31).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntentionalStop {
    /// The owner cancelled.
    OwnerCancel,
    /// A newer owner message superseded the turn (TR-20).
    Supersede,
    /// The turn stopped for a widget choice (TR-31).
    WidgetWait,
    /// The host is quiescing for an upgrade (TR-7).
    Quiesce,
    /// The turn parked on a pending approval (TR-31).
    ApprovalWait,
}

/// A routine-supplied retry predicate's answer (TR-8b). It is ANDed with the rule, so it can
/// only veto a retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RoutineVerdict {
    /// The turn has no routine predicate.
    #[default]
    Absent,
    /// The predicate allows a retry.
    Allow,
    /// The predicate refuses a retry.
    Veto,
}

/// What the retry rule needs to know about the turn when an attempt fails (TR-8b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Eligibility {
    /// An intentional stop in force, if any.
    pub stop: Option<IntentionalStop>,
    /// A transcript append failed after the last checkpoint.
    pub append_error_after_checkpoint: bool,
    /// The stream produced output in this turn.
    pub output_produced: bool,
    /// A resume checkpoint exists.
    pub resume_checkpoint: bool,
    /// The routine predicate's answer.
    pub routine: RoutineVerdict,
}

/// Why a retry is not allowed (TR-8b, TR-8c).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ineligible {
    /// An intentional stop.
    Stopped(IntentionalStop),
    /// A transcript append failed after the checkpoint.
    AppendError,
    /// Output was produced and no resume checkpoint exists.
    OutputWithoutCheckpoint,
    /// The failure is not retryable.
    NotRetryable(Dead),
    /// The routine predicate refused.
    RoutineVeto,
}

impl Eligibility {
    /// Applies TR-8b to `failure`.
    ///
    /// # Errors
    ///
    /// The retry is not allowed; the error names the first rule that refused it.
    pub fn check(&self, failure: &AttemptFailure) -> Result<(), Ineligible> {
        if let Some(stop) = self.stop {
            return Err(Ineligible::Stopped(stop));
        }
        if self.append_error_after_checkpoint {
            return Err(Ineligible::AppendError);
        }
        if self.output_produced && !self.resume_checkpoint {
            return Err(Ineligible::OutputWithoutCheckpoint);
        }
        if let AttemptFailure::Provider(model) = failure {
            classify(&model.causes).map_err(Ineligible::NotRetryable)?;
        }
        if self.routine == RoutineVerdict::Veto {
            return Err(Ineligible::RoutineVeto);
        }
        Ok(())
    }
}

/// Largest hint kept before the 30 s cap applies: about 31,000 years, far above any cap.
const MAX_HINT_MS: f64 = 1e15;

/// Parses a server retry-after hint in seconds (TR-8e). A hint that is negative, unparsable
/// or not a finite number is ignored (`None`).
#[must_use]
pub fn parse_retry_after(hint: &str) -> Option<DurationMs> {
    let secs: f64 = hint.trim().parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    // Finite and non-negative here; an absurd hint saturates (the 30 s cap applies later).
    let ms = (secs * 1_000.0).round().min(MAX_HINT_MS);
    Some(DurationMs(ms as u64))
}

/// A source of uniform random integers for jitter. The host seeds it from real randomness;
/// tests seed it with a constant.
pub trait Jitter {
    /// A uniform integer in `0..=max`.
    fn pick(&mut self, max: u64) -> u64;
}

/// A small deterministic generator (SplitMix64) for jitter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeededJitter(u64);

impl SeededJitter {
    /// A generator seeded with `seed`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

impl Jitter for SeededJitter {
    fn pick(&mut self, max: u64) -> u64 {
        match max.checked_add(1) {
            Some(span) => self.next_u64() % span,
            None => self.next_u64(),
        }
    }
}

/// The delay before a retry and where it came from (TR-8d, TR-8e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delay {
    /// How long to wait.
    pub wait: DurationMs,
    /// Whether the delay came from a valid server hint.
    pub server_paced: bool,
}

/// The delay before retry `n` (from 1), per TR-24: a valid server hint gives the hint plus up
/// to 50 percent jitter, capped at 30 s (TR-8e); otherwise `min(cap, base * 2^(n-1))` with
/// equal jitter, the cap applied before jitter (TR-8d).
#[must_use]
pub fn retry_delay(
    policy: &RetryPolicy,
    n: u32,
    hint: Option<&str>,
    jitter: &mut impl Jitter,
) -> Delay {
    if let Some(hint) = hint.and_then(parse_retry_after) {
        let extra = jitter.pick(hint.0 / 2);
        let wait = hint.0.saturating_add(extra).min(SERVER_PACE_CAP.0);
        return Delay {
            wait: DurationMs(wait),
            server_paced: true,
        };
    }
    let e = policy.exponential(n).0;
    let half = e / 2;
    let wait = half.saturating_add(jitter.pick(e - half));
    Delay {
        wait: DurationMs(wait),
        server_paced: false,
    }
}

/// The first-token inactivity deadline of one attempt (TR-8a, TR-24). It is armed at dispatch
/// and re-armed by every event the provider streams for the attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InactivityDeadline {
    length: Option<DurationMs>,
    last_activity: TimestampMs,
}

impl InactivityDeadline {
    /// Arms the deadline at dispatch, `retries_done` retries into the turn. A zero `base`
    /// disables it.
    #[must_use]
    pub fn arm(base: DurationMs, retries_done: u32, now: TimestampMs) -> Self {
        Self {
            length: stall_deadline(base, retries_done),
            last_activity: now,
        }
    }

    /// Re-arms the deadline on qualifying activity.
    pub fn activity(&mut self, now: TimestampMs) {
        self.last_activity = self.last_activity.max(now);
    }

    /// The deadline's length, or `None` when disabled.
    #[must_use]
    pub const fn length(&self) -> Option<DurationMs> {
        self.length
    }

    /// When the deadline passes, or `None` when disabled.
    #[must_use]
    pub fn expires_at(&self) -> Option<TimestampMs> {
        self.length.map(|len| self.last_activity.plus(len))
    }

    /// Whether the deadline has passed at `now`.
    #[must_use]
    pub fn expired(&self, now: TimestampMs) -> bool {
        self.expires_at().is_some_and(|at| now >= at)
    }
}

/// What the retry loop decided after a failed attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision {
    /// Wait `report.delay`, then start attempt `report.attempt + 1`.
    Retry(RetryReport),
    /// Stop: the report's outcome is exhausted or ineligible.
    GiveUp(RetryReport),
}

impl RetryDecision {
    /// The report, which must be emitted either way (TR-8g).
    #[must_use]
    pub const fn report(&self) -> &RetryReport {
        match self {
            Self::Retry(report) | Self::GiveUp(report) => report,
        }
    }
}

/// The retry loop of one turn (TR-24): counts attempts from 1 and decides after each failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryLoop {
    policy: RetryPolicy,
    stall_base: DurationMs,
    attempt: u32,
}

impl RetryLoop {
    /// A loop at attempt 1 with `policy` and the default stall base of 150 s.
    #[must_use]
    pub const fn new(policy: RetryPolicy) -> Self {
        Self::with_stall_base(policy, STALL_BASE)
    }

    /// A loop with an explicit stall base; zero disables the first-token deadline.
    #[must_use]
    pub const fn with_stall_base(policy: RetryPolicy, stall_base: DurationMs) -> Self {
        Self {
            policy,
            stall_base,
            attempt: 1,
        }
    }

    /// The current attempt number, from 1.
    #[must_use]
    pub const fn attempt(&self) -> u32 {
        self.attempt
    }

    /// The policy in force.
    #[must_use]
    pub const fn policy(&self) -> RetryPolicy {
        self.policy
    }

    /// Arms the inactivity deadline for the current attempt at dispatch.
    #[must_use]
    pub fn arm(&self, now: TimestampMs) -> InactivityDeadline {
        InactivityDeadline::arm(self.stall_base, self.attempt.saturating_sub(1), now)
    }

    /// Decides what follows a failed attempt and, on a retry, moves to the next attempt.
    pub fn decide(
        &mut self,
        eligibility: &Eligibility,
        failure: &AttemptFailure,
        jitter: &mut impl Jitter,
    ) -> RetryDecision {
        let reason = failure.reason();
        if let Err(why) = eligibility.check(failure) {
            return RetryDecision::GiveUp(RetryReport {
                attempt: self.attempt,
                delay: DurationMs(0),
                server_paced: false,
                outcome: RetryOutcome::Ineligible,
                reason: format!("{reason}; {}", IneligibleText(why)),
            });
        }
        if self.attempt >= self.policy.attempts {
            return RetryDecision::GiveUp(RetryReport {
                attempt: self.attempt,
                delay: DurationMs(0),
                server_paced: false,
                outcome: RetryOutcome::Exhausted,
                reason,
            });
        }
        let delay = retry_delay(&self.policy, self.attempt, failure.retry_after(), jitter);
        let report = RetryReport {
            attempt: self.attempt,
            delay: delay.wait,
            server_paced: delay.server_paced,
            outcome: RetryOutcome::Retrying,
            reason,
        };
        self.attempt = self.attempt.saturating_add(1);
        RetryDecision::Retry(report)
    }
}

struct IneligibleText(Ineligible);

impl fmt::Display for IneligibleText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Ineligible::Stopped(stop) => write!(f, "intentional stop ({stop:?})"),
            Ineligible::AppendError => f.write_str("transcript append error after checkpoint"),
            Ineligible::OutputWithoutCheckpoint => f.write_str("output produced, no checkpoint"),
            Ineligible::NotRetryable(dead) => write!(f, "not retryable ({dead:?})"),
            Ineligible::RoutineVeto => f.write_str("routine predicate refused"),
        }
    }
}

/// The answer to one poll of a backoff wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitPoll {
    /// Still waiting.
    Waiting {
        /// Time left.
        remaining: DurationMs,
    },
    /// The delay passed: start the next attempt.
    Elapsed,
    /// An intentional stop ended the wait at once; no further attempt starts (TR-24).
    Interrupted(IntentionalStop),
}

/// A backoff wait before a scheduled retry (TR-8d, TR-8e, TR-24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffWait {
    until: TimestampMs,
}

impl BackoffWait {
    /// Starts a wait of `delay` at `now`.
    #[must_use]
    pub const fn begin(now: TimestampMs, delay: DurationMs) -> Self {
        Self {
            until: now.plus(delay),
        }
    }

    /// When the wait ends.
    #[must_use]
    pub const fn until(&self) -> TimestampMs {
        self.until
    }

    /// Polls the wait. A stop wins over an elapsed delay.
    #[must_use]
    pub fn poll(&self, now: TimestampMs, stop: Option<IntentionalStop>) -> WaitPoll {
        if let Some(stop) = stop {
            return WaitPoll::Interrupted(stop);
        }
        if now >= self.until {
            WaitPoll::Elapsed
        } else {
            WaitPoll::Waiting {
                remaining: self.until.since(now),
            }
        }
    }
}

/// Whether a turn's retry state is shown to the UI (spec 01 inputs: the hidden flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Visibility {
    /// A normal turn.
    Shown,
    /// An internal turn: no retrying state is streamed to the UI.
    Hidden,
}

/// What one retry report produces (TR-8g): a transport event for shown turns and always a
/// diagnostics record, which the runner journals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reporting {
    /// The transport event; `None` for a hidden turn.
    pub wire: Option<CoreEvent>,
    /// The diagnostics record.
    pub diagnostics: RetryReport,
}

/// Builds the reporting of one retry, exhaustion or ineligible give-up (TR-8g).
#[must_use]
pub fn report(actor_bot: &AgentId, report: RetryReport, visibility: Visibility) -> Reporting {
    let wire = match visibility {
        Visibility::Shown => Some(CoreEvent::Wire {
            actor_bot: actor_bot.clone(),
            body: Box::new(EventBody::Runner {
                actor_bot: actor_bot.clone(),
                update: RunnerUpdate::Retrying {
                    report: report.clone(),
                },
            }),
        }),
        Visibility::Hidden => None,
    };
    Reporting {
        wire,
        diagnostics: report,
    }
}

/// The watchdog progress event for a wait's start (TR-24, GW-16).
#[must_use]
pub fn wait_began(actor_bot: &AgentId, attempt: &AttemptId, kind: WaitKind) -> CoreEvent {
    CoreEvent::Progress {
        actor_bot: actor_bot.clone(),
        attempt: attempt.clone(),
        progress: Progress::WaitBegan(kind),
    }
}

/// The watchdog progress event for a wait's end (TR-24, GW-16).
#[must_use]
pub fn wait_ended(actor_bot: &AgentId, attempt: &AttemptId, kind: WaitKind) -> CoreEvent {
    CoreEvent::Progress {
        actor_bot: actor_bot.clone(),
        attempt: attempt.clone(),
        progress: Progress::WaitEnded(kind),
    }
}
