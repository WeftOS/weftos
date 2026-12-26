//! Compare the tree with the index. Size and mtime first; a file is hashed only when one of them
//! moved, and a changed mtime with the same content is a touch, not a modification.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::links::{self, digest_of};
use super::index::{Entry, Index, Placement, is_exec, mtime_ns};
use super::mounts::{Mounts, is_absent, probe};
use super::{DRIVE_DIR, DriveError, Result, Rules, SkipWhy, Skipped, TMP_PREFIX, is_os_metadata};
use crate::share::{Limits, Skip};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    Modify,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
    pub size: u64,
    pub mtime_ns: u64,
    /// Set for `Modify` (it was hashed to tell it from a touch); `None` for `Create` and `Delete`.
    pub hash: Option<String>,
    /// The file has an execute bit now (`false` for `Delete`). A `Modify` can be only this: same
    /// bytes, the bit flipped.
    pub exec: bool,
    /// The path is a symlink: its target is what goes up. A `Modify` can be only this turning
    /// into a file or back.
    pub link: bool,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub changes: Vec<Change>,
    pub skipped: Vec<Skipped>,
    /// `(path, size, mtime_ns)` of files whose stat moved but whose content did not.
    pub touched: Vec<(String, u64, u64)>,
}

/// Walk `dest` (never following a symlink, never entering `.drive/`) and list what differs from
/// `index`, going by the tree's ignore file. Paths in an open conflict, and the remote copies
/// written for conflicts, are left out.
pub fn scan(dest: &Path, index: &Index, limits: &Limits) -> Result<Scan> {
    scan_with(dest, index, limits, &Rules::load(dest)?)
}

/// [`scan`] by a scoped view's fixed rules.
pub(crate) fn scan_guarded(dest: &Path, index: &Index, limits: &Limits) -> Result<Scan> {
    scan_with(dest, index, limits, &Rules::guarded())
}

pub(crate) fn scan_with(dest: &Path, index: &Index, limits: &Limits, rules: &Rules) -> Result<Scan> {
    scan_held(dest, index, limits, rules, &Mounts::look(dest, index))
}

/// [`scan_with`] for a run that keeps the held folders it came across.
pub(crate) fn scan_held(dest: &Path, index: &Index, limits: &Limits, rules: &Rules, mounts: &Mounts) -> Result<Scan> {
    let mut walk = Walk::new(dest, index, limits, rules, mounts);
    walk.tree(dest.to_path_buf(), String::new())?;
    mounts.walked(index);
    walk.deleted(index.entries.iter());
    Ok(walk.finish())
}

/// One scan in progress: of the whole tree, or of the paths said to have changed
/// ([`super::scan_paths`]). Both judge an entry and a missing file by the same code.
pub(crate) struct Walk<'a> {
    dest: &'a Path,
    index: &'a Index,
    limits: &'a Limits,
    rules: &'a Rules,
    mounts: &'a Mounts,
    remote_copies: BTreeSet<&'a str>,
    pub out: Scan,
    /// Paths already judged.
    seen: BTreeSet<String>,
    /// Of those, the folders that are walked: a file the index holds under such a name is gone.
    folders: BTreeSet<String>,
}

impl<'a> Walk<'a> {
    pub(crate) fn new(dest: &'a Path, index: &'a Index, limits: &'a Limits, rules: &'a Rules, mounts: &'a Mounts) -> Self {
        let remote_copies = index.conflicts.values().filter_map(|c| c.remote_copy.as_deref()).collect();
        Self { dest, index, limits, rules, mounts, remote_copies, out: Scan::default(), seen: BTreeSet::new(), folders: BTreeSet::new() }
    }

    /// Everything under the folder `dir`, whose path in the drive is `dir_rel`.
    pub(crate) fn tree(&mut self, dir: PathBuf, dir_rel: String) -> Result<()> {
        let mut stack = vec![(dir, dir_rel)];
        while let Some((dir, dir_rel)) = stack.pop() {
            let mut names: Vec<_> = std::fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
            names.sort_by_key(|e| e.file_name());
            for e in names {
                let Some(name) = e.file_name().to_str().map(str::to_owned) else {
                    self.out.skipped.push(Skipped::new(&format!("{dir_rel}/{}", e.file_name().to_string_lossy()), SkipWhy::BadPath));
                    continue;
                };
                if self.passes_over(&name, dir_rel.is_empty()) {
                    continue;
                }
                let rel = if dir_rel.is_empty() { name } else { format!("{dir_rel}/{name}") };
                let (md, dev) = match probe(&e.path()) {
                    Ok(found) => found,
                    Err(err) if is_absent(&err) => continue, // vanished since read_dir
                    Err(_) => {
                        self.mounts.unreadable(&rel);
                        continue;
                    }
                };
                if self.entry(&rel, &md, dev)? {
                    stack.push((e.path(), rel));
                }
            }
        }
        Ok(())
    }

    /// Names a scan never looks at: the drive's state, temp files, and in a view OS metadata.
    pub(crate) fn passes_over(&self, name: &str, at_root: bool) -> bool {
        // A view leaves Finder and volume metadata out without listing it: it is not content, and
        // Finder rewrites it constantly.
        (at_root && name == DRIVE_DIR) || name.starts_with(TMP_PREFIX) || (self.rules.is_guarded() && is_os_metadata(name))
    }

    /// Judge the entry at `rel`, once. `true`: a folder whose contents are to be walked.
    pub(crate) fn entry(&mut self, rel: &str, md: &std::fs::Metadata, dev: u64) -> Result<bool> {
        if !self.seen.insert(rel.to_owned()) {
            return Ok(false);
        }
        let (index, rules) = (self.index, self.rules);
        let ft = md.file_type();
        // Asked before the ignore file: an ignored mount point is remembered too.
        let held = ft.is_dir() && self.mounts.is_point(rel, dev);
        if rules.ignored(rel, ft.is_dir()) {
            // One entry stands for a whole folder, which is not walked.
            self.out.skipped.push(Skipped::new(&if ft.is_dir() { format!("{rel}/") } else { rel.to_owned() }, SkipWhy::Ignored));
        } else if held {
            // Not walked, and reported by `finish`.
        } else if ft.is_symlink() && (rules.is_guarded() || !links::SUPPORTED) {
            self.out.skipped.push(Skipped::new(rel, SkipWhy::Symlink));
        } else if ft.is_dir() {
            self.folders.insert(rel.to_owned());
            return Ok(true);
        } else if ft.is_file() || ft.is_symlink() {
            if index.conflicts.contains_key(rel) || self.remote_copies.contains(rel) {
                return Ok(false);
            }
            if let Some(why) = held_by_store_file(index, rel) {
                self.out.skipped.push(Skipped::io(rel, why));
                return Ok(false);
            }
            // Sending it would leave the store holding a link and files under it, and
            // deleting those would delete them for every other copy of the drive.
            if ft.is_symlink() && holds_synced(index, rel) {
                self.out.skipped.push(Skipped::io(rel, "this link replaced a synced folder: remove it, sync, then make it again"));
                return Ok(false);
            }
            if let Err(why) = rules.check(rel) {
                self.out.skipped.push(Skipped::new(rel, why));
                return Ok(false);
            }
            if md.len() > self.limits.max_file {
                self.out.skipped.push(Skipped::new(rel, SkipWhy::TooLarge));
                return Ok(false);
            }
            classify(self.dest, index, self.limits, rel, md, &mut self.out)?;
        } else {
            self.out.skipped.push(Skipped::new(rel, SkipWhy::NotAFile));
        }
        Ok(false)
    }

    /// Of the index entries in `candidates`, those whose file the scan did not find are deletes.
    pub(crate) fn deleted<'i>(&mut self, candidates: impl Iterator<Item = (&'i String, &'i Entry)>) {
        for (rel, e) in candidates {
            if e.placement == Placement::Virtual {
                // Virtual entries are intentionally absent from disk; never report them as deletions.
                continue;
            }
            // A path that is now ignored is not a deleted one, wherever it was last seen.
            let here = self.seen.contains(rel) && !self.folders.contains(rel);
            if !here && !self.index.conflicts.contains_key(rel) && !self.rules.ignored(rel, false) && !self.mounts.holding(rel) {
                if crate::share::join_under(self.dest, rel).is_err() {
                    self.out.skipped.push(Skipped::io(rel, "a folder above it is now a symlink"));
                    continue;
                }
                self.out.changes.push(Change { path: rel.clone(), kind: ChangeKind::Delete, size: e.size, mtime_ns: e.mtime_ns, hash: None, exec: false, link: e.link });
            }
        }
    }

    pub(crate) fn finish(mut self) -> Scan {
        self.out.changes.sort_by(|a, b| a.path.cmp(&b.path));
        self.out.skipped.extend(self.mounts.report(self.rules));
        self.out
    }
}

/// Why `rel` is not sent: the store has a file, above `rel` or under it, that sending `rel` would
/// put a folder of the same name beside, and that this drive is not going to delete: one not
/// placed here, or one in conflict.
pub(crate) fn held_by_store_file(index: &Index, rel: &str) -> Option<String> {
    let below = format!("{rel}/");
    let above = rel.match_indices('/').map(|(i, _)| &rel[..i]);
    let entries = index.entries.range(below.clone()..).map(|(k, _)| k.as_str()).take_while(|k| k.starts_with(&below));
    let conflicts = index.conflicts.range(below.clone()..).map(|(k, _)| k.as_str()).take_while(|k| k.starts_with(&below));
    above.chain(entries).chain(conflicts).find_map(|name| {
        // A conflict with no remote etag: the store deleted it, and holds nothing by that name.
        let (state, remedy) = if index.conflicts.get(name).is_some_and(|c| c.remote_etag.is_some()) {
            ("is in conflict", "resolve that first")
        } else if index.entries.get(name).is_some_and(|e| e.placement == Placement::Virtual) {
            ("is not placed here", "rename it or the folder")
        } else {
            return None;
        };
        Some(format!("the store has a file named {name:?} that {state}, so this is not sent: {remedy}"))
    })
}

/// Does the index hold anything under the folder `rel`?
fn holds_synced(index: &Index, rel: &str) -> bool {
    let below = format!("{rel}/");
    index.entries.range(below.clone()..).next().is_some_and(|(k, _)| k.starts_with(&below))
}

fn classify(dest: &Path, index: &Index, limits: &Limits, rel: &str, md: &std::fs::Metadata, out: &mut Scan) -> Result<()> {
    let link = md.is_symlink();
    let (size, mt, exec) = (md.len(), mtime_ns(md), !link && is_exec(md));
    let Some(e) = index.entries.get(rel) else {
        out.changes.push(Change { path: rel.to_owned(), kind: ChangeKind::Create, size, mtime_ns: mt, hash: None, exec, link });
        return Ok(());
    };
    // Where the platform has no execute bit the recorded attribute stands (see fsmode).
    let exec = !link && crate::fsmode::observed_exec(md, e.exec);
    let same_attrs = e.exec == exec && e.link == link;
    let modified = |out: &mut Scan, size: u64, hash: String| {
        out.changes.push(Change { path: rel.to_owned(), kind: ChangeKind::Modify, size, mtime_ns: mt, hash: Some(hash), exec, link });
    };
    // A file written locally over a Virtual path is treated as a local modification (if its bytes
    // differ from the last known hash, or if no hash is cached yet) and becomes Hydrated on push.
    let on_disk = e.placement != Placement::Virtual;
    // A chmod moves neither size nor mtime: the execute bit is compared on its own, and a flip with
    // the same bytes is a modify (the new attribute goes out with a put of the same content).
    if on_disk && e.size == size && e.mtime_ns == mt && e.link == link {
        if !same_attrs && !e.hash.is_empty() {
            modified(out, size, e.hash.clone());
        }
        return Ok(());
    }
    match digest_of(&dest.join(rel), link, limits.max_file) {
        // The bytes this drive last synced: a touch, or (for a Virtual entry) an eviction that
        // stopped before the unlink.
        Ok(d) if d.hash == e.hash && same_attrs => {
            if on_disk {
                out.touched.push((rel.to_owned(), d.len, mt));
            }
        }
        Ok(d) => modified(out, if d.hash == e.hash { size } else { d.len }, d.hash),
        Err(why) => unreadable(rel, why, out)?,
    }
    Ok(())
}

/// A tracked file that could not be hashed: reported, or an error when the read itself failed.
fn unreadable(rel: &str, why: Option<Skip>, out: &mut Scan) -> Result<()> {
    let why = match why {
        Some(Skip::TooLarge) => SkipWhy::TooLarge,
        Some(Skip::Symlink) => SkipWhy::Symlink,
        Some(_) => SkipWhy::Changed,
        None => return Err(DriveError::Io(format!("cannot read {rel}"))),
    };
    out.skipped.push(Skipped::new(rel, why));
    Ok(())
}
