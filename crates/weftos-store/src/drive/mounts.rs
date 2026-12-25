//! Mount points inside a drive are held. A folder on another device than the drive's root is
//! somebody else's tree: nothing under it is sent, deleted, placed, moved or evicted, no walk goes
//! into it, and its index entries stay as they are. A run says so ([`SkipWhy::MountPoint`]) unless
//! the ignore file names the folder.
//!
//! The device alone does not cover the time after an unmount: the folder left behind can be empty
//! while the index still lists what was in it. So the index remembers each mount point a run has
//! met (`Index::mounts`), and one that holds none of its synced files stays held until they are
//! back or the folder is removed.
//!
//! Unix only: elsewhere every path is on one device and no mount is told apart.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::index::{Index, Placement};
use super::{DRIVE_DIR, Rules, SkipWhy, Skipped};
use crate::lock_ext::LockExt;

/// Why a path is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Mounted,
    Emptied,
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
                "was a mount point and holds none of the files synced under it: put them back, or remove the folder to delete them"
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

/// The held folders of one drive, for one run.
pub(crate) struct Mounts {
    dest: PathBuf,
    root: Option<u64>,
    emptied: BTreeSet<String>,
    /// Held paths this run has come across.
    met: Mutex<BTreeMap<String, Held>>,
    /// Looks already taken, so a plan over many paths asks once per folder.
    looked: Mutex<HashMap<String, Step>>,
}

impl Mounts {
    /// By device alone, for a last look before a write.
    pub(crate) fn of(dest: &Path) -> Self {
        let root = std::fs::metadata(dest).ok().map(|md| device(&md));
        #[cfg(test)]
        let root = root.and_then(|dev| fake::device(dest, dev).ok());
        Self {
            dest: dest.to_owned(),
            root,
            emptied: BTreeSet::new(),
            met: Mutex::default(),
            looked: Mutex::default(),
        }
    }

    /// With the folders `index` remembers as mount points and that are still without their files.
    pub(crate) fn look(dest: &Path, index: &Index) -> Self {
        let mut mounts = Self::of(dest);
        for point in &index.mounts {
            if mounts.held_at(point, false).is_none()
                && matches!(mounts.at(point), Step::Folder)
                && left_empty(dest, point, index)
            {
                mounts.emptied.insert(point.clone());
            }
        }
        // Looks taken before a point was known to be empty would still call it ordinary.
        mounts.looked.lock_or_die("drive mounts").clear();
        mounts
    }

    /// [`Self::look`], and forget the remembered points that are ordinary paths again.
    pub(crate) fn settle(dest: &Path, index: &mut Index) -> Self {
        let mounts = Self::look(dest, index);
        index
            .mounts
            .retain(|point| mounts.held_at(point, false).is_some());
        mounts
    }

    /// Count every remembered point that is still held as come across, so a run that looks at
    /// nothing under it says so all the same.
    pub(crate) fn note_recorded(&self, index: &Index) {
        for point in &index.mounts {
            self.holding(point);
        }
    }

    /// Is the folder `rel`, seen on device `dev` and with no held folder above it, held?
    pub(crate) fn is_point(&self, rel: &str, dev: u64) -> bool {
        let held = self.kind(rel, dev);
        if let Some(held) = held {
            self.note(rel, held);
        }
        held.is_some()
    }

    /// Is `rel` a held folder, or under one? Nothing below the first such folder is looked at.
    pub(crate) fn holding(&self, rel: &str) -> bool {
        self.held(rel, true)
    }

    /// [`Self::holding`] by a fresh look: a mount can appear while a run is under way.
    pub(crate) fn holding_now(&self, rel: &str) -> bool {
        self.held(rel, false)
    }

    fn held(&self, rel: &str, cached: bool) -> bool {
        let held = self.held_at(rel, cached);
        if let Some((point, held)) = held {
            self.note(point, held);
        }
        held.is_some()
    }

    /// The first held path on the way down to `rel`, `rel` included.
    fn held_at<'r>(&self, rel: &'r str, cached: bool) -> Option<(&'r str, Held)> {
        for end in rel.match_indices('/').map(|(i, _)| i).chain([rel.len()]) {
            let path = &rel[..end];
            let known = cached
                .then(|| self.looked.lock_or_die("drive mounts").get(path).copied())
                .flatten();
            let step = known.unwrap_or_else(|| {
                let step = self.at(path);
                self.looked
                    .lock_or_die("drive mounts")
                    .insert(path.to_owned(), step);
                step
            });
            match step {
                Step::Held(held) => return Some((path, held)),
                Step::Folder => {}
                Step::End => break,
            }
        }
        None
    }

    fn at(&self, rel: &str) -> Step {
        match probe(&self.dest.join(rel)) {
            Ok((md, dev)) if md.is_dir() => self.kind(rel, dev).map_or(Step::Folder, Step::Held),
            Ok(_) => Step::End,
            Err(e) if is_absent(&e) => Step::End,
            Err(_) => Step::Held(Held::Unreadable),
        }
    }

    fn kind(&self, rel: &str, dev: u64) -> Option<Held> {
        if self.root.is_some_and(|root| root != dev) {
            Some(Held::Mounted)
        } else {
            self.emptied.contains(rel).then_some(Held::Emptied)
        }
    }

    fn note(&self, rel: &str, held: Held) {
        self.met
            .lock_or_die("drive mounts")
            .insert(rel.to_owned(), held);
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
        dir.starts_with(self.dest.join(DRIVE_DIR))
            || probe(dir).is_ok_and(|(_, dev)| self.root.is_none_or(|root| root == dev))
    }

    /// Add the points come across to what `index` remembers.
    pub(crate) fn remember(&self, index: &mut Index) {
        index
            .mounts
            .extend(self.met.lock_or_die("drive mounts").keys().cloned());
    }

    /// One entry for each held path come across that `rules` does not leave out anyway.
    pub(crate) fn report(&self, rules: &Rules) -> Vec<Skipped> {
        self.met
            .lock_or_die("drive mounts")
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

/// The index lists files under `point` that were on disk, and not one of them is there.
fn left_empty(dest: &Path, point: &str, index: &Index) -> bool {
    let below = format!("{point}/");
    let mut synced = index
        .entries
        .range(below.clone()..)
        .take_while(|(rel, _)| rel.starts_with(&below))
        .filter(|(_, e)| e.placement != Placement::Virtual)
        .peekable();
    // An empty folder needs no look at each file.
    synced.peek().is_some()
        && (std::fs::read_dir(dest.join(point)).is_ok_and(|mut d| d.next().is_none())
            || synced.all(|(rel, _)| std::fs::symlink_metadata(dest.join(rel)).is_err()))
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
    let md = std::fs::symlink_metadata(path)?;
    let dev = device(&md);
    #[cfg(test)]
    let dev = fake::device(path, dev)?;
    Ok((md, dev))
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

/// A mount table for tests, keyed by full path, so tests in parallel do not see each other's.
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    #[derive(Default)]
    struct Table {
        /// `true`: a dead mount, every look at it fails.
        points: BTreeMap<PathBuf, bool>,
        /// Looks taken strictly below a mount point.
        below: BTreeSet<PathBuf>,
    }

    fn table() -> MutexGuard<'static, Table> {
        static T: OnceLock<Mutex<Table>> = OnceLock::new();
        T.get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn mount(path: &Path) {
        table().points.insert(path.to_owned(), false);
    }

    pub(crate) fn dead(path: &Path) {
        table().points.insert(path.to_owned(), true);
    }

    pub(crate) fn unmount(path: &Path) {
        table().points.remove(path);
    }

    /// What was looked at under `path` while something was mounted on it.
    pub(crate) fn looked_below(path: &Path) -> Vec<PathBuf> {
        table()
            .below
            .iter()
            .filter(|p| p.starts_with(path))
            .cloned()
            .collect()
    }

    pub(super) fn device(path: &Path, real: u64) -> io::Result<u64> {
        let mut t = table();
        let Some((point, dead)) = path
            .ancestors()
            .find_map(|a| t.points.get_key_value(a))
            .map(|(p, d)| (p.clone(), *d))
        else {
            return Ok(real);
        };
        if point != path {
            t.below.insert(path.to_owned());
        }
        if dead {
            return Err(io::Error::from(io::ErrorKind::NotConnected));
        }
        Ok(real.wrapping_add(1))
    }
}
