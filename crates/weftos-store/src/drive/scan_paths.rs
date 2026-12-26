//! A scan of the paths said to have changed, instead of the tree: what the sender hashes and
//! uploads is what a watcher named. It reads the named paths, what is under them, the folders above
//! them (for the spelling on disk) and the index; nothing else.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use super::index::Index;
use super::mounts::{Mounts, probe};
use super::scan::{ChangeKind, Scan, Walk, scan_held};
use super::{IGNORE_FILE, Result, Rules, SkipWhy, Skipped};
use crate::overlay::validate_key;
use crate::share::Limits;

/// Which part of a tree may have changed since it was last synced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dirty {
    /// Anything: events were lost, merged or not understood.
    Tree,
    /// Only these paths, relative to the drive root with `/` between names, and what is under them.
    /// A path may be a file or a folder, and may no longer exist (deleted or renamed away). A
    /// rename by anything but case needs both names.
    Paths(BTreeSet<String>),
}

impl Default for Dirty {
    fn default() -> Self {
        Self::Paths(BTreeSet::new())
    }
}

impl Dirty {
    pub fn paths<S: Into<String>>(paths: impl IntoIterator<Item = S>) -> Self {
        Self::Paths(paths.into_iter().map(Into::into).collect())
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Paths(p) if p.is_empty())
    }

    /// Take in what `other` names.
    pub fn merge(&mut self, other: Dirty) {
        match (&mut *self, other) {
            (Self::Paths(mine), Self::Paths(theirs)) => mine.extend(theirs),
            _ => *self = Self::Tree,
        }
    }

    /// Names as the drive spells them (no leading `./`, no trailing `/`), and the whole tree where
    /// naming paths is not enough: the root itself, or a new ignore file, which can bring back
    /// files nothing else touched.
    pub(crate) fn widened(self) -> Self {
        let Self::Paths(paths) = self else {
            return Self::Tree;
        };
        let paths: BTreeSet<String> = paths.iter().map(|p| plain(p).to_owned()).collect();
        if paths.contains("") || paths.contains(IGNORE_FILE) {
            Self::Tree
        } else {
            Self::Paths(paths)
        }
    }
}

/// `./a/b/` as `a/b`, and `.` as the root. A path from the file system root stays as it is, to be
/// refused.
fn plain(mut path: &str) -> &str {
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    if path.starts_with('/') {
        return path;
    }
    let path = path.trim_end_matches('/');
    if path == "." { "" } else { path }
}

pub(crate) fn scan_dirty(
    dest: &Path,
    index: &Index,
    limits: &Limits,
    rules: &Rules,
    dirty: &Dirty,
    mounts: &Mounts,
) -> Result<Scan> {
    match dirty {
        Dirty::Tree => scan_held(dest, index, limits, rules, mounts),
        Dirty::Paths(paths) => scan_paths(dest, index, limits, rules, mounts, paths),
    }
}

fn scan_paths(
    dest: &Path,
    index: &Index,
    limits: &Limits,
    rules: &Rules,
    mounts: &Mounts,
    paths: &BTreeSet<String>,
) -> Result<Scan> {
    let mut walk = Walk::new(dest, index, limits, rules, mounts);
    let mut disk = Disk::default();
    let mut queue: Vec<String> = paths.iter().cloned().collect();
    let mut handled = BTreeSet::new();
    let mut maybe_gone = BTreeSet::new();
    while let Some(rel) = queue.pop() {
        if !handled.insert(rel.clone()) {
            continue;
        }
        if validate_key(&rel).is_err() {
            walk.out.skipped.push(Skipped::new(&rel, SkipWhy::BadPath));
            continue;
        }
        if rel
            .split('/')
            .enumerate()
            .any(|(i, name)| walk.passes_over(name, i == 0))
        {
            continue;
        }
        match disk.find(dest, mounts, &rel)? {
            Found::Here(md, dev) => {
                if walk.entry(&rel, &md, dev)? {
                    walk.tree(dest.join(&rel), rel.clone())?;
                }
            }
            // Renamed by case: the name on disk is looked at, the given one counts as gone.
            Found::Respelled(actual) => queue.push(actual),
            Found::Gone | Found::Held => {}
            // There, under a spelling that cannot be told: read the folder above.
            Found::Unclear => match rel.rsplit_once('/') {
                Some((above, _)) => queue.push(above.to_owned()),
                None => return scan_held(dest, index, limits, rules, mounts),
            },
        }
        // A file that became a folder is named only by what is now under it.
        for (end, _) in rel.match_indices('/') {
            let above = &rel[..end];
            match disk.find(dest, mounts, above)? {
                // Left out with all in it, which the whole scan finds on its way down.
                Found::Here(md, dev) if md.is_dir() && rules.ignored(above, true) => {
                    walk.entry(above, &md, dev)?;
                }
                Found::Here(md, _) if md.is_dir() => {}
                // A folder that became a file: the file is new too.
                Found::Here(..) => queue.push(above.to_owned()),
                _ => {}
            }
            if let Some((k, _)) = index.entries.get_key_value(above)
                && !matches!(disk.find(dest, mounts, above)?, Found::Here(ref md, _) if !md.is_dir())
            {
                maybe_gone.insert(k.clone());
            }
        }
        let below = format!("{rel}/");
        maybe_gone.extend(index.entries.get_key_value(&rel).map(|(k, _)| k.clone()));
        maybe_gone.extend(
            index
                .entries
                .range(below.clone()..)
                .map(|(k, _)| k)
                .take_while(|k| k.starts_with(&below))
                .cloned(),
        );
    }
    // One name of a rename by case is enough: an index path that differs from a new file only by
    // case, and is no longer spelled so on disk, is gone.
    let new: BTreeSet<String> = walk
        .out
        .changes
        .iter()
        .filter(|c| c.kind == ChangeKind::Create)
        .map(|c| c.path.to_lowercase())
        .collect();
    if !new.is_empty() {
        for k in index
            .entries
            .keys()
            .filter(|k| new.contains(&k.to_lowercase()))
        {
            if !matches!(disk.find(dest, mounts, k)?, Found::Here(..)) {
                maybe_gone.insert(k.clone());
            }
        }
    }
    walk.deleted(
        maybe_gone
            .iter()
            .filter_map(|k| index.entries.get_key_value(k)),
    );
    let mut out = walk.finish();
    out.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    out.skipped.dedup();
    Ok(out)
}

enum Found {
    /// The path and its device.
    Here(std::fs::Metadata, u64),
    /// It is there under other case; this is the spelling on disk.
    Respelled(String),
    Gone,
    /// It is a held folder or under one; the walk reports it.
    Held,
    Unclear,
}

/// Folder listings read so far: a case-insensitive volume opens `readme.md` for `Readme.md`, so a
/// path is compared name by name with what is spelled on disk.
#[derive(Default)]
struct Disk(HashMap<PathBuf, BTreeSet<String>>);

impl Disk {
    fn find(&mut self, dest: &Path, mounts: &Mounts, rel: &str) -> Result<Found> {
        let mut at = dest.to_path_buf();
        let mut spelled = Vec::new();
        let mut respelled = false;
        for name in rel.split('/') {
            // Nothing is found through a link or under a file: it is not in this drive.
            if !spelled.is_empty() && !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
                return Ok(Found::Gone);
            }
            if !self.0.contains_key(&at) {
                let names = std::fs::read_dir(&at)?
                    .filter_map(|e| e.map(|e| e.file_name().into_string().ok()).transpose())
                    .collect::<std::io::Result<_>>()?;
                self.0.insert(at.clone(), names);
            }
            let names = &self.0[&at];
            let on_disk = if names.contains(name) {
                name.to_owned()
            } else {
                let lower = name.to_lowercase();
                match names.iter().find(|n| n.to_lowercase() == lower) {
                    Some(other) => {
                        respelled = true;
                        other.clone()
                    }
                    None if std::fs::symlink_metadata(at.join(name)).is_ok() => {
                        return Ok(Found::Unclear);
                    }
                    None => return Ok(Found::Gone),
                }
            };
            at.push(&on_disk);
            spelled.push(on_disk);
            // Before the next folder is listed: nothing under a mount is read.
            if mounts.holding_dir(&spelled.join("/")) {
                return Ok(Found::Held);
            }
        }
        if respelled {
            return Ok(Found::Respelled(spelled.join("/")));
        }
        match probe(&at) {
            Ok((md, dev)) => Ok(Found::Here(md, dev)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Found::Gone),
            Err(e) => Err(e.into()),
        }
    }
}
