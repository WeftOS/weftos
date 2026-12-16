//! arduino-router client: msgpack-RPC over a Unix socket.
//!
//! Frames: request `[0, msgid, method, params]`, response
//! `[1, msgid, error, result]`, notification `[2, method, params]`.
//! We register as the provider of `xensiv` and `log` (`$/register`), then the
//! router delivers the MCU sketch's `Bridge.notify` calls to us.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::{Instant, timeout_at};

use crate::msgpack::{self, Value};

/// Methods this process provides.
pub const METHODS: [&str; 2] = ["xensiv", "log"];
/// How long the router has to answer `$/register`.
pub const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest unparsed backlog we tolerate.
const MAX_BUFFER: usize = 256 * 1024;

/// Something the MCU sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A `xensiv` call carrying a SenML JSON string.
    Xensiv(String),
    /// A `log` call carrying a plain string.
    Log(String),
    /// A `xensiv`/`log` call whose params were not `[<string>]`.
    Malformed(&'static str),
}

/// Why a session ended.
#[derive(Debug)]
pub enum RouterError {
    /// Another client already provides `method`. Fatal: retrying cannot help.
    Conflict { method: String, detail: String },
    /// Anything else (socket gone, protocol garbage, register timeout).
    Transient(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for RouterError {
    fn from(e: E) -> Self {
        RouterError::Transient(e.into())
    }
}

/// Outcome of a clean session end.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// The handler asked to stop (`--once`).
    Stopped,
    /// Router closed the socket.
    Eof,
}

fn request(id: u64, method: &str, params: Vec<Value>) -> Vec<u8> {
    msgpack::to_vec(&Value::Array(vec![
        Value::Int(0),
        Value::Int(id as i64),
        Value::Str(method.into()),
        Value::Array(params),
    ]))
}

/// `id` is echoed exactly as received (any value, any sign, any width).
fn response(id: Value, error: Value, result: Value) -> Vec<u8> {
    msgpack::to_vec(&Value::Array(vec![Value::Int(1), id, error, result]))
}

/// Human-readable form of a router error value.
fn describe(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join(": "),
        Value::Int(i) => i.to_string(),
        other => format!("{other:?}"),
    }
}

fn params_string(params: &Value) -> Option<String> {
    match params.as_array()? {
        [Value::Str(s)] => Some(s.clone()),
        _ => None,
    }
}

fn to_event(method: &str, params: &Value) -> Option<Event> {
    match method {
        "xensiv" => Some(params_string(params).map_or(Event::Malformed("xensiv"), Event::Xensiv)),
        "log" => Some(params_string(params).map_or(Event::Malformed("log"), Event::Log)),
        _ => None,
    }
}

/// Connect, register, and pump events until EOF, an error, or the handler
/// returns `true`.
pub async fn run_session(
    socket: &Path,
    on_event: &mut impl FnMut(Event) -> bool,
) -> Result<SessionEnd, RouterError> {
    let mut stream = UnixStream::connect(socket).await?;
    let mut pending: HashMap<u64, &'static str> = HashMap::new();
    for (i, m) in METHODS.iter().enumerate() {
        let id = i as u64 + 1;
        stream.write_all(&request(id, "$/register", vec![Value::Str((*m).into())])).await?;
        pending.insert(id, m);
    }
    let deadline = Instant::now() + REGISTER_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // Drain every complete frame already buffered.
        while let Some((frame, used)) = msgpack::decode(&buf).map_err(anyhow::Error::from)? {
            buf.drain(..used);
            if handle_frame(&frame, &mut pending, &mut stream, on_event).await? {
                return Ok(SessionEnd::Stopped);
            }
        }
        if buf.len() > MAX_BUFFER {
            return Err(anyhow::anyhow!("router backlog exceeds {MAX_BUFFER} bytes").into());
        }
        let read = stream.read(&mut chunk);
        let n = if pending.is_empty() {
            read.await?
        } else {
            match timeout_at(deadline, read).await {
                Ok(r) => r?,
                Err(_) => {
                    return Err(anyhow::anyhow!(
                        "router did not answer $/register for {:?} within {REGISTER_TIMEOUT:?}",
                        pending.values().collect::<Vec<_>>()
                    )
                    .into());
                }
            }
        };
        if n == 0 {
            return Ok(SessionEnd::Eof);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Returns `Ok(true)` when the handler asked to stop.
async fn handle_frame(
    frame: &Value,
    pending: &mut HashMap<u64, &'static str>,
    stream: &mut UnixStream,
    on_event: &mut impl FnMut(Event) -> bool,
) -> Result<bool, RouterError> {
    let Some(items) = frame.as_array() else {
        tracing::warn!("router sent a non-array frame; ignoring");
        return Ok(false);
    };
    match items {
        // response: [1, id, error, result]
        [Value::Int(1), id, error, _result] => {
            let Some(method) = id.as_u64().and_then(|i| pending.remove(&i)) else {
                return Ok(false); // not one of ours
            };
            if !error.is_nil() {
                return Err(RouterError::Conflict { method: method.into(), detail: describe(error) });
            }
            tracing::info!(method, "registered with arduino-router");
            Ok(false)
        }
        // notification: [2, method, params]
        [Value::Int(2), Value::Str(method), params] => {
            Ok(to_event(method, params).is_some_and(&mut *on_event))
        }
        // request: [0, id, method, params] -- never leave it hanging
        [Value::Int(0), id, Value::Str(method), params] => {
            let stop = to_event(method, params).is_some_and(&mut *on_event);
            let reply = if matches!(method.as_str(), "xensiv" | "log") {
                response(id.clone(), Value::Nil, Value::Nil)
            } else {
                response(id.clone(), Value::Str(format!("method not found: {method}")), Value::Nil)
            };
            stream.write_all(&reply).await?;
            Ok(stop)
        }
        other => {
            tracing::warn!("router sent an unrecognised frame ({} items); ignoring", other.len());
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_request_golden() {
        let mut want = vec![0x94, 0x00, 0x01, 0xaa];
        want.extend_from_slice(b"$/register");
        want.extend_from_slice(&[0x91, 0xa6]);
        want.extend_from_slice(b"xensiv");
        assert_eq!(request(1, "$/register", vec![Value::Str("xensiv".into())]), want);
    }

    #[test]
    fn response_golden() {
        assert_eq!(response(Value::Int(9), Value::Nil, Value::Nil), [0x94, 0x01, 0x09, 0xc0, 0xc0]);
        // ids are echoed faithfully: large unsigned, negative, even non-integers
        let big = response(Value::UInt(u64::MAX), Value::Nil, Value::Nil);
        let (v, _) = msgpack::decode(&big).unwrap().unwrap();
        assert_eq!(v.as_array().unwrap()[1], Value::UInt(u64::MAX));
        let neg = response(Value::Int(-5), Value::Nil, Value::Nil);
        let (v, _) = msgpack::decode(&neg).unwrap().unwrap();
        assert_eq!(v.as_array().unwrap()[1], Value::Int(-5));
    }

    #[test]
    fn event_mapping() {
        let p = Value::Array(vec![Value::Str("[1]".into())]);
        assert_eq!(to_event("xensiv", &p), Some(Event::Xensiv("[1]".into())));
        assert_eq!(to_event("log", &p), Some(Event::Log("[1]".into())));
        assert_eq!(to_event("other", &p), None);
        assert_eq!(to_event("xensiv", &Value::Array(vec![])), Some(Event::Malformed("xensiv")));
        assert_eq!(to_event("log", &Value::Array(vec![Value::Int(1)])), Some(Event::Malformed("log")));
        assert_eq!(to_event("log", &Value::Nil), Some(Event::Malformed("log")));
    }

    #[test]
    fn error_description() {
        let e = Value::Array(vec![Value::Int(1), Value::Str("method already registered".into())]);
        assert_eq!(describe(&e), "1: method already registered");
        assert_eq!(describe(&Value::Str("nope".into())), "nope");
    }
}
