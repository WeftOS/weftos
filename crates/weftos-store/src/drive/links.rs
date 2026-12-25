//! Symbolic links. A drive carries one as an object whose bytes are the link's target, marked by
//! [`ObjectAttrs::symlink`](crate::backend::ObjectAttrs). The target is stored as written and is
//! never followed: a relative link keeps pointing inside the tree it is copied to, an absolute or
//! broken one stays absolute or broken. Scoped views and platforms without unix links leave links
//! out and report them.

use std::path::Path;

use super::files::{Digest, digest};
use super::tmp::Live;
use super::{DriveError, Result, TMP_PREFIX};
use crate::share::Skip;

/// Whether this platform can make the links it is asked for.
pub(crate) const SUPPORTED: bool = cfg!(unix);

/// The bytes the link at `path` is carried as.
pub(crate) fn target_of(path: &Path) -> std::io::Result<Vec<u8>> {
    Ok(std::fs::read_link(path)?.into_os_string().into_encoded_bytes())
}

/// Hash of the bytes a link is carried as.
pub(crate) fn hash_of(target: &[u8]) -> String {
    blake3::hash(target).to_hex().to_string()
}

/// What would be sent from `path`: a file's bytes, or with `link` the link's target. `Err(None)`
/// is a real I/O error, as for [`digest`].
pub(crate) fn digest_of(path: &Path, link: bool, max: u64) -> std::result::Result<Digest, Option<Skip>> {
    if !link {
        return digest(path, max);
    }
    let target = target_of(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Some(Skip::Missing),
        // Not a link any more.
        std::io::ErrorKind::InvalidInput => Some(Skip::Symlink),
        _ => None,
    })?;
    let len = target.len() as u64;
    if len > max {
        return Err(Some(Skip::TooLarge));
    }
    Ok(Digest { hash: hash_of(&target), len, private_key: false })
}

/// Put a link to `target` at `at`, replacing a file or link there (never following it).
pub(crate) fn place_link(at: &Path, target: &[u8]) -> Result<()> {
    let dir = at.parent().ok_or_else(|| DriveError::Io(format!("{} has no parent", at.display())))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{TMP_PREFIX}{}", ulid::Ulid::new()));
    let _live = Live::new(&tmp);
    make(target, &tmp)?;
    std::fs::rename(&tmp, at).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.into()
    })
}

#[cfg(unix)]
fn make(target: &[u8], at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at)
}

#[cfg(not(unix))]
fn make(_target: &[u8], _at: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "this platform cannot make the link"))
}
