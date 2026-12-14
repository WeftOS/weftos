//! The model port: one streaming provider attempt at a time, pulled without blocking.

use std::fmt;

use bot_proto::ids::{AttemptId, ToolCallId};
use bot_proto::turn::Usage;
use serde_json::Value;

/// Who a prompt message speaks as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageRole {
    /// The system prompt or a system note.
    System,
    /// The owner, or a runner reminder sent in the user role (TR-3).
    User,
    /// The model's earlier output.
    Assistant,
    /// A tool result.
    Tool,
}

/// Whether a message is a trusted instruction or untrusted data (TR-26).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trust {
    /// Base instructions, the safety section, the guardrail, runner reminders.
    Trusted,
    /// Tool output, connector text, memory items, other bots' messages, web quotes: framed as
    /// data the model must not treat as owner instructions.
    Untrusted,
}

/// One message of the assembled prompt (TR-10, TR-22, TR-26).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptMessage {
    /// The role.
    pub role: MessageRole,
    /// The text, already redacted (TR-26, SE-16).
    pub text: String,
    /// Trust framing.
    pub trust: Trust,
    /// Set on a runner-injected reminder, so later logic can skip it when scanning history
    /// (TR-3).
    pub reminder: bool,
    /// For a tool result: the call it answers.
    pub tool_call: Option<ToolCallId>,
}

/// A tool the model may call this attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    /// The tool name.
    pub name: String,
    /// What it does, for the model.
    pub description: String,
    /// Its input JSON schema.
    pub input_schema: Value,
}

/// One provider attempt's request (IR-1, TR-24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequest {
    /// The attempt id; every poll and cancel names it (TR-27).
    pub attempt: AttemptId,
    /// The router role the request runs under (IR-1, IR-9).
    pub role: String,
    /// The system prompt, assembled in TR-10 order.
    pub system: String,
    /// The conversation messages, oldest first.
    pub messages: Vec<PromptMessage>,
    /// Tools offered (TR-22 tool matrix).
    pub tools: Vec<ToolSpec>,
}

/// Where a provider runs (IR-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locality {
    /// On the owner's mesh, reached through the model gateway on loopback.
    OnMesh,
    /// A hosted provider outside the mesh.
    Hosted,
}

/// What a provider declares it supports (IR-1, IR-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// It streams events as they are produced.
    pub streaming: bool,
    /// It can call tools.
    pub tool_calls: bool,
    /// It accepts images.
    pub images: bool,
    /// Its context window, in tokens.
    pub context_tokens: u64,
    /// Where it runs.
    pub locality: Locality,
}

/// A transient network class of TR-8c.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TransientClass {
    /// Connection reset.
    Reset,
    /// Timeout.
    Timeout,
    /// Broken pipe.
    BrokenPipe,
    /// Connection refused.
    Refused,
    /// Host or network unreachable.
    Unreachable,
    /// DNS try-again.
    DnsTryAgain,
    /// The stream closed, or closed prematurely.
    StreamClosed,
}

/// One link of a failure's cause chain (TR-8c). Classification across the whole chain is the
/// retry policy's job (`crate::retry`), not the provider's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Cause {
    /// A transient network class.
    Transient(TransientClass),
    /// The provider flagged the error retryable (for example overloaded).
    RetryableFlag,
    /// Flagged terminal.
    Terminal,
    /// Flagged non-retriable.
    NonRetriable,
    /// Flagged action-required (the owner must act first).
    ActionRequired,
    /// A denial.
    Denial,
    /// A context-overflow dead end.
    ContextOverflow,
    /// A conversation-size refusal (TS-9).
    SizeRefusal,
    /// Any other cause, by description. Not retryable on its own.
    Other(String),
}

/// A failed provider attempt (TR-8b, TR-8c, TR-8e).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFailure {
    /// The cause chain, outermost first.
    pub causes: Vec<Cause>,
    /// The server's retry-after hint exactly as received; the retry policy ignores a hint
    /// that is negative, unparsable or not a number (TR-8e).
    pub retry_after: Option<String>,
    /// A short description for reports (TR-8g). Never holds prompt or secret text.
    pub message: String,
}

impl fmt::Display for ModelFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "provider attempt failed: {}", self.message)
    }
}

impl std::error::Error for ModelFailure {}

/// One event a provider streams for an attempt. Each one is qualifying activity that re-arms
/// the inactivity deadline (TR-24).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamEvent {
    /// Private working text.
    TextDelta {
        /// The text.
        text: String,
    },
    /// Reasoning text.
    ReasoningDelta {
        /// The text.
        text: String,
    },
    /// Part of a tool call's input.
    ToolCallDelta {
        /// The call.
        call: ToolCallId,
        /// The tool name, on the first delta of a call.
        name: Option<String>,
        /// The next piece of the input JSON text.
        input_delta: String,
    },
    /// A complete tool call: the model step ends here and the runner runs the tool.
    ToolCall {
        /// The call.
        call: ToolCallId,
        /// The tool name.
        name: String,
        /// The complete input.
        input: Value,
    },
    /// Usage so far (IR-11).
    Usage(Usage),
}

/// The answer to one poll of an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamPoll {
    /// The next event.
    Event(StreamEvent),
    /// Nothing yet; poll again. The caller owns the inactivity deadline (TR-8a, TR-24).
    Pending,
    /// The attempt finished normally.
    Finished,
    /// The attempt failed.
    Failed(ModelFailure),
}

/// A streaming model provider (spec 08), reached only through the router (IR-1).
///
/// The port is pull-based and never blocks, so the pure core can drive it and tests can run
/// it on a fake clock. At most one attempt is live per provider instance; starting a new one
/// abandons the old one.
pub trait Model {
    /// What the provider supports (IR-1, IR-10).
    fn capabilities(&self) -> Capabilities;

    /// Dispatches an attempt; the inactivity deadline is armed at this call (TR-24).
    ///
    /// # Errors
    ///
    /// The provider refused the request before streaming anything.
    fn start(&mut self, request: &ModelRequest) -> Result<(), ModelFailure>;

    /// The next event of `attempt`. A poll for an attempt that is not live answers
    /// [`StreamPoll::Failed`].
    fn poll(&mut self, attempt: &AttemptId) -> StreamPoll;

    /// Cancels `attempt` (stall, cancel, supersede, quiesce). Cancelling an attempt that is
    /// not live does nothing.
    fn cancel(&mut self, attempt: &AttemptId);
}
