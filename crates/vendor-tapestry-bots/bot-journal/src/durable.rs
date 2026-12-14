//! Directory durability after a rename (TS-18 write order): a rename is durable only once
//! the directory that holds the new name is synced.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::Error;

#[cfg(test)]
thread_local! {
    /// File syncs done on this thread through this module (tests only).
    static FILE_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Directory syncs done on this thread through this module (tests only).
    static DIR_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many directories this thread has synced through [`sync_dir`] (tests only).
#[cfg(test)]
pub(crate) fn dir_syncs() -> usize {
    DIR_SYNCS.with(std::cell::Cell::get)
}

/// How many file contents this thread has synced through [`write_synced`] (tests only).
#[cfg(test)]
pub(crate) fn file_syncs() -> usize {
    FILE_SYNCS.with(std::cell::Cell::get)
}

/// Writes `bytes` to `path` (created or truncated) and syncs the file's contents.
///
/// # Errors
///
/// I/O failures of the create, write or sync.
pub(crate) fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let mut f = fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    #[cfg(test)]
    FILE_SYNCS.with(|c| c.set(c.get() + 1));
    Ok(())
}

/// Replaces `path` crash-safely: the bytes go to `tmp` (same directory) and are synced, then
/// `tmp` is renamed over `path` and the directory is synced. After a crash `path` holds the
/// old content or the new content, never a partial file.
///
/// # Errors
///
/// I/O failures of any step.
pub fn write_synced_replace(tmp: &Path, path: &Path, bytes: &[u8]) -> Result<(), Error> {
    write_synced(tmp, bytes)?;
    rename_synced(tmp, path)
}

/// Renames `from` to `to`, then syncs the directory that holds `to`.
///
/// # Errors
///
/// I/O failures of the rename or the directory sync.
pub fn rename_synced(from: &Path, to: &Path) -> Result<(), Error> {
    fs::rename(from, to)?;
    if let Some(parent) = to.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

/// Creates `dir` and every missing ancestor, then syncs each new directory and the entry that
/// names it in its parent, so the directories survive a power loss.
///
/// # Errors
///
/// I/O failures.
pub fn create_dir_all_synced(dir: &Path) -> Result<(), Error> {
    let mut missing = Vec::new();
    let mut cur = Some(dir);
    while let Some(d) = cur.filter(|d| !d.as_os_str().is_empty() && !d.exists()) {
        missing.push(d);
        cur = d.parent();
    }
    fs::create_dir_all(dir)?;
    for d in missing.into_iter().rev() {
        sync_dir(d)?;
        if let Some(parent) = d.parent().filter(|p| !p.as_os_str().is_empty()) {
            sync_dir(parent)?;
        }
    }
    Ok(())
}

/// Syncs the directory that holds `path` when `path` was just created (it did not exist
/// before the open that made it), so the new entry survives a power loss.
///
/// # Errors
///
/// I/O failures of the directory sync.
pub(crate) fn sync_if_created(existed: bool, path: &Path) -> Result<(), Error> {
    if existed {
        return Ok(());
    }
    match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => sync_dir(parent),
        None => Ok(()),
    }
}

/// Checks that `name` is safe to use as one path component: not empty, not `.` or `..`, and
/// without a path separator or NUL.
///
/// # Errors
///
/// [`Error::BadName`] otherwise.
pub(crate) fn path_component(name: &str) -> Result<&str, Error> {
    let bad = name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']);
    if bad {
        Err(Error::BadName(name.chars().take(64).collect()))
    } else {
        Ok(name)
    }
}

/// Syncs a directory's entries to disk. Platforms that cannot open a directory as a file
/// (it fails with permission denied there) have no directory sync; that case is a no-op.
///
/// # Errors
///
/// Any other I/O failure.
pub fn sync_dir(dir: &Path) -> Result<(), Error> {
    #[cfg(test)]
    DIR_SYNCS.with(|c| c.set(c.get() + 1));
    match fs::File::open(dir).and_then(|d| d.sync_all()) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        other => Ok(other?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_components_reject_separators_and_dots() {
        for ok in ["bot-a", "q-0123abcd", "cn20-x.y", "a b"] {
            assert_eq!(path_component(ok).expect("fine"), ok);
        }
        for bad in ["", ".", "..", "a/b", "../x", "a\\b", "x\0y", "/abs"] {
            assert!(
                matches!(path_component(bad), Err(Error::BadName(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn nested_directories_are_created() {
        let dir = tempfile::tempdir().expect("tempdir");
        let deep = dir.path().join("a").join("b").join("c");
        create_dir_all_synced(&deep).expect("create");
        assert!(deep.is_dir());
        create_dir_all_synced(&deep).expect("idempotent");
    }
}
