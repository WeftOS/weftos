//! Conflicts are records, never silent drops (ADR-131 section 3.6, ADR-128 section 7).
//!
//! The local file is never touched. The remote version, when it has bytes, is written beside it
//! as `<name>.remote-<8 hex of its hash>`. The conflict is appended to `conflicts.jsonl` and held
//! open in the index: sync neither uploads nor overwrites that path until [`resolve`] is called.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::backend::ObjectAttrs;
use super::alias;
use super::links;
use super::cas::prune_empty_parents_unless;
use super::tmp::Live;
use super::index::{Entry, Index, OpenConflict, Placement, lock_drive, mtime_ns};
use super::mounts::Mounts;
use super::{DriveError, Result, TMP_PREFIX, append_jsonl, log_event, now_ms};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Both sides changed the file since the last sync.
    BothModified,
    /// Both sides created the path, with different content.
    BothCreated,
    /// The remote changed it; locally it was deleted.
    RemoteModifiedLocalDeleted,
    /// The remote deleted it; locally it was modified.
    RemoteDeletedLocalModified,
}

/// Which side [`resolve`] keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// Keep the local state; the next `sync_up` makes the remote match it.
    Local,
    /// Take the remote state: the remote copy replaces the local file, or the file is removed if
    /// the remote was deleted.
    Remote,
}

/// Make a placed file executable (0755) or leave it as written. Only the execute attribute is
/// carried; the other bits are the writer's default.
fn set_exec(target: &Path, exec: bool) -> Result<()> {
    if exec {
        crate::fsmode::make_executable(target)?;
    }
    Ok(())
}

/// The remote version of a path in conflict: its bytes sit in a local file.
pub(crate) struct RemoteBytes<'a> {
    pub etag: &'a str,
    pub file: &'a Path,
    pub hash: &'a str,
    pub attrs: ObjectAttrs,
}

/// Copy `from` to `to` through a temp file in `to`'s directory.
fn copy_atomic(from: &Path, to: &Path) -> Result<()> {
    let dir = to.parent().ok_or_else(|| DriveError::Io(format!("{} has no parent", to.display())))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{TMP_PREFIX}{}", ulid::Ulid::new()));
    let _live = Live::new(&tmp);
    let res = std::fs::copy(from, &tmp).and_then(|_| std::fs::rename(&tmp, to));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map_err(Into::into)
}

/// Where the remote version of `path` is written: beside it, or, where a folder above it is now a
/// file, beside that file.
fn copy_name(dest: &Path, path: &str, hash: &str) -> String {
    match file_above(dest, path) {
        Some(above) => format!("{above}~{}.remote-{hash}", path[above.len() + 1..].replace('/', "~")),
        None => format!("{path}.remote-{hash}"),
    }
}

/// The part of `path` that should be a folder here and is not.
fn file_above<'p>(dest: &Path, path: &'p str) -> Option<&'p str> {
    path.match_indices('/')
        .map(|(i, _)| &path[..i])
        .find(|above| std::fs::symlink_metadata(dest.join(above)).is_ok_and(|m| !m.is_dir()))
}

/// Clear the way to write a file at `path`: move aside the folder that is there, or the file where
/// a folder above it must be. Nothing is lost: it takes a free name beside, returned, which the
/// next whole `sync_up` sends.
fn make_way(dest: &Path, mounts: &Mounts, index: &Index, path: &str) -> Result<Option<String>> {
    let folder = std::fs::symlink_metadata(dest.join(path)).is_ok_and(|m| m.is_dir());
    let Some(blocking) = file_above(dest, path).or_else(|| folder.then_some(path)) else { return Ok(None) };
    // Moving the folder would take the mount with it.
    if mounts.contains_point(blocking) {
        return Err(DriveError::Invalid(format!("{blocking:?} holds a mount point, so it cannot be moved aside: unmount it first")));
    }
    // An empty folder is simply removed.
    let held = || DriveError::Invalid(format!("{blocking:?} is under a mount point, so it cannot be moved aside: unmount it first"));
    if mounts.holding_now(blocking) {
        return Err(held());
    }
    if std::fs::remove_dir(dest.join(blocking)).is_ok() {
        return Ok(None);
    }
    let taken = |name: &String| {
        let below = format!("{name}/");
        std::fs::symlink_metadata(dest.join(name)).is_ok()
            || index.entries.contains_key(name)
            || index.entries.range(below.clone()..).next().is_some_and(|(k, _)| k.starts_with(&below))
    };
    let mut aside = format!("{blocking}.local");
    let mut n = 1;
    while taken(&aside) {
        n += 1;
        aside = format!("{blocking}.local-{n}");
    }
    if mounts.holding_now(blocking) {
        return Err(held());
    }
    std::fs::rename(dest.join(blocking), dest.join(&aside))?;
    log_event(dest, "moved-aside", &aside);
    Ok(Some(aside))
}

/// Record a conflict on `path`: write the remote copy (if any), log it, hold it open. The caller
/// has checked that `path` has no open conflict yet and that `path` passed `Rules::check`.
pub(crate) fn record(
    dest: &Path,
    index: &mut Index,
    path: &str,
    kind: ConflictKind,
    remote: Option<RemoteBytes<'_>>,
    local_hash: Option<&str>,
    detail: &str,
) -> Result<()> {
    let mut copy_rel = None;
    let mut remote_hash = None;
    let mut remote_size = None;
    if let Some(r) = &remote {
        let rel = copy_name(dest, path, &r.hash[..8]);
        let target = crate::share::join_under(dest, &rel).map_err(|e| DriveError::Invalid(e.to_string()))?;
        if r.attrs.symlink && links::SUPPORTED {
            links::place_link(&target, &std::fs::read(r.file)?)?;
        } else {
            copy_atomic(r.file, &target)?;
            set_exec(&target, r.attrs.executable)?;
        }
        remote_hash = Some(r.hash.to_owned());
        remote_size = Some(std::fs::metadata(r.file)?.len());
        copy_rel = Some(rel);
    }
    let at_ms = now_ms();
    append_jsonl(
        dest,
        "conflicts.jsonl",
        &serde_json::json!({
            "ts_ms": at_ms, "device": index.device, "path": path, "kind": kind,
            "local_hash": local_hash, "remote_etag": remote.as_ref().map(|r| r.etag), "remote_hash": remote_hash, "remote_exec": remote.as_ref().is_some_and(|r| r.attrs.executable), "remote_link": remote.as_ref().is_some_and(|r| r.attrs.symlink && links::SUPPORTED),
            "remote_copy": copy_rel, "detail": detail,
        }),
    )?;
    log_event(dest, "conflict", path);
    index.conflicts.insert(
        path.to_owned(),
        OpenConflict { kind, remote_copy: copy_rel, remote_etag: remote.as_ref().map(|r| r.etag.to_owned()), at_ms, remote_size, remote_exec: remote.as_ref().is_some_and(|r| r.attrs.executable), remote_link: remote.as_ref().is_some_and(|r| r.attrs.symlink && links::SUPPORTED) },
    );
    Ok(())
}

/// Close an open conflict by choosing a side. Needs no backend: the remote copy already holds the
/// remote bytes. After `Keep::Local` run `sync_up`; if the remote moved again meanwhile that is a
/// new conflict, not an overwrite.
///
/// `Keep::Remote` returns the name it moved local content to, when a folder (or a file where a
/// folder had to be) stood where the remote file goes.
pub fn resolve(dest: &Path, path: &str, keep: Keep) -> Result<Option<String>> {
    let _lock = lock_drive(dest)?;
    let mut index = Index::load(dest)?.ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
    let c = index.conflicts.get(path).cloned().ok_or_else(|| DriveError::Invalid(format!("no open conflict on {path:?}")))?;
    // Before any look below it.
    let mounts = Mounts::look(dest, &index);
    let held = || DriveError::Invalid(format!("{path:?} is under a mount point, so it cannot be resolved: unmount it first"));
    if mounts.holding_now(path) {
        return Err(held());
    }
    let target = crate::share::join_under(dest, path).map_err(|e| DriveError::Invalid(e.to_string()))?;
    let mut moved = None;
    match (keep, c.remote_etag.as_deref()) {
        (Keep::Local, Some(etag)) => {
            // Pretend the local side last synced against the remote version it is about to replace:
            // its etag and size, so a pull before the push finds nothing new. No hash and no
            // mtime, so the next push sends the local file whatever it holds.
            let size = match (c.remote_size, c.remote_copy.as_deref()) {
                (Some(n), _) => n,
                (None, Some(copy)) => std::fs::symlink_metadata(dest.join(copy))?.len(),
                (None, None) => 0,
            };
            let e = index.entries.entry(path.to_owned()).or_insert_with(|| Entry {
                size,
                mtime_ns: 0,
                hash: String::new(),
                etag: etag.to_owned(),
                exec: false,
                link: false,
                stamp: String::new(),
                placement: Placement::Hydrated,
                last_accessed_ms: 0,
            });
            e.hash = String::new();
            e.mtime_ns = 0;
            // A sparse drive's `Virtual` entry with a file written over it is one to send; with
            // none it stays unplaced. A pin stays a pin.
            if e.placement == Placement::Virtual && std::fs::symlink_metadata(&target).is_ok_and(|m| !m.is_dir()) {
                e.placement = Placement::Hydrated;
            }
            e.etag = etag.to_owned();
            e.size = size;
        }
        (Keep::Local, None) => {
            // The remote object is gone: the local file is a new file again.
            index.entries.remove(path);
        }
        (Keep::Remote, Some(etag)) => {
            let copy = c.remote_copy.as_deref().ok_or_else(|| DriveError::Invalid("conflict has no remote copy".into()))?;
            moved = make_way(dest, &mounts, &index, path)?;
            if mounts.holding_now(path) {
                return Err(held());
            }
            if c.remote_link {
                links::place_link(&target, &links::target_of(&dest.join(copy))?)?;
            } else {
                copy_atomic(&dest.join(copy), &target)?;
                set_exec(&target, c.remote_exec)?;
            }
            let md = std::fs::symlink_metadata(&target)?;
            let hash = links::digest_of(&target, c.remote_link, u64::MAX).map_err(|_| DriveError::Io(format!("cannot read {path}")))?.hash;
            let placement = index.placement_after_write(path);
            index.entries.insert(
                path.to_owned(),
                Entry {
                    size: md.len(),
                    mtime_ns: mtime_ns(&md),
                    hash,
                    etag: etag.to_owned(),
                    exec: c.remote_exec && !c.remote_link,
                    link: c.remote_link,
                    stamp: String::new(),
                    placement,
                    last_accessed_ms: 0,
                },
            );
        }
        (Keep::Remote, None) => {
            if mounts.holding_now(path) {
                return Err(held());
            }
            // A tracked name in another spelling may stand for the same file: then it stays.
            let others = index.entries.iter().filter(|(k, e)| *k != path && e.placement != Placement::Virtual).map(|(k, _)| k.as_str());
            if let Some(live) = alias::find(dest, std::iter::once(path), others)?.get(path) {
                alias::respell(dest, path, live)?;
            } else {
                match std::fs::remove_file(&target) {
                    Ok(()) => prune_empty_parents_unless(dest, path, |dir| mounts.holding_now(dir)),
                    // Gone, or what is there now is not the file the store deleted.
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) || target.is_dir() => {}
                    Err(e) => return Err(e.into()),
                }
            }
            index.entries.remove(path);
        }
    }
    if let Some(copy) = &c.remote_copy
        && !mounts.holding_now(copy)
    {
        let _ = std::fs::remove_file(dest.join(copy));
        prune_empty_parents_unless(dest, copy, |dir| mounts.holding_now(dir));
    }
    index.conflicts.remove(path);
    index.save(dest)?;
    log_event(dest, if keep == Keep::Local { "resolve-local" } else { "resolve-remote" }, path);
    Ok(moved)
}
