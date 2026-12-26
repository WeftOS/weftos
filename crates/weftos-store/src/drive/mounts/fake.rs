//! A mount table for tests, keyed by full path, so tests in parallel do not see each other's.
//! A test can also act between two looks ([`on_look`]), and ask what was looked at ([`watch`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

type Then = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Table {
    /// `true`: a dead mount, every look at it fails.
    points: BTreeMap<PathBuf, bool>,
    /// Looks taken strictly below a mount point.
    below: BTreeSet<PathBuf>,
    /// Looks left before each call is made.
    hooks: BTreeMap<PathBuf, (usize, Then)>,
    watched: Vec<PathBuf>,
    /// Looks taken under a watched folder, in order.
    looks: Vec<PathBuf>,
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

/// Call `then` once, right after the `nth` look at `path` has its answer.
pub(crate) fn on_look(path: &Path, nth: usize, then: impl FnOnce() + Send + 'static) {
    table().hooks.insert(path.to_owned(), (nth, Box::new(then)));
}

/// Start writing down the looks taken under `root`.
pub(crate) fn watch(root: &Path) {
    table().watched.push(root.to_owned());
}

pub(crate) fn looks(root: &Path) -> Vec<PathBuf> {
    table()
        .looks
        .iter()
        .filter(|p| p.starts_with(root))
        .cloned()
        .collect()
}

pub(super) fn after_look(path: &Path) {
    let then = {
        let mut t = table();
        if t.watched.iter().any(|w| path.starts_with(w)) {
            t.looks.push(path.to_owned());
        }
        match t.hooks.get_mut(path) {
            Some((left, _)) if *left > 1 => {
                *left -= 1;
                None
            }
            Some(_) => t.hooks.remove(path).map(|(_, then)| then),
            None => None,
        }
    };
    // Outside the lock: it mounts.
    if let Some(then) = then {
        then();
    }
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
