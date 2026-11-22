//! Independence groups: union-find over shared common-cause pairs, by position and by key.
//!
//! The numeric [`GroupId`] is internal and positional (the lowest item index of the group), so it
//! is **not** a stable identifier across runs. Anything persisted uses the canonical
//! [`GroupLabel`] instead: the smallest `kind:group` tag text in the group, or `"untagged"`.

use std::collections::BTreeMap;

use crate::group::{CommonCauseGroup, ItemTags};

/// A canonical, stable name for an independence group, safe to persist.
///
/// For a tagged group it is the smallest `kind:group` text (for example `board:b1`) among the
/// trusted tags of its members; for the shared fail-safe group it is `untagged`. Registering or
/// removing other items never changes the label of a group that keeps its tags.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct GroupLabel(String);

impl GroupLabel {
    /// The label of the shared untagged group.
    pub const UNTAGGED: &'static str = "untagged";

    /// Wraps label text.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The label of the shared untagged group.
    #[must_use]
    pub fn untagged() -> Self {
        Self(Self::UNTAGGED.to_owned())
    }

    /// The label text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl core::fmt::Display for GroupLabel {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// An independence-group id for in-process comparison. It is positional (the lowest item index
/// of the group), so it shifts when items are added; persist [`GroupLabel`] instead.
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
    labels: Vec<GroupLabel>,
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
        let mut smallest: BTreeMap<usize, String> = BTreeMap::new();
        for (index, item) in items.iter().enumerate() {
            if item.is_untagged() {
                continue;
            }
            for pair in item.groups() {
                let text = format!("{}:{}", pair.kind().as_str(), pair.group().as_str());
                let slot = smallest.entry(roots[index]).or_insert_with(|| text.clone());
                if text < *slot {
                    *slot = text;
                }
            }
        }
        let labels = roots
            .iter()
            .map(|&root| {
                if root == untagged_root {
                    GroupLabel::untagged()
                } else {
                    smallest
                        .get(&root)
                        .map_or_else(|| GroupLabel::new("linked"), |t| GroupLabel::new(t.clone()))
                }
            })
            .collect();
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
        Self { ids, labels }
    }

    /// The group id of every item, in input order.
    #[must_use]
    pub fn ids(&self) -> &[GroupId] {
        &self.ids
    }

    /// The canonical label of every item's group, in input order.
    #[must_use]
    pub fn labels(&self) -> &[GroupLabel] {
        &self.labels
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
    labels: BTreeMap<K, GroupLabel>,
}

impl<K: Ord> Default for IndependenceMap<K> {
    fn default() -> Self {
        Self {
            groups: BTreeMap::new(),
            labels: BTreeMap::new(),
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
        let labels = items
            .iter()
            .zip(groups.labels())
            .map(|((key, _), label)| (key.clone(), label.clone()))
            .collect();
        Self {
            groups: map,
            labels,
        }
    }
}

impl<K: Ord> IndependenceMap<K> {
    /// The group of `key`; keys not in the map are in the untagged group.
    #[must_use]
    pub fn group_of(&self, key: &K) -> GroupId {
        self.groups.get(key).copied().unwrap_or(GroupId::UNTAGGED)
    }

    /// The canonical, persistable label of `key`'s group; keys not in the map are `untagged`.
    #[must_use]
    pub fn label_of(&self, key: &K) -> GroupLabel {
        self.labels
            .get(key)
            .cloned()
            .unwrap_or_else(GroupLabel::untagged)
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
