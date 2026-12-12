//! Stable refusal codes for the `store.view.*` and `store.drive.*` RPCs.
//!
//! A refusal reaches the client three ways, all carrying the same closed [`ErrorCode`]:
//!
//! - `error_kind` on the RPC [`Response`](clawft_rpc::Response), the code text;
//! - `data` on the same response, `{"code": <code>, "message": <message>}`;
//! - on the `weaver` CLI, an `error_kind: <code>` line and the `{"code", "message"}` object on
//!   their own stderr lines, ahead of the unchanged `Error: <message>` line.
//!
//! The legacy `error` string is untouched, so a client that matches message prefixes keeps working.
//! The codes are strings on the wire and never renumbered or renamed. The table is closed:
//! [`ErrorCode::ALL`] lists every code, one per `ViewError` variant plus the verbs' own refusals.
//! See `docs/architecture/store-scoped-view.md` section 6.3.

use std::fmt;

use clawft_rpc::Response;
use serde_json::json;
use weftos_store::drive::DriveError;

/// The closed set of refusal codes. The wire text is [`ErrorCode::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorCode {
    /// `ViewError::Drive`: the drive or backend layer under the view failed.
    Drive,
    /// `ViewError::Spec`: the view spec is malformed or names another bucket.
    Spec,
    /// `ViewError::Root`: the view root is unusable.
    Root,
    /// `ViewError::AlreadyOpen`.
    AlreadyOpen,
    /// `ViewError::NotAView`.
    NotAView,
    /// `ViewError::LeaseHeld`: another holder owns the work prefix.
    LeaseHeld,
    /// `ViewError::LeaseLost`.
    LeaseLost,
    /// `ViewError::LeaseExpired`.
    LeaseExpired,
    /// `ViewError::LeaseTakeoverUnsupported`.
    LeaseTakeoverUnsupported,
    /// `ViewError::ReadOnly`, and a drive call refused for a read-only drive.
    ReadOnly,
    /// `ViewError::OverBudget`.
    OverBudget,
    /// `ViewError::Tampered`.
    Tampered,
    /// `ViewError::Unpublished`: open conflicts block the close.
    Unpublished,
    /// `ViewError::Unsupported`, and a platform without the scoped view.
    Unsupported,
    /// The named store is archived.
    Archived,
    /// The view or drive is bound to a different store than the call names.
    WrongStore,
    /// The path guard refused a `root` or `dest`.
    PathRefused,
    /// The params are malformed, or a value is out of range.
    InvalidParams,
    /// A required flag or param is missing.
    MissingFlag,
    /// The daemon has no object store running.
    StoreNotRunning,
}

impl ErrorCode {
    /// Every code, in table order. The wire strings are unique and lowercase snake_case.
    pub const ALL: [ErrorCode; 20] = [
        Self::Drive,
        Self::Spec,
        Self::Root,
        Self::AlreadyOpen,
        Self::NotAView,
        Self::LeaseHeld,
        Self::LeaseLost,
        Self::LeaseExpired,
        Self::LeaseTakeoverUnsupported,
        Self::ReadOnly,
        Self::OverBudget,
        Self::Tampered,
        Self::Unpublished,
        Self::Unsupported,
        Self::Archived,
        Self::WrongStore,
        Self::PathRefused,
        Self::InvalidParams,
        Self::MissingFlag,
        Self::StoreNotRunning,
    ];

    /// The wire text of the code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Drive => "drive",
            Self::Spec => "spec",
            Self::Root => "root",
            Self::AlreadyOpen => "already_open",
            Self::NotAView => "not_a_view",
            Self::LeaseHeld => "lease_held",
            Self::LeaseLost => "lease_lost",
            Self::LeaseExpired => "lease_expired",
            Self::LeaseTakeoverUnsupported => "lease_takeover_unsupported",
            Self::ReadOnly => "read_only",
            Self::OverBudget => "over_budget",
            Self::Tampered => "tampered",
            Self::Unpublished => "unpublished",
            Self::Unsupported => "unsupported",
            Self::Archived => "archived",
            Self::WrongStore => "wrong_store",
            Self::PathRefused => "path_refused",
            Self::InvalidParams => "invalid_params",
            Self::MissingFlag => "missing_flag",
            Self::StoreNotRunning => "store_not_running",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// No wildcard arm: a new `ViewError` variant stops this from compiling until it has a code.
#[cfg(unix)]
impl From<&weftos_store::drive::view::ViewError> for ErrorCode {
    fn from(e: &weftos_store::drive::view::ViewError) -> Self {
        use weftos_store::drive::view::ViewError as V;
        match e {
            V::Drive(_) => Self::Drive,
            V::Spec(_) => Self::Spec,
            V::Root(..) => Self::Root,
            V::AlreadyOpen(_) => Self::AlreadyOpen,
            V::NotAView(_) => Self::NotAView,
            V::LeaseHeld { .. } => Self::LeaseHeld,
            V::LeaseLost(_) => Self::LeaseLost,
            V::LeaseExpired(_) => Self::LeaseExpired,
            V::LeaseTakeoverUnsupported => Self::LeaseTakeoverUnsupported,
            V::ReadOnly => Self::ReadOnly,
            V::OverBudget(_) => Self::OverBudget,
            V::Tampered(_) => Self::Tampered,
            V::Unpublished(_) => Self::Unpublished,
            V::Unsupported(_) => Self::Unsupported,
        }
    }
}

/// A read-only drive is `read_only`; any other drive failure is `drive`.
impl From<&DriveError> for ErrorCode {
    fn from(e: &DriveError) -> Self {
        match e {
            DriveError::ReadOnly(_) => Self::ReadOnly,
            DriveError::Backend(_) | DriveError::Io(_) | DriveError::Json(_) | DriveError::Invalid(_) => Self::Drive,
        }
    }
}

/// A refusal: the message, and a stable code when the refusal has one.
#[derive(Debug)]
pub struct Fail {
    pub code: Option<ErrorCode>,
    pub msg: String,
}

impl Fail {
    /// A refusal with a code.
    pub fn coded(code: ErrorCode, msg: impl Into<String>) -> Self {
        Self { code: Some(code), msg: msg.into() }
    }

    /// The RPC response: legacy `error` text, `error_kind` and the `{code, message}` payload.
    #[must_use]
    pub fn into_response(self) -> Response {
        match self.code {
            Some(code) => {
                let mut r = Response::error_with_kind(code.as_str(), self.msg.clone());
                r.data = Some(json!({"code": code.as_str(), "message": self.msg}));
                r
            }
            None => Response::error(self.msg),
        }
    }
}

impl From<String> for Fail {
    fn from(msg: String) -> Self {
        Self { code: None, msg }
    }
}

impl From<&str> for Fail {
    fn from(msg: &str) -> Self {
        Self { code: None, msg: msg.to_owned() }
    }
}

#[cfg(unix)]
impl From<weftos_store::drive::view::ViewError> for Fail {
    fn from(e: weftos_store::drive::view::ViewError) -> Self {
        Self::coded(ErrorCode::from(&e), e.to_string())
    }
}

impl From<DriveError> for Fail {
    fn from(e: DriveError) -> Self {
        Self::coded(ErrorCode::from(&e), e.to_string())
    }
}

#[cfg(test)]
#[path = "store_error_tests.rs"]
mod tests;
