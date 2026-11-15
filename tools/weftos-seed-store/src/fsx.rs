//! Portability layer for the load path (ADR-131, Windows): file modes, secret files, symlinks and copy-on-write placement,
//! with a `cfg(unix)` and a `cfg(windows)` variant of each. Unix behaviour is the code that used to be inline.
//!
//! Windows has no exec bit and no POSIX mode: modes read back as 0o644 and writes of a mode are no-ops, so a tree placed on
//! Windows loses the exec bit (owner decision 2026-11-15: acceptable). A drive that watches such a tree reads every file as
//! 0o644, so a file the bucket holds as 0o755 is indexed as 0o755 and never re-sealed as a mode change on Windows.
//! A symlink entry is a clear error by default, because creating one needs a privilege (Developer Mode or admin) and silently
//! skipping it would hand back a tree that differs from the signed one. The owner's opt-in (`SEEDDRIVE_WIN_SYMLINK_COPY=1`,
//! `set_win_symlink_copy(true)`) materialises such an entry as a COPY of its target's content instead (`place_link`).
use crate::common::*;
use std::fs::{File, Metadata, OpenOptions};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::UNIX_EPOCH;

/// The modification time of `md` in nanoseconds since the Unix epoch (negative before it; 0 when the platform has none).
/// std only, so it is the same code on unix and Windows (NTFS keeps 100 ns).
pub fn mtime_ns(md: &Metadata) -> i64 {
    match md.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
        Ok(Ok(d)) => d.as_nanos() as i64,
        Ok(Err(e)) => -(e.duration().as_nanos() as i64),
        Err(_) => 0,
    }
}

/// `p` as a '/'-separated string (the manifest form). On Windows the `\\` separators are converted; elsewhere it is a no-op.
pub fn slash(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) { s.replace('\\', "/") } else { s.into_owned() }
}

/// `p` relative to `root`, '/'-separated. None when `p` is not under `root`.
pub fn rel_str(root: &Path, p: &Path) -> Option<String> {
    p.strip_prefix(root).ok().map(slash)
}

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

/// Create the symlink `dst` -> `target`. Windows: an error that names the entry and the opt-in (see the module doc).
pub fn symlink(target: &str, dst: &Path) -> Res<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, dst)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        err(format!("symlink entry {} -> {target}: this platform cannot create symlinks (the tree carries a link; set SEEDDRIVE_WIN_SYMLINK_COPY=1 to materialise links as copies of their targets, or exclude the path)", dst.display()))
    }
}

static WIN_SYMLINK_COPY: AtomicBool = AtomicBool::new(false);

/// Turn the Windows symlink copy fallback on or off for this process (the `--win-symlink-copy` flag).
pub fn set_win_symlink_copy(on: bool) {
    WIN_SYMLINK_COPY.store(on, Relaxed);
}

/// Is the opt-in copy fallback for symlink entries active? Only ever true on Windows: elsewhere real symlinks are made.
/// Set by `set_win_symlink_copy` or `SEEDDRIVE_WIN_SYMLINK_COPY=1`.
pub fn win_symlink_copy() -> bool {
    cfg!(windows) && (WIN_SYMLINK_COPY.load(Relaxed) || std::env::var("SEEDDRIVE_WIN_SYMLINK_COPY").as_deref() == Ok("1"))
}

/// The regular-file entry a symlink at `link_path` (tree path) with text `target` resolves to inside `tree`: the target is
/// taken relative to the link's directory, `.` and `..` are folded lexically, and chains of links are followed (at most 16).
/// None for an absolute target, one that leaves the tree, a dangling or looping link, or a target that is not a file entry
/// (a directory has no entry of its own in a tree). Pure; tested on every platform.
pub fn resolve_link<'a>(tree: &'a Tree, link_path: &str, target: &str) -> Option<(&'a str, &'a Ent)> {
    let (mut at, mut tgt) = (link_path.to_string(), target.to_string());
    for _ in 0..16 {
        if tgt.starts_with('/') || tgt.contains('\\') || tgt.is_empty() {
            return None;
        }
        let mut parts: Vec<&str> = at.split('/').collect();
        parts.pop(); // the link's own name
        for c in tgt.split('/') {
            match c {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                c => parts.push(c),
            }
        }
        let p = parts.join("/");
        let (k, e) = tree.get_key_value(&p)?;
        match &e.link {
            None => return Some((k.as_str(), e)),
            Some(t) => {
                at = k.clone();
                tgt = t.clone();
            }
        }
    }
    None
}

/// Place the symlink entry `path` -> `target` at `dst`. With `copy` false it is `symlink` (a clear error on Windows). With
/// `copy` true the entry becomes a regular file holding its target's content, cloned from the content store under `cache`
/// (the blob must already be there). Returns the content hash of the copy, which a drive records so it can tell the copy
/// from an edit. A link whose target is not a file of `tree` is an error naming it, never a silent skip.
pub fn place_link(tree: &Tree, cache: &Path, path: &str, target: &str, dst: &Path, copy: bool) -> Res<Option<String>> {
    if !copy {
        symlink(target, dst)?;
        return Ok(None);
    }
    let Some((_, e)) = resolve_link(tree, path, target) else {
        return err(format!("symlink entry {path} -> {target}: the copy fallback needs the target to be a file of the same tree (a directory, an absolute or outside-tree target, a dangling or looping link cannot be copied)"));
    };
    cow_file(&crate::gcsflow::cas_path(cache, &e.hash), dst, e.mode)?;
    Ok(Some(e.hash.clone()))
}

/// Copy-on-write when the file system can (clonefile, FICLONE on btrfs/XFS/ReFS), a plain copy otherwise. Never a hard link: a
/// linked file shares its inode with the content-store blob, so an in-place edit (open for write, truncate, append) would change
/// the blob and every other file placed from it. The copy has its own inode and its own mode.
pub fn cow_file(src: &Path, dst: &Path, mode: u32) -> Res<()> {
    if dst.symlink_metadata().is_ok() {
        std::fs::remove_file(dst)?;
    }
    if reflink_copy::reflink(src, dst).is_err() {
        std::fs::copy(src, dst)?;
    }
    set_mode(dst, mode)?;
    Ok(())
}

/// Windows path rules for a tree about to be placed under a root: reserved device names, characters Windows refuses,
/// trailing dot/space, names that differ only in case, and paths longer than the classic limit. Pure (no I/O), so it is tested
/// on every platform; `gcsflow::join_verified` runs it on Windows only, before anything is written.
pub mod winpath {
    use std::collections::BTreeMap;

    /// Longest path (root included) we accept by default, i.e. without the `SEEDDRIVE_WIN_LONG_PATHS=1` opt-in.
    pub const MAX_PATH: usize = 259;
    /// NTFS: longest single path component, in UTF-16 units (checked when long paths are on).
    pub const MAX_COMPONENT: usize = 255;
    /// Windows: longest path through the extended-length (`\\?\`) API, in UTF-16 units (checked when long paths are on).
    pub const MAX_LONG_PATH: usize = 32_767;
    /// Opt-in env var: place paths past `MAX_PATH`. Rust's std converts an absolute path to the `\\?\` form on its own once it
    /// is long, so every file call in the drive and the mock already copes; the only thing in the way is this validator.
    pub const LONG_PATHS_ENV: &str = "SEEDDRIVE_WIN_LONG_PATHS";

    /// True when `SEEDDRIVE_WIN_LONG_PATHS=1` (exactly "1", like the other Windows opt-ins).
    pub fn long_paths_opt_in() -> bool {
        std::env::var(LONG_PATHS_ENV).as_deref() == Ok("1")
    }

    /// The OS switch behind `SEEDDRIVE_WIN_LONG_PATHS=1`.
    pub const OS_LONG_PATHS_VALUE: &str = "LongPathsEnabled";
    const OS_LONG_PATHS_KEY: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\FileSystem";

    /// Reads the OS `LongPathsEnabled` value: `Ok(Some(n))` when present, `Ok(None)` when the value or key is absent, `Err` when
    /// the probe itself could not run.
    pub type OsProbe = fn() -> Result<Option<u32>, String>;

    /// Pure parser for `reg.exe query <key> /v LongPathsEnabled` output (the `REG_DWORD` line, `0x1` or decimal). `None` for a
    /// missing value, a different type or anything that is not that line.
    pub fn parse_reg_dword(out: &str) -> Option<u32> {
        for line in out.lines() {
            let mut t = line.split_whitespace();
            if !t.next().is_some_and(|n| n.eq_ignore_ascii_case(OS_LONG_PATHS_VALUE)) {
                continue;
            }
            if !t.next().is_some_and(|ty| ty.eq_ignore_ascii_case("REG_DWORD")) {
                return None;
            }
            let v = t.next()?;
            return match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => v.parse().ok(),
            };
        }
        None
    }

    /// The text of the refusal: names both the OS setting and the drive's env var, and says how to enable it.
    pub fn long_paths_refusal(detail: &str) -> String {
        format!(
            "{LONG_PATHS_ENV}=1 asks for Windows long paths, but the OS setting {OS_LONG_PATHS_VALUE} (HKLM\\SYSTEM\\CurrentControlSet\\Control\\FileSystem) is not enabled ({detail}). \
             Enable it as an administrator (reg add \"{OS_LONG_PATHS_KEY}\" /v {OS_LONG_PATHS_VALUE} /t REG_DWORD /d 1 /f, or Group Policy: Computer Configuration > Administrative Templates > System > Filesystem > Enable Win32 long paths) and restart the drive, or unset {LONG_PATHS_ENV} to keep the 259-character limit."
        )
    }

    /// The startup check with its inputs passed in (testable on every OS): a no-op unless long paths were requested on Windows;
    /// otherwise the OS value must be present and non-zero.
    pub fn require_os_long_paths_with(opt_in: bool, on_windows: bool, probe: OsProbe) -> crate::common::Res<()> {
        if !(opt_in && on_windows) {
            return Ok(());
        }
        match probe() {
            Ok(Some(v)) if v != 0 => Ok(()),
            Ok(Some(v)) => crate::common::err(long_paths_refusal(&format!("{OS_LONG_PATHS_VALUE} = {v}"))),
            Ok(None) => crate::common::err(long_paths_refusal(&format!("{OS_LONG_PATHS_VALUE} is absent or unreadable"))),
            Err(e) => crate::common::err(long_paths_refusal(&format!("could not read it: {e}"))),
        }
    }

    /// Startup check used by the drive: when `SEEDDRIVE_WIN_LONG_PATHS=1` on Windows, refuse unless the OS allows long paths.
    pub fn require_os_long_paths() -> crate::common::Res<()> {
        require_os_long_paths_with(long_paths_opt_in(), cfg!(windows), os_probe)
    }

    /// Windows: `reg.exe query` by absolute path (no PATH lookup). Elsewhere there is nothing to read.
    #[cfg(windows)]
    fn os_probe() -> Result<Option<u32>, String> {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let reg = std::path::Path::new(&root).join("System32").join("reg.exe");
        let o = std::process::Command::new(&reg).args(["query", OS_LONG_PATHS_KEY, "/v", OS_LONG_PATHS_VALUE]).output().map_err(|e| format!("{}: {e}", reg.display()))?;
        // reg.exe exits 1 with "unable to find the specified registry key or value" when it is absent
        Ok(parse_reg_dword(&String::from_utf8_lossy(&o.stdout)))
    }
    #[cfg(not(windows))]
    fn os_probe() -> Result<Option<u32>, String> {
        Ok(None)
    }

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

    /// Every problem in `paths` when placed under a root of `root_len` characters (the root plus its separator), with the
    /// default 259-character limit. Empty = fine.
    pub fn check<'a>(paths: impl IntoIterator<Item = &'a str>, root_len: usize) -> Vec<String> {
        check_with(paths, root_len, false)
    }

    /// As `check`; with `long_paths` the 259 limit becomes the real ones: 255 UTF-16 units per component and 32767 in total.
    pub fn check_with<'a>(paths: impl IntoIterator<Item = &'a str>, root_len: usize, long_paths: bool) -> Vec<String> {
        let units = |s: &str| s.encode_utf16().count();
        let mut out = Vec::new();
        let mut folded: BTreeMap<String, String> = BTreeMap::new();
        for p in paths {
            if let Some(why) = check_one(p) {
                out.push(format!("{p}: {why}"));
            }
            let total = root_len + units(p);
            if long_paths {
                if let Some(c) = p.split('/').find(|c| units(c) > MAX_COMPONENT) {
                    out.push(format!("{p}: component of {} characters exceeds the NTFS limit of {MAX_COMPONENT} (starts {:?})", units(c), c.chars().take(24).collect::<String>()));
                }
                if total > MAX_LONG_PATH {
                    out.push(format!("{p}: {total} characters under the root exceeds the {MAX_LONG_PATH}-character Windows limit"));
                }
            } else if total > MAX_PATH {
                out.push(format!("{p}: {total} characters under the root exceeds the {MAX_PATH}-character path limit (set {LONG_PATHS_ENV}=1 to allow longer paths)"));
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
        let bad = check_with(paths, root.to_string_lossy().encode_utf16().count() + 1, long_paths_opt_in());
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
        const REG_ON: &str = "\r\nHKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\FileSystem\r\n    LongPathsEnabled    REG_DWORD    0x1\r\n\r\n";
        #[test]
        fn reg_output_parses() {
            assert_eq!(parse_reg_dword(REG_ON), Some(1));
            assert_eq!(parse_reg_dword(&REG_ON.replace("0x1", "0x0")), Some(0));
            assert_eq!(parse_reg_dword(&REG_ON.replace("0x1", "1")), Some(1));
            // missing key or value: reg.exe prints an error to stderr and nothing on stdout
            assert_eq!(parse_reg_dword(""), None);
            assert_eq!(parse_reg_dword("ERROR: The system was unable to find the specified registry key or value.\r\n"), None);
            // garbage, wrong type, wrong value name
            assert_eq!(parse_reg_dword("LongPathsEnabled REG_DWORD 0xzz"), None);
            assert_eq!(parse_reg_dword("LongPathsEnabled REG_SZ 1"), None);
            assert_eq!(parse_reg_dword("LongPathsEnabled REG_DWORD"), None);
            assert_eq!(parse_reg_dword("OtherValue REG_DWORD 0x1"), None);
            assert_eq!(parse_reg_dword("\u{0}\u{1}garbage"), None);
        }
        #[test]
        fn os_long_paths_check_seam() {
            let on: OsProbe = || Ok(Some(1));
            let off: OsProbe = || Ok(Some(0));
            let absent: OsProbe = || Ok(None);
            let broken: OsProbe = || Err("access denied".into());
            let never: OsProbe = || panic!("the probe must not run");
            assert!(require_os_long_paths_with(true, true, on).is_ok());
            // not requested, or not Windows: the OS is never asked
            assert!(require_os_long_paths_with(false, true, never).is_ok());
            assert!(require_os_long_paths_with(true, false, never).is_ok());
            for (p, why) in [(off, "= 0"), (absent, "absent"), (broken, "access denied")] {
                let e = require_os_long_paths_with(true, true, p).unwrap_err().to_string();
                assert!(e.contains("LongPathsEnabled") && e.contains("SEEDDRIVE_WIN_LONG_PATHS") && e.contains(why), "{e}");
                assert!(e.contains("reg add") && e.contains("REG_DWORD"), "says how to enable it: {e}");
            }
        }
        #[test]
        fn default_limit_error_names_the_opt_in() {
            let p = format!("{}/f.txt", "d".repeat(240));
            let v = check([p.as_str()], 30);
            assert!(v.iter().any(|s| s.contains("259-character") && s.contains("SEEDDRIVE_WIN_LONG_PATHS=1")), "{v:?}");
        }
        #[test]
        fn long_paths_lift_the_limit_to_the_real_ones() {
            let p = format!("{0}/{0}/{0}/f.txt", "d".repeat(200)); // ~610 characters, every component under 255
            assert!(check_with([p.as_str()], 30, true).is_empty());
            assert!(!check_with([p.as_str()], 30, false).is_empty());
            let wide = format!("a/{}/f.txt", "c".repeat(256)); // one component past the NTFS limit
            assert!(check_with([wide.as_str()], 5, true).iter().any(|s| s.contains("NTFS limit of 255")));
            let ok = format!("a/{}/f.txt", "c".repeat(255));
            assert!(check_with([ok.as_str()], 5, true).is_empty());
            let huge = vec!["e".repeat(250); 140].join("/"); // 140 * 251 > 32767
            assert!(check_with([huge.as_str()], 5, true).iter().any(|s| s.contains("32767-character")));
            // illegal names and case clashes stay refused in long mode
            assert!(!check_with(["a/con", "A/x", "a/y"], 5, true).is_empty());
        }
        #[test]
        fn long_limits_count_utf16_units() {
            let comp = "\u{1F600}".repeat(128); // 128 chars = 256 UTF-16 units
            assert!(check_with([comp.as_str()], 5, true).iter().any(|s| s.contains("NTFS limit")));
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
    fn t(items: &[(&str, Option<&str>)]) -> Tree {
        items.iter().map(|(p, l)| (p.to_string(), Ent { mode: 0o644, size: 1, hash: if l.is_some() { String::new() } else { format!("{:0>64}", p.len()) }, link: l.map(String::from) })).collect()
    }
    #[test]
    fn resolve_link_follows_relative_targets_and_chains() {
        let tree = t(&[("a/f.txt", None), ("a/l1", Some("f.txt")), ("b/l2", Some("../a/l1")), ("top", Some("a/../a/f.txt")), ("abs", Some("/etc/x")), ("out", Some("../../x")), ("loop1", Some("loop2")), ("loop2", Some("loop1")), ("dirl", Some("a")), ("nope", Some("missing"))]);
        let hit = |p: &str, tg: &str| resolve_link(&tree, p, tg).map(|(k, _)| k.to_string());
        assert_eq!(hit("a/l1", "f.txt").as_deref(), Some("a/f.txt"));
        assert_eq!(hit("b/l2", "../a/l1").as_deref(), Some("a/f.txt"), "a chain of links");
        assert_eq!(hit("top", "a/../a/f.txt").as_deref(), Some("a/f.txt"));
        for (p, tg) in [("abs", "/etc/x"), ("out", "../../x"), ("loop1", "loop2"), ("dirl", "a"), ("nope", "missing")] {
            assert!(hit(p, tg).is_none(), "{p}");
        }
    }
    #[test]
    fn place_link_copy_clones_the_target_blob_and_refuses_what_it_cannot_copy() {
        let d = tmp("plink");
        let tree = t(&[("a/f.txt", None), ("a/l", Some("f.txt")), ("bad", Some("nowhere"))]);
        let h = tree["a/f.txt"].hash.clone();
        let cas = crate::gcsflow::cas_path(&d, &h);
        std::fs::create_dir_all(cas.parent().unwrap()).unwrap();
        std::fs::write(&cas, b"payload").unwrap();
        let dst = d.join("l-copy");
        assert_eq!(place_link(&tree, &d, "a/l", "f.txt", &dst, true).unwrap().as_deref(), Some(h.as_str()));
        assert_eq!(std::fs::read(&dst).unwrap(), b"payload");
        assert!(!dst.symlink_metadata().unwrap().file_type().is_symlink());
        let e = place_link(&tree, &d, "bad", "nowhere", &d.join("bad"), true).unwrap_err().to_string();
        assert!(e.contains("copy fallback"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn slash_and_rel_str_are_manifest_form() {
        let root = Path::new(if cfg!(windows) { "C:\\w\\r" } else { "/w/r" });
        let p = root.join("a").join("b.txt");
        assert_eq!(rel_str(root, &p).as_deref(), Some("a/b.txt"));
        assert!(rel_str(root, Path::new("elsewhere")).is_none());
    }
    #[test]
    fn mtime_ns_matches_set_time() {
        let d = tmp("mt");
        let f = d.join("f");
        std::fs::write(&f, b"x").unwrap();
        let a = mtime_ns(&std::fs::metadata(&f).unwrap());
        assert!(a > 1_600_000_000_000_000_000, "{a}");
        let _ = std::fs::remove_dir_all(&d);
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
