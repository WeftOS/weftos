//! The sealed redaction set (CN-21): keyed hashes and lengths only, each with its receipt time
//! and registration id, plus the CN-20 cleanup state (blob deletion targets and memory items
//! whose rewrite failed) and the owner notices recorded with their quarantine copies. Stored
//! encrypted under the owner-scoped key, so it survives a restart and holds no value.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keys::{hex, hmac_sha256};
use crate::reader::{Edit, PlaceholderKind};
use crate::sealed_cache as cache;
use crate::{Error, OwnerKey};

/// The matcher window: an entry leaves the set 24 h after its receipt (CN-21), unless a
/// deletion target, quarantine copy or failed memory rewrite for it is still pending (CN-20).
pub const MATCHER_WINDOW_SECS: u64 = 24 * 3600;
/// The CN-20 soft bound (tunable): retries end and the item or blob is quarantined 1 h after
/// the value's receipt.
pub const SOFT_BOUND_SECS: u64 = 3600;
/// The CN-20 hard cap (keep): the quarantine copy is deleted 24 h after the value's receipt.
pub const HARD_CAP_SECS: u64 = 24 * 3600;
/// First retry delay of the cleanup timers (tunable); doubles per failed attempt.
pub const RETRY_BASE_SECS: u64 = 60;
/// Longest retry delay of the cleanup timers (tunable).
pub const RETRY_MAX_SECS: u64 = 600;

/// The backoff after `attempts` failed attempts.
#[must_use]
pub fn retry_delay(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(16);
    (RETRY_BASE_SECS << shift).min(RETRY_MAX_SECS)
}

/// A value handed to a registration. Held in memory only, for the registration call.
#[derive(Clone, PartialEq, Eq)]
pub struct RegValue {
    /// The raw value.
    pub value: String,
    /// What it is.
    pub kind: PlaceholderKind,
}

impl std::fmt::Debug for RegValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegValue")
            .field("len", &self.value.len())
            .field("kind", &self.kind)
            .finish()
    }
}

/// One sealed-set entry: a keyed hash and a length, never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedEntry {
    /// HMAC-SHA-256 hex under the owner-scoped key.
    pub keyed_hash: String,
    /// Value length in bytes.
    pub len: u64,
    /// Receipt time (seconds), the CN-21 clock.
    pub receipt: u64,
    /// The registration that added it.
    pub registration: String,
    /// The placeholder kind.
    pub kind: PlaceholderKind,
    /// Keyed tag over the value's first bytes, which lets the matcher scan once instead of once
    /// per length. Absent in entries written before the tag existed (they take the slower
    /// scan until they expire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_tag: Option<u32>,
}

/// A CN-20 deletion target: the blob's locator, the registration id and the receipt time,
/// plus its timer state. No value, no text, no unkeyed hash of a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionTarget {
    /// The bot whose blob store holds it.
    pub bot: String,
    /// Content address.
    pub addr: String,
    /// Size in bytes.
    pub size: u64,
    /// The registration whose value it matched.
    pub registration: String,
    /// That value's receipt time.
    pub receipt: u64,
    /// The quarantine copy, once moved (1 h).
    pub quarantine_id: Option<String>,
    /// Whether the owner's one notice is recorded.
    pub notice_recorded: bool,
    /// Failed deletion attempts so far.
    #[serde(default)]
    pub attempts: u32,
    /// When the timer next retries.
    #[serde(default)]
    pub next_retry: u64,
}

/// A memory item whose CN-20 in-place rewrite has not yet succeeded (round 11b). Every memory
/// path skips the item meanwhile. No value and no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHold {
    /// The scope store.
    pub scope: String,
    /// The item id.
    pub item: String,
    /// The registration whose value it holds.
    pub registration: String,
    /// That value's receipt time.
    pub receipt: u64,
    /// Failed rewrite attempts so far.
    pub attempts: u32,
    /// When the timer next retries.
    pub next_retry: u64,
    /// The quarantine copy, once moved (1 h).
    pub quarantine_id: Option<String>,
    /// Whether the owner's one notice is recorded.
    pub notice_recorded: bool,
    /// The copy's deletion failed at the hard cap: the whole scope is withheld from reads.
    pub scope_withheld: bool,
}

/// What an owner notice reports. It holds no value and no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoticeKind {
    /// A side blob was quarantined by the blob-cleanup deadline.
    BlobQuarantined,
    /// A memory item was quarantined by the memory-rewrite deadline.
    MemoryItemQuarantined,
}

/// One owner notice, recorded with the quarantine copy it reports.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Notice {
    /// What happened.
    pub kind: NoticeKind,
    /// The quarantine copy's id.
    pub quarantine_id: String,
    /// When (seconds).
    pub at: u64,
}

/// The sealed set of one owner.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SealedSet {
    /// Entries.
    pub entries: Vec<SealedEntry>,
    /// Pending deletion targets.
    pub targets: Vec<DeletionTarget>,
    /// Memory items whose rewrite has not yet succeeded.
    #[serde(default)]
    pub memory_holds: Vec<MemoryHold>,
    /// Owner notices recorded, so a restart repeats none.
    pub notices: Vec<Notice>,
}

/// One match of a sealed entry in some bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Match {
    pub offset: u64,
    pub len: u64,
    pub registration: String,
    pub kind: PlaceholderKind,
}

/// For each decoded byte, the span of original bytes it came from.
type SpanMap = Vec<(usize, usize)>;

/// A percent-decoded view of some bytes and the span map back to the original.
pub(crate) type Decoded = (Vec<u8>, SpanMap);

/// Percent-decodes `bytes`, keeping for each decoded byte the span of original bytes it came
/// from. Returns `None` when nothing was encoded.
fn percent_decode(bytes: &[u8]) -> Option<Decoded> {
    fn hexval(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut map = Vec::with_capacity(bytes.len());
    let mut any = false;
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| Some(hexval(*bytes.get(i + 1)?)? * 16 + hexval(*bytes.get(i + 2)?)?))
            .flatten();
        if let Some(b) = decoded {
            out.push(b);
            map.push((i, i + 3));
            i += 3;
            any = true;
        } else {
            out.push(bytes[i]);
            map.push((i, i + 1));
            i += 1;
        }
    }
    any.then_some((out, map))
}

impl SealedSet {
    pub(crate) fn path(dir: &Path) -> PathBuf {
        dir.join("sealed-set.bin")
    }

    /// Loads the set; a missing file is an empty set. A load of a file whose identity (inode
    /// where there is one, modification time and length) is unchanged since the last load
    /// under the same key returns the decrypted set from memory; the file is replaced by
    /// rename on every save, so any change shows in that identity.
    pub(crate) fn load(dir: &Path, key: &OwnerKey) -> Result<Self, Error> {
        let p = Self::path(dir);
        let Ok(meta) = fs::metadata(&p) else {
            cache::forget(&p);
            return Ok(Self::default());
        };
        let stamp = cache::Stamp::of(&meta, key);
        if let Some(set) = cache::get(&p, &stamp) {
            return Ok(set);
        }
        let plain = key
            .open(&fs::read(&p)?)
            .map_err(|_| Error::SealedSetUnavailable)?;
        let set: Self = serde_json::from_slice(&plain).map_err(|_| Error::SealedSetUnavailable)?;
        cache::put(&p, stamp, &set);
        Ok(set)
    }

    /// Stores the set encrypted (temporary name, then rename).
    pub(crate) fn save(&self, dir: &Path, key: &OwnerKey) -> Result<(), Error> {
        let sealed = key.seal(&serde_json::to_vec(self)?)?;
        let tmp = dir.join("sealed-set.bin.tmp");
        crate::durable::write_synced_replace(&tmp, &Self::path(dir), &sealed)
    }

    /// Adds a registration's values (a value already present keeps its entry).
    pub(crate) fn add(
        &mut self,
        key: &OwnerKey,
        registration: &str,
        receipt: u64,
        values: &[RegValue],
    ) {
        let hk = key.hash_key();
        for v in values {
            let keyed_hash = hex(&hmac_sha256(&hk, v.value.as_bytes()));
            if self.entries.iter().any(|e| e.keyed_hash == keyed_hash) {
                continue;
            }
            self.entries.push(SealedEntry {
                keyed_hash,
                len: v.value.len() as u64,
                receipt,
                registration: registration.to_owned(),
                kind: v.kind,
                prefix_tag: crate::sealed_match::prefix_tag(&hk, v.value.as_bytes()),
            });
        }
    }

    /// Every occurrence of a sealed value in `bytes`, in the bytes as given and in their
    /// percent-decoded form (CN-21 round 5). A match in the decoded form is reported as the
    /// span of original bytes it decodes from. The scan is linear in the text (see
    /// `sealed_match`).
    pub(crate) fn find(&self, key: &OwnerKey, bytes: &[u8]) -> Vec<Match> {
        let decoded = percent_decode(bytes);
        crate::sealed_match::find(self, key, bytes, decoded.as_ref())
    }

    /// Replaces every sealed value in `text` by its placeholder (the redactor on a write path).
    pub(crate) fn redact(&self, key: &OwnerKey, field: &str, text: &str) -> Result<String, Error> {
        let edits: Vec<Edit> = self
            .find(key, text.as_bytes())
            .into_iter()
            .map(|m| m.into_edit(field))
            .collect();
        let refs: Vec<&Edit> = edits.iter().collect();
        crate::reader::apply_edits(text.as_bytes(), &refs)
            .ok_or(Error::RedactionFailed(field.to_owned()))
    }

    /// Whether a deletion target names this blob (then no path reads or re-adopts it).
    pub(crate) fn targeted(&self, addr: &str) -> bool {
        self.targets.iter().any(|t| t.addr == addr)
    }

    /// The receipt time of a registration's values.
    pub(crate) fn receipt_of(&self, registration: &str) -> Option<u64> {
        self.entries
            .iter()
            .filter(|e| e.registration == registration)
            .map(|e| e.receipt)
            .min()
    }

    /// Drops entries whose 24 h window has ended, unless a deletion target or memory hold for
    /// their registration is still pending (CN-20 round 11c).
    pub(crate) fn expire(&mut self, now: u64) -> usize {
        let pending: BTreeSet<&str> = self
            .targets
            .iter()
            .map(|t| t.registration.as_str())
            .chain(self.memory_holds.iter().map(|h| h.registration.as_str()))
            .collect();
        let before = self.entries.len();
        self.entries.retain(|e| {
            now < e.receipt.saturating_add(MATCHER_WINDOW_SECS)
                || pending.contains(e.registration.as_str())
        });
        before - self.entries.len()
    }

    /// Records an owner notice once per quarantine copy.
    pub(crate) fn record_notice(&mut self, kind: NoticeKind, quarantine_id: &str, at: u64) {
        if !self
            .notices
            .iter()
            .any(|n| n.quarantine_id == quarantine_id)
        {
            self.notices.push(Notice {
                kind,
                quarantine_id: quarantine_id.to_owned(),
                at,
            });
        }
    }
}

impl Match {
    pub(crate) fn into_edit(self, field: &str) -> Edit {
        Edit {
            field: field.to_owned(),
            offset: self.offset,
            len: self.len,
            placeholder: self.kind,
            registration: self.registration,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_with(key: &OwnerKey, value: &str) -> SealedSet {
        let mut s = SealedSet::default();
        s.add(
            key,
            "reg-1",
            10,
            &[RegValue {
                value: value.into(),
                kind: PlaceholderKind::Code,
            }],
        );
        s
    }

    #[test]
    fn cn_21_percent_encoded_value_is_found_at_its_encoded_span() {
        let key = OwnerKey::generate();
        let set = set_with(&key, "ab+/=cd12");
        let text = "see x%61b%2B%2F%3Dcd12. and ab+/=cd12";
        let got = set.redact(&key, "text", text).expect("redacts");
        assert_eq!(
            got, "see x[sign-in code removed]. and [sign-in code removed]",
            "{got}"
        );
    }

    #[test]
    fn cn_21_value_found_whatever_surrounds_it() {
        let key = OwnerKey::generate();
        let set = set_with(&key, "Zq9Zq9Zq9");
        for text in ["xZq9Zq9Zq9y", "Zq9Zq9Zq9.", "-Zq9Zq9Zq9-"] {
            let got = set.redact(&key, "text", text).expect("redacts");
            assert!(!got.contains("Zq9Zq9Zq9"), "{text} -> {got}");
        }
    }

    /// The sealed set's bytes are synced before the rename (review 2026-12-11, Must-fix 2).
    #[test]
    fn save_syncs_the_file_before_the_rename() {
        let key = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        let before = crate::durable::file_syncs();
        set_with(&key, "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save");
        assert_eq!(crate::durable::file_syncs(), before + 1);
        let loaded = SealedSet::load(dir.path(), &key).expect("load");
        let got = loaded.redact(&key, "text", "xZq9Zq9Zq9y").expect("redacts");
        assert!(!got.contains("Zq9Zq9Zq9"), "{got}");
    }

    /// Many distinct lengths, and prefixes shorter than the tag window, all match in one scan.
    #[test]
    fn find_matches_values_of_every_length_in_one_pass() {
        let key = OwnerKey::generate();
        let mut set = SealedSet::default();
        let values: Vec<String> = (1..=24).map(|n| format!("Q{}", "z7".repeat(n))).collect();
        let regs: Vec<RegValue> = values
            .iter()
            .map(|v| RegValue {
                value: v.clone(),
                kind: PlaceholderKind::Code,
            })
            .collect();
        set.add(&key, "reg-many", 10, &regs);
        set.add(
            &key,
            "reg-short",
            10,
            &[RegValue {
                value: "x9".into(),
                kind: PlaceholderKind::Code,
            }],
        );
        let text = format!("a {} b {} c x9 d", values[0], values[23]);
        let got = set.redact(&key, "text", &text).expect("redacts");
        assert!(values.iter().all(|v| !got.contains(v.as_str())), "{got}");
        assert!(!got.contains("x9"), "{got}");
    }

    /// A tag hit alone is not a match: the full keyed hash must agree.
    /// Planted defect: a tag hit is reported without the full-hash check.
    #[test]
    fn a_shared_prefix_is_not_a_match() {
        let key = OwnerKey::generate();
        let set = set_with(&key, "Zq9Zq9Zq9");
        let text = "Zq9Zq9Zq8 and Zq9Zq9Zq and Zq9Z";
        assert_eq!(set.redact(&key, "text", text).expect("redacts"), text);
    }

    /// An entry written before the tag existed (no tag, and none in its stored form) is still
    /// matched, as is its percent-encoded form.
    /// Planted defect: untagged entries are skipped.
    #[test]
    fn an_entry_without_a_tag_is_still_found() {
        let key = OwnerKey::generate();
        let mut set = set_with(&key, "ab+/=cd12");
        set.entries[0].prefix_tag = None;
        let stored = serde_json::to_string(&set).expect("json");
        assert!(!stored.contains("prefix_tag"), "{stored}");
        let old: SealedSet = serde_json::from_str(&stored).expect("old form loads");
        let text = "x%61b%2B%2F%3Dcd12 and ab+/=cd12";
        let got = old.redact(&key, "text", text).expect("redacts");
        assert!(!got.contains("cd12"), "{got}");
    }

    /// The tag is keyed: two owners' tags for the same value differ, and the stored form holds
    /// no part of the value.
    #[test]
    fn the_tag_is_keyed_and_holds_no_value() {
        let (a, b) = (OwnerKey::generate(), OwnerKey::generate());
        let sa = set_with(&a, "Zq9Zq9Zq9");
        let sb = set_with(&b, "Zq9Zq9Zq9");
        assert_ne!(sa.entries[0].prefix_tag, sb.entries[0].prefix_tag);
        let stored = serde_json::to_string(&sa).expect("json");
        assert!(!stored.contains("Zq9"), "{stored}");
    }

    #[test]
    fn retry_delay_doubles_and_is_capped() {
        assert_eq!(retry_delay(1), 60);
        assert_eq!(retry_delay(2), 120);
        assert_eq!(retry_delay(4), 480);
        assert_eq!(retry_delay(5), 600);
        assert_eq!(retry_delay(40), 600);
    }
}
