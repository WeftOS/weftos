//! Remote deletes, and which of them must happen before the arrivals.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use super::{Ctx, UNDER_A_LINK, present};
use crate::backend::ObjectBackend;
use crate::drive::cas::prune_empty_parents_unless;
use crate::drive::conflict::{ConflictKind, record};
use crate::drive::index::{Index, Local, Placement, local_state};
use crate::drive::remote::read_tombstone;
use crate::drive::{DownReport, Result, Skipped, log_event};

/// Split `gone` into the deletes that must precede the arrivals and the rest.
pub(super) fn in_the_way(ctx: &Ctx<'_>, index: &Index, gone: Vec<String>) -> (Vec<String>, Vec<String>) {
    if gone.is_empty() {
        return (gone, Vec::new());
    }
    let mut files: BTreeSet<String> = BTreeSet::new();
    // Folder, without case, to one spelling of it.
    let mut folders: BTreeMap<String, &str> = BTreeMap::new();
    for rel in ctx.listing.objects.keys().filter(|rel| !index.entries.contains_key(*rel)) {
        files.insert(rel.to_lowercase());
        folders.extend(rel.match_indices('/').map(|(i, _)| (rel[..i].to_lowercase(), &rel[..i])));
    }
    if files.is_empty() {
        return (Vec::new(), gone);
    }
    gone.into_iter().partition(|rel| {
        let lower = rel.to_lowercase();
        files.contains(&lower)
            || folders.contains_key(&lower)
            || rel.match_indices('/').any(|(i, _)| {
                let above = rel[..i].to_lowercase();
                files.contains(&above) || folders.get(&above).is_some_and(|spelled| *spelled != &rel[..i])
            })
    })
}

/// Remote deletes: in the index, gone from the store.
pub(super) fn apply_deletes<B: ObjectBackend + ?Sized>(b: &B, ctx: &Ctx<'_>, index: &mut Index, gone: Vec<String>, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    let twins = case_twins(index, &gone);
    for rel in gone {
        // What the ignore file lists is left where it is, whatever the store did with it.
        if ctx.rules.ignored(&rel, false) {
            continue;
        }
        if index.conflicts.contains_key(&rel) {
            rep.open_conflicts += 1;
            continue;
        }
        if ctx.mounts.holding_dir(&rel) {
            continue;
        }
        let entry = index.entries[&rel].clone();
        if entry.placement == Placement::Virtual && !present(dest, &rel) {
            if ctx.mounts.holding_now(&rel) {
                continue;
            }
            index.entries.remove(&rel);
            log_event(dest, "forget", &rel);
            continue;
        }
        // Never unlink through a symlinked folder: that file is outside the drive.
        if crate::share::join_under(dest, &rel).is_err() {
            rep.skipped.push(Skipped::io(&rel, UNDER_A_LINK));
            continue;
        }
        // On a case-insensitive volume the old spelling and a live one are one file: it stays,
        // under the live name.
        let live = twins.get(&rel).filter(|t| index.entries.get(*t).is_some_and(|e| e.placement != Placement::Virtual) && same_file(&dest.join(&rel), &dest.join(t)));
        if let Some(live) = live {
            if ctx.mounts.holding_now(&rel) || ctx.mounts.holding_now(live) {
                continue;
            }
            if let Err(e) = std::fs::rename(dest.join(&rel), dest.join(live)) {
                rep.skipped.push(Skipped::io(&rel, e));
                continue;
            }
            index.entries.remove(&rel);
            log_event(dest, "forget", &rel);
            continue;
        }
        let local = local_state(dest, &rel, Some(&entry), ctx.max, ctx.links);
        // A mount can have appeared since the run began, or during that look.
        if ctx.mounts.holding_now(&rel) {
            continue;
        }
        match local {
            Ok(Local::Missing) => {
                // Deleted on both sides.
                index.entries.remove(&rel);
                log_event(dest, "forget", &rel);
            }
            Ok(Local::Unchanged) => match std::fs::remove_file(dest.join(&rel)) {
                Ok(()) => {
                    prune_empty_parents_unless(dest, &rel, |dir| ctx.mounts.holding_now(dir));
                    index.entries.remove(&rel);
                    rep.removed.push(rel.clone());
                    log_event(dest, "remove", &rel);
                }
                Err(e) => rep.skipped.push(Skipped::io(&rel, e)),
            },
            Ok(Local::Modified { hash }) => {
                let who = read_tombstone(b, &index.bucket, &index.prefix, &rel)
                    .and_then(|t| t["device"].as_str().map(|d| format!("remote deleted by {d}")))
                    .unwrap_or_default();
                record(dest, index, &rel, ConflictKind::RemoteDeletedLocalModified, None, Some(&hash), &who)?;
                rep.conflicts.push(rel);
            }
            Ok(Local::NotFile | Local::Untracked { .. }) => {}
            Err(e) => rep.skipped.push(Skipped::io(&rel, e)),
        }
    }
    Ok(())
}

/// For each path in `gone`, an index path that differs from it only by case and is not itself gone.
fn case_twins(index: &Index, gone: &[String]) -> HashMap<String, String> {
    if gone.is_empty() {
        return HashMap::new();
    }
    let leaving: HashMap<String, &String> = gone.iter().map(|rel| (rel.to_lowercase(), rel)).collect();
    let going: BTreeSet<&String> = gone.iter().collect();
    index
        .entries
        .keys()
        .filter(|k| !going.contains(k))
        .filter_map(|k| leaving.get(&k.to_lowercase()).map(|old| ((*old).clone(), k.clone())))
        .collect()
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| std::fs::symlink_metadata(p).map(|m| (m.dev(), m.ino())).ok();
    id(a).is_some_and(|a| id(b) == Some(a))
}

#[cfg(not(unix))]
fn same_file(a: &Path, b: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    real(a).is_some_and(|a| real(b) == Some(a))
}
