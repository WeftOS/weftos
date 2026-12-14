//! Roster, presence, status with data age, and the front door (plan 5.1; owner decision 5).
//!
//! The CoS is the owner's front door. It is an ordinary mesh bot; its extra latitude is grants
//! checked by governance. The roster shows it as a **read-only** [`FrontDoor`] with exactly one
//! entry per principal. No command, topic or field writes it: it changes only when the CoS's
//! primary node moves (a governed placement change recorded on the chain), and each move emits
//! exactly one `front_door` event. A client that cannot reach the CoS shows the last known front
//! door with its age and does not fall back to another bot.

use serde::{Deserialize, Serialize};

use crate::directory::AgentSummary;
use crate::ids::{AgentId, DurationMs, NodeId, PrincipalId, Seq, TimestampMs};
use crate::lane::LaneDepths;
use crate::policy::Principals;
use crate::turn::{Activity, Hold};
use crate::wire_enum;

wire_enum! {
    /// Whether a bot's node reports it (plan 5.1; ours, absent upstream).
    pub enum Presence {
        /// Reported by its node recently.
        Online = "online",
        /// Its node reports it but it is idle.
        Away = "away",
        /// Its node is unreachable.
        Offline = "offline",
        /// No report yet.
        Unknown = "unknown",
    }
}

wire_enum! {
    /// A bot's run state (UI-1 status chips; GW-7).
    pub enum RunState {
        /// Idle.
        Idle = "idle",
        /// Work is queued.
        Queued = "queued",
        /// Running.
        Running = "running",
        /// Retrying.
        Retrying = "retrying",
        /// Composing a delivery.
        Composing = "composing",
        /// Waiting for the owner.
        WaitingOnUser = "waiting_on_user",
        /// The watchdog marked the run a zombie.
        Zombie = "zombie",
    }
}

/// The age of a reported fact: how long ago the reporting node last confirmed it (plan 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DataAge {
    /// Age at `as_of`.
    pub age: DurationMs,
    /// When the age was computed.
    pub as_of: TimestampMs,
}

impl DataAge {
    /// Whether the fact is older than `max`.
    #[must_use]
    pub fn is_stale(&self, max: DurationMs) -> bool {
        self.age > max
    }
}

/// The owner's front door: the CoS and its node. Read-only on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontDoor {
    /// The principal this front door belongs to.
    pub principal: PrincipalId,
    /// The CoS.
    pub cos: AgentId,
    /// Its primary node.
    pub node: NodeId,
    /// The event-stream sequence of the placement that set it.
    pub since_seq: Seq,
    /// How fresh this is.
    pub data_age: DataAge,
}

impl Principals for FrontDoor {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A roster row (CA-1, UI-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterEntry {
    /// The bot.
    pub agent: AgentSummary,
    /// Presence.
    pub presence: Presence,
    /// Run state.
    pub run_state: RunState,
    /// When its node last saw it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<TimestampMs>,
    /// How fresh this row is.
    pub data_age: DataAge,
}

/// The roster: bots plus one front door per principal (`mesh.bot.roster`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roster {
    /// Rows.
    pub entries: Vec<RosterEntry>,
    /// Front doors, at most one per principal.
    pub front_doors: Vec<FrontDoor>,
}

/// A roster that breaks the front-door rule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RosterError {
    /// Two front doors for one principal.
    #[error("principal {0} has more than one front door")]
    DuplicateFrontDoor(PrincipalId),
    /// The front door names a bot that is not in the roster.
    #[error("front door names {0}, which is not in the roster")]
    UnknownCos(AgentId),
}

impl Roster {
    /// Checks one front door per principal and that each names a listed bot of that principal.
    ///
    /// # Errors
    ///
    /// Returns the first violation.
    pub fn check(&self) -> Result<(), RosterError> {
        for (i, fd) in self.front_doors.iter().enumerate() {
            if self.front_doors[..i]
                .iter()
                .any(|o| o.principal == fd.principal)
            {
                return Err(RosterError::DuplicateFrontDoor(fd.principal.clone()));
            }
            let listed = self
                .entries
                .iter()
                .any(|e| e.agent.id == fd.cos && e.agent.principal == fd.principal);
            if !listed {
                return Err(RosterError::UnknownCos(fd.cos.clone()));
            }
        }
        Ok(())
    }

    /// The front door of `principal`.
    #[must_use]
    pub fn front_door(&self, principal: &PrincipalId) -> Option<&FrontDoor> {
        self.front_doors.iter().find(|f| &f.principal == principal)
    }
}

impl Principals for Roster {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out: Vec<(&'static str, &PrincipalId)> = self
            .entries
            .iter()
            .map(|e| ("entries.agent.principal", &e.agent.principal))
            .collect();
        out.extend(
            self.front_doors
                .iter()
                .map(|f| ("front_doors.principal", &f.principal)),
        );
        out
    }
}

/// `mesh.bot.status` reply: one bot's state, with its data age (GW-6 to GW-8, UI-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    /// The bot.
    pub actor_bot: AgentId,
    /// Run state.
    pub run_state: RunState,
    /// Current activity.
    pub activity: Activity,
    /// Named holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Hold>,
    /// Queue depth by lane.
    pub lanes: LaneDepths,
    /// How fresh this is.
    pub data_age: DataAge,
}

/// A presence change (`mesh.bot.presence` stream).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceEvent {
    /// The bot.
    pub actor_bot: AgentId,
    /// Its node.
    pub node: NodeId,
    /// New presence.
    pub presence: Presence,
    /// When the node reported it.
    pub at: TimestampMs,
}

/// A governed placement change of a CoS (recorded on the chain by the host). The input of
/// [`front_door_after_move`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CosPlacement {
    /// The principal.
    pub principal: PrincipalId,
    /// The CoS.
    pub cos: AgentId,
    /// The node it now runs on.
    pub node: NodeId,
    /// The event sequence the change was recorded at.
    pub seq: Seq,
    /// When.
    pub at: TimestampMs,
}

/// Applies a placement to the current front door: returns the new front door to emit as the one
/// `front_door` event, or `None` when nothing changed (same CoS, same node). Reference rule for
/// the fixtures; the host owns the real record (M6).
#[must_use]
pub fn front_door_after_move(
    current: Option<&FrontDoor>,
    placement: &CosPlacement,
) -> Option<FrontDoor> {
    if let Some(fd) = current
        && fd.principal == placement.principal
        && fd.cos == placement.cos
        && fd.node == placement.node
    {
        return None;
    }
    Some(FrontDoor {
        principal: placement.principal.clone(),
        cos: placement.cos.clone(),
        node: placement.node.clone(),
        since_seq: placement.seq,
        data_age: DataAge {
            age: DurationMs(0),
            as_of: placement.at,
        },
    })
}
