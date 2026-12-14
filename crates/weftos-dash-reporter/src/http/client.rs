//! The control plane's node API: heartbeat, action results, token rotation.
//!
//! Every request carries the node token as a bearer and nothing else secret.
//! Status codes are mapped to outcomes here so the reporter never branches on
//! raw numbers; see the crate docs for the contract.

use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};

use super::token::Token;

/// Longest answer body read from the control plane.
const MAX_ANSWER: usize = 64 * 1024;
/// The rotate route refuses a request body over this many bytes with `413`.
pub const MAX_ROTATE_BODY: usize = 1024;

/// Outcome of one heartbeat POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heartbeat {
    /// 2xx; carries the answer body (it may hold actions).
    Accepted(String),
    /// 401: the credential is not valid (missing, revoked, mismatched). Retryable.
    Unauthorized,
    /// 403: terminal. The node is no longer enrolled.
    Forbidden,
    /// 413: the report is over the dashboard cap.
    TooLarge,
    /// 400: the dashboard could not read the request.
    BadRequest,
    /// Any other status.
    Status(u16),
    /// Transport failure (no status).
    Transport(String),
}

/// Outcome of one action-result POST.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultAck {
    /// 2xx: recorded (or, on vsgrp-cp, the same final already recorded).
    Accepted,
    /// 409: the action is not progressable. For a re-sent final this means the
    /// dashboard already has a final for it.
    Conflict,
    /// 403: terminal for the node.
    Forbidden,
    /// Anything else; the final stays unacked and is re-sent.
    Retry(String),
}

/// Why a rotation failed. `413` and `400` are kept apart on purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RotateError {
    /// 413, or refused locally before sending: the request body was over 1024 bytes.
    BodyTooLarge(usize),
    /// 400: the dashboard says the rotation request is malformed (bad JSON or `node_id`).
    Malformed,
    /// 401: the current token is not accepted.
    Unauthorized,
    /// 403: terminal; the node is no longer enrolled.
    Forbidden,
    /// 2xx whose body has no valid `wft_` token.
    BadAnswer,
    /// Any other status or a transport failure.
    Failed(String),
}

impl fmt::Display for RotateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BodyTooLarge(n) => write!(
                f,
                "rotate request body is {n} bytes, over the {MAX_ROTATE_BODY}-byte limit (413)"
            ),
            Self::Malformed => f.write_str(
                "dashboard refused the rotate request as malformed (400): check node_id",
            ),
            Self::Unauthorized => f.write_str("dashboard does not accept the current token (401)"),
            Self::Forbidden => {
                f.write_str("dashboard says this node is not enrolled (403): re-enroll")
            }
            Self::BadAnswer => f.write_str("dashboard answered without a valid new token"),
            Self::Failed(e) => write!(f, "rotate failed: {e}"),
        }
    }
}

impl std::error::Error for RotateError {}

/// A client for one control plane.
#[derive(Debug, Clone)]
pub struct ControlPlane {
    base: String,
    client: reqwest::blocking::Client,
}

impl ControlPlane {
    /// A client for `base`, such as `https://vsgrp-cp.vercel.app`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(base: &str, timeout: Duration) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .user_agent(concat!("weft-dash-reporter/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("control plane client: {e}"))?;
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            client,
        })
    }

    fn post(&self, path: &str, token: &Token, body: Vec<u8>) -> Result<(u16, String), String> {
        let resp = self
            .client
            .post(format!("{}{path}", self.base))
            .header("Authorization", token.bearer())
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .map_err(|e| e.without_url().to_string())?;
        let status = resp.status().as_u16();
        let bytes = resp.bytes().map_err(|e| e.without_url().to_string())?;
        let cut = &bytes[..bytes.len().min(MAX_ANSWER)];
        Ok((status, String::from_utf8_lossy(cut).into_owned()))
    }

    /// `POST /api/nodes/heartbeat` with an already-built `{node_id, installation_id, report}` body.
    #[must_use]
    pub fn heartbeat(&self, token: &Token, body: &Value) -> Heartbeat {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        match self.post("/api/nodes/heartbeat", token, bytes) {
            Ok((s, text)) if (200..300).contains(&s) => Heartbeat::Accepted(text),
            Ok((401, _)) => Heartbeat::Unauthorized,
            Ok((403, _)) => Heartbeat::Forbidden,
            Ok((413, _)) => Heartbeat::TooLarge,
            Ok((400, _)) => Heartbeat::BadRequest,
            Ok((s, _)) => Heartbeat::Status(s),
            Err(e) => Heartbeat::Transport(e),
        }
    }

    /// `POST /api/nodes/actions/{id}/result` with `{status, result?}` (no `node_id`).
    #[must_use]
    pub fn action_result(
        &self,
        token: &Token,
        id: &str,
        status: &str,
        result: Option<&Value>,
    ) -> ResultAck {
        let mut body = json!({ "status": status });
        if let Some(r) = result {
            body["result"] = r.clone();
        }
        let bytes = serde_json::to_vec(&body).unwrap_or_default();
        match self.post(&format!("/api/nodes/actions/{id}/result"), token, bytes) {
            Ok((s, _)) if (200..300).contains(&s) => ResultAck::Accepted,
            Ok((409, _)) => ResultAck::Conflict,
            Ok((403, _)) => ResultAck::Forbidden,
            Ok((s, _)) => ResultAck::Retry(format!("HTTP {s}")),
            Err(e) => ResultAck::Retry(e),
        }
    }

    /// `POST /api/nodes/token/rotate` with `{node_id}`; returns the new token.
    /// The caller persists it; the presented token is revoked by the dashboard.
    ///
    /// # Errors
    ///
    /// See [`RotateError`]; a body over 1024 bytes is refused before sending.
    pub fn rotate(&self, token: &Token, node_id: &str) -> Result<Token, RotateError> {
        let bytes = serde_json::to_vec(&json!({ "node_id": node_id })).unwrap_or_default();
        self.rotate_raw(token, bytes)
    }

    /// [`ControlPlane::rotate`] with a caller-built body (exposed for contract tests).
    ///
    /// # Errors
    ///
    /// See [`RotateError`].
    pub fn rotate_raw(&self, token: &Token, body: Vec<u8>) -> Result<Token, RotateError> {
        if body.len() > MAX_ROTATE_BODY {
            return Err(RotateError::BodyTooLarge(body.len()));
        }
        let n = body.len();
        match self.post("/api/nodes/token/rotate", token, body) {
            Ok((s, text)) if (200..300).contains(&s) => serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned))
                .and_then(|t| Token::parse(&t).ok())
                .ok_or(RotateError::BadAnswer),
            Ok((413, _)) => Err(RotateError::BodyTooLarge(n)),
            Ok((400, _)) => Err(RotateError::Malformed),
            Ok((401, _)) => Err(RotateError::Unauthorized),
            Ok((403, _)) => Err(RotateError::Forbidden),
            Ok((s, _)) => Err(RotateError::Failed(format!("HTTP {s}"))),
            Err(e) => Err(RotateError::Failed(e)),
        }
    }
}
