//! Background work and the todo list (spec 11; spec 02 SB-5, SB-15).
//!
//! The todo status machine (TK-9) is implemented as a pure rule; dispatch, revival and the
//! projection merge are M5.

use serde::{Deserialize, Serialize};

use crate::ids::{
    AgentId, DurationMs, PrincipalId, RequestId, TaskId, TimestampMs, TodoId, WorkloadId,
};
use crate::policy::Principals;
use crate::wire::{clamp_chars, is_false};
use crate::wire_enum;

/// A pending-wake marker older than this is stale and discarded (SB-15).
pub const MARKER_STALE_AFTER: DurationMs = DurationMs::hours(48);
/// Longest derived title (SB-5, TK-16).
pub const TITLE_MAX: usize = 80;
/// Title when the prompt is empty (TK-16). Our wording.
pub const DEFAULT_TITLE: &str = "Background work";

wire_enum! {
    /// Kinds of background work (TK-13).
    pub enum TaskKind {
        /// Delegated work: a workload of kind `agent` on the pool.
        Workload = "workload",
        /// A long shell command.
        Shell = "shell",
        /// A child bot.
        Child = "child",
    }
}

wire_enum! {
    /// Status of background work (SB-5).
    pub enum TaskStatus {
        /// Running.
        Running = "running",
        /// Finished.
        Done = "done",
        /// Failed.
        Error = "error",
        /// Aborted (marked aborting before the interrupt, SB-4).
        Aborted = "aborted",
    }
}

wire_enum! {
    /// Where a row came from (SB-15, TK-14).
    pub enum RowSource {
        /// Live work of the current runner.
        Live = "live",
        /// Reported by an older runner of the same bot.
        Previous = "previous",
        /// Only a pending-wake marker exists; labelled as such.
        LedgerOnly = "ledger_only",
    }
}

/// A row of the background-work list. Merge key: kind plus id (TK-14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRow {
    /// The human the work is for.
    pub principal: PrincipalId,
    /// The bot that owns the work.
    pub actor_bot: AgentId,
    /// Kind.
    pub kind: TaskKind,
    /// Id.
    pub id: TaskId,
    /// Label.
    pub label: String,
    /// Status.
    pub status: TaskStatus,
    /// Start time.
    pub started_at: TimestampMs,
    /// Detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Source.
    pub source: RowSource,
}

impl TaskRow {
    /// The merge key (TK-14).
    #[must_use]
    pub fn key(&self) -> (TaskKind, &TaskId) {
        (self.kind, &self.id)
    }
}

impl Principals for TaskRow {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// Status of a todo item (TK-9).
    pub enum TodoStatus {
        /// Recorded, not started.
        Pending = "pending",
        /// An executor (or the bot itself) is on it.
        Active = "active",
        /// The result was delivered (not merely finished).
        Completed = "completed",
        /// The owner dropped it.
        Cancelled = "cancelled",
    }
}

/// A todo move the status machine forbids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("todo cannot move from {from} to {to}")]
pub struct IllegalTodoMove {
    /// Current status.
    pub from: TodoStatus,
    /// Requested status.
    pub to: TodoStatus,
}

impl TodoStatus {
    /// Moves to `to`: pending to active or cancelled; active to completed or cancelled. Nothing
    /// leaves completed or cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`IllegalTodoMove`] for any other move.
    pub fn move_to(self, to: TodoStatus) -> Result<TodoStatus, IllegalTodoMove> {
        use TodoStatus::{Active, Cancelled, Completed, Pending};
        match (self, to) {
            (Pending, Active | Cancelled) | (Active, Completed | Cancelled) => Ok(to),
            _ => Err(IllegalTodoMove { from: self, to }),
        }
    }
}

/// An item on the durable todo list (TK-9 to TK-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    /// The item.
    pub id: TodoId,
    /// The human who asked.
    pub principal: PrincipalId,
    /// The bot that tracks it.
    pub actor_bot: AgentId,
    /// What was asked.
    pub text: String,
    /// Status.
    pub status: TodoStatus,
    /// When recorded (before dispatch, TK-10).
    pub created_at: TimestampMs,
    /// Last change.
    pub updated_at: TimestampMs,
}

impl Principals for TodoItem {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A dispatch of a todo to an executor (TK-5, TK-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRecord {
    /// The todo.
    pub todo: TodoId,
    /// The human the work is for.
    pub principal: PrincipalId,
    /// The dispatching bot.
    pub actor_bot: AgentId,
    /// The executor workload.
    pub executor: WorkloadId,
    /// The executor's request (SB-1).
    pub request: RequestId,
    /// When dispatched.
    pub dispatched_at: TimestampMs,
}

impl Principals for DispatchRecord {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A durable marker that background work is in flight (SB-15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWakeMarker {
    /// The human the work is for.
    pub principal: PrincipalId,
    /// The bot to wake.
    pub actor_bot: AgentId,
    /// Kind.
    pub kind: TaskKind,
    /// The work.
    pub work: TaskId,
    /// When marked.
    pub marked_at: TimestampMs,
    /// Title.
    pub title: String,
    /// Started during a routine run: wake without forcing a message (SB-11).
    #[serde(default, skip_serializing_if = "is_false")]
    pub quiet_origin: bool,
}

impl PendingWakeMarker {
    /// Whether the marker is stale at `now` (older than 48 hours).
    #[must_use]
    pub fn is_stale(&self, now: TimestampMs) -> bool {
        now.since(self.marked_at) > MARKER_STALE_AFTER
    }
}

impl Principals for PendingWakeMarker {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// Derives a title from a dispatch prompt (SB-5, TK-16): collapse whitespace, take the leading
/// clause (up to the first `.`, `;`, `!`, `?` or newline), clamp to 80 characters; an empty
/// prompt gives [`DEFAULT_TITLE`].
#[must_use]
pub fn derive_title(prompt: &str) -> String {
    let clause = prompt
        .split(['.', ';', '!', '?', '\n'])
        .next()
        .unwrap_or("");
    let collapsed = clause.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        DEFAULT_TITLE.to_owned()
    } else {
        clamp_chars(&collapsed, TITLE_MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todo_machine() {
        use TodoStatus::*;
        for (from, to, ok) in [
            (Pending, Active, true),
            (Pending, Cancelled, true),
            (Active, Completed, true),
            (Active, Cancelled, true),
            (Pending, Completed, false),
            (Completed, Active, false),
            (Cancelled, Pending, false),
            (Active, Pending, false),
        ] {
            assert_eq!(from.move_to(to).is_ok(), ok, "{from} -> {to}");
        }
    }

    #[test]
    fn titles() {
        assert_eq!(derive_title("  Find   the logs. Then fix"), "Find the logs");
        assert_eq!(derive_title("   "), DEFAULT_TITLE);
    }
}
