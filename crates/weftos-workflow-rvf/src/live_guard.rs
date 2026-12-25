//! Network boundary of the live server.
//!
//! The server binds loopback only and requires, on every route, a per-process
//! bearer token and a `Host` naming the address it bound (which stops a web page
//! reaching it through DNS rebinding). Local clients read the token from the
//! discovery file, which only its owner can read.

use std::io::Write;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::json;

use crate::error::{BridgeError, Result};

/// Contents of `<rvf>.server.json`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveryFile<'a> {
    pub(crate) url: &'a str,
    pub(crate) pid: u32,
    pub(crate) rvf_path: &'a str,
    pub(crate) token: &'a str,
}

/// Writes the discovery file atomically, readable by its owner only.
pub(crate) fn write_discovery(path: &Path, discovery: &DiscoveryFile<'_>) -> Result<()> {
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    // A leftover from an earlier process with this pid would keep its old mode.
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(&serde_json::to_vec(discovery)?)?;
    drop(file);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Resolves `listen`, refusing it unless every address it names is loopback.
pub(crate) async fn loopback_addrs(listen: &str) -> Result<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host(listen).await?.collect();
    if addrs.is_empty() || addrs.iter().any(|a| !a.ip().is_loopback()) {
        return Err(BridgeError::InvalidArgument(format!(
            "refusing to listen on {listen}: only loopback addresses are allowed"
        )));
    }
    Ok(addrs)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

fn header_text(headers: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// What a request must present.
pub(crate) struct Guard {
    token: String,
    hosts: [String; 4],
}

impl Guard {
    /// A fresh 244-bit token for a server listening on `bound`.
    pub(crate) fn new(bound: SocketAddr) -> Self {
        let port = bound.port();
        Self {
            token: format!(
                "{}{}",
                uuid::Uuid::new_v4().simple(),
                uuid::Uuid::new_v4().simple()
            ),
            hosts: [
                bound.to_string(),
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("[::1]:{port}"),
            ],
        }
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    fn check(&self, headers: &HeaderMap) -> std::result::Result<(), (StatusCode, &'static str)> {
        let host_ok = header_text(headers, header::HOST).is_some_and(|h| {
            self.hosts
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(h))
        });
        if !host_ok {
            return Err((StatusCode::FORBIDDEN, "unexpected Host header"));
        }
        let token_ok = header_text(headers, header::AUTHORIZATION)
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|t| constant_time_eq(t.as_bytes(), self.token.as_bytes()));
        if !token_ok {
            return Err((StatusCode::UNAUTHORIZED, "missing or wrong bearer token"));
        }
        Ok(())
    }
}

/// Middleware applying [`Guard`] to every request.
pub(crate) async fn require_guard(
    State(guard): State<Arc<Guard>>,
    request: Request,
    next: Next,
) -> Response {
    match guard.check(request.headers()) {
        Ok(()) => next.run(request).await,
        Err((status, message)) => (
            status,
            Json(json!({ "error": "Unauthorized", "message": message })),
        )
            .into_response(),
    }
}
