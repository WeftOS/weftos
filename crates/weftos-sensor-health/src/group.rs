//! Common-cause tags and independence grouping.
//!
//! One rule serves both rigs and producers: items that share any `(kind, group)` common-cause
//! pair are one independence group, transitively. An item with no tags, or whose tags are not
//! trusted, joins a single shared "untagged" group (fail safe: untagged items cannot out-vote
//! each other). Tags use the `common-cause:<kind>:<group>` namespace of the sensor descriptor.

use core::fmt;
use core::str::FromStr;
use std::collections::BTreeMap;

use crate::error::GroupError;

const TAG_PREFIX: &str = "common-cause:";
const MAX_GROUP_NAME_BYTES: usize = 96;

/// What kind of shared cause links items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum CommonCauseKind {
    /// Same board.
    Board,
    /// Same power rail.
    Power,
    /// Same time source or clock.
    Clock,
    /// Same transmitter.
    Tx,
    /// Same thermal environment.
    Thermal,
    /// Same mount or enclosure.
    Mount,
    /// Same host, gateway or fieldbus poll cycle.
    Host,
}

impl CommonCauseKind {
    /// The tag segment for this kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Power => "power",
            Self::Clock => "clock",
            Self::Tx => "tx",
            Self::Thermal => "thermal",
            Self::Mount => "mount",
            Self::Host => "host",
        }
    }
}

impl FromStr for CommonCauseKind {
    type Err = GroupError;
    fn from_str(raw: &str) -> Result<Self, GroupError> {
        match raw {
            "board" => Ok(Self::Board),
            "power" => Ok(Self::Power),
            "clock" => Ok(Self::Clock),
            "tx" => Ok(Self::Tx),
            "thermal" => Ok(Self::Thermal),
            "mount" => Ok(Self::Mount),
            "host" => Ok(Self::Host),
            other => Err(GroupError::UnknownKind {
                kind: other.to_owned(),
            }),
        }
    }
}

/// A group name: `[A-Za-z0-9._/@-]{1,96}`, no colon.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupName(String);

impl GroupName {
    /// Validates and wraps a group name.
    ///
    /// # Errors
    /// Returns [`GroupError::InvalidGroupName`] when the name is empty, longer than 96 bytes,
    /// or has a character outside `[A-Za-z0-9._/@-]` (a colon included).
    pub fn new(raw: &str) -> Result<Self, GroupError> {
        let bad = |reason| GroupError::InvalidGroupName {
            name: raw.to_owned(),
            reason,
        };
        if raw.is_empty() {
            return Err(bad("empty"));
        }
        if raw.len() > MAX_GROUP_NAME_BYTES {
            return Err(bad("longer than 96 bytes"));
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '@' | '-'))
        {
            return Err(bad("character outside [A-Za-z0-9._/@-]"));
        }
        Ok(Self(raw.to_owned()))
    }

    /// The name text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One `(kind, group)` common-cause pair.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommonCauseGroup {
    kind: CommonCauseKind,
    group: GroupName,
}

impl CommonCauseGroup {
    /// Creates a pair.
    #[must_use]
    pub fn new(kind: CommonCauseKind, group: GroupName) -> Self {
        Self { kind, group }
    }

    /// The kind.
    #[must_use]
    pub fn kind(&self) -> CommonCauseKind {
        self.kind
    }

    /// The group name.
    #[must_use]
    pub fn group(&self) -> &GroupName {
        &self.group
    }

    /// Parses a descriptor tag.
    ///
    /// Tags without the `common-cause:` prefix are phenomenon tags and give `Ok(None)`.
    ///
    /// # Errors
    /// Returns [`GroupError`] for a `common-cause:` tag with an unknown kind, a missing group,
    /// or an invalid group name (empty, overlong, a colon, a bad character).
    pub fn parse_tag(tag: &str) -> Result<Option<Self>, GroupError> {
        let Some(rest) = tag.strip_prefix(TAG_PREFIX) else {
            return Ok(None);
        };
        let Some((kind, group)) = rest.split_once(':') else {
            return Err(GroupError::MissingGroup {
                tag: tag.to_owned(),
            });
        };
        Ok(Some(Self {
            kind: kind.parse()?,
            group: GroupName::new(group)?,
        }))
    }
}

impl fmt::Display for CommonCauseGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{TAG_PREFIX}{}:{}",
            self.kind.as_str(),
            self.group.as_str()
        )
    }
}

/// How far a tag set may be believed. Only `Enrolled` and `OperatorConfigured` count for voting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TagTrust {
    /// Set at enrolment.
    Enrolled,
    /// Set by an operator.
    OperatorConfigured,
    /// Claimed by the device itself; ignored for independence.
    SelfAdvertised,
}

impl TagTrust {
    /// True when tags of this trust level count toward independence.
    #[must_use]
    pub const fn counts_for_voting(self) -> bool {
        matches!(self, Self::Enrolled | Self::OperatorConfigured)
    }
}

/// An item's common-cause tags with their trust level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTags {
    groups: Vec<CommonCauseGroup>,
    trust: TagTrust,
}

impl ItemTags {
    /// Wraps already parsed tags.
    #[must_use]
    pub fn new(groups: Vec<CommonCauseGroup>, trust: TagTrust) -> Self {
        Self { groups, trust }
    }

    /// An item with no tags.
    #[must_use]
    pub fn untagged() -> Self {
        Self {
            groups: Vec::new(),
            trust: TagTrust::SelfAdvertised,
        }
    }

    /// Parses raw descriptor tags, skipping phenomenon tags.
    ///
    /// # Errors
    /// Returns the first [`GroupError`] from a malformed `common-cause:` tag.
    pub fn parse<S: AsRef<str>>(tags: &[S], trust: TagTrust) -> Result<Self, GroupError> {
        let mut groups = Vec::new();
        for tag in tags {
            if let Some(group) = CommonCauseGroup::parse_tag(tag.as_ref())? {
                groups.push(group);
            }
        }
        Ok(Self { groups, trust })
    }

    /// The parsed common-cause pairs.
    #[must_use]
    pub fn groups(&self) -> &[CommonCauseGroup] {
        &self.groups
    }

    /// The trust level.
    #[must_use]
    pub fn trust(&self) -> TagTrust {
        self.trust
    }

    /// True when the item joins the shared untagged group.
    #[must_use]
    pub fn is_untagged(&self) -> bool {
        self.groups.is_empty() || !self.trust.counts_for_voting()
    }
}

/// A stable independence-group id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct GroupId(u32);

impl GroupId {
    /// The shared group of every untagged or untrusted-tag item.
    pub const UNTAGGED: Self = Self(u32::MAX);

    /// The raw id.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// True for the shared untagged group.
    #[must_use]
    pub const fn is_untagged(self) -> bool {
        self.0 == u32::MAX
    }
}

/// Independence groups for a list of items, by position.
///
/// A tagged group's id is the lowest item index in it, so ids do not depend on item order beyond
/// the order of the input slice. Untagged items all share [`GroupId::UNTAGGED`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndependenceGroups {
    ids: Vec<GroupId>,
}

impl IndependenceGroups {
    /// Groups `items` by shared trusted common-cause pairs (transitive).
    #[must_use]
    pub fn from_tags(items: &[ItemTags]) -> Self {
        Self::from_tags_linked(items, &[])
    }

    /// As [`Self::from_tags`], and also treats each `(a, b)` index pair in `links` as dependent
    /// (for example a pair of rigs demoted for correlated residuals). Out-of-range links are ignored.
    #[must_use]
    pub fn from_tags_linked(items: &[ItemTags], links: &[(usize, usize)]) -> Self {
        let n = items.len();
        let untagged_node = n;
        let mut sets = UnionFind::new(n + 1);
        let mut first_with: BTreeMap<&CommonCauseGroup, usize> = BTreeMap::new();
        for (index, item) in items.iter().enumerate() {
            if item.is_untagged() {
                sets.union(index, untagged_node);
                continue;
            }
            for pair in item.groups() {
                match first_with.get(pair) {
                    Some(&other) => sets.union(index, other),
                    None => {
                        first_with.insert(pair, index);
                    }
                }
            }
        }
        for &(a, b) in links {
            if a < n && b < n {
                sets.union(a, b);
            }
        }
        let untagged_root = sets.find(untagged_node);
        let mut lowest: BTreeMap<usize, usize> = BTreeMap::new();
        let roots: Vec<usize> = (0..n).map(|i| sets.find(i)).collect();
        for (index, &root) in roots.iter().enumerate() {
            lowest.entry(root).or_insert(index);
        }
        let ids = roots
            .iter()
            .map(|&root| {
                if root == untagged_root {
                    GroupId::UNTAGGED
                } else {
                    // Indices fit u32: a registry of 4 billion sensors is not a real input.
                    let index = lowest.get(&root).copied().unwrap_or(0);
                    GroupId(u32::try_from(index).unwrap_or(u32::MAX - 1))
                }
            })
            .collect();
        Self { ids }
    }

    /// The group id of every item, in input order.
    #[must_use]
    pub fn ids(&self) -> &[GroupId] {
        &self.ids
    }

    /// The group of item `index`, if it exists.
    #[must_use]
    pub fn group_of(&self, index: usize) -> Option<GroupId> {
        self.ids.get(index).copied()
    }

    /// How many distinct independence groups the items fall into.
    #[must_use]
    pub fn distinct_groups(&self) -> usize {
        let mut seen: Vec<GroupId> = self.ids.clone();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }

    /// How many distinct groups the items at `indices` fall into (out-of-range indices are skipped).
    #[must_use]
    pub fn distinct_groups_among(&self, indices: &[usize]) -> usize {
        let mut seen: Vec<GroupId> = indices.iter().filter_map(|&i| self.group_of(i)).collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }
}

/// Independence groups keyed by id (sensors or producers). Unknown keys are untagged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndependenceMap<K: Ord> {
    groups: BTreeMap<K, GroupId>,
}

impl<K: Ord> Default for IndependenceMap<K> {
    fn default() -> Self {
        Self {
            groups: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Clone> IndependenceMap<K> {
    /// Builds the map from keyed tag sets.
    #[must_use]
    pub fn from_items(items: &[(K, ItemTags)]) -> Self {
        Self::from_items_linked(items, &[])
    }

    /// As [`Self::from_items`], with `links` (index pairs into `items`) treated as dependent.
    #[must_use]
    pub fn from_items_linked(items: &[(K, ItemTags)], links: &[(usize, usize)]) -> Self {
        let tags: Vec<ItemTags> = items.iter().map(|(_, t)| t.clone()).collect();
        let groups = IndependenceGroups::from_tags_linked(&tags, links);
        let map = items
            .iter()
            .zip(groups.ids())
            .map(|((key, _), &id)| (key.clone(), id))
            .collect();
        Self { groups: map }
    }
}

impl<K: Ord> IndependenceMap<K> {
    /// The group of `key`; keys not in the map are in the untagged group.
    #[must_use]
    pub fn group_of(&self, key: &K) -> GroupId {
        self.groups.get(key).copied().unwrap_or(GroupId::UNTAGGED)
    }

    /// How many distinct groups the given keys fall into.
    #[must_use]
    pub fn distinct_groups_of<'a>(&self, keys: impl IntoIterator<Item = &'a K>) -> usize
    where
        K: 'a,
    {
        let mut seen: Vec<GroupId> = keys.into_iter().map(|k| self.group_of(k)).collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[ra.max(rb)] = ra.min(rb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tag_accepts_namespace() {
        let tag = CommonCauseGroup::parse_tag("common-cause:power:rail-7")
            .unwrap()
            .unwrap();
        assert_eq!(tag.kind(), CommonCauseKind::Power);
        assert_eq!(tag.group().as_str(), "rail-7");
        assert_eq!(tag.to_string(), "common-cause:power:rail-7");
    }

    #[test]
    fn parse_tag_rejects_bad_input() {
        assert!(matches!(
            CommonCauseGroup::parse_tag("common-cause:wibble:x"),
            Err(GroupError::UnknownKind { .. })
        ));
        assert!(matches!(
            CommonCauseGroup::parse_tag("common-cause:power:"),
            Err(GroupError::InvalidGroupName {
                reason: "empty",
                ..
            })
        ));
        assert!(matches!(
            CommonCauseGroup::parse_tag("common-cause:power"),
            Err(GroupError::MissingGroup { .. })
        ));
        assert!(matches!(
            CommonCauseGroup::parse_tag("common-cause:power:a:b"),
            Err(GroupError::InvalidGroupName { .. })
        ));
        let long = format!("common-cause:power:{}", "x".repeat(97));
        assert!(matches!(
            CommonCauseGroup::parse_tag(&long),
            Err(GroupError::InvalidGroupName { .. })
        ));
        let ok = format!("common-cause:power:{}", "x".repeat(96));
        assert!(CommonCauseGroup::parse_tag(&ok).unwrap().is_some());
    }

    #[test]
    fn phenomenon_tags_are_not_common_cause() {
        assert_eq!(CommonCauseGroup::parse_tag("temperature").unwrap(), None);
        assert_eq!(CommonCauseGroup::parse_tag("common-cause").unwrap(), None);
    }
}
