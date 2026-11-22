//! Health causes and the domain state vocabulary shared with RuView.
//!
//! Readers fail closed: an unrecognised slug or state string never maps to `Known`.

/// Slug for the only cause this crate emits.
pub const PERSISTENT_CONTRADICTION: &str = "persistent_contradiction";

/// A raw cause or reason slug, kept verbatim so unknown values round trip.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct CauseSlug(String);

impl CauseSlug {
    /// Wraps any slug text. No validation: this holds whatever a newer writer sent.
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// The slug text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a sensor is degraded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HealthCause {
    /// Persistent contradiction by independent rigs.
    PersistentContradiction,
    /// A cause slug from a newer writer, kept raw.
    Unrecognised(CauseSlug),
}

impl HealthCause {
    /// The wire slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::PersistentContradiction => PERSISTENT_CONTRADICTION,
            Self::Unrecognised(slug) => slug.as_str(),
        }
    }

    /// Parses a wire slug; unknown slugs become [`HealthCause::Unrecognised`].
    #[must_use]
    pub fn from_slug(raw: &str) -> Self {
        if raw == PERSISTENT_CONTRADICTION {
            Self::PersistentContradiction
        } else {
            Self::Unrecognised(CauseSlug::new(raw))
        }
    }

    /// True for a cause this build does not know.
    #[must_use]
    pub fn is_unrecognised(&self) -> bool {
        matches!(self, Self::Unrecognised(_))
    }
}
impl_slug_serde!(HealthCause);

/// The domain state of a sensor, mirroring RuView's `Known` / `Degraded` / `Unknown`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DomainStateKind {
    /// Trusted.
    Known,
    /// Present but not trustworthy.
    Degraded,
    /// Nothing is known.
    Unknown,
    /// A state string from a newer writer, kept raw.
    Unrecognised(String),
}

impl DomainStateKind {
    /// The wire string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Known => "known",
            Self::Degraded => "degraded",
            Self::Unknown => "unknown",
            Self::Unrecognised(raw) => raw,
        }
    }

    /// Parses a wire string; unknown values become [`DomainStateKind::Unrecognised`].
    #[must_use]
    pub fn from_slug(raw: &str) -> Self {
        match raw {
            "known" => Self::Known,
            "degraded" => Self::Degraded,
            "unknown" => Self::Unknown,
            other => Self::Unrecognised(other.to_owned()),
        }
    }

    /// The state a reader must act on: an unrecognised value is `Degraded`, never `Known`.
    #[must_use]
    pub fn effective_state(&self) -> Self {
        match self {
            Self::Unrecognised(_) => Self::Degraded,
            other => other.clone(),
        }
    }
}
impl_slug_serde!(DomainStateKind);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_slug_round_trips_and_unknown_is_kept() {
        assert_eq!(
            HealthCause::from_slug("persistent_contradiction"),
            HealthCause::PersistentContradiction
        );
        let odd = HealthCause::from_slug("future_cause");
        assert!(odd.is_unrecognised());
        assert_eq!(odd.as_str(), "future_cause");
    }

    #[test]
    fn unrecognised_state_is_effectively_degraded() {
        assert_eq!(
            DomainStateKind::from_slug("quarantined").effective_state(),
            DomainStateKind::Degraded
        );
        assert_eq!(
            DomainStateKind::Known.effective_state(),
            DomainStateKind::Known
        );
        assert_eq!(
            DomainStateKind::Unknown.effective_state(),
            DomainStateKind::Unknown
        );
    }
}
