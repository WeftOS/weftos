//! A small process-wide cache of decrypted sealed sets, keyed on the file's identity.
//!
//! Every write path reloads the owner's set so another handle's registration is seen at once.
//! Reading, decrypting and parsing the file each time is wasted work when it has not changed.
//! The set is replaced by temp-file-and-rename on every save, so a change moves the inode
//! (on Unix) and almost always the modification time and length; all three are compared, plus
//! a fingerprint of the key so a set decrypted under one key is never served for another.

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::OwnerKey;
use crate::sealed::SealedSet;

/// Most files remembered; past it the cache starts over (a tool run touches few).
const MAX_FILES: usize = 64;

/// What identifies one version of the file under one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    inode: Option<u64>,
    key: [u8; 32],
}

impl Stamp {
    pub(crate) fn of(meta: &Metadata, key: &OwnerKey) -> Self {
        #[cfg(unix)]
        let inode = {
            use std::os::unix::fs::MetadataExt;
            Some(meta.ino())
        };
        #[cfg(not(unix))]
        let inode = None;
        Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            inode,
            key: key.hash_key(),
        }
    }
}

type Map = HashMap<PathBuf, (Stamp, SealedSet)>;

fn map() -> &'static Mutex<Map> {
    static CACHE: OnceLock<Mutex<Map>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn get(path: &Path, stamp: &Stamp) -> Option<SealedSet> {
    let guard = map().lock().expect("sealed cache lock poisoned");
    guard
        .get(path)
        .filter(|(s, _)| s == stamp)
        .map(|(_, set)| set.clone())
}

pub(crate) fn put(path: &Path, stamp: Stamp, set: &SealedSet) {
    let mut guard = map().lock().expect("sealed cache lock poisoned");
    if guard.len() >= MAX_FILES && !guard.contains_key(path) {
        guard.clear();
    }
    guard.insert(path.to_path_buf(), (stamp, set.clone()));
}

pub(crate) fn forget(path: &Path) {
    map()
        .lock()
        .expect("sealed cache lock poisoned")
        .remove(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::PlaceholderKind;
    use crate::sealed::RegValue;

    fn set_of(key: &OwnerKey, registration: &str, value: &str) -> SealedSet {
        let mut s = SealedSet::default();
        s.add(
            key,
            registration,
            10,
            &[RegValue {
                value: value.into(),
                kind: PlaceholderKind::Code,
            }],
        );
        s
    }

    fn registrations(s: &SealedSet) -> Vec<&str> {
        s.entries.iter().map(|e| e.registration.as_str()).collect()
    }

    /// A save by rename is seen by the next load, even from a handle that loaded before it.
    /// Planted defect: the stamp compares equal whatever the file is, so the old set is served.
    #[test]
    fn a_saved_change_is_seen_by_the_next_load() {
        let key = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        set_of(&key, "reg-a", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save a");
        let first = SealedSet::load(dir.path(), &key).expect("load a");
        assert_eq!(registrations(&first), ["reg-a"]);
        set_of(&key, "reg-b", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save b");
        let second = SealedSet::load(dir.path(), &key).expect("load b");
        assert_eq!(registrations(&second), ["reg-b"]);
    }

    /// A file whose identity is unchanged is served from memory (the point of the cache): a
    /// same-size overwrite in place with the old modification time is not re-read.
    #[test]
    fn an_unchanged_file_is_served_from_memory() {
        let key = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        set_of(&key, "reg-a", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save");
        SealedSet::load(dir.path(), &key).expect("first load fills the cache");
        let path = SealedSet::path(dir.path());
        let meta = std::fs::metadata(&path).expect("meta");
        let junk = vec![0u8; usize::try_from(meta.len()).expect("small")];
        std::fs::write(&path, junk).expect("overwrite in place");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open");
        f.set_modified(meta.modified().expect("mtime"))
            .expect("restore mtime");
        let again = SealedSet::load(dir.path(), &key).expect("served from memory");
        assert_eq!(registrations(&again), ["reg-a"]);
    }

    /// A change of modification time re-reads the file (here the junk fails to decrypt).
    #[test]
    fn a_changed_modification_time_reads_the_file_again() {
        let key = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        set_of(&key, "reg-a", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save");
        SealedSet::load(dir.path(), &key).expect("fills the cache");
        let path = SealedSet::path(dir.path());
        let meta = std::fs::metadata(&path).expect("meta");
        std::fs::write(
            &path,
            vec![0u8; usize::try_from(meta.len()).expect("small")],
        )
        .expect("overwrite");
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open");
        f.set_modified(meta.modified().expect("mtime") + std::time::Duration::from_secs(5))
            .expect("move mtime");
        let got = SealedSet::load(dir.path(), &key);
        assert!(
            matches!(got, Err(crate::Error::SealedSetUnavailable)),
            "{got:?}"
        );
    }

    /// A set decrypted under one key is never served for another.
    /// Planted defect: the key fingerprint is left out of the stamp.
    #[test]
    fn a_cached_set_is_not_served_to_another_key() {
        let key = OwnerKey::generate();
        let other = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        set_of(&key, "reg-a", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save");
        SealedSet::load(dir.path(), &key).expect("fills the cache");
        let got = SealedSet::load(dir.path(), &other);
        assert!(
            matches!(got, Err(crate::Error::SealedSetUnavailable)),
            "{got:?}"
        );
    }

    /// A removed file is an empty set, not the cached one.
    #[test]
    fn a_removed_file_is_an_empty_set() {
        let key = OwnerKey::generate();
        let dir = tempfile::tempdir().expect("tempdir");
        set_of(&key, "reg-a", "Zq9Zq9Zq9")
            .save(dir.path(), &key)
            .expect("save");
        SealedSet::load(dir.path(), &key).expect("fills the cache");
        std::fs::remove_file(SealedSet::path(dir.path())).expect("remove");
        assert!(
            SealedSet::load(dir.path(), &key)
                .expect("load")
                .entries
                .is_empty()
        );
    }
}
