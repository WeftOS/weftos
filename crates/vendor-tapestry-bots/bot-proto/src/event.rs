//! The ordered, resumable event stream (GW-1, GW-2, GW-9; UI-6).
//!
//! Every event sits in an [`EventEnvelope`] with a per-stream sequence. Clients resume from the
//! last sequence they saw; the stream is ordered; events are idempotent upserts keyed by entry
//! id, so a repeated event is harmless. Pull-after-notify is kept: a [`EventBody::Ready`] event
//! carries no payload and the client reads afterwards, so a missed notification is harmless.
//!
//! The envelope keeps the body as raw JSON so an unknown family round-trips byte-exact and is
//! ignored safely by [`EventEnvelope::decode`].

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::approval::ApprovalEvent;
use crate::directory::AgentSummary;
use crate::entry::Entry;
use crate::ids::{AgentId, NodeId, PrincipalId, Seq, StreamId, TimestampMs};
use crate::lane::QueueReport;
use crate::policy::Principals;
use crate::roster::{AgentStatus, FrontDoor, PresenceEvent};
use crate::routine::{FireReport, StatusReminder};
use crate::task::{TaskRow, TodoItem};
use crate::turn::{Lifecycle, RunnerUpdate};
use crate::version::ProtoVersion;
use crate::wire_enum;

wire_enum! {
    /// Event families this version defines (GW-2 minus the two out of v1, plus ours).
    /// The wire carries the family as a string so unknown families can be ignored.
    #[non_exhaustive]
    pub enum Family {
        /// Transcript entries appended or updated.
        Transcript = "transcript",
        /// Runner updates of a turn in progress.
        Runner = "runner",
        /// Turn lifecycle: started, ended (GW-8).
        Lifecycle = "lifecycle",
        /// Run state of bots (GW-2 "agents").
        AgentState = "agent_state",
        /// A bot was created or changed.
        AgentUpserted = "agent_upserted",
        /// Presence changes (ours).
        Presence = "presence",
        /// The front door moved (ours, owner decision 5).
        FrontDoor = "front_door",
        /// Unread counts and attention badges (GW-2 "tray").
        Attention = "attention",
        /// Reusable workflow (skill) changes.
        Workflows = "workflows",
        /// Child bot changes.
        Children = "children",
        /// The background-work list (TK-13).
        BackgroundTasks = "background_tasks",
        /// The todo list (TK-9).
        Todos = "todos",
        /// Routine reports and status (GW-2 "automations").
        Routines = "routines",
        /// Connector state.
        Connectors = "connectors",
        /// Bot computer state.
        Computer = "computer",
        /// Disk pressure on a node (GW-12).
        DiskPressure = "disk_pressure",
        /// Desktop actions for the live view.
        DesktopAction = "desktop_action",
        /// Conversation outline.
        Outline = "outline",
        /// Host settings changed.
        HostSettings = "host_settings",
        /// Results of client-side tools.
        ClientToolResult = "client_tool_result",
        /// Held-action events (AR-12).
        Approvals = "approvals",
        /// Queue depth reports (GW-6).
        Queue = "queue",
        /// "Something is ready on this topic": read it (GW-9 pull-after-notify).
        Ready = "ready",
    }
}

/// A generic change notice for families whose detailed payload is defined in later milestones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeNotice {
    /// The bot concerned, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_bot: Option<AgentId>,
    /// What changed, in a few words.
    pub detail: String,
}

wire_enum! {
    /// Disk pressure levels (GW-12).
    pub enum PressureLevel {
        /// Normal.
        Normal = "normal",
        /// Getting full.
        High = "high",
        /// Nearly full.
        Critical = "critical",
    }
}

/// Typed event bodies, one variant per family. Wire form inside the envelope: `family` plus
/// `body`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "family", content = "body", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventBody {
    /// An entry was appended or updated; an upsert keyed by entry id.
    Transcript {
        /// The entry's current form.
        entry: Entry,
    },
    /// A runner update.
    Runner {
        /// The bot.
        actor_bot: AgentId,
        /// The update.
        update: RunnerUpdate,
    },
    /// A lifecycle event.
    Lifecycle(Lifecycle),
    /// A bot's state.
    AgentState(AgentStatus),
    /// A bot was created or changed.
    AgentUpserted(AgentSummary),
    /// Presence.
    Presence(PresenceEvent),
    /// The front door moved: exactly one per move.
    FrontDoor(FrontDoor),
    /// Attention.
    Attention(ChangeNotice),
    /// Workflows.
    Workflows(ChangeNotice),
    /// Children.
    Children(ChangeNotice),
    /// The background-work list of a bot.
    BackgroundTasks {
        /// The bot.
        actor_bot: AgentId,
        /// All rows, sorted by start time then id.
        rows: Vec<TaskRow>,
    },
    /// The todo list of a bot.
    Todos {
        /// The bot.
        actor_bot: AgentId,
        /// Items.
        items: Vec<TodoItem>,
    },
    /// A routine report or status.
    Routines {
        /// The bot.
        actor_bot: AgentId,
        /// Fire reports.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reports: Vec<FireReport>,
        /// Current status.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<StatusReminder>,
    },
    /// Connectors.
    Connectors(ChangeNotice),
    /// Computer.
    Computer(ChangeNotice),
    /// Disk pressure.
    DiskPressure {
        /// The node.
        node: NodeId,
        /// Level.
        level: PressureLevel,
    },
    /// Desktop action.
    DesktopAction(ChangeNotice),
    /// Outline.
    Outline(ChangeNotice),
    /// Host settings.
    HostSettings(ChangeNotice),
    /// Client-side tool result.
    ClientToolResult(ChangeNotice),
    /// Approvals.
    Approvals(ApprovalEvent),
    /// Queue report.
    Queue(QueueReport),
    /// Something is ready on a topic; read it.
    Ready {
        /// The topic, under `mesh.bot.`.
        topic: String,
    },
}

impl EventBody {
    /// The family this body belongs to.
    #[must_use]
    pub fn family(&self) -> Family {
        match self {
            EventBody::Transcript { .. } => Family::Transcript,
            EventBody::Runner { .. } => Family::Runner,
            EventBody::Lifecycle(_) => Family::Lifecycle,
            EventBody::AgentState(_) => Family::AgentState,
            EventBody::AgentUpserted(_) => Family::AgentUpserted,
            EventBody::Presence(_) => Family::Presence,
            EventBody::FrontDoor(_) => Family::FrontDoor,
            EventBody::Attention(_) => Family::Attention,
            EventBody::Workflows(_) => Family::Workflows,
            EventBody::Children(_) => Family::Children,
            EventBody::BackgroundTasks { .. } => Family::BackgroundTasks,
            EventBody::Todos { .. } => Family::Todos,
            EventBody::Routines { .. } => Family::Routines,
            EventBody::Connectors(_) => Family::Connectors,
            EventBody::Computer(_) => Family::Computer,
            EventBody::DiskPressure { .. } => Family::DiskPressure,
            EventBody::DesktopAction(_) => Family::DesktopAction,
            EventBody::Outline(_) => Family::Outline,
            EventBody::HostSettings(_) => Family::HostSettings,
            EventBody::ClientToolResult(_) => Family::ClientToolResult,
            EventBody::Approvals(_) => Family::Approvals,
            EventBody::Queue(_) => Family::Queue,
            EventBody::Ready { .. } => Family::Ready,
        }
    }
}

/// One event on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// The writer's schema version.
    pub proto_version: ProtoVersion,
    /// The stream.
    pub stream: StreamId,
    /// Position in the stream; strictly increasing by one.
    pub seq: Seq,
    /// When the host emitted it.
    pub at: TimestampMs,
    /// The human whose stream this is.
    pub principal: PrincipalId,
    /// The bot the event is about, or [`AgentId::system`] for host-wide events (GW-20, TR-28).
    pub actor_bot: AgentId,
    /// The family, as a string (unknown families are kept).
    pub family: String,
    /// The body, raw.
    pub body: Value,
}

/// The result of decoding an envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// A known family with a typed body.
    Known(Box<EventBody>),
    /// A family this reader does not know: ignore it, keep reading.
    Ignored {
        /// The family name.
        family: String,
    },
}

/// An event whose family is known but whose body does not match it.
#[derive(Debug, thiserror::Error)]
#[error("malformed {family} event: {source}")]
pub struct DecodeError {
    /// The family.
    pub family: String,
    /// The parse error.
    pub source: serde_json::Error,
}

impl EventEnvelope {
    /// Wraps a typed body.
    ///
    /// # Errors
    ///
    /// Fails only if the body does not serialize.
    pub fn encode(
        stream: StreamId,
        seq: Seq,
        at: TimestampMs,
        principal: PrincipalId,
        actor_bot: AgentId,
        body: &EventBody,
    ) -> Result<Self, serde_json::Error> {
        let v = serde_json::to_value(body)?;
        let family = v
            .get("family")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let body = v.get("body").cloned().unwrap_or(Value::Null);
        Ok(Self {
            proto_version: crate::PROTO_VERSION,
            stream,
            seq,
            at,
            principal,
            actor_bot,
            family,
            body,
        })
    }

    /// Decodes the body. Unknown families are [`Decoded::Ignored`].
    ///
    /// # Errors
    ///
    /// Fails when a known family's body is malformed.
    pub fn decode(&self) -> Result<Decoded, DecodeError> {
        if self.family.parse::<Family>().is_err() {
            return Ok(Decoded::Ignored {
                family: self.family.clone(),
            });
        }
        serde_json::from_value(json!({"family": self.family, "body": self.body}))
            .map(|b| Decoded::Known(Box::new(b)))
            .map_err(|source| DecodeError {
                family: self.family.clone(),
                source,
            })
    }
}

impl Principals for EventEnvelope {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// `mesh.bot.subscribe` request (GW-2, UI-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscribe {
    /// The human subscribing.
    pub principal: PrincipalId,
    /// Families wanted; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub families: Vec<String>,
    /// Limit to one bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_bot: Option<AgentId>,
    /// The stream to resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamId>,
    /// The last sequence the client saw; delivery resumes after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_after: Option<Seq>,
}

impl Principals for Subscribe {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// The host's answer to a subscribe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SubscribeAck {
    /// Delivery continues after the requested sequence.
    Resumed {
        /// The stream.
        stream: StreamId,
        /// The next sequence that will be sent.
        next: Seq,
    },
    /// A fresh stream; re-read state (tail, roster) first.
    Fresh {
        /// The stream.
        stream: StreamId,
        /// The first sequence that will be sent.
        next: Seq,
    },
}

/// What a client does with an incoming sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqCheck {
    /// The next one: apply it.
    Apply,
    /// Already seen: harmless, skip it.
    Duplicate,
    /// A gap: resubscribe from the last applied sequence.
    Gap {
        /// The sequence expected.
        expected: Seq,
    },
}

/// A client-side cursor over one stream (GW-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResumeCursor {
    /// The last applied sequence, if any.
    pub last: Option<Seq>,
}

impl ResumeCursor {
    /// Checks `seq` against the cursor and advances on [`SeqCheck::Apply`].
    pub fn accept(&mut self, seq: Seq) -> SeqCheck {
        let expected = self.last.map_or(Seq(1), Seq::next);
        if seq == expected || (self.last.is_none() && seq > Seq(0)) {
            self.last = Some(seq);
            SeqCheck::Apply
        } else if seq < expected {
            SeqCheck::Duplicate
        } else {
            SeqCheck::Gap { expected }
        }
    }
}
