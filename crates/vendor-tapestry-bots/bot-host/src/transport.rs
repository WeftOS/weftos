//! The loopback transport and command authentication (GW-1, GW-14). Node N16.
//!
//! A call reaches the host as a [`Call`]: the caller's mesh identity and capability token
//! travel beside the body, never inside it and never in a URL (GW-1, S1). The transport has no
//! URL at all: a method is a dotted name, and a name holding anything else (a query string, a
//! fragment, a credential) is refused before it is read.
//!
//! Authentication fails closed: a missing identity, a missing, unknown, expired or revoked
//! token, or a token issued to another principal is refused with a typed error, and the refusal
//! is logged without the request's arguments (GW-14).
//!
//! The gateway's registered sign-in callback (spec 07 CN-17 to CN-22) is not part of this
//! transport; it is built with the connector work.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use bot_proto::error::ErrorCode;
use bot_proto::ids::{AgentId, PrincipalId, TimestampMs};
use bot_proto::version::{
    CAP_EVENTS_ORDERED, CAP_EVENTS_RESUME, CAP_SEND_ACCEPTANCE, Capabilities, Capability,
};
use serde::{Deserialize, Serialize};

/// A capability scope (GW-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Read transcripts, status, roster and events.
    Read,
    /// Send, query acceptances, react, steer and cancel.
    Send,
    /// Answer cards, resolve approvals and permissions, submit secrets.
    AnswerCards,
    /// Create, change and delete bots and local groups.
    ManageAgents,
    /// Change routines.
    ManageRoutines,
    /// Change memory.
    ManageMemory,
    /// Capability probes and special-purpose agents.
    Admin,
}

impl Scope {
    /// Every scope.
    pub const ALL: &'static [Scope] = &[
        Scope::Read,
        Scope::Send,
        Scope::AnswerCards,
        Scope::ManageAgents,
        Scope::ManageRoutines,
        Scope::ManageMemory,
        Scope::Admin,
    ];
}

/// An opaque capability token reference, as the transport carries it. Its `Debug` form never
/// shows the value.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TokenRef(String);

impl TokenRef {
    /// Wraps a token reference.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Debug for TokenRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenRef(..)")
    }
}

/// Which bots a token may touch (GW-14 resource restriction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restriction {
    /// Every bot the principal owns.
    AllOwned,
    /// Only these bots.
    Bots(BTreeSet<AgentId>),
}

/// The session a call comes from. Approval resolution, permission resolution and secret
/// submission are accepted only from an owner-authenticated client session (GW-14, AR-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// The owner's own client.
    OwnerClient,
    /// Anything acting for the owner: a model, a tool, a subagent, the reviewer or a room.
    Delegated(Origin),
}

/// Where a delegated call comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A model.
    Model,
    /// A tool.
    Tool,
    /// A subagent.
    Subagent,
    /// The reviewer.
    Reviewer,
    /// A room.
    Room,
}

/// A capability grant: the owner principal, its scopes, its bots and its expiry (GW-14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The principal the grant names.
    pub principal: PrincipalId,
    /// The scopes it carries.
    pub scopes: BTreeSet<Scope>,
    /// The bots it may touch.
    pub restriction: Restriction,
    /// When it stops being valid.
    pub expires_at: TimestampMs,
}

impl Grant {
    /// Whether the grant carries `scope`.
    #[must_use]
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }

    /// Whether `bot` lies inside the grant's resource restriction.
    #[must_use]
    pub fn covers(&self, bot: &AgentId) -> bool {
        match &self.restriction {
            Restriction::AllOwned => true,
            Restriction::Bots(bots) => bots.contains(bot),
        }
    }
}

/// The mesh identity the transport authenticated for a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshIdentity {
    /// The principal behind the identity.
    pub principal: PrincipalId,
}

/// One call on the command path.
#[derive(Debug, Clone)]
pub struct Call {
    /// The authenticated mesh identity, if the mesh layer proved one.
    pub identity: Option<MeshIdentity>,
    /// The capability token, if one was presented.
    pub token: Option<TokenRef>,
    /// The session the call comes from.
    pub session: Session,
    /// The request: the common envelope as JSON (GW-19).
    pub body: serde_json::Value,
}

/// Why authentication failed (GW-14). Every variant is answered with the same unauthorized
/// error on the wire; the variant is for the refusal log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthFailure {
    /// No mesh identity.
    #[error("no mesh identity")]
    NoIdentity,
    /// No capability token.
    #[error("no capability token")]
    MissingToken,
    /// A token the host never issued.
    #[error("unknown capability token")]
    UnknownToken,
    /// An expired token.
    #[error("expired capability token")]
    Expired,
    /// A revoked token.
    #[error("revoked capability token")]
    Revoked,
    /// The token names another principal than the identity.
    #[error("token principal differs from the mesh identity")]
    PrincipalMismatch,
}

#[derive(Debug, Clone)]
struct Issued {
    grant: Grant,
    revoked: bool,
}

/// The capability tokens this host issued.
#[derive(Debug, Clone, Default)]
pub struct Grants {
    issued: BTreeMap<TokenRef, Issued>,
}

impl Grants {
    /// No tokens.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Issues `grant` under `token`, replacing any earlier grant of that token.
    pub fn issue(&mut self, token: TokenRef, grant: Grant) {
        self.issued.insert(
            token,
            Issued {
                grant,
                revoked: false,
            },
        );
    }

    /// Revokes `token`. Returns whether it was known.
    pub fn revoke(&mut self, token: &TokenRef) -> bool {
        match self.issued.get_mut(token) {
            Some(issued) => {
                issued.revoked = true;
                true
            }
            None => false,
        }
    }

    /// Authenticates a call's identity and token at `now`, returning the token's grant.
    ///
    /// # Errors
    ///
    /// The [`AuthFailure`] that refuses the call.
    pub fn authenticate(
        &self,
        identity: Option<&MeshIdentity>,
        token: Option<&TokenRef>,
        now: TimestampMs,
    ) -> Result<&Grant, AuthFailure> {
        let identity = identity.ok_or(AuthFailure::NoIdentity)?;
        let token = token.ok_or(AuthFailure::MissingToken)?;
        let issued = self.issued.get(token).ok_or(AuthFailure::UnknownToken)?;
        if issued.revoked {
            return Err(AuthFailure::Revoked);
        }
        if now >= issued.grant.expires_at {
            return Err(AuthFailure::Expired);
        }
        if issued.grant.principal != identity.principal {
            return Err(AuthFailure::PrincipalMismatch);
        }
        Ok(&issued.grant)
    }
}

/// Whether `method` is a well-formed method name: lowercase dotted words, nothing else. A name
/// with a query, fragment or credential in it is refused before it is read (GW-1, S1).
#[must_use]
pub fn is_method_name(method: &str) -> bool {
    !method.is_empty()
        && method.len() <= 128
        && method
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_')
        && !method.starts_with('.')
        && !method.ends_with('.')
        && !method.contains("..")
}

/// The capability list the host advertises: ordered events, resumable events and send
/// acceptance (GW-1 feature detection).
#[must_use]
pub fn advertised_capabilities() -> Capabilities {
    Capabilities {
        proto_version: bot_proto::PROTO_VERSION,
        capabilities: [CAP_EVENTS_ORDERED, CAP_EVENTS_RESUME, CAP_SEND_ACCEPTANCE]
            .into_iter()
            .map(Capability::new)
            .collect(),
    }
}

/// One logged refusal. It holds the method (when it was well formed), the code and the
/// reason class, and never any argument of the request (GW-14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The method, if well formed.
    pub method: Option<String>,
    /// The wire code.
    pub code: ErrorCode,
    /// The reason class.
    pub reason: &'static str,
}

/// The refusal log.
#[derive(Debug, Clone, Default)]
pub struct RefusalLog {
    entries: Vec<Refusal>,
}

impl RefusalLog {
    /// Appends a refusal.
    pub fn push(&mut self, refusal: Refusal) {
        self.entries.push(refusal);
    }

    /// Every refusal, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[Refusal] {
        &self.entries
    }

    /// The log as text, the form a diagnostic dump would hold.
    #[must_use]
    pub fn render(&self) -> String {
        self.entries.iter().fold(String::new(), |mut out, r| {
            // Writing to a String cannot fail.
            let _ = writeln!(
                out,
                "{} {} {}",
                r.method.as_deref().unwrap_or("-"),
                r.code,
                r.reason
            );
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_names_reject_url_material() {
        assert!(is_method_name("mesh.bot.send"));
        assert!(is_method_name("mesh.bot.transcript.tail"));
        for bad in [
            "",
            "mesh.bot.send?token=x",
            "mesh.bot.send#x",
            "Mesh.bot.send",
            "mesh..send",
            ".mesh",
            "mesh/bot/send",
        ] {
            assert!(!is_method_name(bad), "{bad}");
        }
    }

    #[test]
    fn token_debug_hides_value() {
        assert_eq!(format!("{:?}", TokenRef::new("tok-secret")), "TokenRef(..)");
    }
}
