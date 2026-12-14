//! Per-bot run lanes, queue items, queue reports and the watchdog (GW-6, GW-7, GR-12, CA-5).
//!
//! Three FIFO lanes with strict priority user > agent > background, non-preemptive: the lane
//! picker never kills a running turn for new work. Interruption is the runner's business and
//! happens only as spec 01 TR-20 says (see [`crate::control`]). [`pick_next`] and
//! [`WatchdogPolicy::classify`] are pure reference rules for the fixtures; the scheduler is M2.

use serde::{Deserialize, Serialize};

use crate::ids::{AckToken, AgentId, DurationMs, PrincipalId, RequestId, TimestampMs};
use crate::policy::Principals;
use crate::wire_enum;

wire_enum! {
    /// A run lane, highest priority first.
    pub enum Lane {
        /// The owner's own messages.
        User = "user",
        /// Other bots, every room-member turn whoever posted, routine-nested work (CA-5, GR-12).
        Agent = "agent",
        /// Revived completions and hidden turns (SB-13).
        Background = "background",
    }
}

impl Lane {
    /// Priority rank, 0 highest.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Lane::User => 0,
            Lane::Agent => 1,
            Lane::Background => 2,
        }
    }
}

wire_enum! {
    /// Where queued work came from (spec 01 inputs; GR-12; SB-13).
    pub enum RequestSource {
        /// The owner typed it.
        User = "user",
        /// Another bot sent it.
        Agent = "agent",
        /// A routine fired.
        Routine = "routine",
        /// A room asked this member to take a turn because a bot posted.
        RoomMember = "room_member",
        /// A room asked this member to take a turn because the owner posted. Agent lane, but
        /// ahead of bot-originated items (GW-6 v1, GR-12).
        RoomOwnerPost = "room_owner_post",
        /// A child finished.
        ChildWake = "child_wake",
        /// Background work finished.
        BackgroundWake = "background_wake",
        /// An administrative broadcast.
        Broadcast = "broadcast",
    }
}

impl RequestSource {
    /// The lane this source queues on.
    #[must_use]
    pub const fn lane(self) -> Lane {
        match self {
            RequestSource::User => Lane::User,
            RequestSource::Agent
            | RequestSource::Routine
            | RequestSource::Broadcast
            | RequestSource::RoomMember
            | RequestSource::RoomOwnerPost => Lane::Agent,
            RequestSource::ChildWake | RequestSource::BackgroundWake => Lane::Background,
        }
    }
}

/// One queued run (GW-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    /// The human the run acts for.
    pub principal: PrincipalId,
    /// The bot that will run it.
    pub actor_bot: AgentId,
    /// The request.
    pub request: RequestId,
    /// Where it came from.
    pub source: RequestSource,
    /// The lane (normally `source.lane()`).
    pub lane: Lane,
    /// When it was queued.
    pub enqueued_at: TimestampMs,
    /// When the input was accepted, if it was an owner send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_at: Option<TimestampMs>,
    /// The acknowledgement obligation this run carries.
    pub ack: AckToken,
    /// A priority agent message: it only moves ahead within the agent lane (TR-20, CA-3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub priority: bool,
}

impl Principals for QueueItem {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// Items each lane holds before a send to it is rejected with `queue_full` (GW-13). Nothing
/// already accepted is ever dropped.
pub const LANE_CAPACITY: usize = 256;

/// Picks the next item to run from a bot's queue (GW-6 v1, GR-12, TR-20): the highest lane
/// first; within the agent lane, room turns started by an owner post first, then priority
/// agent messages, then the rest; FIFO by `enqueued_at` inside each group. Returns an index
/// into `queue`, or `None` when it is empty. It is only asked when nothing is running: the
/// picker never preempts.
#[must_use]
pub fn pick_next(queue: &[QueueItem]) -> Option<usize> {
    queue
        .iter()
        .enumerate()
        .min_by_key(|(i, item)| {
            let group: u8 = if item.source == RequestSource::RoomOwnerPost {
                0
            } else if item.priority {
                1
            } else {
                2
            };
            (item.lane.rank(), group, item.enqueued_at, *i)
        })
        .map(|(i, _)| i)
}

/// Queue depth by lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LaneDepths {
    /// Owner lane.
    pub user: u32,
    /// Bot lane.
    pub agent: u32,
    /// Background lane.
    pub background: u32,
}

/// The running item, for reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRun {
    /// The request.
    pub request: RequestId,
    /// Its lane.
    pub lane: Lane,
    /// Its source.
    pub source: RequestSource,
    /// How long it has run.
    pub runtime: DurationMs,
    /// The turn stage it is in.
    pub phase: crate::turn::TurnStage,
}

/// A bot's queue report (GW-6, GW-7 diagnostics).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueReport {
    /// The bot.
    pub actor_bot: AgentId,
    /// Depth by lane.
    pub depths: LaneDepths,
    /// How long the oldest owner-lane item has waited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_user_wait: Option<DurationMs>,
    /// The running item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<ActiveRun>,
}

wire_enum! {
    /// A run's watchdog class (GW-7).
    pub enum RunHealth {
        /// Progressing.
        Healthy = "healthy",
        /// No progress for the flag threshold.
        Flagged = "flagged",
        /// No progress past the grace: the queue moves on and later completions are ignored.
        Zombie = "zombie",
    }
}

/// Watchdog thresholds (GW-7). The numbers are tunable; the two-stage shape is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchdogPolicy {
    /// No progress for this long flags the run (default 120 s).
    pub flag_after: DurationMs,
    /// A flagged run with no progress for this much longer is a zombie (default 30 s).
    pub zombie_grace: DurationMs,
}

impl Default for WatchdogPolicy {
    fn default() -> Self {
        Self {
            flag_after: DurationMs::secs(120),
            zombie_grace: DurationMs::secs(30),
        }
    }
}

impl WatchdogPolicy {
    /// Classifies a run by time since its last progress. Boundaries are inclusive:
    /// exactly 120 s is flagged, exactly 150 s is a zombie.
    #[must_use]
    pub fn classify(&self, since_progress: DurationMs) -> RunHealth {
        let zombie_at = self.flag_after.0.saturating_add(self.zombie_grace.0);
        if since_progress.0 >= zombie_at {
            RunHealth::Zombie
        } else if since_progress >= self.flag_after {
            RunHealth::Flagged
        } else {
            RunHealth::Healthy
        }
    }
}
