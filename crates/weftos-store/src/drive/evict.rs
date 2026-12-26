//! Eviction: put clean, unpinned files back to `Placement::Virtual` and free their disk space.

use std::collections::BTreeSet;
use std::path::Path;

use super::cas::{Cas, prune_empty_parents_unless};
use super::index::{Entry, Index, Local, Placement, local_state, lock_drive};
use super::mounts::Mounts;
use super::{DriveError, Options, Result, Skipped, log_event};

/// Outcome of [`evict`] or [`evict_lru_to_budget`].
#[derive(Debug, Default, Clone)]
pub struct EvictReport {
    /// Clean `Hydrated` paths removed from disk and downgraded to `Virtual`.
    pub evicted: Vec<String>,
    /// Bytes of evicted files that neither the working tree nor the drive's own cache holds now.
    pub bytes_reclaimed: u64,
    /// Of the evicted bytes, those whose blob the CAS still holds (a shared pool, or a second path
    /// with the same content). They are not counted in `bytes_reclaimed`.
    pub bytes_still_cached: u64,
    /// Paths refused because they are `Pinned`, dirty, conflicted, or not tracked.
    pub refused: Vec<Skipped>,
}

/// Evict clean `Hydrated` paths back to `Placement::Virtual`, freeing local disk space.
///
/// Refuses any path that is `Pinned`, has an open conflict, or has a local change not yet pushed
/// (an edit, a delete or a mode change).
pub fn evict(dest: &Path, paths: &[String], opts: &Options) -> Result<EvictReport> {
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?
        .ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    let mut rep = EvictReport::default();
    let mounts = Mounts::settle(dest, &mut index);
    let mut picks: Vec<String> = Vec::new();
    for rel in paths {
        if !picks.contains(rel) && !mounts.holding_now(rel) && evictable(&mounts, dest, &index, rel, opts.limits.max_file, &mut rep) {
            picks.push(rel.clone());
        }
    }
    commit_evict(dest, &mut index, &mounts, picks, opts, &mut rep)?;
    Ok(rep)
}

/// Evict least-recently-used clean `Hydrated` paths until hydrated bytes `<= budget_bytes`.
///
/// `Pinned`, conflicted, and locally changed paths are never evicted.
pub fn evict_lru_to_budget(dest: &Path, budget_bytes: u64, opts: &Options) -> Result<EvictReport> {
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?
        .ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    let mounts = Mounts::settle(dest, &mut index);
    // What sits under a mount cannot be freed, and is not counted against the budget.
    let mut hydrated_bytes: u64 = index
        .entries
        .iter()
        .filter(|(rel, e)| e.placement != Placement::Virtual && !mounts.holding(rel))
        .map(|(_, e)| e.size)
        .sum();
    let mut rep = EvictReport::default();
    if hydrated_bytes <= budget_bytes {
        rep.refused.extend(mounts.report(&opts.rules(dest)?));
        return Ok(rep);
    }
    let mut candidates: Vec<(u64, String)> = index
        .entries
        .iter()
        .filter(|(rel, e)| {
            e.placement == Placement::Hydrated && !e.link && !index.conflicts.contains_key(*rel) && !mounts.holding(rel)
        })
        .map(|(rel, e)| (e.last_accessed_ms, rel.clone()))
        .collect();
    candidates.sort();
    let mut picks = Vec::new();
    for (_, rel) in candidates {
        if hydrated_bytes <= budget_bytes {
            break;
        }
        if evictable(&mounts, dest, &index, &rel, opts.limits.max_file, &mut rep) {
            hydrated_bytes =
                hydrated_bytes.saturating_sub(index.entries.get(&rel).map_or(0, |e| e.size));
            picks.push(rel);
        }
    }
    commit_evict(dest, &mut index, &mounts, picks, opts, &mut rep)?;
    Ok(rep)
}

/// Whether `rel` holds exactly what was last synced. A refusal is recorded in `rep`.
fn evictable(mounts: &Mounts, dest: &Path, index: &Index, rel: &str, max_file: u64, rep: &mut EvictReport) -> bool {
    let Some(entry) = index.entries.get(rel) else {
        rep.refused.push(Skipped::io(rel, "not tracked in index"));
        return false;
    };
    let why = match entry.placement {
        Placement::Virtual => return false,
        Placement::Hydrated if entry.link => "a symlink holds no data to evict",
        Placement::Pinned => "pinned entry cannot be evicted",
        Placement::Hydrated if index.conflicts.contains_key(rel) => {
            "open conflict prevents eviction"
        }
        Placement::Hydrated => match clean(mounts, dest, rel, entry, max_file) {
            Ok(()) => return true,
            Err(why) => why,
        },
    };
    rep.refused.push(Skipped::io(rel, why));
    false
}

fn clean(
    mounts: &Mounts,
    dest: &Path,
    rel: &str,
    entry: &Entry,
    max_file: u64,
) -> std::result::Result<(), &'static str> {
    if mounts.holding_now(rel) {
        return Err("under a mount point");
    }
    // A symlinked parent would make the unlink remove a file outside this tree.
    let path = crate::share::join_under(dest, rel).map_err(|_| "path goes through a symlink")?;
    match local_state(dest, rel, Some(entry), max_file, false) {
        Ok(Local::Unchanged) => {}
        Ok(Local::Missing) => return Err("deleted locally; push the delete first"),
        Ok(Local::Modified { .. }) => return Err("locally modified file cannot be evicted"),
        Ok(Local::NotFile | Local::Untracked { .. }) => {
            return Err("path is not a clean tracked file");
        }
        Err(_) => return Err("cannot read the file"),
    }
    let md = std::fs::symlink_metadata(path).map_err(|_| "cannot read the file")?;
    if crate::fsmode::observed_exec(&md, entry.exec) != entry.exec {
        return Err("mode changed locally; push it first");
    }
    Ok(())
}

/// Drop the evicted files' blobs from a drive-local cache, so the space is really freed (on a
/// copy-on-write file system the working file alone holds none of it). A shared pool is left to
/// [`super::gc_pool`]: other drives may be using it.
fn free_blobs(cas: &Cas, index: &Index, gone: Vec<(String, u64)>, rep: &mut EvictReport) {
    let needed: BTreeSet<&str> = index
        .entries
        .values()
        .filter(|e| e.placement != Placement::Virtual)
        .map(|e| e.hash.as_str())
        .collect();
    let mut freed = BTreeSet::new();
    for (hash, size) in gone {
        if !cas.is_shared()
            && !needed.contains(hash.as_str())
            && (freed.contains(&hash) || cas.remove(&hash))
        {
            // A second path with the same bytes shared this blob: its size was already counted.
            if freed.insert(hash) {
                rep.bytes_reclaimed = rep.bytes_reclaimed.saturating_add(size);
            }
        } else {
            rep.bytes_still_cached = rep.bytes_still_cached.saturating_add(size);
        }
    }
}

/// Record the picks as `Virtual` **before** unlinking them: a stop between the two leaves a file
/// that is still there, never a `Hydrated` entry whose missing file would be pushed as a delete.
fn commit_evict(
    dest: &Path,
    index: &mut Index,
    mounts: &Mounts,
    picks: Vec<String>,
    opts: &Options,
    rep: &mut EvictReport,
) -> Result<()> {
    let max_file = opts.limits.max_file;
    let known = index.mounts.len();
    mounts.remember(index);
    rep.refused.extend(mounts.report(&opts.rules(dest)?));
    if picks.is_empty() {
        if index.mounts.len() != known {
            index.save(dest)?;
        }
        return Ok(());
    }
    let before: Vec<(String, Entry)> = picks
        .into_iter()
        .filter_map(|rel| index.entries.get(&rel).cloned().map(|e| (rel, e)))
        .collect();
    for (rel, entry) in &before {
        index.entries.insert(
            rel.clone(),
            Entry {
                placement: Placement::Virtual,
                mtime_ns: 0,
                ..entry.clone()
            },
        );
    }
    index.save(dest)?;
    let mut reverted = false;
    let mut gone: Vec<(String, u64)> = Vec::new();
    for (rel, entry) in before {
        // Looked at again right before the unlink: an editor may have written it meanwhile.
        let removed = clean(mounts, dest, &rel, &entry, max_file)
            .and_then(|()| {
                // Hashing takes time: asked once more with nothing between it and the unlink.
                if mounts.holding_now(&rel) {
                    Err("under a mount point")
                } else {
                    Ok(())
                }
            })
            .map_err(str::to_owned)
            .and_then(|()| std::fs::remove_file(dest.join(&rel)).map_err(|e| e.to_string()));
        match removed {
            Ok(()) => {
                prune_empty_parents_unless(dest, &rel, |dir| mounts.holding_now(dir));
                gone.push((entry.hash.clone(), entry.size));
                log_event(dest, "evict", &rel);
                rep.evicted.push(rel);
            }
            Err(why) => {
                rep.refused.push(Skipped::io(&rel, why));
                index.entries.insert(rel, entry);
                reverted = true;
            }
        }
    }
    if reverted {
        index.save(dest)?;
    }
    free_blobs(
        &Cas::for_drive(dest, opts.shared_cas.as_deref()),
        index,
        gone,
        rep,
    );
    Ok(())
}
