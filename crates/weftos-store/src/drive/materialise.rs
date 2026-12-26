//! Materialise a prefix into a local tree, and refresh it (`sync_down`).
//!
//! First fill and refresh are the same algorithm: list the prefix, fetch only objects whose etag
//! or size differs from the index, place them from the CAS, and apply remote deletes. A remote
//! change over a locally modified file is a conflict, not an overwrite.

use std::path::Path;

use super::cas::Cas;
use super::down::apply_remote;
use super::index::{Index, lock_drive, mtime_ns};
use super::mounts::Mounts;
use super::seen::{self, Seen};
use super::tmp::{Live, remove_stale};
use super::{DRIVE_DIR, DriveError, Options, Result, Skipped, TMP_PREFIX, doubt, norm_prefix};
use crate::backend::ObjectAttrs;
use crate::backend::ObjectBackend;

#[derive(Debug, Default, Clone)]
pub struct DownReport {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    /// The subset of `updated` where only the execute attribute changed on the store (same bytes);
    /// the local file's mode was changed in place.
    pub mode_updated: Vec<String>,
    /// Remote deletes applied to unmodified local files.
    pub removed: Vec<String>,
    /// Conflicts recorded by this run.
    pub conflicts: Vec<String>,
    /// Paths already in conflict from an earlier run, left alone.
    pub open_conflicts: usize,
    pub unchanged: usize,
    /// New or changed on the store and not written here, because this drive's selection leaves
    /// them out. Never counted in `unchanged`.
    pub not_placed: Vec<String>,
    /// Objects downloaded (GETs).
    pub fetched: usize,
    pub bytes_fetched: u64,
    pub skipped: Vec<Skipped>,
    /// Stale `.drive.tmp.*` files (older than `Options::stale_tmp_age`) removed at open.
    pub stale_tmp_removed: usize,
}

impl DownReport {
    /// Transfers finish in any order: report every list in path order.
    pub(crate) fn sort(&mut self) {
        for list in [&mut self.created, &mut self.updated, &mut self.mode_updated, &mut self.removed, &mut self.conflicts, &mut self.not_placed] {
            list.sort_unstable();
        }
        self.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    }
}

/// Bind `dest` to `(bucket, prefix)` and bring it up to date. Safe to run again: the second run is
/// a refresh that fetches only what changed.
pub fn materialise<B: ObjectBackend + ?Sized>(backend: &B, bucket: &str, prefix: &str, dest: &Path) -> Result<DownReport> {
    materialise_with(backend, bucket, prefix, dest, &Options::default())
}

pub fn materialise_with<B: ObjectBackend + ?Sized>(
    backend: &B,
    bucket: &str,
    prefix: &str,
    dest: &Path,
    opts: &Options,
) -> Result<DownReport> {
    if bucket.is_empty() {
        return Err(DriveError::Invalid("empty bucket".into()));
    }
    let prefix = norm_prefix(prefix);
    std::fs::create_dir_all(dest.join(DRIVE_DIR))?;
    let _lock = lock_drive(dest)?;
    let mut index = match Index::load(dest)? {
        Some(ix) if ix.bucket == bucket && ix.prefix == prefix => ix,
        Some(ix) => {
            return Err(DriveError::Invalid(format!(
                "{} is already bound to {}/{}, not {bucket}/{prefix}",
                dest.display(),
                ix.bucket,
                ix.prefix
            )));
        }
        None => Index::new(bucket, &prefix, opts.device.as_deref()),
    };
    run_down(backend, dest, &mut index, opts)
}

/// Apply remote changes to an existing drive.
pub fn sync_down<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path) -> Result<DownReport> {
    sync_down_with(backend, dest, &Options::default())
}

pub fn sync_down_with<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path, opts: &Options) -> Result<DownReport> {
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?.ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    run_down(backend, dest, &mut index, opts)
}

pub(crate) fn run_down<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path, index: &mut Index, opts: &Options) -> Result<DownReport> {
    doubt::recover(dest, index)?;
    let mounts = Mounts::settle(dest, index);
    let now = opts.now.unwrap_or_else(std::time::SystemTime::now);
    let removed = remove_stale(dest, opts.stale_tmp_age, now, |dir| mounts.enters(dir), |dir| mounts.may_remove_in(dir));
    let mut rep = DownReport { stale_tmp_removed: removed, ..Default::default() };
    let r = apply_remote(backend, dest, index, opts, &mounts, &mut rep);
    rep.sort();
    // The index is saved even when a fetch failed halfway: what was placed is recorded.
    let saved = doubt::stop_here()
        .and_then(|()| index.save(dest))
        .and_then(|()| doubt::recover(dest, index));
    r?;
    saved?;
    Ok(rep)
}

/// Place a blob at `rel` through a temp file in the same directory, as the file or (when `attrs`
/// says so) as the link whose target the blob holds. `executable` makes the file 0755 (the CAS
/// blob is shared by every path with these bytes, so the mode is set on the clone).
///
/// `seen` is what the caller looked at there (`None`: nothing). If that changed, nothing is placed.
pub(crate) fn place_file(dest: &Path, cas: &Cas, rel: &str, hash: &str, attrs: ObjectAttrs, mounts: &Mounts, seen: Option<Seen>) -> Result<(u64, u64)> {
    let changed = || DriveError::Invalid(format!("{rel}: changed while it was being placed"));
    let held = || DriveError::Invalid(format!("{rel}: under a mount point"));
    if mounts.holding_now(rel) {
        return Err(held());
    }
    let target = crate::share::join_under(dest, rel).map_err(|e| DriveError::Invalid(e.to_string()))?;
    if attrs.symlink {
        let link = std::fs::read(cas.blob(hash)?)?;
        if !seen::unchanged(&target, seen) {
            return Err(changed());
        }
        super::links::place_link(&target, &link)?;
        let md = std::fs::symlink_metadata(&target)?;
        return Ok((md.len(), mtime_ns(&md)));
    }
    let dir = target.parent().ok_or_else(|| DriveError::Io(format!("{rel}: no parent")))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{TMP_PREFIX}{}", ulid::Ulid::new()));
    let _live = Live::new(&tmp);
    let res = cas.clone_to(hash, &tmp).and_then(|()| {
        if attrs.executable {
            crate::fsmode::make_executable(&tmp)?;
        }
        // The copy takes time: a mount may have appeared over the folder.
        if mounts.holding_now(rel) {
            return Err(held());
        }
        if !seen::unchanged(&target, seen) {
            return Err(changed());
        }
        std::fs::rename(&tmp, &target).map_err(Into::into)
    });
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res?;
    let md = std::fs::metadata(&target)?;
    Ok((md.len(), mtime_ns(&md)))
}
