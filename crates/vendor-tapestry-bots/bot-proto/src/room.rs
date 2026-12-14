//! Rooms of bots: a minimal stub for the `room.*` topics. Full room and group behavior is M6.
//!
//! Owner decision 2026-12-09: rooms hold a member principal list (multiplayer-ready). There is
//! no sharing relay, no remote member and no cross-owner logic; v1 admits only the owner through
//! [`crate::policy::V1Policy`].

use serde::{Deserialize, Serialize};

use crate::ids::{AgentId, Epoch, PrincipalId, RoomId};
use crate::policy::Principals;

/// A room (GR-1, GR-9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// The room.
    pub id: RoomId,
    /// Name.
    pub name: String,
    /// The humans in the room. v1 policy admits only the owner.
    pub members: Vec<PrincipalId>,
    /// The bots in the room. Bots only: a room is never a member (GR-2).
    pub bots: Vec<AgentId>,
    /// The turn epoch; every owner post bumps it (GR-9).
    pub epoch: Epoch,
}

impl Principals for Room {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        self.members.iter().map(|p| ("members", p)).collect()
    }
}

/// `mesh.bot.room.create` and `room.set_members` request (GW-3 groups).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMembers {
    /// The human asking.
    pub principal: PrincipalId,
    /// The room; absent to create one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<RoomId>,
    /// Name, when creating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The humans.
    pub members: Vec<PrincipalId>,
    /// The bots.
    pub bots: Vec<AgentId>,
}

impl Principals for RoomMembers {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("principal", &self.principal)];
        out.extend(self.members.iter().map(|p| ("members", p)));
        out
    }
}
