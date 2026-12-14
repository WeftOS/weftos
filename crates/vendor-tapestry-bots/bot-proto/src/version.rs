//! The schema version and the capability list clients use to feature-detect (GW-1).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The schema version. Must equal the "Current version" line of `VERSIONING.md` (tested).
pub const PROTO_VERSION: ProtoVersion = ProtoVersion {
    major: 1,
    minor: 0,
    patch: 0,
};

/// A semantic version of the schema. Wire form: `major.minor.patch`.
///
/// Within one major version only additive changes are allowed; a reader accepts any message
/// with the same major version (see `VERSIONING.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtoVersion {
    /// Breaking changes bump this.
    pub major: u16,
    /// Additive changes bump this.
    pub minor: u16,
    /// Documentation and fixture-only changes bump this.
    pub patch: u16,
}

impl ProtoVersion {
    /// Whether a reader at `self` can read a message written at `other` (same major version).
    #[must_use]
    pub const fn can_read(self, other: ProtoVersion) -> bool {
        self.major == other.major
    }
}

/// A version string that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed version {0:?}: want major.minor.patch")]
pub struct VersionParseError(pub String);

impl fmt::Display for ProtoVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for ProtoVersion {
    type Err = VersionParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || VersionParseError(s.to_owned());
        let mut parts = s.split('.');
        let mut next = || -> Result<u16, VersionParseError> {
            let p = parts.next().ok_or_else(bad)?;
            if p.is_empty()
                || !p.bytes().all(|b| b.is_ascii_digit())
                || (p.len() > 1 && p.starts_with('0'))
            {
                return Err(bad());
            }
            p.parse().map_err(|_| bad())
        };
        let v = ProtoVersion {
            major: next()?,
            minor: next()?,
            patch: next()?,
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        Ok(v)
    }
}

impl Serialize for ProtoVersion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ProtoVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl Default for ProtoVersion {
    fn default() -> Self {
        PROTO_VERSION
    }
}

/// A capability name. Open set: readers keep names they do not know and ignore them.
///
/// A client reads the host's list before using a feature (GW-1). The names this schema
/// version defines are the `CAP_*` constants.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capability(pub String);

impl Capability {
    /// Wraps a capability name.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self(name.to_owned())
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Events carry a per-stream sequence and are delivered in order (GW-1, GW-2).
pub const CAP_EVENTS_ORDERED: &str = "events.ordered";
/// A subscription may resume from the last sequence seen.
pub const CAP_EVENTS_RESUME: &str = "events.resume";
/// A send returns an acceptance record and can be awaited by nonce (GW-5).
pub const CAP_SEND_ACCEPTANCE: &str = "send.acceptance";
/// Transcript reads and exports use canonical-JSON lines.
pub const CAP_TRANSCRIPT_JSONL: &str = "transcript.jsonl";
/// The host exposes the owner's front door (the CoS) through the roster.
pub const CAP_FRONT_DOOR: &str = "roster.front_door";
/// Standing approvals (Auto / GO / Never) are enforced by the host (plan W3).
pub const CAP_STANDING_APPROVALS: &str = "approvals.standing";
/// The host's network egress is enabled (GW-3 probe).
pub const CAP_NETWORK: &str = "probe.network";
/// Search across all agents' transcripts is enabled (GW-3 probe).
pub const CAP_GLOBAL_SEARCH: &str = "probe.global_search";
/// An egress route for tunnelled access is available (GW-3 probe).
pub const CAP_EGRESS_ROUTE: &str = "probe.egress_route";

/// Every capability name defined by this schema version.
pub const KNOWN_CAPABILITIES: &[&str] = &[
    CAP_EVENTS_ORDERED,
    CAP_EVENTS_RESUME,
    CAP_SEND_ACCEPTANCE,
    CAP_TRANSCRIPT_JSONL,
    CAP_FRONT_DOOR,
    CAP_STANDING_APPROVALS,
    CAP_NETWORK,
    CAP_GLOBAL_SEARCH,
    CAP_EGRESS_ROUTE,
];

/// The host's answer to a capability probe (GW-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The host's schema version.
    pub proto_version: ProtoVersion,
    /// What the host offers. Unknown names are kept and ignored by readers.
    pub capabilities: Vec<Capability>,
}

impl Capabilities {
    /// Whether the host offers `name`.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.capabilities.iter().any(|c| c.as_str() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_text_round_trips_and_is_strict() {
        assert_eq!(PROTO_VERSION.to_string().parse(), Ok(PROTO_VERSION));
        for bad in ["1", "1.0", "1.2.3.4.5", "01.0.0", "1.a.0", ""] {
            assert!(bad.parse::<ProtoVersion>().is_err(), "{bad}");
        }
    }

    #[test]
    fn same_major_reads() {
        let next_minor = ProtoVersion {
            minor: PROTO_VERSION.minor + 1,
            ..PROTO_VERSION
        };
        assert!(PROTO_VERSION.can_read(next_minor));
        let next_major = ProtoVersion {
            major: PROTO_VERSION.major + 1,
            ..PROTO_VERSION
        };
        assert!(!PROTO_VERSION.can_read(next_major));
    }
}
