//! The bot computer (spec 09): seats, health classes, hand-off and hand-back, and driving
//! liveness. The computer is a pool workload of kind `computer`; placement and the exec
//! interface are M7.

use serde::{Deserialize, Serialize};

use crate::ids::{
    AgentId, DurationMs, HandoffId, NodeId, PrincipalId, RequestId, TimestampMs, WorkloadId,
};
use crate::policy::Principals;
use crate::wire_enum;

/// Health probe timeout (BX-2).
pub const PING_TIMEOUT: DurationMs = DurationMs(1_500);
/// Most window seats on one computer (BX-6).
pub const SEATS_MAX: u32 = 100;
/// The fixed logical monitor size, width then height (BX-8).
pub const MONITOR: (u32, u32) = (1280, 800);
/// The window in which owner input counts toward "driving" (BX-12).
pub const DRIVING_WINDOW: DurationMs = DurationMs::secs(10);
/// Impactful inputs inside the window that mark the owner as driving (BX-12).
pub const DRIVING_MIN_INPUTS: usize = 3;

wire_enum! {
    /// A health probe's class (BX-2).
    pub enum HealthClass {
        /// Answered.
        Ok = "ok",
        /// Deadline exceeded.
        Timeout = "timeout",
        /// Connection refused.
        Refused = "refused",
        /// Anything else.
        Crash = "crash",
    }
}

/// A health probe result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    /// The class.
    pub class: HealthClass,
    /// Round-trip time, when answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
}

wire_enum! {
    /// A seat's state (spec 09 seat state machine).
    pub enum SeatState {
        /// No seat yet.
        Unassigned = "unassigned",
        /// Being assigned.
        Assigning = "assigning",
        /// Ready.
        Ready = "ready",
        /// The bot is using it.
        InUse = "in_use",
        /// The owner has it.
        HandedToOwner = "handed_to_owner",
        /// Released.
        Released = "released",
        /// Bring-up failed and the assignment was rolled back.
        RolledBack = "rolled_back",
    }
}

/// A window seat on a shared computer (BX-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    /// The seat index, below [`SEATS_MAX`].
    pub index: u32,
    /// The computer.
    pub computer: ComputerRef,
    /// The bot that holds it.
    pub actor_bot: AgentId,
    /// State.
    pub state: SeatState,
}

/// A reference to a computer workload on the pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputerRef {
    /// The workload (kind `computer`).
    pub workload: WorkloadId,
    /// The node it runs on.
    pub node: NodeId,
}

wire_enum! {
    /// Why a bot asks the owner onto its desktop (BX-5).
    pub enum HelpReason {
        /// A sign-in.
        SignIn = "sign_in",
        /// A human check.
        HumanCheck = "human_check",
        /// A second factor.
        SecondFactor = "second_factor",
        /// A permission prompt.
        Permission = "permission",
        /// A payment step.
        Payment = "payment",
        /// Something else; see the detail.
        Other = "other",
    }
}

/// A hand-off: the bot pauses and asks the owner to act on its desktop (BX-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    /// The hand-off.
    pub id: HandoffId,
    /// The human asked.
    pub principal: PrincipalId,
    /// The bot asking.
    pub actor_bot: AgentId,
    /// The waiting request, resumed on hand-back.
    pub request: RequestId,
    /// Why.
    pub reason: HelpReason,
    /// When it was raised.
    pub created_at: TimestampMs,
}

impl Principals for Handoff {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// Whether the owner is driving the desktop (BX-12): at least three impactful inputs within the
/// last ten seconds. `inputs` are input times, any order.
#[must_use]
pub fn owner_driving(inputs: &[TimestampMs], now: TimestampMs) -> bool {
    inputs
        .iter()
        .filter(|t| **t <= now && now.since(**t) <= DRIVING_WINDOW)
        .count()
        >= DRIVING_MIN_INPUTS
}

/// Whether a display or window-owner token uses only letters, digits, `_` and `-` (BX-7).
#[must_use]
pub fn window_token_ok(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driving_needs_three_recent_inputs() {
        let now = TimestampMs(100_000);
        assert!(owner_driving(
            &[
                TimestampMs(95_000),
                TimestampMs(96_000),
                TimestampMs(99_000)
            ],
            now
        ));
        assert!(!owner_driving(
            &[
                TimestampMs(80_000),
                TimestampMs(96_000),
                TimestampMs(99_000)
            ],
            now
        ));
    }

    #[test]
    fn window_tokens_are_restricted() {
        assert!(window_token_ok("seat_7-a"));
        assert!(!window_token_ok("seat 7"));
        assert!(!window_token_ok(""));
    }
}
