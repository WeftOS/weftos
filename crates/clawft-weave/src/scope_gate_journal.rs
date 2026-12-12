//! Tapestry R8: the one `chain.append` a user daemon accepts outside a project.
//!
//! `chain.append` is a user-level Admin act outside a project (`USER_LEVEL_ALLOW`), but only for
//! the session journal: a local agent host records a digest per turn and per session on the user
//! daemon's chain, and that chain signs every event it appends with the daemon's own key. The scope
//! gate reads the request's params for this one method and refuses any other record kind with
//! `project_required`, as before. Inside a project nothing changes.
//!
//! An empty record kind passes the gate. The handler refuses it (`record.kind must be non-empty`)
//! and writes nothing, and the Tapestry journal sends exactly that as its no-write probe to learn
//! whether the daemon allows the journal at all. Every other kind, a missing or non-string kind
//! included, is refused here.

use serde_json::Value;

/// The record kinds of the session journal: one digest per finished turn, one per session close.
pub const SESSION_JOURNAL_KINDS: &[&str] = &["tapestry.turn", "tapestry.session"];

/// Error text when an outside-project `chain.append` is not a session-journal record.
pub const JOURNAL_ONLY_MESSAGE: &str = "not in a project; outside a project chain.append accepts only the session-journal \
record kinds (tapestry.turn, tapestry.session)";

/// Whether an outside-project `chain.append` with these params may pass the gate.
pub fn journal_append_allowed(params: &Value) -> bool {
    match params.get("record").and_then(|r| r.get("kind")).and_then(Value::as_str) {
        Some(kind) => SESSION_JOURNAL_KINDS.contains(&kind) || kind.trim().is_empty(),
        None => false,
    }
}

#[cfg(test)]
#[path = "scope_gate_journal_tests.rs"]
mod tests;
