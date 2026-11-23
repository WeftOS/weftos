//! Typed validation of the ADR-111 section 1.3 `pose` rules and the two record types added by
//! the C14 amendment, `compensated_vector` and `sensor_health`.
//!
//! [`validate_line`] checks the envelope of any `spatial.evidence.v1` line and, for the three
//! types above, the typed rules too. It returns the reason class the conformance manifest uses.
//! The other known types get the envelope check only; `weftos-spatial-core` owns their rules.

mod envelope;
mod field;
mod health;
mod payload;
mod pose;
mod vector;

use std::fmt;

pub use envelope::MAX_LINE_BYTES;

/// Why a line was rejected, in the manifest's vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The `schema` field is missing or not `spatial.evidence.v1`.
    Version,
    /// The `type` is not defined by ADR-111.
    UnknownType,
    /// Wrong JSON type, a missing required field, or a value outside an enumeration.
    Shape,
    /// A number outside its allowed range, or a collection that is too long.
    Range,
    /// An id or label that breaks the text rules.
    Text,
    /// The line is longer than 16 KiB.
    Size,
}

impl Class {
    /// The class name as the manifest spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::UnknownType => "unknown_type",
            Self::Shape => "shape",
            Self::Range => "range",
            Self::Text => "text",
            Self::Size => "size",
        }
    }
}

/// A rejected line: the class and a human-readable reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    class: Class,
    reason: String,
}

impl Rejection {
    pub(crate) fn new(class: Class, reason: impl Into<String>) -> Self {
        Self {
            class,
            reason: reason.into(),
        }
    }

    /// The reason class.
    #[must_use]
    pub fn class(&self) -> Class {
        self.class
    }

    /// What was wrong.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.class.as_str(), self.reason)
    }
}

impl std::error::Error for Rejection {}

/// What a reader must do with a `sensor_health` record's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveState {
    /// The sensor may be treated as known.
    Known,
    /// Degraded, including any unrecognised state or cause slug.
    Degraded,
    /// The sensor's domain is unknown.
    Unknown,
}

/// The outcome of a line that passed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checked {
    /// The envelope and the typed rules of `kind` passed.
    Typed {
        /// The record type.
        kind: String,
        /// For `sensor_health`, the state a reader must act on.
        effective_state: Option<EffectiveState>,
    },
    /// The envelope passed. The type's own rules belong to another validator.
    EnvelopeOnly {
        /// The record type.
        kind: String,
    },
}

/// Types whose typed rules this module applies.
pub const TYPED: [&str; 3] = ["pose", "compensated_vector", "sensor_health"];

/// Validate one evidence line.
///
/// # Errors
///
/// Returns the [`Rejection`] (class and reason) for the first rule the line breaks.
pub fn validate_line(line: &str) -> Result<Checked, Rejection> {
    let (value, kind) = envelope::parse(line)?;
    let obj = value
        .as_object()
        .ok_or_else(|| Rejection::new(Class::Shape, "line is not a JSON object"))?;
    let fields = field::Fields::new(obj);
    match kind.as_str() {
        "pose" => pose::check(&fields)?,
        "compensated_vector" => vector::check(&fields)?,
        "sensor_health" => {
            let effective_state = health::check(&fields)?;
            return Ok(Checked::Typed {
                kind,
                effective_state: Some(effective_state),
            });
        }
        _ => return Ok(Checked::EnvelopeOnly { kind }),
    }
    Ok(Checked::Typed {
        kind,
        effective_state: None,
    })
}
