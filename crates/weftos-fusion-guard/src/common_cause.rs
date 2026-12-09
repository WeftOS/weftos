//! Common-cause groups: which sources can fail together.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commit
//! 211b0402, unpushed as of 2026-11-20), file
//! `v2/crates/ruview-hal/src/common_cause.rs` (RuView ADR-302 Amendment 1 §4).
//! RuView is MIT-licensed (Copyright (c) 2024 rUv); its crates declare
//! `MIT OR Apache-2.0`, the same terms as WeftOS. Adapted: RuView's
//! `CapabilityTag` type is not used (the 128-byte tag bound is checked here
//! directly), and a short `<kind>:<group>` form is accepted for operator
//! configuration.
//!
//! Two sources that share a board, a power rail, a clock, a transmitter, a
//! thermal environment, a mount or a host can fail together, so they cannot
//! corroborate each other. A tag is `common-cause:<kind>:<group>`, with
//! `<group>` matching `[A-Za-z0-9._/@-]{1,96}`.
//!
//! **Trust.** Tags are only as good as whoever set them. In WeftOS they should
//! come from the installed-source record (ADR-107 catalog, ADR-124
//! `source_id`) or operator configuration, never from the producer's own data.

use core::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Prefix of the reserved namespace.
pub const COMMON_CAUSE_PREFIX: &str = "common-cause:";
/// Longest accepted `<group>`, in bytes.
pub const MAX_COMMON_CAUSE_GROUP_LEN: usize = 96;
/// Longest whole tag, in bytes (RuView's capability-tag bound).
pub const MAX_COMMON_CAUSE_TAG_LEN: usize = 128;

/// What a common-cause group shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommonCauseKind {
    /// Same physical board / module.
    Board,
    /// Same power supply or rail.
    Power,
    /// Same clock source.
    Clock,
    /// Same transmitter (e.g. CSI nodes listening to one router).
    Tx,
    /// Same thermal environment.
    Thermal,
    /// Same mount / fixture.
    Mount,
    /// Same host computer or bridge.
    Host,
}

impl CommonCauseKind {
    /// All kinds, in tag order.
    pub const ALL: [CommonCauseKind; 7] = [
        CommonCauseKind::Board,
        CommonCauseKind::Power,
        CommonCauseKind::Clock,
        CommonCauseKind::Tx,
        CommonCauseKind::Thermal,
        CommonCauseKind::Mount,
        CommonCauseKind::Host,
    ];

    /// The `<kind>` segment of the tag.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            CommonCauseKind::Board => "board",
            CommonCauseKind::Power => "power",
            CommonCauseKind::Clock => "clock",
            CommonCauseKind::Tx => "tx",
            CommonCauseKind::Thermal => "thermal",
            CommonCauseKind::Mount => "mount",
            CommonCauseKind::Host => "host",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }
}

/// Why a common-cause tag was rejected.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum CommonCauseError {
    /// The tag had no `<kind>:<group>`.
    #[error("common-cause tag must be common-cause:<kind>:<group>")]
    Malformed,
    /// `<kind>` is not a known [`CommonCauseKind`].
    #[error("unknown common-cause kind {0:?}")]
    UnknownKind(String),
    /// `<group>` is empty, too long, or has a character outside
    /// `[A-Za-z0-9._/@-]` (a colon included), or the whole tag is too long.
    #[error("invalid common-cause group")]
    BadGroup,
}

/// One parsed `(kind, group)` pair.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CommonCause {
    /// What is shared.
    pub kind: CommonCauseKind,
    /// Which instance of it (e.g. a router or board id).
    pub group: String,
}

fn valid_group(g: &str) -> bool {
    !g.is_empty()
        && g.len() <= MAX_COMMON_CAUSE_GROUP_LEN
        && g.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'@' | b'-'))
}

impl CommonCause {
    /// Validated constructor.
    pub fn new(kind: CommonCauseKind, group: impl Into<String>) -> Result<Self, CommonCauseError> {
        let group = group.into();
        if !valid_group(&group) {
            return Err(CommonCauseError::BadGroup);
        }
        let cc = Self { kind, group };
        if cc.to_string().len() > MAX_COMMON_CAUSE_TAG_LEN {
            return Err(CommonCauseError::BadGroup);
        }
        Ok(cc)
    }

    /// Parse a full tag. `Ok(None)` for a string outside the namespace (an
    /// ordinary tag); `Err` for a malformed tag inside it.
    pub fn parse(raw: &str) -> Result<Option<Self>, CommonCauseError> {
        let Some(rest) = raw.strip_prefix(COMMON_CAUSE_PREFIX) else {
            return Ok(None);
        };
        Self::parse_short(rest).map(Some)
    }

    /// Parse the short operator form `<kind>:<group>` (for example
    /// `board:venq-01`, the form RuView's `RUVIEW_SOURCE_COMMON_CAUSE` uses).
    pub fn parse_short(raw: &str) -> Result<Self, CommonCauseError> {
        let (kind, group) = raw.split_once(':').ok_or(CommonCauseError::Malformed)?;
        let kind = CommonCauseKind::parse(kind)
            .ok_or_else(|| CommonCauseError::UnknownKind(kind.to_string()))?;
        Self::new(kind, group)
    }
}

impl fmt::Display for CommonCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{COMMON_CAUSE_PREFIX}{}:{}",
            self.kind.as_str(),
            self.group
        )
    }
}

/// `true` when the two sets share any `(kind, group)` pair.
#[must_use]
pub fn shares_common_cause(a: &[CommonCause], b: &[CommonCause]) -> bool {
    a.iter().any(|x| b.contains(x))
}

/// `true` when two sources may corroborate each other: both carry at least one
/// common-cause tag and they share none. A source with no tag is treated as
/// dependent on every other source, so untagged sources can never act as
/// independent rigs.
#[must_use]
pub fn independent(a: &[CommonCause], b: &[CommonCause]) -> bool {
    !a.is_empty() && !b.is_empty() && !shares_common_cause(a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(s: &str) -> CommonCause {
        CommonCause::parse_short(s).unwrap()
    }

    #[test]
    fn parses_full_and_short_forms_and_round_trips() {
        let a = CommonCause::parse("common-cause:tx:router-lab")
            .unwrap()
            .unwrap();
        assert_eq!(
            a,
            CommonCause::new(CommonCauseKind::Tx, "router-lab").unwrap()
        );
        assert_eq!(a.to_string(), "common-cause:tx:router-lab");
        assert_eq!(cc("board:venq-01").kind, CommonCauseKind::Board);
        for k in CommonCauseKind::ALL {
            let t = format!("{}:g", k.as_str());
            assert_eq!(cc(&t).kind, k);
        }
    }

    #[test]
    fn ordinary_tags_are_outside_the_namespace() {
        assert_eq!(CommonCause::parse("amplitude"), Ok(None));
        assert_eq!(CommonCause::parse("board:x"), Ok(None));
    }

    #[test]
    fn malformed_tags_are_rejected() {
        assert_eq!(
            CommonCause::parse("common-cause:board"),
            Err(CommonCauseError::Malformed)
        );
        assert!(matches!(
            CommonCause::parse("common-cause:wall:x"),
            Err(CommonCauseError::UnknownKind(_))
        ));
        assert_eq!(
            CommonCause::parse("common-cause:board:"),
            Err(CommonCauseError::BadGroup)
        );
        assert_eq!(
            CommonCause::parse("common-cause:board:a:b"),
            Err(CommonCauseError::BadGroup)
        );
        assert_eq!(
            CommonCause::parse("common-cause:board:a b"),
            Err(CommonCauseError::BadGroup)
        );
        let long = "g".repeat(MAX_COMMON_CAUSE_GROUP_LEN + 1);
        assert_eq!(
            CommonCause::new(CommonCauseKind::Board, long),
            Err(CommonCauseError::BadGroup)
        );
    }

    #[test]
    fn independence_needs_tags_on_both_sides_and_no_shared_group() {
        let a = vec![cc("tx:router-lab"), cc("board:c6-11")];
        let b = vec![cc("board:venq-01")];
        let c = vec![cc("tx:router-lab")];
        assert!(independent(&a, &b));
        assert!(!independent(&a, &c));
        assert!(shares_common_cause(&a, &c));
        assert!(!independent(&a, &[]));
        assert!(!independent(&[], &[]));
    }
}
