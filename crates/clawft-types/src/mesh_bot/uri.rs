//! Bot names: `weftos://mesh.bot.<segment>(.<segment>)*` (owner decision 4).
//!
//! The same scheme names bots inside client projects: the leading segments
//! are the namespace (`weftos://mesh.bot.sansone.steward`), the last one is
//! the bot. Segments are lowercase ASCII letters, digits and `-`, so a name
//! has exactly one spelling and is safe in logs, chain events and file
//! names derived from it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Fixed prefix of every bot URI.
pub const BOT_URI_PREFIX: &str = "weftos://mesh.bot.";
/// Most segments after the prefix (namespace depth plus the bot name).
pub const MAX_SEGMENTS: usize = 8;
/// Longest segment.
pub const MAX_SEGMENT_LEN: usize = 63;
/// Longest whole URI.
pub const MAX_URI_LEN: usize = 255;

/// Why a string is not a bot URI.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BotUriError {
    /// Missing `weftos://mesh.bot.` prefix.
    #[error("a bot URI starts with {BOT_URI_PREFIX}")]
    Prefix,
    /// Too long overall.
    #[error("a bot URI is at most {MAX_URI_LEN} characters")]
    TooLong,
    /// Too many or no segments.
    #[error("a bot URI has 1 to {MAX_SEGMENTS} segments after the prefix")]
    Segments,
    /// One segment is empty, too long or has a character outside `[a-z0-9-]`.
    #[error(
        "bot URI segment {0} must be 1-{MAX_SEGMENT_LEN} of [a-z0-9-], not starting or ending with '-'"
    )]
    BadSegment(usize),
}

/// A validated bot URI.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BotUri(String);

impl BotUri {
    /// Parse and validate.
    pub fn parse(s: &str) -> Result<Self, BotUriError> {
        if s.len() > MAX_URI_LEN {
            return Err(BotUriError::TooLong);
        }
        let rest = s.strip_prefix(BOT_URI_PREFIX).ok_or(BotUriError::Prefix)?;
        let segs: Vec<&str> = rest.split('.').collect();
        if segs.is_empty() || segs.len() > MAX_SEGMENTS {
            return Err(BotUriError::Segments);
        }
        for (i, seg) in segs.iter().enumerate() {
            if !valid_segment(seg) {
                return Err(BotUriError::BadSegment(i));
            }
        }
        Ok(Self(s.to_string()))
    }

    /// Build from segments (namespace segments then the bot name).
    pub fn from_segments(segs: &[&str]) -> Result<Self, BotUriError> {
        Self::parse(&format!("{BOT_URI_PREFIX}{}", segs.join(".")))
    }

    /// The URI text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Segments after the prefix.
    pub fn segments(&self) -> Vec<&str> {
        self.0[BOT_URI_PREFIX.len()..].split('.').collect()
    }

    /// The bot's own name (last segment).
    pub fn name(&self) -> &str {
        self.segments().last().copied().unwrap_or_default()
    }

    /// The namespace (every segment but the last), joined with `.`; empty at
    /// the mesh top level.
    pub fn namespace(&self) -> String {
        let segs = self.segments();
        segs[..segs.len() - 1].join(".")
    }
}

fn valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= MAX_SEGMENT_LEN
        && !seg.starts_with('-')
        && !seg.ends_with('-')
        && seg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl fmt::Display for BotUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for BotUri {
    type Err = BotUriError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<String> for BotUri {
    type Error = BotUriError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<BotUri> for String {
    fn from(u: BotUri) -> Self {
        u.0
    }
}
