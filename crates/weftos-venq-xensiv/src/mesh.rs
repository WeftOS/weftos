//! WeftOS kernel side: publish the stamped pack with `ipc.publish`, and
//! consume router-leaf topics with `ipc.subscribe_stream`.
//!
//! Both use `clawft-rpc`'s `DaemonClient` over the kernel socket. Publishing
//! is anonymous (no actor_id/signature): the daemon accepts that for
//! bring-up and logs a warning.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clawft_rpc::{DaemonClient, Request, Response};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::stats::Stats;
use crate::topics;

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const QUEUE_DEPTH: usize = 256;
/// A wedged daemon must not stall the publisher forever.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest kernel stream line we keep; longer ones are discarded and counted.
pub const MAX_STREAM_LINE: usize = 64 * 1024;
/// Largest leaf payload mirrored to MQTT.
pub const MAX_LEAF_PAYLOAD: usize = 64 * 1024;

/// Back off this long after the daemon refuses us for being outside a project.
pub const SCOPE_BACKOFF: Duration = Duration::from_secs(60);

/// Timing knobs (overridable in tests).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Per-call timeout for `ipc.publish`.
    pub call_timeout: Duration,
    /// Pause after a scope/`project_required` refusal.
    pub scope_backoff: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { call_timeout: CALL_TIMEOUT, scope_backoff: SCOPE_BACKOFF }
    }
}

/// Where the kernel socket is, and which project we speak for.
#[derive(Debug, Clone, Default)]
pub struct KernelEndpoint {
    /// Explicit `--kernel-socket`; `None` uses clawft-rpc's default resolution.
    pub socket: Option<PathBuf>,
    /// `--project`: ULID stamped on every request envelope (ADR-103 D12 scope gate).
    pub project: Option<String>,
}

/// The daemon's ADR-103 D12 scope refusal (`project_required`, or the
/// "not in a project" message from older builds).
pub fn is_scope_refusal(r: &Response) -> bool {
    !r.ok
        && (r.error_kind.as_deref() == Some("project_required")
            || r.error.as_deref().is_some_and(|e| e.contains("not in a project")))
}

fn scope_hint(method: &str, r: &Response) -> String {
    format!(
        "kernel refused {method}: {}. Pass --project <ULID> (see `weft project list`) or run \
         `weft project init`; backing off",
        r.error.as_deref().unwrap_or("project required")
    )
}

/// Marker error: the daemon refused the subscription for scope reasons.
#[derive(Debug)]
pub struct ScopeRefused(pub String);

impl std::fmt::Display for ScopeRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScopeRefused {}

impl KernelEndpoint {
    /// A request envelope for `method`, carrying the project when one is set.
    pub fn request(&self, method: &str, params: Value) -> Request {
        let mut req = Request::with_params(method, params);
        req.project.clone_from(&self.project);
        req
    }

    /// The socket path this endpoint dials.
    pub fn path(&self) -> PathBuf {
        self.socket.clone().unwrap_or_else(clawft_rpc::socket_path)
    }

    pub async fn connect(&self) -> Result<DaemonClient> {
        let client = match &self.socket {
            Some(p) => DaemonClient::connect_path(p).await,
            None => DaemonClient::connect().await,
        };
        client.with_context(|| match &self.socket {
            Some(p) => format!("no kernel daemon listening at {}", p.display()),
            None => "no kernel daemon listening at the default socket".to_string(),
        })
    }
}

/// `ipc.publish` parameters (anonymous: no actor_id/signature/ts).
pub fn publish_params(topic: &str, message: &str) -> Value {
    json!({ "topic": topic, "message": message })
}

/// `ipc.subscribe_stream` parameters.
pub fn subscribe_params(topic: &str) -> Value {
    json!({ "topic": topic })
}

/// Extract the mirror payload from one forwarded `KernelMessage` line:
/// `payload.Json` becomes compact JSON, `payload.Text` the text itself. A line
/// that is not a recognisable envelope is passed through trimmed.
pub fn leaf_payload(line: &str) -> String {
    let line = line.trim();
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    match v.get("payload") {
        Some(p) => match (p.get("Json"), p.get("Text")) {
            (Some(j), _) => j.to_string(),
            (None, Some(Value::String(t))) => t.clone(),
            _ => p.to_string(),
        },
        None => line.to_string(),
    }
}

/// Queue handle for kernel publishes. Never blocks the MCU path.
#[derive(Clone)]
pub struct MeshHandle {
    tx: mpsc::Sender<(String, String)>,
    stats: Arc<Stats>,
}

impl MeshHandle {
    pub fn publish(&self, topic: &str, message: String) {
        if self.tx.try_send((topic.to_string(), message)).is_err() {
            Stats::inc(&self.stats.mesh_failed);
        }
    }
}

/// Spawn the publisher task. It exits (after flushing) once every
/// [`MeshHandle`] is dropped.
pub fn spawn_publisher(
    endpoint: KernelEndpoint,
    stats: Arc<Stats>,
) -> (MeshHandle, tokio::task::JoinHandle<()>) {
    spawn_publisher_with(endpoint, stats, Timing::default())
}

/// [`spawn_publisher`] with explicit timing.
pub fn spawn_publisher_with(
    endpoint: KernelEndpoint,
    stats: Arc<Stats>,
    timing: Timing,
) -> (MeshHandle, tokio::task::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
    let handle = MeshHandle { tx, stats: Arc::clone(&stats) };
    (handle, tokio::spawn(publisher(endpoint, rx, stats, timing)))
}

async fn publisher(
    endpoint: KernelEndpoint,
    mut rx: mpsc::Receiver<(String, String)>,
    stats: Arc<Stats>,
    timing: Timing,
) {
    let call_timeout = timing.call_timeout;
    let mut client: Option<DaemonClient> = None;
    let mut last_try: Option<tokio::time::Instant> = None;
    let mut blocked_until: Option<tokio::time::Instant> = None;
    let mut warned = false;
    while let Some((topic, message)) = rx.recv().await {
        // After a scope refusal, do not hit the daemon on every pack.
        if blocked_until.is_some_and(|t| tokio::time::Instant::now() < t) {
            Stats::inc(&stats.mesh_failed);
            continue;
        }
        if client.is_none() {
            // Do not hammer a missing daemon: at most one connect per second.
            if last_try.is_some_and(|t| t.elapsed() < BACKOFF_MIN) {
                Stats::inc(&stats.mesh_failed);
                continue;
            }
            last_try = Some(tokio::time::Instant::now());
            match endpoint.connect().await {
                Ok(c) => client = Some(c),
                Err(e) => {
                    tracing::warn!("kernel publish: {e:#}");
                    Stats::inc(&stats.mesh_failed);
                    continue;
                }
            }
        }
        let c = client.as_mut().expect("connected above");
        let call = c.call(endpoint.request("ipc.publish", publish_params(&topic, &message)));
        match timeout(call_timeout, call).await {
            Err(_) => {
                tracing::warn!(topic, "ipc.publish timed out after {call_timeout:?}; dropping the connection");
                Stats::inc(&stats.mesh_failed);
                client = None;
            }
            Ok(Ok(r)) if r.ok => {
                warned = false;
                Stats::inc(&stats.mesh_published);
            }
            Ok(Ok(r)) if is_scope_refusal(&r) => {
                if !warned {
                    warned = true;
                    tracing::warn!("{} {:?}", scope_hint("ipc.publish", &r), timing.scope_backoff);
                }
                blocked_until = Some(tokio::time::Instant::now() + timing.scope_backoff);
                Stats::inc(&stats.mesh_failed);
            }
            Ok(Ok(r)) => {
                tracing::warn!(topic, "ipc.publish refused: {}", r.error.unwrap_or_default());
                Stats::inc(&stats.mesh_failed);
            }
            Ok(Err(e)) => {
                tracing::warn!(topic, "ipc.publish failed, reconnecting: {e:#}");
                Stats::inc(&stats.mesh_failed);
                client = None;
            }
        }
    }
}

/// Result of one bounded line read.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    Eof,
    /// A complete line (without the newline).
    Text(String),
    /// A line longer than the cap; it was consumed and discarded.
    Oversize,
}

/// Read one `\n`-terminated line, keeping at most `max` bytes. Longer lines
/// are consumed to their newline without being buffered, so memory stays
/// bounded however long the peer's line is.
pub async fn read_bounded_line(r: &mut (impl AsyncBufRead + Unpin), max: usize) -> std::io::Result<Line> {
    let mut line: Vec<u8> = Vec::new();
    let mut oversize = false;
    let mut any = false;
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(if !any { Line::Eof } else if oversize { Line::Oversize } else { text(line) });
        }
        any = true;
        let (chunk, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (&buf[..i], Some(i + 1)),
            None => (buf, None),
        };
        if !oversize {
            if line.len() + chunk.len() > max {
                oversize = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let used = done.unwrap_or(buf.len());
        r.consume(used);
        if done.is_some() {
            return Ok(if oversize { Line::Oversize } else { text(line) });
        }
    }
}

fn text(bytes: Vec<u8>) -> Line {
    Line::Text(String::from_utf8_lossy(&bytes).into_owned())
}

/// Follow one router leaf topic forever, calling `on_message` with each
/// payload. Reconnects with backoff (1 s doubling to 30 s) when the daemon
/// goes away or restarts. Stream lines and payloads above 64 KiB are
/// discarded and counted in `leaf_oversize`.
pub async fn follow_leaf(
    endpoint: KernelEndpoint,
    leaf_id: String,
    stats: Arc<Stats>,
    timing: Timing,
    mut on_message: impl FnMut(&str, String) + Send,
) {
    let topic = topics::kernel_leaf_topic(&leaf_id);
    let mut backoff = BACKOFF_MIN;
    let mut warned = false;
    loop {
        match stream_once(&endpoint, &topic, &leaf_id, &stats, &mut on_message, &mut backoff).await {
            Ok(()) => {
                warned = false;
                tracing::warn!(topic, "leaf stream ended; reconnecting");
            }
            Err(e) => {
                if let Some(ScopeRefused(msg)) = e.downcast_ref::<ScopeRefused>() {
                    if !warned {
                        warned = true;
                        tracing::warn!(topic, "{msg} {:?}", timing.scope_backoff);
                    }
                    tokio::time::sleep(timing.scope_backoff).await;
                    continue;
                }
                tracing::warn!(topic, "leaf stream: {e:#}");
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

async fn stream_once(
    endpoint: &KernelEndpoint,
    topic: &str,
    leaf_id: &str,
    stats: &Stats,
    on_message: &mut (impl FnMut(&str, String) + Send),
    backoff: &mut Duration,
) -> Result<()> {
    // clawft-rpc's StreamSession reads unbounded lines, so speak the same
    // line protocol ourselves over a bounded reader.
    let path = endpoint.path();
    let stream = timeout(CALL_TIMEOUT, UnixStream::connect(&path))
        .await
        .context("connect timed out")?
        .with_context(|| format!("no kernel daemon listening at {}", path.display()))?;
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    let mut req = endpoint.request("ipc.subscribe_stream", subscribe_params(topic)).with_auth("admin");
    req.proto = Some(clawft_rpc::PROTO_VERSION);
    let mut line = serde_json::to_string(&req)?;
    line.push('\n');
    wr.write_all(line.as_bytes()).await?;
    let ack = match timeout(CALL_TIMEOUT, read_bounded_line(&mut rd, MAX_STREAM_LINE)).await.context("ack timed out")?? {
        Line::Text(t) => serde_json::from_str::<Response>(t.trim()).context("bad subscribe ack")?,
        Line::Oversize => bail!("subscribe ack longer than {MAX_STREAM_LINE} bytes"),
        Line::Eof => bail!("daemon closed connection without stream ack"),
    };
    if is_scope_refusal(&ack) {
        return Err(ScopeRefused(scope_hint("ipc.subscribe_stream", &ack)).into());
    }
    if !ack.ok {
        bail!("ipc.subscribe_stream refused: {}", ack.error.unwrap_or_default());
    }
    tracing::info!(topic, "subscribed to router leaf stream");
    *backoff = BACKOFF_MIN;
    loop {
        match read_bounded_line(&mut rd, MAX_STREAM_LINE).await? {
            Line::Eof => return Ok(()),
            Line::Oversize => count_oversize(stats, topic, "stream line"),
            Line::Text(l) if l.trim().is_empty() => {}
            Line::Text(l) => {
                let payload = leaf_payload(&l);
                if payload.len() > MAX_LEAF_PAYLOAD {
                    count_oversize(stats, topic, "payload");
                } else {
                    on_message(leaf_id, payload);
                }
            }
        }
    }
}

fn count_oversize(stats: &Stats, topic: &str, what: &str) {
    Stats::inc(&stats.leaf_oversize);
    tracing::warn!(topic, "discarded oversize leaf {what} (limit 64 KiB)");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_request_json() {
        let p = publish_params("sensor.xensiv.venq", "[{\"bn\":\"x:\"}]");
        assert_eq!(p, json!({"topic":"sensor.xensiv.venq","message":"[{\"bn\":\"x:\"}]"}));
        assert!(p.get("actor_id").is_none() && p.get("signature").is_none());
        let req = Request::with_params("ipc.publish", p);
        assert_eq!(req.method, "ipc.publish");
    }

    #[test]
    fn subscribe_request_json() {
        assert_eq!(subscribe_params("mesh.leaf.ab.input"), json!({"topic":"mesh.leaf.ab.input"}));
    }

    #[test]
    fn leaf_payload_unwraps_envelope() {
        let env = r#"{"id":"x","from":0,"payload":{"Json":{"cpu":3,"up":10}}}"#;
        let got: Value = serde_json::from_str(&leaf_payload(env)).unwrap();
        assert_eq!(got, json!({"cpu":3,"up":10}));
        assert_eq!(leaf_payload(r#"{"payload":{"Text":"hello"}}"#), "hello");
        assert_eq!(leaf_payload("  raw line \n"), "raw line");
        assert_eq!(leaf_payload(r#"{"a":1}"#), r#"{"a":1}"#);
    }

    #[tokio::test]
    async fn bounded_line_reader_caps_memory_and_resyncs() {
        let long = "x".repeat(300);
        let data = format!("ok\n{long}\nnext\n\nlast-no-newline");
        let mut r = BufReader::with_capacity(16, data.as_bytes());
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Text("ok".into()));
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Oversize);
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Text("next".into()));
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Text(String::new()));
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Text("last-no-newline".into()));
        assert_eq!(read_bounded_line(&mut r, 100).await.unwrap(), Line::Eof);
        // exactly at the cap is kept
        let mut r = BufReader::new(&b"abc\n"[..]);
        assert_eq!(read_bounded_line(&mut r, 3).await.unwrap(), Line::Text("abc".into()));
        // unterminated oversize tail
        let mut r = BufReader::new(&b"abcdef"[..]);
        assert_eq!(read_bounded_line(&mut r, 3).await.unwrap(), Line::Oversize);
    }

    #[tokio::test]
    async fn wedged_daemon_times_out_then_reconnects() {
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a = accepted.clone();
        // accepts, reads the request, and never answers
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut b = [0u8; 4096];
                    while s.read(&mut b).await.unwrap_or(0) > 0 {}
                });
            }
        });
        let stats = Arc::new(Stats::default());
        let (h, join) = spawn_publisher_with(
            KernelEndpoint { socket: Some(path), project: None },
            stats.clone(),
            Timing { call_timeout: Duration::from_millis(200), scope_backoff: SCOPE_BACKOFF },
        );
        h.publish("t", "one".into());
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(stats.line().contains("mesh_failed=1"), "{}", stats.line());
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
        // past the 1 s reconnect throttle the dead client was dropped, so a fresh connection is made
        tokio::time::sleep(Duration::from_millis(600)).await;
        h.publish("t", "two".into());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 2, "reconnected after the timeout");
        drop(h);
        let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
    }

    const PROJECT: &str = "01J0000000000000000000000A";
    const REFUSAL: &str = r#"{"ok":false,"error":"not in a project; run `weft project init` or pass `--project`","error_kind":"project_required"}"#;

    /// Kernel that records every request line and answers each with `reply`.
    fn recording_kernel(path: &std::path::Path, reply: &'static str) -> Arc<std::sync::Mutex<Vec<Value>>> {
        let listener = tokio::net::UnixListener::bind(path).unwrap();
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let log = log.clone();
                tokio::spawn(async move {
                    let (rd, mut wr) = s.into_split();
                    let mut rd = BufReader::new(rd);
                    let mut line = String::new();
                    while rd.read_line(&mut line).await.unwrap_or(0) > 0 {
                        log.lock().unwrap().push(serde_json::from_str(line.trim()).unwrap());
                        line.clear();
                        if wr.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        seen
    }

    #[test]
    fn envelope_carries_the_project() {
        let ep = KernelEndpoint { socket: None, project: Some(PROJECT.into()) };
        let v = serde_json::to_value(ep.request("ipc.publish", publish_params("t", "m"))).unwrap();
        assert_eq!(v["project"], PROJECT);
        assert_eq!(v["method"], "ipc.publish");
        let none = serde_json::to_value(KernelEndpoint::default().request("x", Value::Null)).unwrap();
        assert!(none.get("project").is_none());
    }

    #[test]
    fn scope_refusal_detection() {
        let r: Response = serde_json::from_str(REFUSAL).unwrap();
        assert!(is_scope_refusal(&r));
        let legacy: Response = serde_json::from_str(r#"{"ok":false,"error":"not in a project; run x"}"#).unwrap();
        assert!(is_scope_refusal(&legacy));
        let other: Response = serde_json::from_str(r#"{"ok":false,"error":"unauthorized"}"#).unwrap();
        assert!(!is_scope_refusal(&other));
        let ok: Response = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert!(!is_scope_refusal(&ok));
    }

    #[tokio::test]
    async fn publish_sends_project_and_backs_off_after_a_scope_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k.sock");
        let seen = recording_kernel(&path, REFUSAL);
        let stats = Arc::new(Stats::default());
        let (h, join) = spawn_publisher_with(
            KernelEndpoint { socket: Some(path), project: Some(PROJECT.into()) },
            stats.clone(),
            Timing { call_timeout: CALL_TIMEOUT, scope_backoff: Duration::from_millis(500) },
        );
        h.publish("t", "one".into());
        tokio::time::sleep(Duration::from_millis(150)).await;
        for m in ["two", "three", "four"] {
            h.publish("t", m.into()); // inside the backoff window: must not reach the daemon
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(seen.lock().unwrap().len(), 1, "one call, then backoff");
        assert_eq!(seen.lock().unwrap()[0]["project"], PROJECT, "envelope carries --project");
        assert!(stats.line().contains("mesh_failed=4"), "every pack counted as failed: {}", stats.line());
        tokio::time::sleep(Duration::from_millis(400)).await; // window over
        h.publish("t", "five".into());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(seen.lock().unwrap().len(), 2, "retries once the backoff has elapsed");
        drop(h);
        let _ = tokio::time::timeout(Duration::from_secs(2), join).await;
    }

    #[tokio::test]
    async fn leaf_stream_sends_project_and_backs_off_after_a_scope_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k.sock");
        let seen = recording_kernel(&path, REFUSAL);
        let task = tokio::spawn(follow_leaf(
            KernelEndpoint { socket: Some(path), project: Some(PROJECT.into()) },
            "abc".into(),
            Arc::new(Stats::default()),
            Timing { call_timeout: CALL_TIMEOUT, scope_backoff: Duration::from_millis(400) },
            |_, _| {},
        ));
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap()[0]["project"], PROJECT);
        assert_eq!(seen.lock().unwrap()[0]["method"], "ipc.subscribe_stream");
        // the scope backoff (400 ms) is shorter than the generic one (1 s): a second try by 700 ms proves it applies
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(seen.lock().unwrap().len(), 2, "retried after the scope backoff, not before");
        task.abort();
    }
}
