//! Validated identifier newtypes and the one time type.

use core::fmt;
use core::str::FromStr;

use crate::error::IdError;

/// Longest id accepted, in bytes (mirrors the ADR-111 `source_id` rule).
pub const MAX_ID_BYTES: usize = 128;

fn validate_id(what: &'static str, raw: &str) -> Result<(), IdError> {
    if raw.is_empty() {
        return Err(IdError::Empty { what });
    }
    if raw.len() > MAX_ID_BYTES {
        return Err(IdError::TooLong {
            what,
            len: raw.len(),
            max: MAX_ID_BYTES,
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(IdError::ControlChar { what });
    }
    Ok(())
}

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident, $what:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
        pub struct $name(String);

        impl $name {
            /// Creates the id after validating it.
            ///
            /// # Errors
            /// Returns [`IdError`] if the text is empty, longer than [`MAX_ID_BYTES`],
            /// or contains a control character.
            pub fn new(raw: impl Into<String>) -> Result<Self, IdError> {
                let raw = raw.into();
                validate_id($what, &raw)?;
                Ok(Self(raw))
            }

            /// The id text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;
            fn try_from(raw: String) -> Result<Self, IdError> {
                Self::new(raw)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(raw: &str) -> Result<Self, IdError> {
                Self::new(raw)
            }
        }
    };
}

string_id!(
    /// A sensor (or rig) id. Non-empty, at most [`MAX_ID_BYTES`], no control characters.
    SensorId,
    "sensor id"
);
string_id!(
    /// A vote producer id, for example `weftos.compensator`.
    ProducerId,
    "producer id"
);
string_id!(
    /// A sensor class id, the key of the per-class voting policy map.
    SensorClass,
    "sensor class"
);

/// Milliseconds since the Unix epoch. The only time type; this crate never reads a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct UnixMillis(i64);

impl UnixMillis {
    /// Wraps a millisecond count.
    #[must_use]
    pub const fn new(ms: i64) -> Self {
        Self(ms)
    }

    /// The millisecond count.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

/// Evidence level, `0..=3`. Reuses the level names of the sensing stack without importing its types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "u8", into = "u8"))]
pub struct EvidenceLevel(u8);

impl EvidenceLevel {
    /// The highest level.
    pub const MAX: u8 = 3;

    /// Creates a level.
    ///
    /// # Errors
    /// Returns [`IdError::EvidenceLevel`] when `level > 3`.
    pub const fn new(level: u8) -> Result<Self, IdError> {
        if level > Self::MAX {
            return Err(IdError::EvidenceLevel(level));
        }
        Ok(Self(level))
    }

    /// The level number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for EvidenceLevel {
    type Error = IdError;
    fn try_from(level: u8) -> Result<Self, IdError> {
        Self::new(level)
    }
}

impl From<EvidenceLevel> for u8 {
    fn from(level: EvidenceLevel) -> u8 {
        level.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_validate() {
        assert!(SensorId::new("co2-1").is_ok());
        assert_eq!(SensorId::new(""), Err(IdError::Empty { what: "sensor id" }));
        assert!(matches!(
            SensorId::new("a".repeat(129)),
            Err(IdError::TooLong { len: 129, .. })
        ));
        assert!(matches!(
            ProducerId::new("a\nb"),
            Err(IdError::ControlChar { .. })
        ));
        assert!(SensorId::new("a".repeat(128)).is_ok());
    }

    #[test]
    fn evidence_level_bounds() {
        assert!(EvidenceLevel::new(3).is_ok());
        assert_eq!(EvidenceLevel::new(4), Err(IdError::EvidenceLevel(4)));
        assert!(EvidenceLevel::new(1).unwrap() < EvidenceLevel::new(2).unwrap());
    }
}
