//! Mount points inside a drive are held. A folder on another device than the drive's root is
//! somebody else's tree: nothing under it is sent, deleted, placed, moved or evicted, no walk goes
//! into it, and its index entries stay as they are. A run says so ([`SkipWhy::MountPoint`]) unless
//! the ignore file names the folder.
//!
//! The device alone does not cover the time after an unmount: the folder left behind is empty, or
//! holds what was written into it, while the index still lists what was synced there. So the index
//! remembers each mount point a run has met (`Index::mounts`). One stays held until every file
//! synced under it is back as it was. A removed one is let go only by a walk of the whole tree
//! that finds no mount point which may be the same one under a new name.
//!
//! One [`Mounts`] serves one run, and a path it has found held stays held until the run ends,
//! whatever is mounted or unmounted meanwhile. A mount can also appear during a run, so whatever
//! writes, moves or removes asks [`Mounts::holding_now`] immediately before it does.
//!
//! Unix only: elsewhere every path is on one device and no mount is told apart.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use super::index::{Entry, Index, Local, Placement, local_state};
use super::{DRIVE_DIR, Rules, SkipWhy, Skipped};
use crate::lock_ext::LockExt;

/// Why a path is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Mounted,
    /// A remembered point, not mounted now and without all of its files.
    Emptied,
    /// A remembered point that is not a folder now.
    Gone,
    /// Gone, while a mount point that may be it under a new name is there.
    Moved,
    /// It is there and cannot be looked at, as under a mount that stopped answering.
    Unreadable,
}

impl Held {
    fn detail(self) -> &'static str {
        match self {
            Self::Mounted => {
                "a mount point: nothing under it is synced; unmount it, or list it in the ignore file"
            }
            Self::Emptied => {
                "was a mount point and the files synced under it are not all back as they were: put them back, or move the folder out of the drive and push"
            }
            Self::Gone => {
                "was a mount point and is gone: the next whole push deletes what was synced under it"
            }
            Self::Moved => {
                "was a mount point and is gone, and there is another one that may be it (was a folder above renamed?): nothing synced under it is deleted while that one is there"
            }
            Self::Unreadable => {
                "cannot be looked at (a mount that stopped answering?): nothing under it is synced"
            }
        }
    }
}

/// What one look at a path says about what is under it.
#[derive(Debug, Clone, Copy)]
enum Step {
    Folder,
    /// Missing, a file or a link: nothing of this drive is under it.
    End,
    Held(Held),
}

#[derive(Default)]
struct Seen {
    /// Every path this run has found held.
    held: BTreeMap<String, Held>,
    /// Folders looked at and not held, so a plan over many paths asks once per folder.
    looked: HashMap<String, Step>,
    /// Remembered points this run has let go.
    released: BTreeSet<String>,
}

/// The held folders of one drive, for one run.
pub(crate) struct Mounts {
    dest: PathBuf,
    root: Option<u64>,
    /// The points the index remembered when the run began.
    known: BTreeSet<String>,
    seen: Mutex<Seen>,
}

impl Mounts {
    /// By device alone, with nothing remembered.
    pub(crate) fn of(dest: &Path) -> Self {
        let root = std::fs::metadata(dest).ok().map(|md| device(&md));
        #[cfg(test)]
        let root = root.and_then(|dev| fake::device(dest, dev).ok());
        Self {
            dest: dest.to_owned(),
            root,
            known: BTreeSet::new(),
            seen: Mutex::default(),
        }
    }

    /// With every point `index` remembers that cannot be let go yet held.
    pub(crate) fn look(dest: &Path, index: &Index) -> Self {
        let mut mounts = Self::of(dest);
        mounts.known.clone_from(&index.mounts);
        for point in &index.mounts {
            if mounts.holding_now(point) {
                continue;
            }
            if !mounts.is_folder(point) {
                mounts.note(point, Held::Gone);
            } else if not_back(dest, point, index) {
                mounts.note(point, Held::Emptied);
            }
        }
        mounts
    }

    /// [`Self::look`], and forget the remembered points that are ordinary folders again.
    pub(crate) fn settle(dest: &Path, index: &mut Index) -> Self {
        let mounts = Self::look(dest, index);
        index
            .mounts
            .retain(|point| held_on_the_way(&mounts.seen().held, point));
        mounts
    }

    /// After a walk of the whole tree: let go of the remembered points that are gone, unless a
    /// mount point is there that the index has nothing synced under, or did not know of. That one
    /// may be a gone point whose parent was renamed, and then its files are not deleted ones.
    pub(crate) fn walked(&self, index: &Index) {
        let (gone, arrived) = {
            let seen = self.seen();
            let gone: Vec<String> = seen
                .held
                .iter()
                .filter(|(_, held)| **held == Held::Gone)
                .map(|(point, _)| point.clone())
                .collect();
            let arrived = seen.held.iter().any(|(point, held)| {
                matches!(held, Held::Mounted | Held::Unreadable)
                    && (!self.known.contains(point) || below(index, point).next().is_none())
            });
            (gone, arrived)
        };
        for point in gone {
            if arrived {
                self.seen().held.insert(point, Held::Moved);
            } else if !self.is_folder(&point) {
                let mut seen = self.seen();
                seen.held.remove(&point);
                seen.released.insert(point);
            }
        }
    }

    /// Is the folder `rel`, seen on device `dev` and with no held folder above it, held?
    pub(crate) fn is_point(&self, rel: &str, dev: u64) -> bool {
        if self.elsewhere(dev) {
            self.note(rel, Held::Mounted);
            return true;
        }
        self.seen().held.contains_key(rel)
    }

    /// Is a folder above `rel` held, or has this run found `rel` itself held? `rel` is not looked
    /// at, so this is for a path that holds a file; a plan asks it once per file and it looks
    /// once per folder.
    pub(crate) fn holding(&self, rel: &str) -> bool {
        {
            let seen = self.seen();
            if held_on_the_way(&seen.held, rel) {
                return true;
            }
            // A folder is only kept once all above it were found ordinary.
            match rel.rsplit_once('/') {
                Some((parent, _)) if !seen.looked.contains_key(parent) => {}
                _ => return false,
            }
        }
        for (end, _) in rel.match_indices('/') {
            let path = &rel[..end];
            let known = self.seen().looked.get(path).copied();
            let step = known.unwrap_or_else(|| {
                let step = self.at(path);
                if !matches!(step, Step::Held(_)) {
                    self.seen().looked.insert(path.to_owned(), step);
                }
                step
            });
            match step {
                Step::Folder => {}
                Step::End => break,
                Step::Held(held) => {
                    self.note(path, held);
                    return true;
                }
            }
        }
        false
    }

    /// [`Self::holding`] for a path that may itself be a folder: it is looked at too.
    pub(crate) fn holding_dir(&self, rel: &str) -> bool {
        if self.holding(rel) {
            return true;
        }
        if rel.is_empty() {
            return false;
        }
        let Step::Held(held) = self.at(rel) else {
            return false;
        };
        self.note(rel, held);
        true
    }

    /// [`Self::holding_dir`] by a fresh look at every folder on the way, for right before a write,
    /// a rename or a removal. A path this run has already found held stays held.
    pub(crate) fn holding_now(&self, rel: &str) -> bool {
        if held_on_the_way(&self.seen().held, rel) {
            return true;
        }
        if rel.is_empty() {
            return false;
        }
        for path in on_the_way(rel) {
            match self.at(path) {
                Step::Folder => {}
                Step::End => break,
                Step::Held(held) => {
                    self.note(path, held);
                    return true;
                }
            }
        }
        false
    }

    fn at(&self, rel: &str) -> Step {
        match probe(&self.dest.join(rel)) {
            Ok((md, dev)) if md.is_dir() => {
                if self.elsewhere(dev) {
                    Step::Held(Held::Mounted)
                } else {
                    Step::Folder
                }
            }
            Ok(_) => Step::End,
            Err(e) if is_absent(&e) => Step::End,
            Err(_) => Step::Held(Held::Unreadable),
        }
    }

    fn elsewhere(&self, dev: u64) -> bool {
        self.root.is_some_and(|root| root != dev)
    }

    fn is_folder(&self, rel: &str) -> bool {
        probe(&self.dest.join(rel)).is_ok_and(|(md, _)| md.is_dir())
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock_or_die("drive mounts")
    }

    /// The first reason found for a path stands for the run.
    fn note(&self, rel: &str, held: Held) {
        self.seen().held.entry(rel.to_owned()).or_insert(held);
    }

    /// `rel` could not be looked at, though it is there.
    pub(crate) fn unreadable(&self, rel: &str) {
        self.note(rel, Held::Unreadable);
    }

    /// Is there a held folder anywhere under the folder `rel` (the root when empty)? Walks the
    /// folders under it, none of the held ones.
    pub(crate) fn contains_point(&self, rel: &str) -> bool {
        let mut stack = vec![rel.to_owned()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(self.dest.join(&dir)) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if dir.is_empty() && name == DRIVE_DIR {
                    continue;
                }
                let below = if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                };
                match self.at(&below) {
                    Step::Held(_) => return true,
                    Step::Folder if self.seen().held.contains_key(&below) => return true,
                    Step::Folder => stack.push(below),
                    Step::End => {}
                }
            }
        }
        false
    }

    /// May a walk that removes the drive's own leftovers go into `dir`? The state folder is the
    /// drive's wherever it is mounted from.
    pub(crate) fn enters(&self, dir: &Path) -> bool {
        self.state(dir) || self.rel(dir).is_some_and(|rel| !self.holding_dir(&rel))
    }

    /// [`Self::enters`] by a fresh look, right before a leftover in `dir` is removed.
    pub(crate) fn may_remove_in(&self, dir: &Path) -> bool {
        self.state(dir) || self.rel(dir).is_some_and(|rel| !self.holding_now(&rel))
    }

    fn state(&self, dir: &Path) -> bool {
        dir.starts_with(self.dest.join(DRIVE_DIR))
    }

    /// The path of `dir` in the drive; `None` for one the drive cannot name.
    fn rel(&self, dir: &Path) -> Option<String> {
        let rel = dir.strip_prefix(&self.dest).ok()?.to_str()?;
        Some(rel.replace(std::path::MAIN_SEPARATOR, "/"))
    }

    /// Bring what `index` remembers up to what the run has found.
    pub(crate) fn remember(&self, index: &mut Index) {
        let seen = self.seen();
        index.mounts.retain(|point| !seen.released.contains(point));
        index.mounts.extend(seen.held.keys().cloned());
    }

    /// One entry for each held path that `rules` does not leave out anyway.
    pub(crate) fn report(&self, rules: &Rules) -> Vec<Skipped> {
        self.seen()
            .held
            .iter()
            .filter(|(point, _)| !rules.ignored(point, true))
            .map(|(point, held)| {
                let path = if *held == Held::Unreadable {
                    point.clone()
                } else {
                    format!("{point}/")
                };
                Skipped {
                    path,
                    why: SkipWhy::MountPoint,
                    detail: held.detail().into(),
                }
            })
            .collect()
    }
}

/// The paths from the top folder of `rel` down to `rel` itself.
fn on_the_way(rel: &str) -> impl Iterator<Item = &str> {
    rel.match_indices('/')
        .map(|(end, _)| &rel[..end])
        .chain([rel])
}

/// Is `rel`, or a folder above it, one of `held`?
fn held_on_the_way(held: &BTreeMap<String, Held>, rel: &str) -> bool {
    !held.is_empty() && on_the_way(rel).any(|path| held.contains_key(path))
}

/// The index entries under the folder `point`.
fn below<'i>(index: &'i Index, point: &str) -> impl Iterator<Item = (&'i String, &'i Entry)> {
    let below = format!("{point}/");
    index
        .entries
        .range(below.clone()..)
        .take_while(move |(rel, _)| rel.starts_with(&below))
}

/// Is a file synced under `point` missing, or not as it was? Until all are back the folder may
/// only be the bare one an unmount leaves, with something written into it, and taking it for the
/// drive's would delete every other file. One open in conflict is not counted: nothing is sent or
/// deleted for it anyway.
fn not_back(dest: &Path, point: &str, index: &Index) -> bool {
    below(index, point).any(|(rel, e)| {
        e.placement != Placement::Virtual
            && !index.conflicts.contains_key(rel)
            && !matches!(
                local_state(dest, rel, Some(e), u64::MAX, e.link),
                Ok(Local::Unchanged)
            )
    })
}

/// A failed look that means there is nothing there, not that it cannot be seen.
pub(crate) fn is_absent(e: &io::Error) -> bool {
    use io::ErrorKind::{InvalidFilename, InvalidInput, NotADirectory, NotFound};
    matches!(
        e.kind(),
        NotFound | NotADirectory | InvalidFilename | InvalidInput
    )
}

/// The metadata of `path` itself (no link followed) and the device it is on. Every look this
/// module takes goes through here, so a test can stand in a mount table.
pub(crate) fn probe(path: &Path) -> io::Result<(std::fs::Metadata, u64)> {
    let found = std::fs::symlink_metadata(path).map(|md| {
        let dev = device(&md);
        (md, dev)
    });
    #[cfg(test)]
    let found = found.and_then(|(md, dev)| Ok((md, fake::device(path, dev)?)));
    #[cfg(test)]
    fake::after_look(path);
    found
}

#[cfg(unix)]
fn device(md: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.dev()
}

/// No device numbers here: nothing is told apart from the drive's root.
#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

#[cfg(test)]
pub(crate) mod fake;
