//! Replacing or removing a file that a user may be writing.
//!
//! A run looks at a file, which can take long (it is hashed), and only then replaces or removes
//! it. It may do so only if the file is still what it looked at; when it is not, the path is left
//! for the next run, which records a conflict.
//!
//! What is left open: a write that lands between the last look and the call that replaces or
//! removes the file (the two are adjacent), and a program that holds the file open and writes to
//! it afterwards.

use std::path::Path;

use super::index::mtime_ns;

/// What a `stat` saw at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    node: (u64, u64),
    len: u64,
    mtime_ns: u64,
    ctime_ns: i128,
    link: bool,
}

impl Seen {
    pub(crate) fn from_md(md: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let (node, ctime_ns) = {
            use std::os::unix::fs::MetadataExt;
            let ctime = i128::from(md.ctime()) * 1_000_000_000 + i128::from(md.ctime_nsec());
            ((md.dev(), md.ino()), ctime)
        };
        #[cfg(not(unix))]
        let (node, ctime_ns) = ((0, 0), 0);
        Self {
            node,
            len: md.len(),
            mtime_ns: mtime_ns(md),
            ctime_ns,
            link: md.is_symlink(),
        }
    }

    /// `None` when nothing can be seen there.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|md| Self::from_md(&md))
    }
}

#[cfg(test)]
type Hook = Box<dyn FnMut(&Path)>;

#[cfg(test)]
thread_local! {
    /// Set by a test to write to a file between a run's first look at it and its last.
    pub(crate) static BEFORE_LAST_LOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

/// The last look before `path` is replaced or removed: whether it is still `seen`, or still
/// absent when `seen` is `None`.
pub(crate) fn unchanged(path: &Path, seen: Option<Seen>) -> bool {
    #[cfg(test)]
    BEFORE_LAST_LOOK.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(path);
        }
    });
    Seen::of(path) == seen
}
