//! Tags a sensor's readings carry so consumers see the tracker's caveats on the reading itself.
//!
//! Tags are derived from tracker state ([`ContradictionTracker::reading_tags`]) and are never
//! restored from a record. Every slug lives in the `sensor-health:` namespace.
//!
//! [`ContradictionTracker::reading_tags`]: crate::ContradictionTracker::reading_tags

use core::fmt;

/// Namespace prefix shared by every [`ReadingTag`] slug.
pub const READING_TAG_NAMESPACE: &str = "sensor-health:";

/// One caveat on a sensor's reading. The declaration order is the slug order, so the derived
/// `Ord` sorts the same way as the slugs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ReadingTag {
    /// The sensor has at least one counting lane and fewer independent groups than the class
    /// policy's group floor.
    BelowGroupFloor,
    /// A lane is above the derived sensor health (see [`LaneWarning`](crate::LaneWarning)).
    LaneWarning,
    /// Restart found no stored record, so the sensor started cautious and has not settled.
    NoPersistedState,
    /// The sensor is in Probation after a recalibration. Two cases. A sensor whose derived health
    /// is Probation abstains from fusion (`Disposition::Abstains`), so it has no readings to
    /// caveat. A sensor that is Clear but has a counting lane in Probation still feeds fusion,
    /// and its readings carry this tag as the caveat.
    Probation,
    /// State restored from a record has not been confirmed by fresh votes: a carried
    /// unrecognised cause or state, or an inherited restored floor, is still held.
    RestoredUnverified,
    /// The sensor is suspended as a rig (fan-out latch).
    RigSuspended,
}

impl ReadingTag {
    /// The stable slug, in the `sensor-health:` namespace.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BelowGroupFloor => "sensor-health:below-group-floor",
            Self::LaneWarning => "sensor-health:lane-warning",
            Self::NoPersistedState => "sensor-health:no-persisted-state",
            Self::Probation => "sensor-health:probation",
            Self::RestoredUnverified => "sensor-health:restored-unverified",
            Self::RigSuspended => "sensor-health:rig-suspended",
        }
    }

    /// Parses a slug written by [`ReadingTag::as_str`]; `None` for anything else, including a
    /// slug from a newer writer.
    #[must_use]
    pub fn from_slug(raw: &str) -> Option<Self> {
        [
            Self::BelowGroupFloor,
            Self::LaneWarning,
            Self::NoPersistedState,
            Self::Probation,
            Self::RestoredUnverified,
            Self::RigSuspended,
        ]
        .into_iter()
        .find(|tag| tag.as_str() == raw)
    }
}

impl fmt::Display for ReadingTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_round_trip_and_sit_in_the_namespace() {
        let all = [
            ReadingTag::BelowGroupFloor,
            ReadingTag::LaneWarning,
            ReadingTag::NoPersistedState,
            ReadingTag::Probation,
            ReadingTag::RestoredUnverified,
            ReadingTag::RigSuspended,
        ];
        for tag in all {
            assert!(tag.as_str().starts_with(READING_TAG_NAMESPACE));
            assert_eq!(ReadingTag::from_slug(tag.as_str()), Some(tag));
        }
        assert_eq!(ReadingTag::from_slug("sensor-health:newer"), None);
    }

    #[test]
    fn order_matches_slug_order() {
        let mut slugs: Vec<&str> = [
            ReadingTag::BelowGroupFloor,
            ReadingTag::LaneWarning,
            ReadingTag::NoPersistedState,
            ReadingTag::Probation,
            ReadingTag::RestoredUnverified,
            ReadingTag::RigSuspended,
        ]
        .iter()
        .map(|t| t.as_str())
        .collect();
        let before = slugs.clone();
        slugs.sort_unstable();
        assert_eq!(slugs, before);
    }
}
