//! The sealed-set matcher, linear in the text.
//!
//! Each entry carries a keyed 32-bit tag over the first few bytes of its value (at most
//! [`PREFIX_MAX`]). A scan keyed-hashes one short window per position and prefix length, looks
//! the tag up, and only on a tag hit computes the full keyed hash of the entry's length. The
//! cost is `O(text)` and no longer grows with the number of distinct sealed lengths.
//! Entries written before the tag existed have none; they take the old per-length scan until
//! they leave the set (24 h, CN-21).
//!
//! This is a plain filter-then-verify scan: no rolling hash and no multi-pattern automaton,
//! so no new dependency. The tag is keyed (HMAC under the owner-scoped key) and the set is
//! stored encrypted, so it reveals no more than the keyed hash does.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::OwnerKey;
use crate::keys::{hex, hmac_sha256};
use crate::sealed::{Decoded, Match, SealedEntry, SealedSet};

/// Longest value prefix a tag covers.
pub(crate) const PREFIX_MAX: usize = 4;

/// The tag of a value's prefix: the first 4 bytes of a domain-separated HMAC, or `None` for an
/// empty value.
pub(crate) fn prefix_tag(hk: &[u8; 32], value: &[u8]) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    Some(tag_of(hk, &value[..value.len().min(PREFIX_MAX)]))
}

fn tag_of(hk: &[u8; 32], prefix: &[u8]) -> u32 {
    let mut msg = Vec::with_capacity(prefix.len() + 7);
    msg.extend_from_slice(b"prefix\0");
    msg.extend_from_slice(prefix);
    let mac = hmac_sha256(hk, &msg);
    u32::from_be_bytes([mac[0], mac[1], mac[2], mac[3]])
}

/// Entries of one prefix length, by tag.
type ByTag<'a> = HashMap<u32, Vec<&'a SealedEntry>>;

struct Index<'a> {
    tagged: BTreeMap<usize, ByTag<'a>>,
    untagged: BTreeMap<u64, BTreeMap<&'a str, &'a SealedEntry>>,
}

impl<'a> Index<'a> {
    fn build(set: &'a SealedSet) -> Self {
        let mut tagged: BTreeMap<usize, ByTag<'a>> = BTreeMap::new();
        let mut untagged: BTreeMap<u64, BTreeMap<&str, &SealedEntry>> = BTreeMap::new();
        for e in &set.entries {
            let Ok(n) = usize::try_from(e.len) else {
                continue;
            };
            if n == 0 {
                continue;
            }
            match e.prefix_tag {
                Some(t) => tagged
                    .entry(n.min(PREFIX_MAX))
                    .or_default()
                    .entry(t)
                    .or_default()
                    .push(e),
                None => {
                    untagged
                        .entry(e.len)
                        .or_default()
                        .insert(e.keyed_hash.as_str(), e);
                }
            }
        }
        Self { tagged, untagged }
    }

    fn scan(
        &self,
        hk: &[u8; 32],
        hay: &[u8],
        span: &dyn Fn(usize, usize) -> (usize, usize),
        out: &mut BTreeSet<Match>,
    ) {
        let mut hit = |e: &SealedEntry, i: usize, n: usize| {
            let (s, end) = span(i, n);
            out.insert(Match {
                offset: s as u64,
                len: (end - s) as u64,
                registration: e.registration.clone(),
                kind: e.kind,
            });
        };
        for (&p, by_tag) in &self.tagged {
            for i in 0..hay.len().saturating_sub(p - 1) {
                let Some(cands) = by_tag.get(&tag_of(hk, &hay[i..i + p])) else {
                    continue;
                };
                for e in cands {
                    let n = e.len as usize;
                    if i + n <= hay.len() && hex(&hmac_sha256(hk, &hay[i..i + n])) == e.keyed_hash {
                        hit(e, i, n);
                    }
                }
            }
        }
        for (len, hashes) in &self.untagged {
            let Ok(n) = usize::try_from(*len) else {
                continue;
            };
            if n > hay.len() {
                continue;
            }
            for (i, w) in hay.windows(n).enumerate() {
                if let Some(e) = hashes.get(hex(&hmac_sha256(hk, w)).as_str()) {
                    hit(e, i, n);
                }
            }
        }
    }
}

/// Every occurrence of a sealed value in `bytes`, in the bytes as given and in their
/// percent-decoded form (CN-21 round 5).
pub(crate) fn find(
    set: &SealedSet,
    key: &OwnerKey,
    bytes: &[u8],
    decoded: Option<&Decoded>,
) -> Vec<Match> {
    if set.entries.is_empty() {
        return Vec::new();
    }
    let hk = key.hash_key();
    let index = Index::build(set);
    let mut out = BTreeSet::new();
    index.scan(&hk, bytes, &|i, n| (i, i + n), &mut out);
    if let Some((dec, map)) = decoded {
        index.scan(&hk, dec, &|i, n| (map[i].0, map[i + n - 1].1), &mut out);
    }
    out.into_iter().collect()
}
