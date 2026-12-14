//! Typed identifiers, counters, times and digests.
//!
//! Ids are opaque validated strings; counters are monotone `u64` newtypes. Message addresses
//! (TR-5) are derived from the turn number and the delivery ordinal.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::string_id;

/// Longest identifier accepted, in bytes.
pub const ID_MAX_BYTES: usize = 256;

/// An identifier that failed validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IdError {
    /// The identifier was empty.
    #[error("identifier is empty")]
    Empty,
    /// The identifier was longer than [`ID_MAX_BYTES`].
    #[error("identifier is {0} bytes, over the limit of {ID_MAX_BYTES}")]
    TooLong(usize),
    /// The identifier held whitespace or a control character.
    #[error("identifier contains whitespace or a control character")]
    BadCharacter,
}

/// Checks the shared identifier rules.
///
/// # Errors
///
/// Returns [`IdError`] for an empty, oversized or non-printable identifier.
pub fn validate_id(s: &str) -> Result<(), IdError> {
    if s.is_empty() {
        return Err(IdError::Empty);
    }
    if s.len() > ID_MAX_BYTES {
        return Err(IdError::TooLong(s.len()));
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(IdError::BadCharacter);
    }
    Ok(())
}

string_id!(
    /// A bot (agent) on the mesh, addressed under `weftos://mesh.bot.*`.
    AgentId
);
string_id!(
    /// A human on the mesh. Every message, task, approval, memory item and transcript entry
    /// names the principal it acts for, so the schema is multiplayer-ready. v1 admits only the
    /// owner, and that limit is a policy check ([`crate::policy`]), not a missing field.
    PrincipalId
);
string_id!(
    /// A mesh node (a pool machine) that hosts bots.
    NodeId
);
string_id!(
    /// A room of bots (minimal in v1; see `room`).
    RoomId
);
string_id!(
    /// A transcript entry; unique within an agent's transcript (TS-1).
    EntryId
);
string_id!(
    /// An inference or turn request; children derive theirs from the parent tool call (SB-1).
    RequestId
);
string_id!(
    /// A client-chosen idempotency key for sends and creates (GW-4, GW-5).
    Nonce
);
string_id!(
    /// A structured card in a transcript (UI-12).
    CardId
);
string_id!(
    /// A held action waiting for the owner (AR-8).
    ApprovalId
);
string_id!(
    /// A row of the background-work list (TK-13).
    TaskId
);
string_id!(
    /// An item on the durable todo list (TK-9).
    TodoId
);
string_id!(
    /// A routine (standing order) of one agent (spec 04 data model).
    RoutineId
);
string_id!(
    /// One delivery of a routine trigger; runs are idempotent on it (RT-8).
    FireId
);
string_id!(
    /// One run in a routine's history.
    RunId
);
string_id!(
    /// A memory entry (ME-3).
    MemoryId
);
string_id!(
    /// A piece of evidence cited by a memory change (ME-12).
    EvidenceId
);
string_id!(
    /// A tool server (connector).
    ServerId
);
string_id!(
    /// An account slot key for a connector service (CN-7); the default slot is `default`.
    AccountKey
);
string_id!(
    /// A tool call inside a turn.
    ToolCallId
);
string_id!(
    /// A request for human help on a bot computer (BX-5).
    HandoffId
);
string_id!(
    /// A workload placed on the pool (kind `agent` or `computer`).
    WorkloadId
);
string_id!(
    /// Ties a queued item to its acknowledgement obligation (GW-6, TR-2).
    AckToken
);
string_id!(
    /// A standing approval record (plan W3).
    StandingId
);
string_id!(
    /// An event stream; sequences are per stream (GW-2).
    StreamId
);
string_id!(
    /// A granted local tool permission record (AR-14).
    GrantId
);

// Durable ids (decision C1). Each is assigned when the thing is first recorded on the chain
// journal and is never reused, so a crash can be reconciled by id instead of by content.
string_id!(
    /// An accepted input: the acceptance record (GW-13). Recovery is authorized by it (TR-9).
    AcceptanceId
);
string_id!(
    /// One turn of a bot (TR-27).
    TurnId
);
string_id!(
    /// One attempt of a turn or child run. A settlement from an attempt other than the
    /// current one is ignored (SB-17, TR-20).
    AttemptId
);
string_id!(
    /// One delivery to the owner or a room (TR-27).
    DeliveryId
);
string_id!(
    /// One side-effecting operation; its intent and outcome records carry it, and recovery
    /// reconciles it at the destination before any retry (TR-27).
    OperationId
);
string_id!(
    /// One child run, background shell or delegated workload (SB-18).
    WorkId
);
string_id!(
    /// One pending wake: the marker persisted before background work launches (SB-15, SB-18).
    WakeId
);
string_id!(
    /// One chain-journal record, assigned when the record is prepared (TS-18).
    RecordId
);

impl AgentId {
    /// The reserved acting id for records the system writes itself, such as reminders and
    /// notices (TR-28). Such records still carry the owner principal. No bot may take it.
    pub const SYSTEM: &'static str = "system";

    /// The system actor.
    #[must_use]
    pub fn system() -> Self {
        Self(Self::SYSTEM.to_owned())
    }

    /// Whether this is the system actor rather than a bot.
    #[must_use]
    pub fn is_system(&self) -> bool {
        self.0 == Self::SYSTEM
    }
}

/// A completion of background work: the work id plus its terminal attempt (SB-18). A
/// completion is revived at most once, so this pair is the de-duplication key (SB-12).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CompletionId {
    /// The work that completed.
    pub work: WorkId,
    /// Its terminal attempt.
    pub attempt: AttemptId,
}

macro_rules! counter {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl $name {
            /// The next value. Saturates at `u64::MAX`, which no real counter reaches.
            #[must_use]
            pub const fn next(self) -> Self {
                Self(self.0.saturating_add(1))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

counter!(
    /// A position in one event stream or transcript; strictly increasing per stream (GW-2, TS-1).
    Seq
);
counter!(
    /// The user-message epoch: bumped by every user message; approvals bind to it (AR-9).
    /// Rooms have their own turn epoch (GR-9).
    Epoch
);
counter!(
    /// A write or run generation: stale generations never write (TS-6, TR-19, GW-7).
    Generation
);
counter!(
    /// The fencing token of a bot's pool-wide lease: strictly increasing per bot. Every
    /// side-effecting call and journal append carries it, and a stale token is refused
    /// (GW-15, TS-15, TS-18).
    FenceToken
);

/// A wall-clock instant in milliseconds since the Unix epoch (UTC). Supplied by the host;
/// this crate never reads a clock.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct TimestampMs(pub u64);

impl TimestampMs {
    /// The instant `d` later, saturating.
    #[must_use]
    pub const fn plus(self, d: DurationMs) -> Self {
        Self(self.0.saturating_add(d.0))
    }

    /// The span from `earlier` to `self`, or zero when `earlier` is later.
    #[must_use]
    pub const fn since(self, earlier: TimestampMs) -> DurationMs {
        DurationMs(self.0.saturating_sub(earlier.0))
    }
}

/// A span of time in milliseconds.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct DurationMs(pub u64);

impl DurationMs {
    /// `n` seconds.
    #[must_use]
    pub const fn secs(n: u64) -> Self {
        Self(n * 1_000)
    }

    /// `n` minutes.
    #[must_use]
    pub const fn mins(n: u64) -> Self {
        Self(n * 60_000)
    }

    /// `n` hours.
    #[must_use]
    pub const fn hours(n: u64) -> Self {
        Self(n * 3_600_000)
    }

    /// `n` days.
    #[must_use]
    pub const fn days(n: u64) -> Self {
        Self(n * 86_400_000)
    }
}

/// A SHA-256 digest. Wire form: `sha256:` followed by 64 lowercase hex digits.
///
/// Digests are taken over the canonical JSON form (see [`crate::canonical`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 32]);

/// The prefix of a digest's wire form.
pub const DIGEST_PREFIX: &str = "sha256:";

/// A digest string that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed digest {0:?}: want sha256: and 64 lowercase hex digits")]
pub struct DigestParseError(pub String);

impl Digest {
    /// The lowercase hex form without the prefix.
    #[must_use]
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for b in self.0 {
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
        out
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{DIGEST_PREFIX}{}", self.to_hex())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Digest {
    type Err = DigestParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || DigestParseError(s.to_owned());
        let hex = s.strip_prefix(DIGEST_PREFIX).ok_or_else(bad)?;
        if hex.len() != 64 {
            return Err(bad());
        }
        let mut out = [0u8; 32];
        for (i, pair) in hex.as_bytes().chunks_exact(2).enumerate() {
            let hi = hex_val(pair[0]).ok_or_else(bad)?;
            let lo = hex_val(pair[1]).ok_or_else(bad)?;
            out[i] = (hi << 4) | lo;
        }
        Ok(Digest(out))
    }
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

impl Serialize for Digest {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The address of a message inside an agent's conversation (TR-5).
///
/// Derived from the turn number and an ordinal: ordinal 0 is the user message of the turn,
/// ordinal `n >= 1` is the agent's `n`-th delivery in that turn. Addresses are unique per
/// message and replies thread by address. Wire form: `m<turn>.<ordinal>`; the format is ours
/// (design latitude) and only its properties are tested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MessageAddress {
    /// The turn number within the conversation, from 1.
    pub turn: u64,
    /// 0 for the user message, `n` for the `n`-th delivery.
    pub ordinal: u32,
}

impl MessageAddress {
    /// The user message of `turn`.
    #[must_use]
    pub const fn user(turn: u64) -> Self {
        Self { turn, ordinal: 0 }
    }

    /// The `n`-th delivery (from 1) of `turn`.
    ///
    /// # Panics
    ///
    /// Panics if `n` is 0, which is the user message's ordinal.
    #[must_use]
    pub const fn delivery(turn: u64, n: u32) -> Self {
        assert!(n >= 1, "delivery ordinals start at 1");
        Self { turn, ordinal: n }
    }

    /// Whether this addresses the user message of its turn.
    #[must_use]
    pub const fn is_user(self) -> bool {
        self.ordinal == 0
    }
}

/// A message address string that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed message address {0:?}: want m<turn>.<ordinal>")]
pub struct AddressParseError(pub String);

impl fmt::Display for MessageAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "m{}.{}", self.turn, self.ordinal)
    }
}

impl FromStr for MessageAddress {
    type Err = AddressParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || AddressParseError(s.to_owned());
        let rest = s.strip_prefix('m').ok_or_else(bad)?;
        let (turn, ordinal) = rest.split_once('.').ok_or_else(bad)?;
        let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        if !digits(turn) || !digits(ordinal) {
            return Err(bad());
        }
        // Reject leading zeros so each address has exactly one spelling.
        if (turn.len() > 1 && turn.starts_with('0'))
            || (ordinal.len() > 1 && ordinal.starts_with('0'))
        {
            return Err(bad());
        }
        Ok(Self {
            turn: turn.parse().map_err(|_| bad())?,
            ordinal: ordinal.parse().map_err(|_| bad())?,
        })
    }
}

impl Serialize for MessageAddress {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MessageAddress {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_reject_empty_space_and_oversize() {
        assert_eq!(AgentId::new(""), Err(IdError::Empty));
        assert_eq!(AgentId::new("a b"), Err(IdError::BadCharacter));
        assert_eq!(AgentId::new("x".repeat(257)), Err(IdError::TooLong(257)));
        assert!(AgentId::new("bot-7").is_ok());
    }

    #[test]
    fn digest_round_trips_through_text() {
        let d = Digest([0xab; 32]);
        let s = d.to_string();
        assert!(s.starts_with("sha256:abab"));
        assert_eq!(s.parse::<Digest>(), Ok(d));
        assert!("sha256:AB".parse::<Digest>().is_err());
        assert!(
            format!("sha256:{}", "AB".repeat(32))
                .parse::<Digest>()
                .is_err()
        );
    }

    #[test]
    fn message_addresses_have_one_spelling() {
        let a = MessageAddress::delivery(12, 3);
        assert_eq!(a.to_string().parse::<MessageAddress>(), Ok(a));
        assert!("m012.3".parse::<MessageAddress>().is_err());
        assert!("m12.03".parse::<MessageAddress>().is_err());
        assert!("12.3".parse::<MessageAddress>().is_err());
        assert!(MessageAddress::user(4).is_user());
    }
}
