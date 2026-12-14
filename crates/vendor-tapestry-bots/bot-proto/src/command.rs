//! The typed command set (GW-3), grouped as the spec groups it.
//!
//! Each command is a request topic `mesh.bot.<name>` with a typed request and a typed reply.
//! [`registry`] lists them; `spec-lists/commands.toml` maps every GW-3 phrase to a command name
//! and a test checks the two agree (A4). Commands for multi-person sharing exist as types but
//! are not offered in v1 (they answer `not_in_v1`); that limit is policy, not a missing type.

use serde::{Deserialize, Serialize};

use crate::approval::{ApprovalRecord, ApprovalResolution, PermissionChoice, PermissionGrant};
use crate::card::{Card, CardAnswer};
use crate::connector::ConnectorPurpose;
use crate::directory::{AgentDef, AgentPurpose, AgentSummary};
use crate::entry::{EntryPage, TranscriptQuery};
use crate::ids::{
    AgentId, CardId, EntryId, MemoryId, Nonce, PrincipalId, RoomId, RoutineId, ServerId,
    TimestampMs,
};
use crate::memory::{MemoryEntry, MemoryQuery};
use crate::policy::Principals;
use crate::room::{Room, RoomMembers};
use crate::routine::{Routine, Trigger};
use crate::secret::{SecretSubmit, SecretSubmitReply};
use crate::send::{Acceptance, SendPrompt, SendStatusQuery};

/// A plain acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    /// Always true; failures are error replies.
    pub ok: bool,
}

/// A request naming one bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRef {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
}

/// A request naming several bots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRefs {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bots.
    pub bots: Vec<AgentId>,
}

/// A request naming only the human.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalRef {
    /// The human asking.
    pub principal: PrincipalId,
}

/// A request naming one room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomRef {
    /// The human asking.
    pub principal: PrincipalId,
    /// The room.
    pub room: RoomId,
}

/// Dismiss a card without answering (UI-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardDismiss {
    /// The human dismissing.
    pub principal: PrincipalId,
    /// The card.
    pub card: CardId,
}

/// Toggle a reaction on an entry (UI-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionSet {
    /// The human reacting.
    pub principal: PrincipalId,
    /// The bot whose transcript holds the entry.
    pub actor_bot: AgentId,
    /// The entry.
    pub target: EntryId,
    /// The emoji.
    pub emoji: String,
    /// On or off.
    pub on: bool,
}

/// Ask the host to append a connector card to a bot's transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorCardRequest {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The servers to show.
    pub servers: Vec<ServerId>,
    /// Why.
    pub purpose: ConnectorPurpose,
}

/// List bots, optionally including hidden ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentListQuery {
    /// The human asking.
    pub principal: PrincipalId,
    /// Include bots hidden from the sidebar.
    #[serde(default, skip_serializing_if = "crate::wire::is_false")]
    pub include_hidden: bool,
}

/// A list of bots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentList {
    /// The bots.
    pub agents: Vec<AgentSummary>,
}

/// A count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Count {
    /// The number.
    pub count: u64,
}

/// A text search over bots or transcripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    /// The human asking.
    pub principal: PrincipalId,
    /// The text.
    pub text: String,
    /// Most hits.
    pub limit: u32,
}

/// Media search hits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaHits {
    /// Matching entries, as (bot, entry) pairs.
    pub hits: Vec<(AgentId, EntryId)>,
}

/// Create a bot; idempotent on the nonce (GW-4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCreate {
    /// The definition (carries the principal).
    pub def: AgentDef,
    /// Idempotency key; the host remembers the last 64.
    pub nonce: Nonce,
}

/// Change another bot's name or description only (CA-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdate {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot changed.
    pub actor_bot: AgentId,
    /// New name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// New description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Clone a bot: persona and chosen memory, no transcript (CA-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDuplicate {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot cloned.
    pub actor_bot: AgentId,
    /// Name of the copy.
    pub name: String,
    /// Memories to copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<MemoryId>,
    /// Idempotency key.
    pub nonce: Nonce,
}

/// Set a per-bot flag (unread, notifications, hidden, focus).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFlag {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The new value.
    pub on: bool,
}

/// Remove one memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDelete {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The entry.
    pub memory: MemoryId,
}

/// A list of memory entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryList {
    /// The entries.
    pub entries: Vec<MemoryEntry>,
}

/// A list of routines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineList {
    /// The routines.
    pub routines: Vec<Routine>,
}

/// Enable or pause a routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineToggle {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The routine.
    pub routine: RoutineId,
    /// Enable (true) or pause (false).
    pub enabled: bool,
}

/// Create a routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineCreate {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot that will run it.
    pub actor_bot: AgentId,
    /// Name.
    pub name: String,
    /// Instruction.
    pub prompt: String,
    /// Trigger.
    pub trigger: Trigger,
}

/// Start a room from an existing bot conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomFromAgent {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// Room name.
    pub name: String,
}

/// Multi-person sharing request (R16): typed now, refused with `not_in_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharingRequest {
    /// The human asking.
    pub principal: PrincipalId,
    /// The room.
    pub room: RoomId,
    /// Another principal concerned (invitee, joiner).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<PrincipalId>,
    /// A bot concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_bot: Option<AgentId>,
    /// For join responses: accept or decline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept: Option<bool>,
}

/// A room's sharing state. v1 rooms are always private to the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharingState {
    /// The room.
    pub room: RoomId,
    /// Whether people other than the owner can see it.
    pub shared: bool,
}

/// A capability probe (GW-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeQuery {
    /// The human asking.
    pub principal: PrincipalId,
}

/// A probe answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeReply {
    /// Whether the probed capability is available.
    pub available: bool,
    /// When the host checked.
    pub as_of: TimestampMs,
}

/// Launch a purpose-tagged bot that audits and frees disk space (GW-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceReclaimRequest {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot whose computer is under pressure.
    pub actor_bot: AgentId,
    /// Must be [`AgentPurpose::SpaceReclaim`].
    pub purpose: AgentPurpose,
    /// Idempotency key.
    pub nonce: Nonce,
}

macro_rules! principals_field {
    ($($t:ty),+ $(,)?) => {
        $(impl Principals for $t {
            fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
                vec![("principal", &self.principal)]
            }
        })+
    };
}

principals_field!(
    AgentRef,
    AgentRefs,
    PrincipalRef,
    RoomRef,
    CardDismiss,
    ReactionSet,
    ConnectorCardRequest,
    AgentListQuery,
    SearchQuery,
    AgentUpdate,
    AgentDuplicate,
    AgentFlag,
    MemoryDelete,
    RoutineToggle,
    RoutineCreate,
    RoomFromAgent,
    ProbeQuery,
    SpaceReclaimRequest,
);

impl Principals for AgentCreate {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("def.principal", &self.def.principal)]
    }
}

impl Principals for SharingRequest {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("principal", &self.principal)];
        if let Some(o) = &self.other {
            out.push(("other", o));
        }
        out
    }
}

crate::wire_enum! {
    /// The GW-3 groups.
    pub enum CommandGroup {
        /// Transcript reads.
        Transcript = "transcript",
        /// Sending and answering.
        SendAndAnswer = "send_and_answer",
        /// Bots.
        Agents = "agents",
        /// Rooms, groups and sharing.
        Rooms = "rooms",
        /// Memory and routines.
        MemoryAndRoutines = "memory_and_routines",
        /// Capability probes.
        Probes = "probes",
        /// The space-reclaim request.
        SpaceReclaim = "space_reclaim",
    }
}

/// Whether a command is offered in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// Offered.
    V1,
    /// Typed but refused with `not_in_v1` until the named item lands.
    Deferred(&'static str),
}

/// One registered command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// The name (the topic is `mesh.bot.<name>`).
    pub name: CommandName,
    /// Its GW-3 group.
    pub group: CommandGroup,
    /// The request type.
    pub request: &'static str,
    /// The reply type.
    pub reply: &'static str,
    /// The milestone that builds the behavior.
    pub milestone: &'static str,
    /// Offered in v1 or deferred.
    pub availability: Availability,
}

macro_rules! commands {
    ($( $variant:ident = $wire:literal, $group:ident, $req:ty => $rep:ty, $ms:literal, $avail:expr; )+) => {
        crate::wire_enum! {
            /// Every command, by wire name (the topic suffix under `mesh.bot.`).
            #[non_exhaustive]
            pub enum CommandName {
                $(
                    #[doc = concat!("`mesh.bot.", $wire, "`")]
                    $variant = $wire,
                )+
            }
        }

        /// The command registry, in GW-3 order.
        #[must_use]
        pub fn registry() -> Vec<CommandSpec> {
            vec![$(
                CommandSpec {
                    name: CommandName::$variant,
                    group: CommandGroup::$group,
                    request: ::std::any::type_name::<$req>(),
                    reply: ::std::any::type_name::<$rep>(),
                    milestone: $ms,
                    availability: $avail,
                },
            )+]
        }
    };
}

const R16: Availability = Availability::Deferred("R16 multi-person sharing");

commands! {
    TranscriptGet = "transcript.get", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;
    TranscriptPage = "transcript.page", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;
    TranscriptWindow = "transcript.window", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;
    TranscriptTail = "transcript.tail", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;
    TranscriptOpen = "transcript.open", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;
    TranscriptThread = "transcript.thread", Transcript, TranscriptQuery => EntryPage, "M2", Availability::V1;

    Send = "send", SendAndAnswer, SendPrompt => Acceptance, "M2", Availability::V1;
    SendStatus = "send.status", SendAndAnswer, SendStatusQuery => Acceptance, "M2", Availability::V1;
    CardAnswer = "card.answer", SendAndAnswer, CardAnswer => Card, "M4", Availability::V1;
    CardDismiss = "card.dismiss", SendAndAnswer, CardDismiss => Card, "M4", Availability::V1;
    ApprovalResolve = "approval.resolve", SendAndAnswer, ApprovalResolution => ApprovalRecord, "M4", Availability::V1;
    PermissionResolve = "permission.resolve", SendAndAnswer, PermissionChoice => PermissionGrant, "M4", Availability::V1;
    SecretSubmit = "secret.submit", SendAndAnswer, SecretSubmit => SecretSubmitReply, "M4", Availability::V1;
    ReactionSet = "reaction.set", SendAndAnswer, ReactionSet => Ack, "M3", Availability::V1;
    ConnectorCard = "connector.card", SendAndAnswer, ConnectorCardRequest => Card, "M8", Availability::V1;

    AgentList = "agent.list", Agents, AgentListQuery => AgentList, "M6", Availability::V1;
    AgentCount = "agent.count", Agents, AgentListQuery => Count, "M6", Availability::V1;
    AgentSearch = "agent.search", Agents, SearchQuery => AgentList, "M6", Availability::V1;
    AgentSearchMedia = "agent.search_media", Agents, SearchQuery => MediaHits, "M6", Availability::V1;
    AgentCreate = "agent.create", Agents, AgentCreate => AgentSummary, "M6", Availability::V1;
    AgentKickstart = "agent.kickstart", Agents, AgentRef => Ack, "M6", Availability::V1;
    AgentUpdate = "agent.update", Agents, AgentUpdate => AgentSummary, "M6", Availability::V1;
    AgentDelete = "agent.delete", Agents, AgentRef => Ack, "M6", Availability::V1;
    AgentDeleteMany = "agent.delete_many", Agents, AgentRefs => Ack, "M6", Availability::V1;
    AgentDuplicate = "agent.duplicate", Agents, AgentDuplicate => AgentSummary, "M6", Availability::V1;
    AgentSetUnread = "agent.set_unread", Agents, AgentFlag => Ack, "M3", Availability::V1;
    AgentNotifications = "agent.notifications", Agents, AgentFlag => Ack, "M3", Availability::V1;
    AgentHide = "agent.hide", Agents, AgentFlag => Ack, "M3", Availability::V1;
    AgentOpen = "agent.open", Agents, AgentRef => Ack, "M3", Availability::V1;
    AgentFocus = "agent.focus", Agents, AgentFlag => Ack, "M3", Availability::V1;

    RoomCreate = "room.create", Rooms, RoomMembers => Room, "M6", Availability::V1;
    RoomSetMembers = "room.set_members", Rooms, RoomMembers => Room, "M6", Availability::V1;
    RoomSharingState = "room.sharing_state", Rooms, RoomRef => SharingState, "M6", Availability::V1;
    RoomFromAgent = "room.from_agent", Rooms, RoomFromAgent => Room, "M6", Availability::V1;
    RoomInvite = "room.invite", Rooms, SharingRequest => Ack, "R16", R16;
    RoomJoin = "room.join", Rooms, SharingRequest => Room, "R16", R16;
    RoomJoinRespond = "room.join_respond", Rooms, SharingRequest => Ack, "R16", R16;
    RoomCreateShared = "room.create_shared", Rooms, SharingRequest => Room, "R16", R16;
    RoomAddOwnBot = "room.add_own_bot", Rooms, SharingRequest => Room, "R16", R16;
    RoomRemoveOwnBot = "room.remove_own_bot", Rooms, SharingRequest => Room, "R16", R16;
    RoomTyping = "room.typing", Rooms, SharingRequest => Ack, "R16", R16;
    RoomLeave = "room.leave", Rooms, SharingRequest => Ack, "R16", R16;

    MemoryList = "memory.list", MemoryAndRoutines, MemoryQuery => MemoryList, "M6", Availability::V1;
    MemoryDelete = "memory.delete", MemoryAndRoutines, MemoryDelete => Ack, "M6", Availability::V1;
    MemoryClear = "memory.clear", MemoryAndRoutines, AgentRef => Ack, "M6", Availability::V1;
    RoutineList = "routine.list", MemoryAndRoutines, AgentRef => RoutineList, "M5", Availability::V1;
    RoutineListAll = "routine.list_all", MemoryAndRoutines, PrincipalRef => RoutineList, "M5", Availability::V1;
    RoutineSetEnabled = "routine.set_enabled", MemoryAndRoutines, RoutineToggle => Routine, "M5", Availability::V1;
    RoutineCreate = "routine.create", MemoryAndRoutines, RoutineCreate => Routine, "M5", Availability::V1;

    ProbeNetwork = "probe.network", Probes, ProbeQuery => ProbeReply, "M2", Availability::V1;
    ProbeGlobalSearch = "probe.global_search", Probes, ProbeQuery => ProbeReply, "M2", Availability::V1;
    ProbeEgressRoute = "probe.egress_route", Probes, ProbeQuery => ProbeReply, "M2", Availability::V1;

    SpaceReclaim = "space_reclaim.request", SpaceReclaim, SpaceReclaimRequest => AgentSummary, "M7", Availability::V1;
}

impl CommandName {
    /// The command's topic.
    #[must_use]
    pub fn topic(self) -> String {
        format!("{}{}", crate::topics::TOPIC_PREFIX, self.as_str())
    }

    /// Looks a command up by topic or bare name. An unknown name is `unknown_method` (GW-3).
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ErrorCode::UnknownMethod`] for a name not in the registry.
    pub fn lookup(name: &str) -> Result<CommandName, crate::error::ErrorCode> {
        let bare = name
            .strip_prefix(crate::topics::TOPIC_PREFIX)
            .unwrap_or(name);
        bare.parse()
            .map_err(|_| crate::error::ErrorCode::UnknownMethod)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_covers_every_name_once() {
        let reg = registry();
        assert_eq!(reg.len(), CommandName::ALL.len());
        for name in CommandName::ALL {
            assert_eq!(reg.iter().filter(|c| c.name == *name).count(), 1, "{name}");
        }
    }

    #[test]
    fn unknown_command_is_rejected() {
        assert_eq!(CommandName::lookup("mesh.bot.send"), Ok(CommandName::Send));
        assert_eq!(
            CommandName::lookup("mesh.bot.nope"),
            Err(crate::error::ErrorCode::UnknownMethod)
        );
    }
}
