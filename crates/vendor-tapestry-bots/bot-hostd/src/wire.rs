//! The loopback transport's wire form: one JSON object per line each way.
//!
//! A request line is `{"token": "<capability token>", "session": "owner_client" | "delegated",
//! "body": <the GW-19 common envelope>}`. The token travels beside the body, never inside it
//! and never in a URL (GW-1). A reply line is `{"ok": <answer>}` or `{"error": <ErrorReply>}`.
//!
//! The caller's mesh identity is the loopback peer: on this transport only a local process can
//! connect, and it is admitted as the owner principal; the capability token then decides what
//! it may do (GW-14). A mesh transport replaces this in M7.

use bot_host::commands::{Answer, AwaitState, CommandError};
use bot_host::events::Opened;
use bot_host::ledger::{Reply, SendOutcome};
use bot_host::runs::Terminal;
use bot_host::transport::{Call, MeshIdentity, Origin, Session, TokenRef};
use bot_proto::error::{ErrorCode, ErrorReply};
use bot_proto::ids::{AcceptanceId, PrincipalId};
use serde::Deserialize;
use serde_json::{Value, json};

/// One request line.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestLine {
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    session: Option<String>,
    body: Value,
}

/// Reads a request line into a [`Call`] from the loopback peer, admitted as `owner`.
///
/// # Errors
///
/// The wire-level error reply (not JSON, or not the request shape).
pub fn parse_call(line: &str, owner: &PrincipalId) -> Result<Call, ErrorReply> {
    let req: RequestLine = serde_json::from_str(line).map_err(|_| ErrorReply {
        code: ErrorCode::ValidationFailed,
        message: "request line is not a request object".to_owned(),
        field: Some("body".to_owned()),
        allowed: Vec::new(),
    })?;
    let session = match req.session.as_deref() {
        None | Some("owner_client") => Session::OwnerClient,
        Some(_) => Session::Delegated(Origin::Tool),
    };
    Ok(Call {
        identity: Some(MeshIdentity {
            principal: owner.clone(),
        }),
        token: req.token.map(TokenRef::new),
        session,
        body: req.body,
    })
}

fn reply_json(reply: &Reply) -> Value {
    let outcome = match &reply.outcome {
        SendOutcome::Accepted {
            acceptance_id,
            entry_id,
            replayed,
        } => json!({
            "status": "accepted",
            "acceptance_id": acceptance_id.as_str(),
            "entry_id": entry_id.as_str(),
            "replayed": replayed,
        }),
        SendOutcome::Rejected { code } => json!({"status": "rejected", "code": code}),
        SendOutcome::UnknownMaybeLost { reason } => {
            json!({"status": "unknown_maybe_lost", "reason": reason})
        }
        SendOutcome::NotFound => json!({"status": "not_found"}),
        SendOutcome::CancelledBeforeRun { acceptance_id } => json!({
            "status": "cancelled_before_run",
            "acceptance_id": acceptance_id.as_str(),
        }),
    };
    json!({"outcome": outcome, "ledger_epoch": reply.ledger_epoch})
}

fn opened_json(opened: &Opened, push: bool) -> Value {
    let mut v = match opened {
        Opened::Replay { id, events } => {
            json!({"opened": "replay", "subscription_id": id.0, "events": events.len()})
        }
        Opened::Snapshot { id, upto, .. } => {
            json!({"opened": "snapshot", "subscription_id": id.0, "upto": upto.0})
        }
    };
    if let (true, Some(map)) = (push, v.as_object_mut()) {
        // The event wire: pushed lines follow on this connection.
        map.insert("push".to_owned(), Value::Bool(true));
    }
    v
}

/// The wire form of a successful answer.
#[must_use]
pub fn answer_json(answer: &Answer) -> Value {
    match answer {
        Answer::Send(r) | Answer::Acceptance(r) | Answer::Resume { reply: r, .. } => reply_json(r),
        Answer::Status(s) => s.to_json(),
        Answer::Discovery(d) => json!({
            "methods": d.methods.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
            "ledger_epoch": d.ledger_epoch,
        }),
        Answer::Probe(p) => json!({
            "available": p.unavailable.is_none(),
            "checked_at": p.checked_at.0,
        }),
        Answer::Transcript(page) => serde_json::to_value(page).unwrap_or(Value::Null),
        Answer::Opened(o) => opened_json(o, false),
        Answer::Pushed(o) => opened_json(o, true),
        Answer::Roster(r) => serde_json::to_value(r).unwrap_or(Value::Null),
        Answer::Steer(r) => serde_json::to_value(r).unwrap_or(Value::Null),
        Answer::Cancel(r) => json!({"outcome": r.as_str()}),
        Answer::Await { acceptance, state } => match state {
            AwaitState::Done(terminal) => terminal.to_json(acceptance),
            // The host holds an await until its run ends, so this form only reaches a caller
            // that renders an answer before the host decides to wait.
            AwaitState::Pending => {
                json!({"outcome": "pending", "acceptance_id": acceptance.as_str()})
            }
        },
    }
}

/// The reply line of an await whose run has ended.
#[must_use]
pub fn await_line(acceptance: &AcceptanceId, terminal: &Terminal) -> String {
    json!({"ok": terminal.to_json(acceptance)}).to_string()
}

/// The reply line for a push subscribe: the open reply with the heartbeat period the host
/// will use. Any other result is the ordinary reply line.
#[must_use]
pub fn push_reply_line(result: &Result<Answer, CommandError>, heartbeat_ms: u64) -> String {
    match result {
        Ok(Answer::Pushed(o)) => {
            let mut v = opened_json(o, true);
            if let Some(map) = v.as_object_mut() {
                map.insert("heartbeat_ms".to_owned(), json!(heartbeat_ms));
            }
            json!({"ok": v}).to_string()
        }
        other => reply_line(other),
    }
}

/// The reply line for a handled call.
#[must_use]
pub fn reply_line(result: &Result<Answer, CommandError>) -> String {
    match result {
        Ok(a) => json!({"ok": answer_json(a)}).to_string(),
        Err(e) => error_line(&e.reply()),
    }
}

/// The reply line for a refusal.
#[must_use]
pub fn error_line(e: &ErrorReply) -> String {
    json!({"error": e}).to_string()
}
