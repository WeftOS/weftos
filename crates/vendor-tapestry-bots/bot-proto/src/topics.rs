//! The `mesh.bot.*` topic registry: the single list of every topic, its kind and its types.
//!
//! Every [`crate::command`] is a request topic. The topics below add the reads and streams
//! that are not GW-3 commands (roster, presence, status, the read-only front door, the event
//! subscription, bot-to-bot sends, tasks, routine fires, memory change sets, connectors and
//! computers). A test fails if a topic lacks a request type or a reply or event type (A5).
//!
//! There is deliberately no topic that sets the front door: it is derived from where the CoS
//! is placed (see [`crate::roster::front_door_after_move`]).

use serde::{Deserialize, Serialize};

use crate::command::{AgentRef, Availability, CommandGroup, PrincipalRef, registry};
use crate::computer::{Handoff, HealthReport, Seat};
use crate::connector::{AccountSlot, DiscoveryStatus, Server, SignInWait};
use crate::control::{
    AwaitRequest, CancelReply, CancelRequest, RunOutcome, SteerReply, SteerRequest,
};
use crate::directory::SendToAgent;
use crate::event::{EventEnvelope, Subscribe};
use crate::ids::{AgentId, RoutineId, ServerId};
use crate::memory::{ApplyOutcome, ChangeSet};
use crate::policy::Principals;
use crate::roster::{AgentStatus, FrontDoor, PresenceEvent, Roster};
use crate::routine::{Fire, FireReport, RoutineStatusLine};
use crate::send::Acceptance;
use crate::task::{TaskRow, TodoItem};
use crate::version::Capabilities;

/// Every topic starts with this.
pub const TOPIC_PREFIX: &str = "mesh.bot.";

/// Whether a topic is a request or a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicKind {
    /// One typed request, one typed reply.
    Request,
    /// A subscription request, then ordered events.
    Stream,
}

/// One registered topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicSpec {
    /// The full topic, `mesh.bot.<suffix>`.
    pub topic: String,
    /// Request or stream.
    pub kind: TopicKind,
    /// The request (or subscription) type.
    pub request: &'static str,
    /// The reply type, or for a stream the event type.
    pub reply: &'static str,
    /// The milestone that builds the behavior.
    pub milestone: &'static str,
    /// Offered in v1 or deferred.
    pub availability: Availability,
    /// The GW-3 group for commands; `None` for the other topics.
    pub group: Option<CommandGroup>,
}

impl TopicSpec {
    /// The part after [`TOPIC_PREFIX`].
    #[must_use]
    pub fn suffix(&self) -> &str {
        self.topic.strip_prefix(TOPIC_PREFIX).unwrap_or(&self.topic)
    }
}

/// The rows of a bot's task list (TK-9 to TK-15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    /// The rows, merged by kind plus id.
    pub rows: Vec<TaskRow>,
}

/// A bot's todo list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoList {
    /// The items in order.
    pub items: Vec<TodoItem>,
}

/// Routine status lines for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineStatusList {
    /// One line per routine.
    pub lines: Vec<RoutineStatusLine>,
}

/// Ask for one routine's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineRef {
    /// The human asking.
    pub principal: crate::ids::PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The routine.
    pub routine: RoutineId,
}

/// The servers a bot can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerList {
    /// The servers.
    pub servers: Vec<Server>,
}

/// Ask about one server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerRef {
    /// The human asking.
    pub principal: crate::ids::PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The server.
    pub server: ServerId,
}

/// The account slots on one server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountList {
    /// The slots.
    pub accounts: Vec<AccountSlot>,
}

/// The seats on the owner's computers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatList {
    /// The seats.
    pub seats: Vec<Seat>,
}

impl Principals for RoutineRef {
    fn principals(&self) -> Vec<(&'static str, &crate::ids::PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

impl Principals for ServerRef {
    fn principals(&self) -> Vec<(&'static str, &crate::ids::PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

fn topic<Req, Rep>(suffix: &str, kind: TopicKind, milestone: &'static str) -> TopicSpec {
    TopicSpec {
        topic: format!("{TOPIC_PREFIX}{suffix}"),
        kind,
        request: std::any::type_name::<Req>(),
        reply: std::any::type_name::<Rep>(),
        milestone,
        availability: Availability::V1,
        group: None,
    }
}

/// Every topic: the commands first (in GW-3 order), then the other topics.
#[must_use]
pub fn topics() -> Vec<TopicSpec> {
    use TopicKind::{Request, Stream};

    let mut out: Vec<TopicSpec> = registry()
        .into_iter()
        .map(|c| TopicSpec {
            topic: c.name.topic(),
            kind: Request,
            request: c.request,
            reply: c.reply,
            milestone: c.milestone,
            availability: c.availability,
            group: Some(c.group),
        })
        .collect();

    out.extend([
        topic::<PrincipalRef, Roster>("roster", Request, "M6"),
        topic::<Subscribe, PresenceEvent>("presence", Stream, "M6"),
        topic::<AgentRef, AgentStatus>("status", Request, "M2"),
        topic::<PrincipalRef, FrontDoor>("front_door", Request, "M6"),
        topic::<Subscribe, EventEnvelope>("subscribe", Stream, "M2"),
        topic::<PrincipalRef, Capabilities>("probe.capabilities", Request, "M2"),
        topic::<SendToAgent, Acceptance>("agent.send", Request, "M6"),
        topic::<SteerRequest, SteerReply>("steer", Request, "M2"),
        topic::<CancelRequest, CancelReply>("cancel", Request, "M2"),
        topic::<AwaitRequest, RunOutcome>("await", Request, "M2"),
        topic::<AgentRef, TaskList>("task.list", Request, "M5"),
        topic::<AgentRef, TodoList>("task.todos", Request, "M5"),
        topic::<Subscribe, TaskRow>("task.updates", Stream, "M5"),
        topic::<Fire, FireReport>("routine.fire", Request, "M5"),
        topic::<RoutineRef, FireReport>("routine.last_fire", Request, "M5"),
        topic::<PrincipalRef, RoutineStatusList>("routine.status", Request, "M5"),
        topic::<ChangeSet, ApplyOutcome>("memory.apply", Request, "M6"),
        topic::<AgentRef, ServerList>("connector.list", Request, "M8"),
        topic::<ServerRef, DiscoveryStatus>("connector.discovery", Request, "M8"),
        topic::<ServerRef, AccountList>("connector.accounts", Request, "M8"),
        topic::<ServerRef, SignInWait>("connector.sign_in", Request, "M8"),
        topic::<PrincipalRef, SeatList>("computer.seats", Request, "M7"),
        topic::<AgentRef, HealthReport>("computer.health", Request, "M7"),
        topic::<Subscribe, Handoff>("computer.handoffs", Stream, "M7"),
    ]);
    out
}

/// Looks a topic up by its full name.
#[must_use]
pub fn find(topic: &str) -> Option<TopicSpec> {
    topics().into_iter().find(|t| t.topic == topic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_unique_and_typed() {
        let all = topics();
        let mut names: Vec<&str> = all.iter().map(|t| t.topic.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "duplicate topic");
        for t in &all {
            assert!(t.topic.starts_with(TOPIC_PREFIX), "{}", t.topic);
            assert!(
                t.request.starts_with("bot_proto::"),
                "{} request {}",
                t.topic,
                t.request
            );
            assert!(
                t.reply.starts_with("bot_proto::"),
                "{} reply {}",
                t.topic,
                t.reply
            );
        }
    }

    #[test]
    fn front_door_is_read_only() {
        for t in topics() {
            let s = t.suffix();
            if s.starts_with("front_door") {
                assert_eq!(s, "front_door");
                assert_eq!(t.kind, TopicKind::Request);
            }
        }
        assert!(find("mesh.bot.front_door").is_some());
    }
}
