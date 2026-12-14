//! Command groups, command authorization and the typed method mapping (GW-3, GW-14, GW-19,
//! GW-20; `status` per bot and the `presence` stream, Q7). Node N16.
//!
//! Every call runs these checks, in this order, before any handler sees it:
//! 1. authenticate the mesh identity and the capability token (GW-1, GW-14);
//! 2. read the method name and find it in the registry (unknown: `unknown_method`);
//! 3. refuse a shared-group method with `not_in_v1`, for every caller (GW-3);
//! 4. read the common envelope (GW-19); a malformed field gets a validation error naming it;
//! 5. bind the envelope: the identity's principal must be the owner (GW-20), the envelope's
//!    principal must be the identity's, and the acting bot must be owned and inside the token's
//!    restriction (identity mismatch otherwise);
//! 6. check the method's scope, and for the answering group an owner client session (GW-14);
//! 7. require a nonce on a state-changing method;
//! 8. run the handler, or answer `capability_missing` for a method this build does not serve
//!    yet.
//!
//! Each refusal is logged with the method, the code and a reason class, never with the
//! request's arguments (GW-14).
//!
//! The method names are the `bot-proto` topic registry (`mesh.bot.*`); the spec's round-5
//! names (`mesh.transcript.read` and so on) are listed as a spec question in the lane C
//! progress file.

mod control;
mod roster;

use std::collections::{BTreeMap, BTreeSet};

use bot_proto::control::{CancelReply, SteerReply};
use bot_proto::directory::AgentSummary;
use bot_proto::entry::{AttachmentRef, EntryPage, TranscriptQuery, TranscriptRead};
use bot_proto::error::{ErrorCode, ErrorReply};
use bot_proto::event::{EventBody, Family};
use bot_proto::ids::{
    AcceptanceId, AgentId, EntryId, MessageAddress, Nonce, PrincipalId, RequestId, Seq, TimestampMs,
};
use bot_proto::lane::{Lane, LaneDepths};
use bot_proto::roster::{Roster, RunState};
use bot_proto::send::{ForkPoint, SendPrompt};
use bot_proto::turn::{Activity, Hold};
use bot_proto::version::Capabilities;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::events::{Emit, EventHub, Open, Opened, Redactor, SubscriptionId};
use crate::ledger::{
    AcceptStore, Ledger, LedgerError, RecoveryDecision, Reply, Retained, SendOutcome, SendRequest,
    TranscriptServed,
};
use crate::runs::{RunBook, Terminal, work_id};
use crate::transport::{
    AuthFailure, Call, Grant, Grants, Refusal, RefusalLog, Scope, Session, advertised_capabilities,
    is_method_name,
};

/// The most entries one transcript read returns (GW-19 contracts: limit 1 to 200).
pub const TRANSCRIPT_LIMIT_MAX: u32 = 200;

/// Whether this build serves a method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wiring {
    /// Served here.
    Here,
    /// In the registry, served once the named node or milestone lands; answered
    /// `capability_missing` until then.
    Later(&'static str),
    /// Not offered in v1 to any caller (GW-3 shared groups).
    Unavailable,
}

/// One method in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSpec {
    /// The full topic.
    pub topic: String,
    /// The scope it needs; `None` for capability discovery, which any valid token may call.
    pub scope: Option<Scope>,
    /// It is in the answering group: only an owner client session may call it (GW-14).
    pub owner_session: bool,
    /// It changes state, so it carries a nonce (GW-19 envelope).
    pub state_changing: bool,
    /// Whether this build serves it.
    pub wiring: Wiring,
}

/// The scope, answering-group flag and state-change flag of one topic suffix. `None` for a
/// suffix the table does not know (a test checks every registry topic is known).
#[must_use]
pub fn classify(suffix: &str) -> Option<(Option<Scope>, bool, bool)> {
    use Scope::{Admin, AnswerCards, ManageAgents, ManageMemory, ManageRoutines, Read, Send};
    let c = match suffix {
        "probe.capabilities" => (None, false, false),
        s if s.starts_with("transcript.") => (Some(Read), false, false),
        "send" | "steer" | "cancel" | "agent.send" => (Some(Send), false, true),
        "reaction.set" => (Some(Send), false, true),
        "send.status" => (Some(Send), false, false),
        "card.answer" | "card.dismiss" | "approval.resolve" | "permission.resolve"
        | "secret.submit" | "connector.card" | "connector.sign_in" => {
            (Some(AnswerCards), true, true)
        }
        "agent.list"
        | "agent.count"
        | "agent.search"
        | "agent.search_media"
        | "agent.set_unread"
        | "agent.notifications"
        | "agent.open"
        | "agent.focus" => (Some(Read), false, false),
        "agent.create" | "agent.kickstart" | "agent.update" | "agent.delete"
        | "agent.delete_many" | "agent.duplicate" | "agent.hide" => {
            (Some(ManageAgents), false, true)
        }
        "room.create"
        | "room.set_members"
        | "room.from_agent"
        | "room.add_own_bot"
        | "room.remove_own_bot"
        | "room.leave" => (Some(ManageAgents), false, true),
        "room.typing" => (Some(Send), false, false),
        "room.sharing_state" | "room.invite" | "room.join" | "room.join_respond"
        | "room.create_shared" => (Some(ManageAgents), false, true),
        "memory.list" => (Some(ManageMemory), false, false),
        "memory.delete" | "memory.clear" | "memory.apply" => (Some(ManageMemory), false, true),
        "routine.list" | "routine.list_all" | "routine.last_fire" | "routine.status" => {
            (Some(Read), false, false)
        }
        "routine.set_enabled" | "routine.create" | "routine.fire" => {
            (Some(ManageRoutines), false, true)
        }
        "probe.network" | "probe.global_search" | "probe.egress_route" => {
            (Some(Admin), false, false)
        }
        "space_reclaim.request" => (Some(Admin), false, true),
        "roster"
        | "status"
        | "front_door"
        | "subscribe"
        | "presence"
        | "await"
        | "task.list"
        | "task.todos"
        | "task.updates"
        | "connector.list"
        | "connector.discovery"
        | "connector.accounts"
        | "computer.seats"
        | "computer.health"
        | "computer.handoffs" => (Some(Read), false, false),
        _ => return None,
    };
    Some(c)
}

/// Methods served by this node.
const SERVED_HERE: &[&str] = &[
    "send",
    "send.status",
    "status",
    "subscribe",
    "presence",
    "probe.capabilities",
    "probe.network",
    "probe.global_search",
    "probe.egress_route",
    "transcript.get",
    "transcript.page",
    "transcript.window",
    "transcript.tail",
    "transcript.open",
    "transcript.thread",
    "steer",
    "cancel",
    "await",
    "roster",
];

/// Shared-group methods: `not_in_v1` for every caller (GW-3, GW-19 round 2 scope table).
const SHARED_GROUPS: &[&str] = &[
    "room.sharing_state",
    "room.invite",
    "room.join",
    "room.join_respond",
    "room.create_shared",
];

/// The method registry: every `bot-proto` topic with its scope and wiring.
#[must_use]
pub fn methods() -> Vec<MethodSpec> {
    bot_proto::topics::topics()
        .into_iter()
        .filter_map(|t| {
            let suffix = t.suffix().to_owned();
            let (scope, owner_session, state_changing) = classify(&suffix)?;
            let wiring = if SHARED_GROUPS.contains(&suffix.as_str()) {
                Wiring::Unavailable
            } else if SERVED_HERE.contains(&suffix.as_str()) {
                Wiring::Here
            } else {
                Wiring::Later(t.milestone)
            };
            Some(MethodSpec {
                topic: t.topic,
                scope,
                owner_session,
                state_changing,
                wiring,
            })
        })
        .collect()
}

/// The common envelope of every request (GW-19 round 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// The method.
    pub method: String,
    /// Unique per call, for correlation and logs only.
    pub request_id: RequestId,
    /// The principal.
    pub principal: PrincipalId,
    /// The bot the command acts on or for; the CoS for commands not about one bot.
    pub acting_bot: AgentId,
    /// The nonce of a state-changing method.
    pub nonce: Option<Nonce>,
    /// The method's arguments.
    pub args: Value,
}

/// Why a command was refused. [`CommandError::reply`] is the wire form.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// Authentication failed (GW-14).
    #[error("unauthorized: {0}")]
    Unauthorized(AuthFailure),
    /// The token lacks the method's scope (GW-14).
    #[error("unauthorized: insufficient scope")]
    InsufficientScope,
    /// The answering group needs an owner client session (GW-14, AR-18).
    #[error("unauthorized: not an owner client session")]
    NotOwnerSession,
    /// The envelope does not match the authenticated identity (GW-19 identity binding).
    #[error("identity mismatch in {field}")]
    IdentityMismatch {
        /// The field.
        field: &'static str,
    },
    /// The identity is not the owner (GW-20).
    #[error("principal not admitted")]
    PrincipalNotAdmitted,
    /// Not in the registry (GW-19).
    #[error("unknown method")]
    UnknownMethod,
    /// Not offered in v1 (GW-3).
    #[error("not offered in v1")]
    NotInV1,
    /// A field failed validation (GW-19).
    #[error("validation failed: {field}")]
    Validation {
        /// The field.
        field: String,
    },
    /// No such record, or one outside the token's restriction: the same answer (GW-14).
    #[error("not found")]
    NotFound,
    /// In the registry but not served by this build yet.
    #[error("not served yet ({0})")]
    NotServed(&'static str),
    /// The input uses a field the send path does not take yet (attachments, until the composer
    /// in M3).
    #[error("{field} is not supported yet")]
    Unsupported {
        /// The field.
        field: &'static str,
    },
    /// A steer named a run that is not running (GW-19).
    #[error("not running")]
    NotRunning,
    /// An internal failure; the client may retry with the same nonce.
    #[error("internal failure")]
    Internal,
}

impl CommandError {
    /// The wire code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            CommandError::Unauthorized(_)
            | CommandError::InsufficientScope
            | CommandError::NotOwnerSession
            | CommandError::IdentityMismatch { .. } => ErrorCode::NotPermitted,
            CommandError::PrincipalNotAdmitted => ErrorCode::PrincipalNotAdmitted,
            CommandError::UnknownMethod => ErrorCode::UnknownMethod,
            CommandError::NotInV1 => ErrorCode::NotInV1,
            CommandError::Validation { .. } => ErrorCode::ValidationFailed,
            CommandError::NotFound => ErrorCode::NotFound,
            CommandError::NotServed(_) | CommandError::Unsupported { .. } => {
                ErrorCode::CapabilityMissing
            }
            CommandError::NotRunning => ErrorCode::NotRunning,
            CommandError::Internal => ErrorCode::Internal,
        }
    }

    /// The reason class for the refusal log.
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            CommandError::Unauthorized(_) | CommandError::InsufficientScope => "unauthorized",
            CommandError::NotOwnerSession => "not_owner_session",
            CommandError::IdentityMismatch { .. } => "identity_mismatch",
            CommandError::PrincipalNotAdmitted => "principal_not_admitted",
            CommandError::UnknownMethod => "unknown_method",
            CommandError::NotInV1 => "not_in_v1",
            CommandError::Validation { .. } => "validation",
            CommandError::NotFound => "not_found",
            CommandError::NotServed(_) => "not_served",
            CommandError::Unsupported { .. } => "unsupported",
            CommandError::NotRunning => "not_running",
            CommandError::Internal => "internal",
        }
    }

    /// The error reply. Its message is the reason class only: no argument, secret or detail
    /// of another principal's resources.
    #[must_use]
    pub fn reply(&self) -> ErrorReply {
        let field = match self {
            CommandError::Validation { field } => Some(field.clone()),
            CommandError::IdentityMismatch { field } | CommandError::Unsupported { field } => {
                Some((*field).to_owned())
            }
            _ => None,
        };
        ErrorReply {
            code: self.code(),
            message: self.reason().to_owned(),
            field,
            allowed: Vec::new(),
        }
    }
}

/// A capability probe (GW-3; `mesh.admin.probe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// Network.
    Network,
    /// Global search.
    GlobalSearch,
    /// Egress tunnel.
    EgressTunnel,
}

/// Why a probed capability is unavailable (GW-19 round 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeReason {
    /// Not configured.
    NotConfigured,
    /// Unreachable.
    Unreachable,
    /// Refused by policy.
    RefusedByPolicy,
}

/// A probe answer: available or a reason class, and the checked-at time; nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeAnswer {
    /// `None` when available.
    pub unavailable: Option<ProbeReason>,
    /// When the host checked.
    pub checked_at: TimestampMs,
}

/// The last node report for one bot (the lane-status source, N07).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeReport {
    /// Run state.
    pub run_state: RunState,
    /// Current activity.
    pub activity: Activity,
    /// Named holds.
    pub holds: Vec<Hold>,
    /// Queue depth by lane.
    pub lanes: LaneDepths,
    /// When the host received the report.
    pub received_at: TimestampMs,
}

/// `status` per bot (Q7): run state, lane depths, activity and data age.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReply {
    /// The bot.
    pub actor_bot: AgentId,
    /// The report, or `None` before any node report reached the host.
    pub report: Option<NodeReport>,
    /// Seconds since the report was received; `None` before the first report.
    pub data_age_secs: Option<u64>,
}

impl StatusReply {
    /// The wire form. The data-age field is always present; before the first report its value
    /// is an explicit null, never zero (GW-19 round 8).
    #[must_use]
    pub fn to_json(&self) -> Value {
        match &self.report {
            None => json!({
                "actor_bot": self.actor_bot.as_str(),
                "run_state": "not_reported",
                "data_age": Value::Null,
            }),
            Some(r) => json!({
                "actor_bot": self.actor_bot.as_str(),
                "run_state": r.run_state.as_str(),
                "activity": r.activity,
                "holds": r.holds,
                "lanes": r.lanes,
                "data_age": self.data_age_secs,
            }),
        }
    }
}

/// A transcript source failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    /// No such conversation or entry.
    #[error("not found")]
    NotFound,
    /// The source failed.
    #[error("internal")]
    Internal,
}

/// What the host's other parts provide to commands. The real implementations come with the
/// merge (lane status N07, transcript projections N11, probes N19); tests use doubles.
pub trait HostServices {
    /// The owner's CoS: the default target of a send.
    fn cos(&self) -> AgentId;
    /// Whether the owner owns `bot`.
    fn owns(&self, bot: &AgentId) -> bool;
    /// The depth of `bot`'s `lane`.
    fn lane_depth(&self, bot: &AgentId, lane: Lane) -> usize;
    /// The last node report for `bot`, if any reached the host.
    fn report(&self, bot: &AgentId) -> Option<NodeReport>;
    /// A transcript read.
    ///
    /// # Errors
    ///
    /// Not found, or a source failure.
    fn transcript(&self, query: &TranscriptQuery) -> Result<EntryPage, ServiceError>;
    /// Runs a capability probe at `now`.
    fn probe(&self, probe: Probe, now: TimestampMs) -> ProbeAnswer;
    /// The directory rows of the bots this host runs, for the roster. The default is none.
    fn directory(&self) -> Vec<AgentSummary> {
        Vec::new()
    }
    /// What a send that names `acceptance` as a recovery means (TR-9 v1). The default treats
    /// every such send as an ordinary new input.
    fn recovery(&self, _bot: &AgentId, _acceptance: &AcceptanceId) -> RecoveryDecision {
        RecoveryDecision::NewInput
    }
}

/// Capability discovery (GW-19): the methods the token may call here, and the current ledger
/// epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// Each callable method with its scope.
    pub methods: Vec<(String, Option<Scope>)>,
    /// The advertised features.
    pub capabilities: Capabilities,
    /// The current ledger epoch (GW-5 round 7).
    pub ledger_epoch: u64,
}

/// A successful answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// `send`: the acceptance and the current epoch.
    Send(Reply),
    /// `send.status`: the nonce or acceptance-id query.
    Acceptance(Reply),
    /// A recovery send (TR-9) the host must act on: continue the turn of `acceptance`, a turn
    /// it left in report and stop. `reply` is the acceptance's own outcome; no input record is
    /// appended.
    Resume {
        /// The conversation's bot.
        bot: AgentId,
        /// The acceptance whose turn continues.
        acceptance: AcceptanceId,
        /// The acceptance's outcome, as the status query would answer it.
        reply: Reply,
    },
    /// `status` per bot.
    Status(StatusReply),
    /// Capability discovery.
    Discovery(Discovery),
    /// A probe.
    Probe(ProbeAnswer),
    /// A transcript read.
    Transcript(EntryPage),
    /// `subscribe` or `presence`.
    Opened(Opened),
    /// `subscribe` with `push`: the open reply, and the transport then pushes the
    /// subscription's events on the same connection.
    Pushed(Opened),
    /// `roster`: the bots this host runs, with their run state.
    Roster(Roster),
    /// `steer`: queued for the running attempt's next model-call boundary.
    Steer(SteerReply),
    /// `cancel`.
    Cancel(CancelReply),
    /// `await`: where the run of `acceptance` stands.
    Await {
        /// The run awaited.
        acceptance: AcceptanceId,
        /// Its terminal outcome, or that it has none yet.
        state: AwaitState,
    },
}

/// Where an awaited run stands (GW-19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AwaitState {
    /// The run is over.
    Done(Terminal),
    /// The run has not ended: the host answers when it does.
    Pending,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    #[serde(default)]
    target: Option<AgentId>,
    text: String,
    #[serde(default)]
    rich_text: Option<String>,
    #[serde(default)]
    reply_to: Option<MessageAddress>,
    #[serde(default)]
    fork: Option<ForkPoint>,
    #[serde(default)]
    attachments: Vec<AttachmentRef>,
    #[serde(default)]
    message_id: Option<EntryId>,
    /// The acceptance record of an interrupted input this send recovers (TR-9 v1). Text
    /// equality is never recovery authority; only this id is.
    #[serde(default)]
    resume: Option<AcceptanceId>,
    ledger_epoch: u64,
    #[serde(default)]
    first_sent_at: Option<TimestampMs>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptanceArgs {
    #[serde(default)]
    target: Option<AgentId>,
    #[serde(default)]
    nonce: Option<Nonce>,
    #[serde(default)]
    acceptance_id: Option<AcceptanceId>,
    #[serde(default)]
    ledger_epoch: Option<u64>,
    #[serde(default)]
    first_sent_at: Option<TimestampMs>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptArgs {
    #[serde(default)]
    window_index: bool,
    read: TranscriptRead,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    subscription_id: String,
    last_seq: Seq,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscribeArgs {
    #[serde(default)]
    families: Vec<String>,
    #[serde(default)]
    resume: Option<Resume>,
    /// Ask the transport to push the subscription's events on the same connection (the
    /// loopback event wire). Absent or false: the answer is the open reply alone.
    #[serde(default)]
    push: bool,
}

/// The command surface of one host.
#[derive(Debug)]
pub struct Commands<S, H, R> {
    owner: PrincipalId,
    grants: Grants,
    ledger: Ledger<S>,
    services: H,
    events: EventHub<R>,
    refusals: RefusalLog,
    registry: BTreeMap<String, MethodSpec>,
    runs: RunBook,
}

impl<S: AcceptStore, H: HostServices, R: Redactor> Commands<S, H, R> {
    /// A command surface for `owner`.
    #[must_use]
    pub fn new(
        owner: PrincipalId,
        grants: Grants,
        ledger: Ledger<S>,
        services: H,
        events: EventHub<R>,
    ) -> Self {
        let registry = methods()
            .into_iter()
            .map(|m| (m.topic.clone(), m))
            .collect();
        Self {
            owner,
            grants,
            ledger,
            services,
            events,
            refusals: RefusalLog::default(),
            registry,
            runs: RunBook::new(),
        }
    }

    /// The run book (GW-19): the host marks runs running and ended through it.
    #[must_use]
    pub fn runs(&self) -> &RunBook {
        &self.runs
    }

    /// The run book, mutably.
    pub fn runs_mut(&mut self) -> &mut RunBook {
        &mut self.runs
    }

    /// The issued grants.
    pub fn grants_mut(&mut self) -> &mut Grants {
        &mut self.grants
    }

    /// The ledger.
    #[must_use]
    pub fn ledger(&self) -> &Ledger<S> {
        &self.ledger
    }

    /// The ledger, for gap records (degraded windows, corrupt resets).
    pub fn ledger_mut(&mut self) -> &mut Ledger<S> {
        &mut self.ledger
    }

    /// The event hub.
    pub fn events_mut(&mut self) -> &mut EventHub<R> {
        &mut self.events
    }

    /// The host services.
    pub fn services_mut(&mut self) -> &mut H {
        &mut self.services
    }

    /// The refusal log.
    #[must_use]
    pub fn refusals(&self) -> &RefusalLog {
        &self.refusals
    }

    /// Handles one call at `now`.
    ///
    /// # Errors
    ///
    /// The [`CommandError`] that refused it; the refusal is logged without arguments.
    pub fn handle(&mut self, call: &Call, now: TimestampMs) -> Result<Answer, CommandError> {
        let mut logged_method = None;
        let result = self.run(call, now, &mut logged_method);
        if let Err(e) = &result {
            self.refusals.push(Refusal {
                method: logged_method,
                code: e.code(),
                reason: e.reason(),
            });
        }
        result
    }

    fn run(
        &mut self,
        call: &Call,
        now: TimestampMs,
        logged_method: &mut Option<String>,
    ) -> Result<Answer, CommandError> {
        let grant = self
            .grants
            .authenticate(call.identity.as_ref(), call.token.as_ref(), now)
            .map_err(CommandError::Unauthorized)?
            .clone();
        // `authenticate` succeeded, so the identity is present and matches the grant.
        let identity_principal = grant.principal.clone();

        let method = match call.body.get("method") {
            Some(Value::String(m)) => m.as_str(),
            _ => return Err(validation("method")),
        };
        if !is_method_name(method) {
            return Err(CommandError::UnknownMethod);
        }
        let spec = self
            .registry
            .get(method)
            .cloned()
            .ok_or(CommandError::UnknownMethod)?;
        *logged_method = Some(spec.topic.clone());
        if spec.wiring == Wiring::Unavailable {
            return Err(CommandError::NotInV1);
        }

        let env = envelope(&call.body, method)?;
        self.bind(&identity_principal, &grant, &env)?;
        if let Some(scope) = spec.scope
            && !grant.has(scope)
        {
            return Err(CommandError::InsufficientScope);
        }
        if spec.owner_session && call.session != Session::OwnerClient {
            return Err(CommandError::NotOwnerSession);
        }
        if spec.state_changing && env.nonce.is_none() {
            return Err(validation("nonce"));
        }
        match spec.wiring {
            Wiring::Here => self.dispatch(&spec, &env, &grant, now),
            Wiring::Later(at) => Err(CommandError::NotServed(at)),
            Wiring::Unavailable => Err(CommandError::NotInV1),
        }
    }

    /// GW-19 identity binding and GW-20.
    fn bind(
        &self,
        identity_principal: &PrincipalId,
        grant: &Grant,
        env: &Envelope,
    ) -> Result<(), CommandError> {
        if identity_principal != &self.owner {
            return Err(CommandError::PrincipalNotAdmitted);
        }
        if &env.principal != identity_principal {
            return Err(CommandError::IdentityMismatch { field: "principal" });
        }
        if env.acting_bot.is_system()
            || !self.services.owns(&env.acting_bot)
            || !grant.covers(&env.acting_bot)
        {
            return Err(CommandError::IdentityMismatch {
                field: "acting_bot",
            });
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        spec: &MethodSpec,
        env: &Envelope,
        grant: &Grant,
        now: TimestampMs,
    ) -> Result<Answer, CommandError> {
        let suffix = spec
            .topic
            .strip_prefix(bot_proto::topics::TOPIC_PREFIX)
            .unwrap_or(&spec.topic);
        match suffix {
            "send" => self.send(env, now),
            "send.status" => self.acceptance(env, grant),
            "status" => {
                no_args(&env.args)?;
                Ok(Answer::Status(self.status(&env.acting_bot, now)))
            }
            "probe.capabilities" => {
                no_args(&env.args)?;
                Ok(Answer::Discovery(self.discovery(grant)))
            }
            "probe.network" => self.probe(env, Probe::Network, now),
            "probe.global_search" => self.probe(env, Probe::GlobalSearch, now),
            "probe.egress_route" => self.probe(env, Probe::EgressTunnel, now),
            "roster" => self.roster(env, grant, now),
            "subscribe" => self.subscribe(env, grant, None, now),
            "presence" => self.subscribe(env, grant, Some(Family::Presence), now),
            s if s.starts_with("transcript.") => self.transcript(env, s),
            "steer" => self.steer(env, grant),
            "cancel" => self.cancel(env, grant),
            "await" => self.await_run(env, grant),
            _ => Err(CommandError::NotServed("N16")),
        }
    }

    fn send(&mut self, env: &Envelope, now: TimestampMs) -> Result<Answer, CommandError> {
        let args: SendArgs = parse_args(&env.args)?;
        let target = args.target.unwrap_or_else(|| self.services.cos());
        if target != env.acting_bot {
            return Err(validation("acting_bot"));
        }
        let nonce = env.nonce.clone().ok_or_else(|| validation("nonce"))?;
        if let Some(acceptance) = &args.resume
            && let Some(answer) = self.recovery_send(&target, acceptance)?
        {
            return Ok(answer);
        }
        let prompt = SendPrompt {
            proto_version: bot_proto::PROTO_VERSION,
            principal: env.principal.clone(),
            actor_bot: target.clone(),
            text: args.text,
            rich_text: args.rich_text,
            reply_to: args.reply_to,
            fork: args.fork,
            attachments: args.attachments,
            message_id: args.message_id,
            nonce,
        };
        let req = SendRequest {
            prompt,
            ledger_epoch: args.ledger_epoch,
            first_sent_at: args.first_sent_at,
        };
        let depth = self.services.lane_depth(&target, Lane::User);
        let mut reply = self.ledger.send(&req, depth, now).map_err(ledger_error)?;
        if let SendOutcome::Accepted {
            acceptance_id,
            entry_id,
            ..
        } = &reply.outcome
        {
            self.runs
                .track(target.clone(), acceptance_id.clone(), work_id(entry_id));
        }
        reply.outcome = self.overlay(reply.outcome);
        Ok(Answer::Send(reply))
    }

    /// The TR-9 decision for a send that names `acceptance`. `None` means an ordinary new
    /// input; otherwise the answer to give (a resume for the host to act on, the outcome of an
    /// earlier continuation, or "unknown" for an evicted record).
    fn recovery_send(
        &self,
        target: &AgentId,
        acceptance: &AcceptanceId,
    ) -> Result<Option<Answer>, CommandError> {
        let decision = self.services.recovery(target, acceptance);
        if decision == RecoveryDecision::NewInput {
            return Ok(None);
        }
        let rows = self
            .ledger
            .store()
            .retained_all()
            .map_err(|_| CommandError::Internal)?;
        let entry = rows.into_iter().find_map(|row| match row.retained {
            Retained::Accepted {
                acceptance_id,
                entry_id,
                ..
            } if &acceptance_id == acceptance && &row.bot == target => Some(entry_id),
            _ => None,
        });
        let reply = |outcome| Reply {
            outcome,
            ledger_epoch: self.ledger.epoch(),
        };
        let accepted = |entry_id| {
            reply(SendOutcome::Accepted {
                acceptance_id: acceptance.clone(),
                entry_id,
                replayed: true,
            })
        };
        Ok(Some(match (decision, entry) {
            (RecoveryDecision::Resume, Some(entry_id)) => Answer::Resume {
                bot: target.clone(),
                acceptance: acceptance.clone(),
                reply: accepted(entry_id),
            },
            (RecoveryDecision::AlreadyContinued { .. }, Some(entry_id)) => {
                Answer::Acceptance(accepted(entry_id))
            }
            (RecoveryDecision::NewInput, _) => return Ok(None),
            _ => Answer::Acceptance(reply(SendOutcome::NotFound)),
        }))
    }

    /// The acceptance query (GW-19): by nonce with its target bot and ledger epoch, or by
    /// acceptance id. An acceptance whose bot lies outside the token's restriction gets exactly
    /// the answer of an absent record (GW-14 rounds 4 to 6).
    fn acceptance(&self, env: &Envelope, grant: &Grant) -> Result<Answer, CommandError> {
        let args: AcceptanceArgs = parse_args(&env.args)?;
        match (args.nonce, args.acceptance_id) {
            (Some(nonce), None) => {
                let target = args.target.unwrap_or_else(|| self.services.cos());
                if target != env.acting_bot {
                    return Err(validation("acting_bot"));
                }
                let epoch = args
                    .ledger_epoch
                    .ok_or_else(|| validation("ledger_epoch"))?;
                let mut reply = self
                    .ledger
                    .status(&env.principal, &target, &nonce, epoch, args.first_sent_at)
                    .map_err(ledger_error)?;
                reply.outcome = self.overlay(reply.outcome);
                Ok(Answer::Acceptance(reply))
            }
            (None, Some(id)) => {
                if args.ledger_epoch.is_some() {
                    return Err(validation("ledger_epoch"));
                }
                let rows = self
                    .ledger
                    .store()
                    .retained_all()
                    .map_err(|_| CommandError::Internal)?;
                let found = rows.into_iter().find_map(|row| match row.retained {
                    Retained::Accepted {
                        acceptance_id,
                        entry_id,
                        ..
                    } if acceptance_id == id => Some((row.bot, acceptance_id, entry_id)),
                    _ => None,
                });
                match found {
                    Some((bot, acceptance_id, entry_id)) if grant.covers(&bot) => {
                        Ok(Answer::Acceptance(Reply {
                            outcome: self.overlay(SendOutcome::Accepted {
                                acceptance_id,
                                entry_id,
                                replayed: true,
                            }),
                            ledger_epoch: self.ledger.epoch(),
                        }))
                    }
                    _ => Ok(Answer::Acceptance(Reply {
                        outcome: SendOutcome::NotFound,
                        ledger_epoch: self.ledger.epoch(),
                    })),
                }
            }
            (Some(_), Some(_)) => Err(validation("acceptance_id")),
            (None, None) => Err(validation("nonce")),
        }
    }

    fn status(&self, bot: &AgentId, now: TimestampMs) -> StatusReply {
        let report = self.services.report(bot);
        let data_age_secs = report
            .as_ref()
            .map(|r| now.0.saturating_sub(r.received_at.0) / 1000);
        StatusReply {
            actor_bot: bot.clone(),
            report,
            data_age_secs,
        }
    }

    fn discovery(&self, grant: &Grant) -> Discovery {
        let methods = self
            .registry
            .values()
            .filter(|m| m.wiring == Wiring::Here)
            .filter(|m| m.scope.is_none_or(|s| grant.has(s)))
            .map(|m| (m.topic.clone(), m.scope))
            .collect();
        Discovery {
            methods,
            capabilities: advertised_capabilities(),
            ledger_epoch: self.ledger.epoch(),
        }
    }

    fn probe(
        &self,
        env: &Envelope,
        probe: Probe,
        now: TimestampMs,
    ) -> Result<Answer, CommandError> {
        no_args(&env.args)?;
        Ok(Answer::Probe(self.services.probe(probe, now)))
    }

    fn subscribe(
        &mut self,
        env: &Envelope,
        grant: &Grant,
        only: Option<Family>,
        now: TimestampMs,
    ) -> Result<Answer, CommandError> {
        let args: SubscribeArgs = if env.args.is_null() {
            SubscribeArgs::default()
        } else {
            parse_args(&env.args)?
        };
        let mut families = BTreeSet::new();
        for name in &args.families {
            let family: Family = name.parse().map_err(|_| validation("families"))?;
            families.insert(family);
        }
        if let Some(family) = only {
            if families.iter().any(|f| *f != family) {
                return Err(validation("families"));
            }
            families.insert(family);
        }
        let resume = args
            .resume
            .map(|r| (SubscriptionId(r.subscription_id), r.last_seq));
        let opened = self.events.open(grant, Open { families, resume }, now);
        Ok(if args.push {
            Answer::Pushed(opened)
        } else {
            Answer::Opened(opened)
        })
    }

    fn transcript(&mut self, env: &Envelope, suffix: &str) -> Result<Answer, CommandError> {
        let args: TranscriptArgs = parse_args(&env.args)?;
        let matches = matches!(
            (suffix, &args.read),
            (
                "transcript.get" | "transcript.page",
                TranscriptRead::Page { .. }
            ) | ("transcript.window", TranscriptRead::Window { .. })
                | ("transcript.tail", TranscriptRead::Tail { .. })
                | ("transcript.open", TranscriptRead::Open { .. })
                | ("transcript.thread", TranscriptRead::Thread { .. })
        );
        if !matches {
            return Err(validation("read"));
        }
        if let TranscriptRead::Page { limit, .. }
        | TranscriptRead::Tail { limit }
        | TranscriptRead::Open { limit } = &args.read
            && !(1..=TRANSCRIPT_LIMIT_MAX).contains(limit)
        {
            return Err(validation("read.limit"));
        }
        let query = TranscriptQuery {
            principal: env.principal.clone(),
            actor_bot: env.acting_bot.clone(),
            window_index: args.window_index,
            read: args.read,
        };
        let served = self
            .ledger
            .store_mut()
            .read_transcript(&self.owner, &query)
            .map_err(|_| CommandError::Internal)?;
        match served {
            TranscriptServed::Page(page) => Ok(Answer::Transcript(page)),
            TranscriptServed::NotFound => Err(CommandError::NotFound),
            TranscriptServed::NotHeld => match self.services.transcript(&query) {
                Ok(page) => Ok(Answer::Transcript(page)),
                Err(ServiceError::NotFound) => Err(CommandError::NotFound),
                Err(ServiceError::Internal) => Err(CommandError::Internal),
            },
        }
    }

    /// Publishes the transcript changes `bot`'s journal has committed since the last call as
    /// `transcript` events, at their journal change sequence, then raises the bot's commit
    /// watermark so the hub shows them (GW-18, TS-27). A host calls it after every write to a
    /// bot's journal. Returns how many changes it published.
    ///
    /// # Errors
    ///
    /// [`CommandError::Internal`] when the journal could not be read.
    pub fn publish_transcript(
        &mut self,
        bot: &AgentId,
        now: TimestampMs,
    ) -> Result<usize, CommandError> {
        let sync = self
            .ledger
            .store_mut()
            .sync_transcript(&self.owner, bot)
            .map_err(|_| CommandError::Internal)?;
        let published = sync.changes.len();
        for change in sync.changes {
            let entity = change.entry.id.as_str().to_owned();
            let emit = Emit::upsert(
                bot.clone(),
                entity,
                change.revision.saturating_add(1),
                EventBody::Transcript {
                    entry: change.entry,
                },
                Scope::Read,
            )
            .at_position(change.position);
            self.events.emit(emit, now);
        }
        self.events.advance_watermark(bot, sync.watermark, now);
        Ok(published)
    }
}

fn validation(field: &str) -> CommandError {
    CommandError::Validation {
        field: field.to_owned(),
    }
}

/// Reads the common envelope, naming the first bad field.
fn envelope(body: &Value, method: &str) -> Result<Envelope, CommandError> {
    let Value::Object(map) = body else {
        return Err(validation("body"));
    };
    const KNOWN: &[&str] = &[
        "method",
        "request_id",
        "principal",
        "acting_bot",
        "nonce",
        "args",
    ];
    if let Some(unknown) = map.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        return Err(validation(unknown));
    }
    let text = |field: &'static str| -> Result<&str, CommandError> {
        match map.get(field) {
            Some(Value::String(s)) => Ok(s.as_str()),
            _ => Err(validation(field)),
        }
    };
    let request_id = RequestId::new(text("request_id")?).map_err(|_| validation("request_id"))?;
    let principal = PrincipalId::new(text("principal")?).map_err(|_| validation("principal"))?;
    let acting_bot = AgentId::new(text("acting_bot")?).map_err(|_| validation("acting_bot"))?;
    let nonce = match map.get("nonce") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(Nonce::new(s.as_str()).map_err(|_| validation("nonce"))?),
        Some(_) => return Err(validation("nonce")),
    };
    Ok(Envelope {
        method: method.to_owned(),
        request_id,
        principal,
        acting_bot,
        nonce,
        args: map.get("args").cloned().unwrap_or(Value::Null),
    })
}

/// Parses a method's arguments, naming the field a parse error is about.
fn parse_args<T: DeserializeOwned>(args: &Value) -> Result<T, CommandError> {
    let args = if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args.clone()
    };
    serde_json::from_value(args).map_err(|e| {
        let msg = e.to_string();
        let field = msg
            .split('`')
            .nth(1)
            .filter(|f| !f.is_empty())
            .unwrap_or("args");
        validation(&format!("args.{field}"))
    })
}

fn no_args(args: &Value) -> Result<(), CommandError> {
    match args {
        Value::Null => Ok(()),
        Value::Object(m) if m.is_empty() => Ok(()),
        Value::Object(m) => {
            let first = m.keys().next().map_or("args", String::as_str);
            Err(validation(&format!("args.{first}")))
        }
        _ => Err(validation("args")),
    }
}

fn ledger_error<E: std::error::Error + 'static>(e: LedgerError<E>) -> CommandError {
    match e {
        LedgerError::Policy(_) => CommandError::PrincipalNotAdmitted,
        LedgerError::NotOwned(_) => CommandError::IdentityMismatch {
            field: "acting_bot",
        },
        LedgerError::Validation { field } => validation(&format!("args.{field}")),
        LedgerError::AttachmentsNotAccepted => CommandError::Unsupported {
            field: "attachments",
        },
        LedgerError::Store(_) => CommandError::Internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registry_topic_has_a_scope() {
        for t in bot_proto::topics::topics() {
            assert!(classify(t.suffix()).is_some(), "{}", t.topic);
        }
        assert_eq!(methods().len(), bot_proto::topics::topics().len());
    }

    #[test]
    fn served_and_shared_names_are_registry_topics() {
        let all: Vec<String> = bot_proto::topics::topics()
            .iter()
            .map(|t| t.suffix().to_owned())
            .collect();
        for s in SERVED_HERE.iter().chain(SHARED_GROUPS) {
            assert!(all.iter().any(|a| a == s), "{s}");
        }
    }
}
