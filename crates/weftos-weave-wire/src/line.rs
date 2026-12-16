//! The line protocol: one request line in, one reply line out, both JSON.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Protocol version the daemon accepts (`clawft_rpc::PROTO_VERSION`).
pub const PROTO_VERSION: u32 = 1;

/// The scope a client holds on the daemon's own local socket (filesystem permissions are the
/// gate there; `clawft_rpc::DaemonClient` attaches the same value).
pub const LOCAL_SCOPE: &str = "admin";

/// A request as it goes on the wire. Key order is `method, params, auth, proto`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestLine<P = Value> {
    pub method: String,
    #[serde(default)]
    pub params: P,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proto: Option<u32>,
}

impl<P: Serialize> RequestLine<P> {
    /// A request a local client sends: the local scope and the current protocol version.
    pub fn local(method: &str, params: P) -> Self {
        Self {
            method: method.to_owned(),
            params,
            auth: Some(LOCAL_SCOPE.to_owned()),
            proto: Some(PROTO_VERSION),
        }
    }

    /// The bytes to write: the JSON on one line, newline-terminated.
    pub fn to_line(&self) -> Result<String, serde_json::Error> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }
}

/// A reply line: `{"ok": true, "result": ...}` or `{"ok": false, "error": ..., "error_kind"?: ...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// The daemon answered `ok: false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError {
    pub kind: Option<String>,
    pub message: String,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            Some(k) => write!(f, "daemon refused ({k}): {}", self.message),
            None => write!(f, "daemon refused: {}", self.message),
        }
    }
}

impl std::error::Error for WireError {}

impl WireError {
    /// The daemon predates the method: it answered "unknown method".
    pub fn is_unknown_method(&self) -> bool {
        self.message.starts_with("unknown method")
    }
}

impl Reply {
    /// Parse one reply line (surrounding whitespace is ignored).
    pub fn parse_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim())
    }

    /// The `result` of an `ok` reply (`null` when absent), or the refusal.
    pub fn into_result(self) -> Result<Value, WireError> {
        if self.ok {
            return Ok(self.result.unwrap_or(Value::Null));
        }
        Err(WireError {
            kind: self.error_kind,
            message: self.error.unwrap_or_else(|| "no message".to_owned()),
        })
    }

    /// [`Self::into_result`], then the result decoded as `T`.
    pub fn into_typed<T: DeserializeOwned>(self) -> Result<T, TypedError> {
        let v = self.into_result().map_err(TypedError::Refused)?;
        serde_json::from_value(v).map_err(TypedError::Shape)
    }
}

/// A refusal, or a result that is not the shape the method promises.
#[derive(Debug)]
pub enum TypedError {
    Refused(WireError),
    Shape(serde_json::Error),
}

impl std::fmt::Display for TypedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(e) => e.fmt(f),
            Self::Shape(e) => write!(f, "result has an unexpected shape: {e}"),
        }
    }
}

impl std::error::Error for TypedError {}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_is_one_line_with_the_local_scope() {
        let l = RequestLine::local("chain.checkpoint", json!({})).to_line().unwrap();
        assert_eq!(l, "{\"method\":\"chain.checkpoint\",\"params\":{},\"auth\":\"admin\",\"proto\":1}\n");
    }

    #[test]
    fn refusal_and_unknown_method() {
        let r = Reply::parse_line(r#"{"ok":false,"error":"unknown method: x"}"#).unwrap();
        let e = r.into_result().unwrap_err();
        assert!(e.is_unknown_method());
        assert_eq!(e.kind, None);
    }

    #[test]
    fn ok_without_result_is_null() {
        let r = Reply::parse_line("{\"ok\":true}\n").unwrap();
        assert_eq!(r.into_result().unwrap(), Value::Null);
    }
}
