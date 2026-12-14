//! The turn loop's composition points (spec 01 TR-10, TR-22, TR-23; amendment 01 PG-25, PG-29):
//! the request a turn sends (assembled prompt, the tools its mode offers, recall only in the
//! owner 1:1 turn) and a compaction's epoch commit followed by the paging hook.
//!
//! The pieces are the pure ones of `bot-core` (`prompt`, `epoch`) and `bot-runner::paging`;
//! this module only joins them in the order the specs fix.

use bot_core::epoch::{Epoch, Snapshots, Summarization, Transition, Writer};
use bot_core::ports::{EpochCommitted, Journal, ModelRequest, PromptMessage, ToolSpec};
use bot_core::prompt::{self, Mode, PromptInputs, UserTool};
use bot_proto::ids::AttemptId;
use bot_router::tools::Mode as RouterMode;

use crate::paging::recall_tool;

/// The router role a turn's request runs under.
pub const CHAT_ROLE: &str = "chat";

/// The router's mode for a prompt mode: the tool matrix of spec 03 is keyed by it. A
/// cross-owner room (deferred, R16) has no router mode and offers no recall.
#[must_use]
pub const fn router_mode(mode: Mode) -> Option<RouterMode> {
    match mode {
        Mode::OwnerOneToOne => Some(RouterMode::OwnerDirect),
        Mode::Background => Some(RouterMode::Background),
        Mode::AgentMessage => Some(RouterMode::AgentMessageWake),
        Mode::Routine => Some(RouterMode::Routine),
        Mode::RoomMember => Some(RouterMode::RoomMember),
        Mode::Child => Some(RouterMode::Child),
        Mode::CrossOwner => None,
    }
}

/// The name a user-facing tool is offered under.
#[must_use]
pub const fn user_tool_name(tool: UserTool) -> &'static str {
    match tool {
        UserTool::Delivery => "deliver",
        UserTool::RoomTextDelivery => "deliver_text",
        UserTool::Reaction => "react",
        UserTool::Widget => "ask_widget",
        UserTool::SecretRequest => "request_secret",
    }
}

fn user_tool_spec(tool: UserTool) -> ToolSpec {
    let (description, field) = match tool {
        UserTool::Delivery => ("Send a message to the owner.", "content"),
        UserTool::RoomTextDelivery => ("Send a text message to the room.", "text"),
        UserTool::Reaction => ("React to a message.", "reaction"),
        UserTool::Widget => ("Ask the owner a question with a widget.", "question"),
        UserTool::SecretRequest => ("Ask the owner for a secret.", "name"),
    };
    ToolSpec {
        name: user_tool_name(tool).to_owned(),
        description: description.to_owned(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": { field: { "type": "string" } },
            "required": [field],
            "additionalProperties": false
        }),
    }
}

/// The tools a turn of `mode` offers (TR-22 tool matrix): the mode's user-facing tools, then
/// recall in the owner 1:1 turn only (PG-25).
#[must_use]
pub fn tools_offered(mode: Mode) -> Vec<ToolSpec> {
    let mut tools: Vec<ToolSpec> = prompt::tools_for(mode)
        .into_iter()
        .map(user_tool_spec)
        .collect();
    tools.extend(router_mode(mode).and_then(recall_tool));
    tools
}

/// The request of one attempt: the system prompt assembled for `mode` (TR-10, TR-22) with the
/// epoch's frozen memory and profile, the conversation messages, and the tools of the mode.
#[must_use]
pub fn request(
    attempt: AttemptId,
    mode: Mode,
    inputs: &PromptInputs,
    messages: Vec<PromptMessage>,
) -> ModelRequest {
    let assembled = prompt::assemble(mode, inputs);
    ModelRequest {
        attempt,
        role: CHAT_ROLE.to_owned(),
        system: assembled.system,
        messages,
        tools: tools_offered(mode),
    }
}

/// What a compaction commit came to.
#[derive(Debug)]
pub enum Compaction<E> {
    /// The epoch moved on: committed, then the paging hook ran once.
    Committed {
        /// The new epoch.
        epoch: Epoch,
        /// What the hook was told.
        reported: EpochCommitted,
        /// The hook's failure, if any: it never fails the compaction (PG-25).
        hook: Result<(), E>,
    },
    /// The epoch had moved since the summary started: discarded, the hook not called.
    Stale(Transition),
}

/// Commits a compaction (TR-23) and then tells paging the epoch committed (PG-25, PG-29): the
/// hook runs exactly once, only after the epoch record, summary included, is durable, with the
/// journal in its post-commit state; a stale summary commits nothing and calls nothing. A hook
/// failure is returned beside the new epoch, never as a failed compaction.
///
/// # Errors
///
/// The journal failed; nothing was half-applied and the hook was not called.
pub fn commit_compaction<J: Journal, E>(
    journal: &mut J,
    epoch: &Epoch,
    summarization: Summarization,
    summary: String,
    writer: &Writer,
    snapshots: Snapshots,
    hook: impl FnOnce(&mut J, &EpochCommitted) -> Result<(), E>,
) -> Result<Compaction<E>, J::Error> {
    match epoch.commit(journal, summarization, summary, writer, snapshots)? {
        Transition::Committed {
            epoch: new,
            appended,
        } => {
            let reported = EpochCommitted {
                generation: new.generation(),
                through: appended.seq,
            };
            let hook = hook(journal, &reported);
            Ok(Compaction::Committed {
                epoch: new,
                reported,
                hook,
            })
        }
        stale @ Transition::Stale { .. } => Ok(Compaction::Stale(stale)),
    }
}
