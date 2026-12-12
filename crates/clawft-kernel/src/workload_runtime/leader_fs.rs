//! Filesystem checks of the `leader` adapter: private directories that are not
//! symlinks, a home that stays inside its own lane, and a binary that nobody else
//! can swap.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use super::leader::refuse;
use super::types::RuntimeError;

/// Group- and world-write permission bits.
const WRITABLE_BY_OTHERS: u32 = 0o022;
/// The sticky bit: in a directory, only a file's owner (or the directory's) may
/// rename or remove it.
const STICKY: u32 = 0o1000;

/// Create `p` (and its parents) as a private directory, or check an existing one
/// is. A symlink is refused (a planted link would send the leader's files
/// elsewhere), and an existing directory with group or world access is made 0700,
/// which only its owner can do, so a directory owned by someone else is refused
/// too.
pub(super) fn private_dir(p: &Path) -> Result<(), RuntimeError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
        .map_err(|e| RuntimeError::Backend(format!("create {}: {e}", p.display())))?;
    let meta = std::fs::symlink_metadata(p)
        .map_err(|e| RuntimeError::Backend(format!("stat {}: {e}", p.display())))?;
    if !meta.is_dir() {
        return Err(refuse(format!(
            "{} is not a directory (a symlink or a file is in its place)",
            p.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).map_err(|e| {
            refuse(format!(
                "{} is open to other users and cannot be made private: {e}",
                p.display()
            ))
        })?;
    }
    Ok(())
}

/// Write `text` to a new file `path`, mode 0600. A file or symlink already there
/// is removed first, and the create is exclusive, so a link planted in the
/// meantime is never followed.
pub(super) fn write_private_file(path: &Path, text: &str) -> Result<(), RuntimeError> {
    let fail = |e: std::io::Error| RuntimeError::Backend(format!("write {}: {e}", path.display()));
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(fail)?;
    f.write_all(text.as_bytes()).map_err(fail)
}

/// Whether `home` may be a leader's `TAPESTRY_HOME`. A leader's own default
/// (`own_default`) always may. Otherwise it must not be, or contain, the runtime
/// directory (the parent of `root`: it holds the node's keys and journal) and must
/// not lie under `root`, where the other principals' homes are.
///
/// # Errors
///
/// The reason the home is refused.
pub(super) fn check_home(home: &Path, root: &Path, own_default: &Path) -> Result<(), String> {
    if home == own_default {
        return Ok(());
    }
    if let Some(runtime) = root.parent()
        && runtime.starts_with(home)
    {
        return Err(format!(
            "home {} is, or contains, the runtime directory {}",
            home.display(),
            runtime.display()
        ));
    }
    if home.starts_with(root) {
        return Err(format!(
            "home {} lies under {}, where each principal's home is its own default",
            home.display(),
            root.display()
        ));
    }
    Ok(())
}

/// Whether nobody but root and `daemon_uid` can replace the binary at `real` (a
/// canonical path): it and every directory above it must be owned by one of them
/// and must not be group- or world-writable. A sticky directory (`/tmp`) may be
/// writable, because there nobody can replace a file they do not own.
///
/// The allowlist names a path; this is what makes the path mean the program.
///
/// # Errors
///
/// The first path that anyone else could change.
pub(super) fn check_trusted(real: &Path, daemon_uid: u32) -> Result<(), String> {
    for p in real.ancestors() {
        let m = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
        if m.uid() != 0 && m.uid() != daemon_uid {
            return Err(format!(
                "{} is owned by uid {}, not root or the daemon's user",
                p.display(),
                m.uid()
            ));
        }
        let sticky_dir = m.is_dir() && m.mode() & STICKY != 0;
        if m.mode() & WRITABLE_BY_OTHERS != 0 && !sticky_dir {
            return Err(format!(
                "{} is group- or world-writable (mode {:o}): another user could replace the binary",
                p.display(),
                m.mode() & 0o7777
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_is_checked_against_the_runtime_dir_and_the_leaders_root() {
        let root = Path::new("/rt/leaders");
        let own = Path::new("/rt/leaders/leader-a/home");
        assert!(check_home(own, root, own).is_ok());
        assert!(check_home(Path::new("/data/a"), root, own).is_ok());
        for bad in [
            "/rt",
            "/",
            "/rt/leaders",
            "/rt/leaders/leader-b/home",
            "/rt/leaders/leader-a",
        ] {
            assert!(check_home(Path::new(bad), root, own).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_private_dir_refuses_a_symlink_and_closes_an_open_directory() {
        let t = tempfile::tempdir().unwrap();
        let open = t.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&open).unwrap();
        assert_eq!(std::fs::metadata(&open).unwrap().mode() & 0o777, 0o700);
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&open, &link).unwrap();
        let why = private_dir(&link).unwrap_err().to_string();
        assert!(why.contains("not a directory"), "{why}");
    }

    #[test]
    fn a_planted_symlink_is_replaced_not_followed_when_writing() {
        let t = tempfile::tempdir().unwrap();
        let target = t.path().join("victim");
        std::fs::write(&target, "keep").unwrap();
        let f = t.path().join("client.env");
        std::os::unix::fs::symlink(&target, &f).unwrap();
        write_private_file(&f, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "new");
        assert_eq!(std::fs::metadata(&f).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_binary_others_can_write_or_whose_directory_they_can_write_is_not_trusted() {
        let t = tempfile::tempdir().unwrap();
        let me = std::fs::metadata(t.path()).unwrap().uid();
        let dir = t.path().join("bin");
        std::fs::create_dir(&dir).unwrap();
        let bin = dir.join("tapestry");
        std::fs::write(&bin, "x").unwrap();
        let real = std::fs::canonicalize(&bin).unwrap();
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        };
        mode(&bin, 0o755);
        mode(&dir, 0o755);
        check_trusted(&real, me).unwrap();
        if me != 0 {
            // Another daemon uid: the owner (us) is neither root nor that user.
            let why = check_trusted(&real, me.wrapping_add(1)).unwrap_err();
            assert!(why.contains("owned by uid"), "{why}");
        }
        mode(&bin, 0o777);
        assert!(check_trusted(&real, me).unwrap_err().contains("writable"));
        mode(&bin, 0o755);
        mode(&dir, 0o775);
        let why = check_trusted(&real, me).unwrap_err();
        assert!(why.contains("writable") && why.contains("bin"), "{why}");
        mode(&dir, 0o755);
    }
}
