//! Where a relative path from someone else may land under a destination.

use std::path::{Path, PathBuf};

use super::{is_control_path, is_dangerous_path};
use crate::overlay::{Result, S2Error, validate_key};

/// Where a path lands under `dest`, refusing traversal, symlinked parents and every
/// [`is_dangerous_path`] name. For trees fetched from someone else.
pub fn safe_join(dest: &Path, rel: &str) -> Result<PathBuf> {
    if is_dangerous_path(rel) {
        return Err(S2Error::BadKey(rel.to_string()));
    }
    let path = join_under(dest, rel)?;
    if std::fs::symlink_metadata(&path).is_ok_and(|md| md.file_type().is_symlink()) {
        return Err(S2Error::BadKey(rel.to_string()));
    }
    Ok(path)
}

/// [`safe_join`] for a drive sync, which carries what its owner has: no name rules (a scoped view
/// filters names before it gets here, `drive::Rules::guarded`), and the path itself may be a
/// symlink, which the caller replaces or removes but never follows. Traversal and symlinked
/// parents are still refused.
pub(crate) fn join_under(dest: &Path, rel: &str) -> Result<PathBuf> {
    validate_key(rel)?;
    // On Windows a name such as `C:` replaces the whole path, and `a.` is written over `a`.
    if cfg!(windows) && !is_control_path(rel) && is_dangerous_path(rel) {
        return Err(S2Error::BadKey(rel.to_string()));
    }
    if cfg!(windows) && rel.contains(':') {
        return Err(S2Error::BadKey(rel.to_string()));
    }
    let mut cur = dest.to_path_buf();
    let mut segs = rel.split('/').peekable();
    while let Some(seg) = segs.next() {
        cur.push(seg);
        if segs.peek().is_some()
            && let Ok(md) = std::fs::symlink_metadata(&cur)
            && md.file_type().is_symlink()
        {
            return Err(S2Error::BadKey(rel.to_string()));
        }
    }
    Ok(cur)
}
