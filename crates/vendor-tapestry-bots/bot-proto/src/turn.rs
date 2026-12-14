//! One turn (spec 01): stages, runner updates, results and flags, lifecycle, activity and holds,
//! interrupts, and the retry numbers (TR-8a to TR-8g).
//!
//! The turn runner is M2. The retry bounds here are pure arithmetic so fixtures can check them.

use serde::{Deserialize, Serialize};

use crate::delivery::Delivery;
use crate::ids::{
    AgentId, DurationMs, EntryId, MessageAddress, PrincipalId, RequestId, TimestampMs, ToolCallId,
};
use crate::policy::Principals;
use crate::wire_enum;

/// A turn fails at this many model steps (TR-19).
pub const MAX_STEPS: u32 = 5_000;
/// Base first-token stall deadline, doubled per retry already made (TR-8a).
pub const STALL_BASE: DurationMs = DurationMs::secs(150);
/// Cap on a server-paced wait (TR-8e).
pub const SERVER_PACE_CAP: DurationMs = DurationMs::secs(30);
/// Tool calls since the last delivery before the "you have been quiet" reminder (TR-3).
pub const QUIET_TOOL_CALLS: u32 = 6;

wire_enum! {
    /// The six normative stages of a turn, plus idle (TR-19).
    pub enum TurnStage {
        /// No turn.
        Idle = "idle",
        /// Input accepted; `started` emitted.
        Accepted = "accepted",
        /// Preparing (size guard, tools, epoch).
        Preparing = "preparing",
        /// Dispatched; an interrupt now cancels with partial output.
        Dispatched = "dispatched",
        /// Streaming model steps.
        Streaming = "streaming",
        /// Persisting final state.
        Settling = "settling",
        /// Ended; `ended` emitted exactly once.
        Ended = "ended",
    }
}

wire_enum! {
    /// Why a turn stopped early (TR-6, TR-7, TR-19).
    #[non_exhaustive]
    pub enum InterruptReason {
        /// A new owner message arrived.
        UserMessage = "user_message",
        /// Steered by a parent (interrupt, then continue).
        Steer = "steer",
        /// Cancelled.
        Cancel = "cancel",
        /// The host is quiescing for an upgrade; resumable.
        QuiesceForUpgrade = "quiesce_for_upgrade",
        /// A widget question is waiting for the owner.
        AwaitingUserSelection = "awaiting_user_selection",
        /// The step cap was reached.
        StepCap = "step_cap",
    }
}

/// Token usage of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Usage {
    /// Input tokens.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Cache reads.
    pub cache_read: u64,
    /// Cache writes.
    pub cache_write: u64,
}

wire_enum! {
    /// How a retry report ends (TR-8g).
    pub enum RetryOutcome {
        /// Retrying after the delay.
        Retrying = "retrying",
        /// Out of attempts.
        Exhausted = "exhausted",
        /// Not eligible to retry (TR-8b).
        Ineligible = "ineligible",
    }
}

/// A retry report (TR-8g).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryReport {
    /// Attempt number, from 1.
    pub attempt: u32,
    /// The delay before the next attempt.
    pub delay: DurationMs,
    /// Whether the delay came from the server's hint.
    pub server_paced: bool,
    /// Outcome.
    pub outcome: RetryOutcome,
    /// Short reason, shown in the retrying row (UI-6).
    pub reason: String,
}

/// Runner updates streamed to clients (spec 01 "Outputs").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunnerUpdate {
    /// Private working text (never shown as a delivery).
    TextDelta {
        /// The text.
        text: String,
    },
    /// Reasoning text.
    ThinkingDelta {
        /// The text.
        text: String,
    },
    /// A tool call.
    ToolCall {
        /// The call.
        id: ToolCallId,
        /// The tool.
        tool: String,
        /// Status.
        status: crate::entry::ToolStatus,
        /// Short summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    /// A delivery.
    Delivery {
        /// Its address.
        address: MessageAddress,
        /// The delivery.
        delivery: Delivery,
        /// When.
        at: TimestampMs,
    },
    /// A reaction (counts as delivery, TR-1).
    Reaction {
        /// The entry reacted to.
        target: EntryId,
        /// The emoji.
        emoji: String,
    },
    /// The request id of the turn.
    RequestId {
        /// The id.
        id: RequestId,
    },
    /// Retrying (not sent for hidden turns).
    Retrying {
        /// The report.
        report: RetryReport,
    },
    /// The turn ended.
    TurnEnded {
        /// Usage.
        usage: Usage,
    },
}

/// The four result flags of a turn (spec 01 "Outputs").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TurnFlags {
    /// The host paused the runner for an upgrade.
    pub quiesced: bool,
    /// A widget question is open.
    pub awaiting_choice: bool,
    /// The stream emitted anything.
    pub produced_output: bool,
    /// The turn ended after only silent tool calls (TR-2).
    pub silent_end: bool,
}

/// A turn's result (TR-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnResult {
    /// The human the turn acted for.
    pub principal: PrincipalId,
    /// The bot that ran it.
    pub actor_bot: AgentId,
    /// The request.
    pub request: RequestId,
    /// Collected private text.
    pub text: String,
    /// Deliveries made.
    pub deliveries: u32,
    /// Whether a reaction was made.
    pub reacted: bool,
    /// Whether it was aborted.
    pub aborted: bool,
    /// Flags.
    pub flags: TurnFlags,
}

impl TurnResult {
    /// A turn with at least one delivery or a reaction answered the owner (TR-1).
    #[must_use]
    pub const fn answered(&self) -> bool {
        self.deliveries > 0 || self.reacted
    }
}

impl Principals for TurnResult {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// Lifecycle events: `started` on acceptance, `ended` exactly once in every outcome (TR-19, GW-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Lifecycle {
    /// The turn was accepted.
    Started {
        /// The request.
        request: RequestId,
        /// The bot.
        actor_bot: AgentId,
    },
    /// The turn ended.
    Ended {
        /// The request.
        request: RequestId,
        /// The bot.
        actor_bot: AgentId,
        /// Set when it ended early.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupted: Option<InterruptReason>,
    },
}

/// What a bot is doing now, with named holds that keep a brief state visible (GW-8, UI-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Activity {
    /// Nothing.
    Idle,
    /// Thinking.
    Thinking,
    /// Running a tool.
    Tool {
        /// The tool name.
        name: String,
    },
    /// Waiting for the owner (a question or a held action).
    WaitingOnUser,
    /// Composing a delivery.
    Composing,
    /// Retrying.
    Retrying {
        /// Why.
        reason: String,
    },
}

/// A named hold on an activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    /// The hold's name.
    pub name: String,
    /// When it lapses.
    pub until: TimestampMs,
}

/// A retry policy (TR-8d, TR-24). Exponential from `base` with a cap, then equal jitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryPolicy {
    /// Attempts in total, counting the initial call as attempt 1 (TR-24): 3 attempts are the
    /// initial call plus 2 retries.
    pub attempts: u32,
    /// Base delay.
    pub base: DurationMs,
    /// Cap.
    pub cap: DurationMs,
}

/// The overload policy: 3 attempts, base 750 ms, cap 6 s (TR-8d, tunable).
pub const OVERLOAD_RETRY: RetryPolicy = RetryPolicy {
    attempts: 3,
    base: DurationMs(750),
    cap: DurationMs::secs(6),
};

/// The routine policy: 4 attempts, base 1 s, cap 15 s (TR-8d, tunable).
pub const ROUTINE_RETRY: RetryPolicy = RetryPolicy {
    attempts: 4,
    base: DurationMs::secs(1),
    cap: DurationMs::secs(15),
};

impl RetryPolicy {
    /// Retries after the initial call: `attempts - 1` (TR-24).
    #[must_use]
    pub const fn retries(&self) -> u32 {
        self.attempts.saturating_sub(1)
    }

    /// The exponential delay before retry `n` (from 1), capped: `min(cap, base * 2^(n-1))`.
    #[must_use]
    pub fn exponential(&self, n: u32) -> DurationMs {
        let factor = 1u64.checked_shl(n.saturating_sub(1)).unwrap_or(u64::MAX);
        DurationMs(self.base.0.saturating_mul(factor).min(self.cap.0))
    }

    /// Equal-jitter bounds before retry `n`: half fixed, half random, so the delay lies in
    /// `[e/2, e]` where `e` is [`RetryPolicy::exponential`].
    #[must_use]
    pub fn bounds(&self, n: u32) -> (DurationMs, DurationMs) {
        let e = self.exponential(n).0;
        (DurationMs(e / 2), DurationMs(e))
    }
}

/// Bounds of a server-paced wait (TR-8e): the hint plus up to 50 percent jitter, capped at 30 s.
#[must_use]
pub fn server_paced_bounds(hint: DurationMs) -> (DurationMs, DurationMs) {
    let cap = SERVER_PACE_CAP.0;
    let lo = hint.0.min(cap);
    let hi = hint.0.saturating_add(hint.0 / 2).min(cap);
    (DurationMs(lo), DurationMs(hi))
}

/// The first-token stall deadline after `retries_done` retries (TR-8a): base doubled per retry.
/// A zero base disables it (`None`).
#[must_use]
pub fn stall_deadline(base: DurationMs, retries_done: u32) -> Option<DurationMs> {
    if base.0 == 0 {
        return None;
    }
    let factor = 1u64.checked_shl(retries_done).unwrap_or(u64::MAX);
    Some(DurationMs(base.0.saturating_mul(factor)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overload_vector() {
        // TR-24: 3 attempts are the initial call plus 2 retries.
        assert_eq!(OVERLOAD_RETRY.retries(), 2);
        let got: Vec<_> = (1..=OVERLOAD_RETRY.retries())
            .map(|n| OVERLOAD_RETRY.bounds(n))
            .collect();
        assert_eq!(
            got,
            vec![
                (DurationMs(375), DurationMs(750)),
                (DurationMs(750), DurationMs(1_500)),
            ]
        );
    }

    #[test]
    fn pace_is_capped() {
        assert_eq!(
            server_paced_bounds(DurationMs::secs(40)),
            (DurationMs::secs(30), DurationMs::secs(30))
        );
        assert_eq!(stall_deadline(DurationMs(0), 2), None);
    }
}
