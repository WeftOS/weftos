//! Connectors (tool servers) and sign-in (spec 07): server, account slot, sign-in wait and
//! discovery status. Execution, OAuth and caching are M8.

use serde::{Deserialize, Serialize};

use crate::ids::{AccountKey, AgentId, DurationMs, PrincipalId, ServerId, TimestampMs};
use crate::policy::Principals;
use crate::wire::clamp_chars;
use crate::wire_enum;

/// Tool discovery deadline (CN-1).
pub const DISCOVERY_DEADLINE: DurationMs = DurationMs::secs(120);
/// Tool list cache lifetime (CN-1).
pub const TOOL_CACHE_TTL: DurationMs = DurationMs::hours(24);
/// Sign-in wait lifetime (CN-5).
pub const SIGN_IN_WAIT_TTL: DurationMs = DurationMs::hours(1);
/// Longest account label shown (CN-11).
pub const ACCOUNT_LABEL_MAX: usize = 64;
/// Longest sanitised connector error (CN-8).
pub const ERROR_TEXT_MAX: usize = 300;
/// Most bytes of a raw connector error scanned for sanitising (CN-8).
pub const ERROR_SCAN_MAX_BYTES: usize = 16 * 1024;
/// The default account slot key (CN-7).
pub const DEFAULT_ACCOUNT: &str = "default";

wire_enum! {
    /// A server's state (spec 07 state machine).
    pub enum ServerStatus {
        /// Being installed.
        Installing = "installing",
        /// Connected.
        Connected = "connected",
        /// Needs the owner to sign in.
        NeedsSignIn = "needs_sign_in",
        /// Failed; see the sanitised detail.
        Error = "error",
        /// Removed.
        Removed = "removed",
    }
}

wire_enum! {
    /// How a server is reached.
    pub enum Transport {
        /// A remote endpoint.
        Remote = "remote",
        /// A local command run on the bot's computer.
        LocalCommand = "local_command",
    }
}

wire_enum! {
    /// Why a connector card is shown.
    pub enum ConnectorPurpose {
        /// Install and connect.
        Install = "install",
        /// Sign in to an account slot.
        SignIn = "sign_in",
        /// Connect an event source used by routine listeners.
        ListenerConnect = "listener_connect",
    }
}

/// A tool server (spec 07 "Concepts").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// The server.
    pub id: ServerId,
    /// The human it belongs to.
    pub principal: PrincipalId,
    /// Display name.
    pub name: String,
    /// The stable tool-name prefix.
    pub prefix: String,
    /// The account slot in use.
    pub account: AccountKey,
    /// State.
    pub status: ServerStatus,
    /// Transport.
    pub transport: Transport,
    /// Sanitised error detail, at most [`ERROR_TEXT_MAX`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Principals for Server {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// One line of a connector card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatusLine {
    /// The server.
    pub server: ServerId,
    /// Display name.
    pub name: String,
    /// State.
    pub status: ServerStatus,
    /// Account label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
}

/// An account slot of a service (CN-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSlot {
    /// The server.
    pub server: ServerId,
    /// The slot key.
    pub key: AccountKey,
    /// The label, built with [`account_label`].
    pub label: String,
}

/// Cleans an account label for display (CN-11): drops control and bidirectional-override
/// characters, then clamps to 64 characters.
#[must_use]
pub fn account_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect();
    clamp_chars(&cleaned, ACCOUNT_LABEL_MAX)
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Normalises a connector name for wait matching (CN-5): lowercase ASCII letters and digits only.
#[must_use]
pub fn normalise_name(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A bot waiting for a sign-in to finish (CN-5). Matched by server id, else by normalised name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInWait {
    /// The human signing in.
    pub principal: PrincipalId,
    /// The bot to wake.
    pub actor_bot: AgentId,
    /// The server, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerId>,
    /// The normalised connector name.
    pub name_key: String,
    /// When the wait was registered.
    pub created_at: TimestampMs,
    /// When it lapses (created plus one hour).
    pub expires_at: TimestampMs,
}

impl Principals for SignInWait {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// Tool discovery for one server (CN-1). "Unavailable" is distinct from an empty list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DiscoveryStatus {
    /// Discovery has started.
    Pending,
    /// Discovery finished; the list may be empty.
    Discovered {
        /// Tool names, prefixed.
        tools: Vec<String>,
    },
    /// Discovery failed for this turn.
    Unavailable {
        /// Sanitised reason.
        reason: String,
    },
}

wire_enum! {
    /// Outcome of removing a server (CN-3).
    pub enum RemoveOutcome {
        /// Removed.
        Removed = "removed",
        /// Still present after the attempt.
        StillPresent = "still_present",
        /// Partly removed.
        Partial = "partial",
        /// There was nothing to remove.
        NotFound = "not_found",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_drop_hostile_characters() {
        assert_eq!(
            account_label("work\u{202E}moc.evil\u{0007}"),
            "workmoc.evil"
        );
        assert_eq!(account_label(&"a".repeat(80)).chars().count(), 64);
    }

    #[test]
    fn names_normalise_for_matching() {
        assert_eq!(normalise_name("Team Drive"), normalise_name("team-drive"));
    }
}
