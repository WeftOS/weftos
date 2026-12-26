//! Remote deletes, and which of them must happen before the arrivals.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{Ctx, UNDER_A_LINK, present};
use crate::backend::ObjectBackend;
use crate::drive::cas::prune_empty_parents_unless;
use crate::drive::conflict::{ConflictKind, record};
use crate::drive::index::{Index, Local, Placement, local_state};
use crate::drive::remote::read_tombstone;
use crate::drive::seen::{self, Seen};
use crate::drive::{DownReport, Result, SkipWhy, Skipped, alias, log_event};

/// Split `gone` into the deletes that must precede the arrivals and the rest.
pub(super) fn in_the_way(ctx: &Ctx<'_>, index: &Index, gone: Vec<String>) -> Result<(Vec<String>, Vec<String>)> {
    if gone.is_empty() {
        return Ok((gone, Vec::new()));
    }
    let mut files: BTreeSet<String> = BTreeSet::new();
    // Folder, without case, to one spelling of it.
    let mut folders: BTreeMap<String, &str> = BTreeMap::new();
    for rel in ctx.listing.objects.keys().filter(|rel| !index.entries.contains_key(*rel)) {
        files.insert(rel.to_lowercase());
        folders.extend(rel.match_indices('/').map(|(i, _)| (rel[..i].to_lowercase(), &rel[..i])));
    }
    if files.is_empty() {
        return Ok((Vec::new(), gone));
    }
    // An arriving name that the volume takes for one that is here, in another Unicode form.
    let arriving = ctx.listing.objects.keys().filter(|rel| !index.entries.contains_key(*rel));
    let same = alias::find(ctx.dest, gone.iter().map(String::as_str), arriving.map(String::as_str))?;
    Ok(gone.into_iter().partition(|rel| {
        let lower = rel.to_lowercase();
        same.contains_key(rel)
            || files.contains(&lower)
            || folders.contains_key(&lower)
            || rel.match_indices('/').any(|(i, _)| {
                let above = rel[..i].to_lowercase();
                files.contains(&above) || folders.get(&above).is_some_and(|spelled| *spelled != &rel[..i])
            })
    }))
}

/// Remote deletes: in the index, gone from the store.
pub(super) fn apply_deletes<B: ObjectBackend + ?Sized>(b: &B, ctx: &Ctx<'_>, index: &mut Index, gone: Vec<String>, rep: &mut DownReport) -> Result<()> {
    let dest = ctx.dest;
    // The tracked names that stay, each of which may be the file of one that is going.
    let going: HashSet<&str> = gone.iter().map(String::as_str).collect();
    let staying = index.entries.iter().filter(|(k, e)| e.placement != Placement::Virtual && !going.contains(k.as_str()));
    let names = staying.map(|(k, _)| k.as_str()).chain(index.conflicts.keys().map(String::as_str));
    let same = alias::find(dest, gone.iter().map(String::as_str), names)?;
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
        // The old spelling and a live one are one file here: it stays, under the live name.
        if let Some(live) = same.get(&rel) {
            if ctx.mounts.holding_now(&rel) || ctx.mounts.holding_now(live) {
                continue;
            }
            if let Err(e) = alias::respell(dest, &rel, live) {
                rep.skipped.push(Skipped::io(&rel, e));
                continue;
            }
            index.entries.remove(&rel);
            log_event(dest, "forget", &rel);
            continue;
        }
        let path = dest.join(&rel);
        let seen = Seen::of(&path);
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
            // Written while it was being read: the next run sees the edit and records it.
            Ok(Local::Unchanged) if !seen::unchanged(&path, seen) => rep.skipped.push(Skipped::new(&rel, SkipWhy::Changed)),
            Ok(Local::Unchanged) => match std::fs::remove_file(&path) {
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
