//! The locality outage rule (spec 08 IR-13, amendment 01 PG-33, owner decision Q12).
//!
//! While no on-mesh entry can serve a role with the on-mesh requirement and the hosted
//! fallback is off, the router writes one value-free locality-unavailable record to the bot's
//! chain journal and the owner is told once. When an on-mesh entry serves that role again the
//! router writes a locality-served record: the outage ended and the next one notifies again.
//! Both records name the bot and the role only: no text, no embedding input, no secret.
//!
//! Every router writer (the spec 08 router and the paging index's embedding role) uses
//! [`outage_open`] over the journal's records, so there is one rule.

/// Journal-port entry kind of a locality-unavailable record.
pub const UNAVAILABLE_KIND: &str = "locality_unavailable";
/// Journal-port entry kind of a locality-served record.
pub const SERVED_KIND: &str = "locality_served";
/// The one field of either record on the journal port: the router role.
pub const ROLE_FIELD: &str = "role";

/// One outage record of a role, in journal order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutageMark {
    /// A locality-unavailable record.
    Unavailable,
    /// A locality-served record.
    Served,
}

/// Whether an outage is open: the latest mark of the role, in journal order, is
/// [`OutageMark::Unavailable`]. No mark means no outage.
#[must_use]
pub fn outage_open(marks: impl IntoIterator<Item = OutageMark>) -> bool {
    marks.into_iter().last() == Some(OutageMark::Unavailable)
}

/// What the router does at a locality-unavailable outcome: write the record and notify the
/// owner only when no outage is open yet.
#[must_use]
pub fn notice_due(marks: impl IntoIterator<Item = OutageMark>) -> bool {
    !outage_open(marks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q12_one_notice_per_outage_re_armed_by_served() {
        use OutageMark::{Served, Unavailable};
        assert!(notice_due([]));
        assert!(!notice_due([Unavailable]));
        assert!(notice_due([Unavailable, Served]));
        assert!(!notice_due([Unavailable, Served, Unavailable]));
        assert!(!outage_open([Served]));
    }
}
