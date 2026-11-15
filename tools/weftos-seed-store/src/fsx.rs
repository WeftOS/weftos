//! Portability layer for the load path (ADR-131, Windows): file modes, secret files, symlinks and copy-on-write placement,
//! with a `cfg(unix)` and a `cfg(windows)` variant of each. Unix behaviour is the code that used to be inline.
//!
//! Windows has no exec bit and no POSIX mode: modes read back as 0o644 and writes of a mode are no-ops, so a tree joined on
//! Windows loses the exec bit (it is not written back by the load path, which only reads the bucket). A symlink entry is a
//! clear error rather than a silent skip, because creating one needs a privilege (Developer Mode or admin) and a bucket
//! that carries links cannot be materialised faithfully without it.
use crate::common::*;
use std::fs::{File, Metadata, OpenOptions};
use std::path::Path;

/// The exec-normalised mode of a file: 0o755 when any exec bit is set, else 0o644 (always 0o644 on Windows).
pub fn norm_mode(m: u32) -> u32 {
    if m & 0o111 != 0 { 0o755 } else { 0o644 }
}

/// The permission bits of `md` (Windows: 0o644, the platform has none).
pub fn mode_of(md: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        0o644
    }
}

/// Set the permission bits of `p` (Windows: no-op).
pub fn set_mode(p: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (p, mode);
        Ok(())
    }
}

/// Create a new file that only its owner can read (0600), failing if it exists. Windows: create-new, the file inherits the
/// directory ACL of the profile it is created in (no per-file ACL is set here).
pub fn create_new_secret(p: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    secret_mode(&mut o);
    o.open(p)
}

/// As `create_new_secret`, but an existing file is truncated (a mode is applied only when the file is created).
pub fn create_trunc_secret(p: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create(true).truncate(true);
    secret_mode(&mut o);
    o.open(p)
}

fn secret_mode(o: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    #[cfg(not(unix))]
    {
        let _ = o;
    }
}

/// Create a file for writing with `mode` applied at creation (Windows: plain create/truncate).
pub fn create_with_mode(p: &Path, mode: u32) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(mode);
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
    }
    o.open(p)
}

/// Create the symlink `dst` -> `target`. Windows: an error that names the entry (see the module doc).
pub fn symlink(target: &str, dst: &Path) -> Res<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, dst)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        err(format!("symlink entry {} -> {target}: this platform cannot materialise symlinks (the bucket carries a link; load it on a host with symlinks or exclude the path)", dst.display()))
    }
}

/// Copy-on-write when the file system can; hard link (read-only) when it cannot; copy last.
pub fn cow_file(src: &Path, dst: &Path, mode: u32) -> Res<()> {
    if dst.symlink_metadata().is_ok() {
        std::fs::remove_file(dst)?;
    }
    if cfg!(target_os = "macos") || cfg!(windows) {
        // Windows: reflink works on ReFS / Dev Drive, else a plain copy (hard links would share the read-only blob)
        if reflink_copy::reflink(src, dst).is_err() {
            std::fs::copy(src, dst)?;
        }
        set_mode(dst, mode)?;
    } else if mode & 0o111 == 0 && std::fs::hard_link(src, dst).is_ok() {
        // shares the read-only blob inode; a writer must go through an overlay or break the link
    } else {
        std::fs::copy(src, dst)?;
        set_mode(dst, mode)?;
    }
    Ok(())
}

/// Windows path rules for a tree about to be placed under a root: reserved device names, characters Windows refuses,
/// trailing dot/space, names that differ only in case, and paths longer than the classic limit. Pure (no I/O), so it is tested
/// on every platform; `gcsflow::join_verified` runs it on Windows only, before anything is written.
pub mod winpath {
    use std::collections::BTreeMap;

    /// Longest path (root included) we accept without the `\\?\` long-path prefix.
    pub const MAX_PATH: usize = 259;

    const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];

    /// Why one path cannot be placed.
    pub fn check_one(path: &str) -> Option<String> {
        for comp in path.split('/') {
            if comp.is_empty() {
                continue;
            }
            if let Some(c) = comp.chars().find(|c| matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') || (*c as u32) < 32) {
                return Some(format!("component {comp:?} has the character {c:?}, which Windows refuses"));
            }
            if comp.ends_with('.') || comp.ends_with(' ') {
                return Some(format!("component {comp:?} ends in a dot or space, which Windows strips"));
            }
            let stem = comp.split('.').next().unwrap_or("").to_ascii_uppercase();
            if RESERVED.contains(&stem.as_str()) {
                return Some(format!("component {comp:?} is the reserved device name {stem}"));
            }
        }
        None
    }

    /// Every problem in `paths` when placed under a root of `root_len` characters (the root plus its separator). Empty = fine.
    pub fn check<'a>(paths: impl IntoIterator<Item = &'a str>, root_len: usize) -> Vec<String> {
        let mut out = Vec::new();
        let mut folded: BTreeMap<String, String> = BTreeMap::new();
        for p in paths {
            if let Some(why) = check_one(p) {
                out.push(format!("{p}: {why}"));
            }
            if root_len + p.len() > MAX_PATH {
                out.push(format!("{p}: {} characters under the root exceeds the {MAX_PATH}-character path limit", root_len + p.len()));
            }
            // a file and a directory clash as well: fold every prefix
            let mut pre = String::new();
            for (i, comp) in p.split('/').enumerate() {
                if i > 0 {
                    pre.push('/');
                }
                pre.push_str(comp);
                let key = pre.to_lowercase();
                match folded.get(&key) {
                    Some(prev) if prev != &pre => out.push(format!("{p}: differs only in case from {prev} (Windows folds them into one name)")),
                    Some(_) => {}
                    None => {
                        folded.insert(key, pre.clone());
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Err listing (at most 20) offenders when `paths` cannot be placed under `root`.
    pub fn validate<'a>(paths: impl IntoIterator<Item = &'a str>, root: &std::path::Path) -> crate::common::Res<()> {
        let bad = check(paths, root.to_string_lossy().len() + 1);
        if bad.is_empty() {
            return Ok(());
        }
        let more = if bad.len() > 20 { format!("\n... and {} more", bad.len() - 20) } else { String::new() };
        crate::common::err(format!("{} path(s) cannot be placed on Windows:\n{}{more}", bad.len(), bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn good_tree_passes() {
            assert!(check(["src/main.rs", "docs/a b/c.txt", "Makefile", "a.b.c"], 30).is_empty());
        }
        #[test]
        fn illegal_names_are_caught() {
            for p in ["a/b:c", "x/y?.txt", "dir/con", "NUL.txt", "a/Com1.log", "a/trail.", "a/trail ", "a/q\"x", "a/tab\tx"] {
                assert!(check_one(p).is_some(), "{p}");
            }
            // not reserved: only the exact stem counts
            assert!(check_one("console.rs").is_none() && check_one("a/comx").is_none() && check_one("lpt10").is_none());
        }
        #[test]
        fn case_collisions_are_caught() {
            let v = check(["README.md", "readme.md", "Dir/x", "dir/y"], 10);
            assert!(v.iter().any(|s| s.contains("readme.md")) && v.iter().any(|s| s.contains("dir/y")), "{v:?}");
            assert!(check(["a/b", "a/c", "A2/b"], 10).is_empty());
        }
        #[test]
        fn long_paths_are_caught() {
            let p = format!("{}/f.txt", "d".repeat(240));
            assert!(check([p.as_str()], 30).iter().any(|s| s.contains("path limit")));
            assert!(check([p.as_str()], 5).is_empty());
        }
        #[test]
        fn validate_lists_offenders() {
            let e = validate(["ok", "bad:name"], std::path::Path::new("C:\\w")).unwrap_err().to_string();
            assert!(e.contains("bad:name") && e.contains("1 path"), "{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tmp(n: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fsx-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn secret_file_is_create_new_and_private() {
        let d = tmp("sec");
        let p = d.join("k");
        let mut f = create_new_secret(&p).unwrap();
        std::io::Write::write_all(&mut f, b"x").unwrap();
        assert!(create_new_secret(&p).is_err(), "never overwritten");
        #[cfg(unix)]
        assert_eq!(mode_of(&std::fs::metadata(&p).unwrap()) & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn cow_file_places_content_and_replaces() {
        let d = tmp("cow");
        std::fs::write(d.join("src"), b"hello").unwrap();
        cow_file(&d.join("src"), &d.join("dst"), 0o644).unwrap();
        cow_file(&d.join("src"), &d.join("dst"), 0o755).unwrap(); // replaces
        assert_eq!(std::fs::read(d.join("dst")).unwrap(), b"hello");
        #[cfg(unix)]
        assert_eq!(mode_of(&std::fs::metadata(d.join("dst")).unwrap()) & 0o777, 0o755);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn norm_mode_collapses_to_two_values() {
        assert_eq!((norm_mode(0o600), norm_mode(0o700), norm_mode(0o111)), (0o644, 0o755, 0o755));
    }
    #[cfg(windows)]
    #[test]
    fn symlink_is_a_clear_error_on_windows() {
        let e = symlink("t", Path::new("C:\\x\\l")).unwrap_err().to_string();
        assert!(e.contains("symlink entry"), "{e}");
    }
    #[cfg(unix)]
    #[test]
    fn symlink_works_on_unix() {
        let d = tmp("sym");
        symlink("target", &d.join("l")).unwrap();
        assert_eq!(std::fs::read_link(d.join("l")).unwrap().to_string_lossy(), "target");
        let _ = std::fs::remove_dir_all(&d);
    }
}
