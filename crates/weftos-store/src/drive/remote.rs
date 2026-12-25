//! The remote side: a validated listing of the prefix, delete markers, and fetch into the CAS.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::cas::{Cas, valid_hash};
use super::{Result, Rules, SkipWhy, Skipped, TOMBSTONE_DIR, now_ms};
use crate::backend::{ObjectAttrs, BackendError, ObjectBackend, ObjectMeta};
use crate::share::Limits;

pub(crate) struct Listing {
    /// Accepted objects by path relative to the prefix.
    pub objects: BTreeMap<String, ObjectMeta>,
    /// The store's modification stamp for each accepted object (empty when the backend has none).
    pub stamps: BTreeMap<String, String>,
    /// Every relative path the store has, accepted or not. A path missing here is deleted.
    pub seen: BTreeSet<String>,
    pub skipped: Vec<Skipped>,
    /// Looked up key by key ([`super::bykey`]): there are no stamps, and every object here may have
    /// new attributes.
    pub looked_up: bool,
}

/// The daemon's control area of a bucket: never part of a drive (writes there are denied by the
/// policy in `policy.rs`; reads would only mirror registry state into a working tree).
fn control_area(bucket: &str, rel: &str) -> bool {
    bucket.starts_with("p-") && rel.starts_with("worktrees/")
}

pub(crate) fn list<B: ObjectBackend + ?Sized>(b: &B, bucket: &str, prefix: &str, limits: &Limits, rules: &Rules) -> Result<Listing> {
    let mut metas = b.list_stamped(bucket, prefix)?;
    metas.sort_by(|x, y| x.0.key.cmp(&y.0.key));
    let mut out = Accepting::new(bucket, limits, rules);
    for (m, stamp) in metas {
        let Some(rel) = m.key.strip_prefix(prefix).filter(|r| !r.is_empty()) else { continue };
        let rel = rel.to_owned();
        out.offer(&rel, m, stamp);
    }
    Ok(out.listing)
}

/// Builds a [`Listing`] from objects offered in key order, whether they came from a list of the
/// prefix or were looked up one by one.
pub(crate) struct Accepting<'a> {
    bucket: &'a str,
    limits: &'a Limits,
    rules: &'a Rules,
    lower: BTreeSet<String>,
    total: u64,
    pub listing: Listing,
}

impl<'a> Accepting<'a> {
    pub(crate) fn new(bucket: &'a str, limits: &'a Limits, rules: &'a Rules) -> Self {
        let listing = Listing { objects: BTreeMap::new(), stamps: BTreeMap::new(), seen: BTreeSet::new(), skipped: Vec::new(), looked_up: false };
        Self { bucket, limits, rules, lower: BTreeSet::new(), total: 0, listing }
    }

    pub(crate) fn offer(&mut self, rel: &str, m: ObjectMeta, stamp: String) {
        let out = &mut self.listing;
        if matches!(rel.split('/').next(), Some(TOMBSTONE_DIR)) {
            return;
        }
        out.seen.insert(rel.to_owned());
        if control_area(self.bucket, rel) {
            out.skipped.push(Skipped::new(rel, SkipWhy::Reserved));
            return;
        }
        // Some S3 clients write an empty `dir/` object to stand for a folder. It is not a file.
        if m.size == 0 && rel.ends_with('/') {
            out.skipped.push(Skipped::new(rel, SkipWhy::NotAFile));
            return;
        }
        if let Err(why) = self.rules.check(rel) {
            out.skipped.push(Skipped::new(rel, why));
            return;
        }
        if m.size > self.limits.max_file {
            out.skipped.push(Skipped::new(rel, SkipWhy::TooLarge));
            return;
        }
        // APFS and NTFS are case-insensitive by default: two keys that differ only by case would
        // be one file. Keep the first, report the rest.
        if !self.lower.insert(rel.to_lowercase()) {
            out.skipped.push(Skipped::new(rel, SkipWhy::CaseCollision));
            return;
        }
        if out.objects.len() >= self.limits.max_files || self.total.saturating_add(m.size) > self.limits.max_total {
            self.lower.remove(&rel.to_lowercase());
            out.skipped.push(Skipped::new(rel, SkipWhy::OverBudget));
            return;
        }
        self.total = self.total.saturating_add(m.size);
        out.stamps.insert(rel.to_owned(), stamp);
        out.objects.insert(rel.to_owned(), m);
    }
}

/// Whether the object is executable (its attribute); a key that is gone reads as not executable.
/// One HEAD: callers use it only where the answer is needed (placing, a conflict, a stamp that moved).
pub(crate) fn attrs_of<B: ObjectBackend + ?Sized>(b: &B, bucket: &str, key: &str) -> Result<ObjectAttrs> {
    match b.attrs(bucket, key) {
        Ok(a) => Ok(a),
        Err(BackendError::NoObject(_)) => Ok(ObjectAttrs::default()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn tombstone_key(prefix: &str, rel: &str) -> String {
    format!("{prefix}{TOMBSTONE_DIR}/{rel}")
}

pub(crate) fn write_tombstone<B: ObjectBackend + ?Sized>(
    b: &B,
    bucket: &str,
    prefix: &str,
    rel: &str,
    device: &str,
    deleted_etag: &str,
) -> Result<()> {
    let ts = now_ms();
    let body = serde_json::json!({"device": device, "ts_ms": ts, "etag": deleted_etag}).to_string();
    let key = tombstone_key(prefix, rel);
    // Create-only first: a tombstone that is already there is never overwritten blind.
    match b.put(bucket, &key, body.as_bytes(), true) {
        Ok(_) => return Ok(()),
        Err(BackendError::Exists(_)) => {}
        // A store made of files cannot hold the marker of `x/y` while an older one of `x` stands:
        // the older one goes, and the put is tried once more.
        Err(e) => {
            let mut cleared = false;
            for (end, _) in rel.match_indices('/') {
                cleared |= b.delete(bucket, &tombstone_key(prefix, &rel[..end])).is_ok();
            }
            return match cleared {
                true => b.put(bucket, &key, body.as_bytes(), true).map(drop).map_err(Into::into),
                false => Err(e.into()),
            };
        }
    }
    // One is there. A newer one (this writer is stale, e.g. a skewed clock) or one for the same
    // deleted version stays. An older one is replaced only if still the version we looked at.
    let (Ok(cur), Some(old)) = (b.head(bucket, &key), read_tombstone(b, bucket, prefix, rel)) else { return Ok(()) };
    let newer = old["ts_ms"].as_u64().is_some_and(|t| t > ts);
    if newer || old["etag"].as_str() == Some(deleted_etag) {
        return Ok(());
    }
    match b.put_if_match(bucket, &key, body.as_bytes(), &cur.etag) {
        Ok(_) | Err(BackendError::Stale(_) | BackendError::NoObject(_) | BackendError::Unsupported(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Revive: the key is written again, so its marker goes.
pub(crate) fn clear_tombstone<B: ObjectBackend + ?Sized>(b: &B, bucket: &str, prefix: &str, rel: &str) -> Result<()> {
    match b.delete(bucket, &tombstone_key(prefix, rel)) {
        Ok(()) | Err(BackendError::NoObject(_)) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn read_tombstone<B: ObjectBackend + ?Sized>(b: &B, bucket: &str, prefix: &str, rel: &str) -> Option<serde_json::Value> {
    let d = b.get(bucket, &tombstone_key(prefix, rel)).ok()?;
    serde_json::from_slice(&d).ok()
}

/// Make the object's bytes present in the CAS and return their hash. Returns the number of bytes
/// downloaded (0 when the CAS already had them). `known` maps an etag to a hash this device has
/// already seen for it, so identical objects are fetched once.
pub(crate) fn fetch_to_cas<B: ObjectBackend + ?Sized>(
    b: &B,
    bucket: &str,
    meta: &ObjectMeta,
    cas: &Cas,
    known: &HashMap<String, String>,
) -> Result<(String, u64)> {
    let key = meta.key.as_str();
    if let Some(h) = known.get(&meta.etag).filter(|h| cas.has(h)) {
        return Ok((h.clone(), 0));
    }
    if valid_hash(&meta.etag) && cas.has(&meta.etag) {
        return Ok((meta.etag.clone(), 0));
    }
    if let Some(h) = cas.recall(bucket, key, &meta.etag, meta.size) {
        return Ok((h, 0));
    }
    let (hash, len) = cas.fetch(b, bucket, meta)?;
    // Record the pair only if the store still reports that etag: the object may have been
    // rewritten between the listing and the GET.
    if cas.is_shared() && b.head(bucket, key).is_ok_and(|now| now.etag == meta.etag) {
        cas.remember(bucket, key, &meta.etag, meta.size, &hash)?;
    }
    Ok((hash, len))
}
