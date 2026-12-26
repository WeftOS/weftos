//! Push local changes to the prefix.
//!
//! Create: a create-only put (`if_none_match`), so a concurrent remote create is never overwritten.
//! Modify: the remote etag must still be the one this file last synced against, else conflict.
//! Delete: the remote object goes and a delete marker is written (ADR-126 section 4 style), unless
//! the remote changed since, which is a conflict.
//!
//! Modify and Delete send the etag with the write (`put_if_match`, `delete_if_match`) when the
//! backend supports it, so a writer that lands in between is refused (412) and becomes a conflict.
//! A backend that answers `Unsupported`, or ignores `If-Match`, gets the older head-then-write,
//! which is not atomic: a writer that lands inside that window wins silently. The report counts
//! which path each write took. The create path has no window either way.
//!
//! [`Options::jobs`](super::Options) changes are in flight at once; the calling thread records
//! each result. A file is never held whole in memory.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use super::gc::{GcReport, collect_tombstones};
use super::index::{Index, Placement, lock_drive};
use super::push::{Job, apply, work};
use super::scan::{Change, ChangeKind, held_by_store_file};
use super::scan_paths::{Dirty, scan_dirty};
use super::mounts::Mounts;
use super::xfer::{Checkpoint, run_jobs};
use super::{DriveError, Filter, Options, Result, SkipWhy, Skipped, alias, doubt};
use crate::backend::ObjectBackend;

#[derive(Debug, Default, Clone)]
pub struct UpReport {
    pub put: Vec<String>,
    /// Remote objects deleted for local deletes.
    pub deleted: Vec<String>,
    /// Store objects left where they were because their files were never hydrated, under a
    /// directory that no longer exists locally (renamed or removed). Nothing moved or deleted them.
    pub virtual_left: Vec<String>,
    /// Conflicts recorded by this run.
    pub conflicts: Vec<String>,
    /// Paths already in conflict, left alone.
    pub open_conflicts: usize,
    pub bytes_put: u64,
    /// Modifies and deletes that went out as a conditional write (etag checked by the store).
    pub conditional: usize,
    /// Modifies and deletes that used head-then-write because the backend has no conditional write.
    pub head_then_write: usize,
    pub skipped: Vec<Skipped>,
    /// Set when `Options::collect_tombstones` is on and the push succeeded.
    pub gc: Option<GcReport>,
    /// A failed collection never fails the sync; its error lands here.
    pub gc_error: Option<String>,
}

impl UpReport {
    /// Transfers finish in any order: report every list in path order.
    fn sort(&mut self) {
        for list in [&mut self.put, &mut self.deleted, &mut self.virtual_left, &mut self.conflicts] {
            list.sort_unstable();
        }
        self.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    }
}

pub fn sync_up<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path) -> Result<UpReport> {
    sync_up_with(backend, dest, &Options::default())
}

pub fn sync_up_with<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path, opts: &Options) -> Result<UpReport> {
    run_planned(backend, dest, opts, &Dirty::Tree, &mut |_, _| Ok(()))?.0
}

/// [`sync_up_with`] that looks only at `dirty`: the paths a watcher named, and what is under them.
/// The tree is not scanned, so a change that is not named stays unsent until a whole scan.
pub fn sync_up_paths<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path, dirty: &Dirty, opts: &Options) -> Result<UpReport> {
    run_planned(backend, dest, opts, dirty, &mut |_, _| Ok(()))?.0
}

/// Told of the changes a run found, with the index as it was, before anything is sent.
pub(crate) type Planned<'a> = dyn FnMut(&Index, &[Change]) -> Result<()> + 'a;

/// A push, and the index it left. The outer error means nothing was tried; the inner one is a run
/// that failed part way, with what it did send recorded in the index.
pub(crate) fn run_planned<B: ObjectBackend + ?Sized>(backend: &B, dest: &Path, opts: &Options, dirty: &Dirty, planned: &mut Planned<'_>) -> Result<(Result<UpReport>, Index)> {
    if opts.read_only {
        return Err(DriveError::ReadOnly(dest.display().to_string()));
    }
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?.ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    doubt::recover(dest, &mut index)?;
    let mut rep = UpReport::default();
    let dirty = dirty.clone().widened();
    // A look at named paths that found nothing leaves the index alone: writing it costs the tree.
    let mut idle = false;
    // The deletes the store was asked for and did not refuse.
    let asked = Mutex::new(BTreeSet::new());
    let r = up(backend, dest, &mut index, opts, &dirty, planned, &asked, &mut idle, &mut rep);
    rep.sort();
    if r.is_ok() && opts.collect_tombstones {
        match collect_tombstones(backend, &index.bucket, &index.prefix, opts, super::now_ms()) {
            Ok(g) => rep.gc = Some(g),
            Err(e) => rep.gc_error = Some(e.to_string()),
        }
    }
    // Only a saved index can say which deletes were recorded.
    let saved = doubt::stop_here().and_then(|()| if idle { Ok(()) } else { index.save(dest) });
    let asked = asked.into_inner().expect("drive deletes lock poisoned");
    let saved = saved.and_then(|()| doubt::finish(dest, &mut index, &asked));
    Ok((r.and(saved).map(|()| rep), index))
}

/// Two tracked names can be one file here: two store keys with the same bytes, which differ only
/// in Unicode form. It is listed under one of them, and the other is not thereby deleted.
fn keep_stood_for(dest: &Path, index: &Index, changes: &mut Vec<Change>) -> Result<()> {
    let going: BTreeSet<&str> = changes.iter().filter(|c| c.kind == ChangeKind::Delete).map(|c| c.path.as_str()).collect();
    let staying = index.entries.iter().filter(|(k, e)| e.placement != Placement::Virtual && !going.contains(k.as_str()));
    let stood_for = alias::find(dest, going.iter().copied(), staying.map(|(k, _)| k.as_str()))?;
    changes.retain(|c| c.kind != ChangeKind::Delete || !stood_for.contains_key(&c.path));
    Ok(())
}

/// The virtual entries under a directory that held a deleted file and is now gone.
fn virtual_left(dest: &Path, index: &Index, changes: &[Change]) -> Vec<String> {
    let gone: BTreeSet<&str> = changes
        .iter()
        .filter(|c| c.kind == ChangeKind::Delete)
        .flat_map(|c| c.path.match_indices('/').map(|(i, _)| &c.path[..=i]))
        .filter(|dir| std::fs::symlink_metadata(dest.join(dir)).is_err())
        .collect();
    if gone.is_empty() {
        return Vec::new();
    }
    index
        .entries
        .iter()
        .filter(|(rel, e)| e.placement == Placement::Virtual && rel.match_indices('/').any(|(i, _)| gone.contains(&rel[..=i])))
        .map(|(rel, _)| rel.clone())
        .collect()
}

/// Split off the creates that must wait for the deletes: the same path apart from case (a
/// case-only rename on a case-insensitive volume, `readme.md` to `Readme.md`, which the file-system
/// store would refuse while the old key stands), or a file that replaces a directory or the other
/// way round.
fn order(changes: Vec<Change>) -> (Vec<Change>, Vec<Change>) {
    let deleted: BTreeSet<String> = changes.iter().filter(|c| c.kind == ChangeKind::Delete).map(|c| c.path.to_lowercase()).collect();
    let collides = |path: &str| {
        let p = path.to_lowercase();
        let below = format!("{p}/");
        deleted.contains(&p)
            || p.match_indices('/').any(|(i, _)| deleted.contains(&p[..i]))
            || deleted.range(below.clone()..).next().is_some_and(|d| d.starts_with(&below))
    };
    let (late, first) = changes.into_iter().partition(|c| c.kind == ChangeKind::Create && collides(&c.path));
    (first, late)
}

#[allow(clippy::too_many_arguments)]
fn up<B: ObjectBackend + ?Sized>(b: &B, dest: &Path, index: &mut Index, opts: &Options, dirty: &Dirty, planned: &mut Planned<'_>, asked: &Mutex<BTreeSet<String>>, idle: &mut bool, rep: &mut UpReport) -> Result<()> {
    let rules = opts.rules(dest)?;
    let held_before = index.mounts.clone();
    let mounts = Mounts::settle(dest, index);
    let mut s = scan_dirty(dest, index, &opts.limits, &rules, dirty, &mounts)?;
    mounts.remember(index);
    keep_stood_for(dest, index, &mut s.changes)?;
    planned(index, &s.changes)?;
    *idle = matches!(dirty, Dirty::Paths(_)) && s.changes.is_empty() && s.touched.is_empty() && held_before == index.mounts;
    for (p, size, mt) in &s.touched {
        index.touch(p, *size, *mt);
    }
    rep.skipped.extend(s.skipped);
    rep.open_conflicts = index.conflicts.len();
    rep.virtual_left = virtual_left(dest, index, &s.changes);
    let (bucket, prefix, device) = (index.bucket.clone(), index.prefix.clone(), index.device.clone());
    let (first, late) = order(s.changes);
    let mut puts = 0usize;
    let mut checkpoint = Checkpoint::new();
    for batch in [first, late] {
        let mut jobs = Vec::with_capacity(batch.len());
        for change in batch {
            // The deletes have run by the time the colliding creates are reached: one may have
            // found a conflict, which leaves the store's file where it is.
            if change.kind == ChangeKind::Create
                && let Some(why) = held_by_store_file(index, &change.path)
            {
                rep.skipped.push(Skipped::io(&change.path, why));
                continue;
            }
            if change.kind != ChangeKind::Delete {
                if puts >= opts.limits.max_files {
                    rep.skipped.push(Skipped::new(&change.path, SkipWhy::OverBudget));
                    continue;
                }
                puts += 1;
            }
            let entry = index.entries.get(&change.path).cloned();
            jobs.push(Job { change, entry });
        }
        let store = super::push::Store { backend: b, dest, mounts: &mounts, bucket: &bucket, prefix: &prefix, device: &device, max_file: opts.limits.max_file, guarded: opts.filter == Filter::Guarded, asked };
        run_jobs(jobs, opts.jobs, |job| work(&store, job), |job, out| {
            apply(dest, &mounts, index, &job.change, out?, rep)?;
            checkpoint.tick(|| index.save(dest))
        })?;
    }
    // A mount can have appeared while the jobs ran.
    mounts.remember(index);
    rep.skipped.retain(|k| k.why != SkipWhy::MountPoint);
    rep.skipped.extend(mounts.report(&rules));
    Ok(())
}
