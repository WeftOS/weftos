//! ADR-131 D2: capture on Linux overlayfs. The upper directory *is* the change set, so capture is a
//! scan of the upper rather than a scan of the tree. This module is the portable half: it turns an
//! upper directory into a sorted list of Put/Rm ops. The file-system probes (list a directory, is it
//! opaque, does it carry a redirect) sit behind [`UpperFs`], so Mac unit tests use an in-memory fake
//! and Linux uses [`RealUpper`]. No hashing or ingest happens here: the caller (the Drive) hashes
//! each `Put` through its existing snapshot/ring path and drops puts whose entry equals the index.
//!
//! Overlayfs facts relied on (kernel docs, `overlayfs.rst`; verify on the CI host, see the D2 notes):
//! - a deleted lower entry is a whiteout: a character device 0/0 in the upper;
//! - a directory that must not merge with the lower one is opaque (xattr `overlay.opaque` = "y");
//! - with `redirect_dir=on`, a renamed lower directory is an upper directory carrying
//!   `overlay.redirect` (absolute from the overlay root if it starts with '/', else a sibling name),
//!   plus a whiteout at the old name;
//! - unprivileged (user namespace) mounts use the `user.overlay.*` xattr names (`userxattr`), root
//!   mounts use `trusted.overlay.*`;
//! - `metacopy` must be off, otherwise a chmod leaves an empty upper file that is not the content.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// What one upper directory entry is, as far as capture cares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File { mode: u32, size: u64 },
    Symlink(String),
    Dir,
    /// Character device 0/0: the lower entry of this name (file or whole directory) is deleted.
    Whiteout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpperEntry {
    pub name: String,
    pub kind: EntryKind,
}

/// The probes that differ between a real upper directory and a test fake. Paths are relative to the
/// upper root, '/'-separated, "" is the root.
pub trait UpperFs {
    fn list(&self, rel: &str) -> io::Result<Vec<UpperEntry>>;
    fn is_opaque(&self, rel: &str) -> bool;
    fn redirect(&self, rel: &str) -> Option<String>;
}

/// What a `Put` carries. Content is not hashed here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// A file living in the upper at the same relative path.
    File { mode: u32, size: u64 },
    Symlink(String),
    /// Unchanged lower file that a redirect (directory rename) moved to this path; the caller reads
    /// the content from its index/CAS under the given old path.
    Lower(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpperOp {
    Put { path: String, content: Content },
    Rm { path: String },
}

impl UpperOp {
    pub fn path(&self) -> &str {
        match self {
            UpperOp::Put { path, .. } | UpperOp::Rm { path } => path,
        }
    }
}

/// Result of scanning one upper directory against the set of lower (base) file paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UpperScan {
    /// Sorted by path, at most one op per path.
    pub ops: Vec<UpperOp>,
    pub dirs_scanned: usize,
    pub whiteouts: usize,
    pub opaque_dirs: usize,
    pub redirects: usize,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

fn parent_of(rel: &str) -> &str {
    rel.rfind('/').map(|i| &rel[..i]).unwrap_or("")
}

/// Resolve an `overlay.redirect` value to a path relative to the overlay root.
pub fn resolve_redirect(value: &str, dir_rel: &str) -> String {
    match value.strip_prefix('/') {
        Some(abs) => abs.trim_end_matches('/').to_string(),
        None => join(parent_of(dir_rel), value.trim_end_matches('/')),
    }
}

struct Walk<'a> {
    fs: &'a dyn UpperFs,
    lower: &'a BTreeSet<String>,
    ignore: &'a dyn Fn(&str) -> bool,
    out: BTreeMap<String, UpperOp>,
    stats: UpperScan,
}

impl<'a> Walk<'a> {
    fn lower_under<'b>(&'b self, dir: &'b str) -> impl Iterator<Item = &'b String> + 'b {
        let pre = format!("{dir}/");
        self.lower.range(pre.clone()..).take_while(move |k| k.starts_with(&pre))
    }

    /// Everything the lower had at `path` (the file itself, or all files below it) is gone.
    fn remove_lower(&mut self, path: &str) {
        let mut gone: Vec<String> = self.lower_under(path).cloned().collect();
        if self.lower.contains(path) {
            gone.push(path.to_string());
        }
        for g in gone {
            if !(self.ignore)(&g) {
                self.out.insert(g.clone(), UpperOp::Rm { path: g });
            }
        }
    }

    /// Drop ops this scan already planned at or below `path` (a later whiteout or replacement wins).
    fn forget_planned(&mut self, path: &str) {
        let pre = format!("{path}/");
        let keys: Vec<String> = self.out.range(path.to_string()..).map(|(k, _)| k.clone()).take_while(|k| k == path || k.starts_with(&pre)).collect();
        for k in keys {
            self.out.remove(&k);
        }
    }

    fn dir(&mut self, rel: &str) -> io::Result<()> {
        self.stats.dirs_scanned += 1;
        let mut entries = self.fs.list(rel)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for e in entries {
            let path = join(rel, &e.name);
            if (self.ignore)(&path) {
                continue;
            }
            match e.kind {
                EntryKind::Whiteout => {
                    self.stats.whiteouts += 1;
                    self.forget_planned(&path);
                    self.remove_lower(&path);
                }
                EntryKind::File { mode, size } => {
                    self.forget_planned(&path);
                    self.remove_lower(&path); // a file replaced a lower dir (its own lower entry is overwritten by the Put)
                    self.out.insert(path.clone(), UpperOp::Put { path, content: Content::File { mode, size } });
                }
                EntryKind::Symlink(t) => {
                    self.forget_planned(&path);
                    self.remove_lower(&path);
                    self.out.insert(path.clone(), UpperOp::Put { path, content: Content::Symlink(t) });
                }
                EntryKind::Dir => self.sub(&path)?,
            }
        }
        Ok(())
    }

    fn sub(&mut self, path: &str) -> io::Result<()> {
        let opaque = self.fs.is_opaque(path);
        if self.lower.contains(path) {
            self.out.insert(path.to_string(), UpperOp::Rm { path: path.to_string() }); // dir replaced a lower file
        }
        if opaque {
            self.stats.opaque_dirs += 1;
            self.forget_planned(path);
            self.remove_lower(path); // the upper's own entries are re-added by the recursion below
        } else if let Some(r) = self.fs.redirect(path) {
            // directory rename: lower files of the origin appear here unless the upper overrides them
            self.stats.redirects += 1;
            let src = resolve_redirect(&r, path);
            let moved: Vec<String> = self.lower_under(&src).cloned().collect();
            for old in moved {
                let new = format!("{path}{}", &old[src.len()..]);
                if !(self.ignore)(&new) {
                    self.out.insert(new.clone(), UpperOp::Put { path: new, content: Content::Lower(old) });
                }
            }
        }
        self.dir(path)
    }
}

impl UpperScan {
    /// `lower`: file paths of the base the overlay sits on (the index). `ignore`: paths to skip
    /// (the drive's `ignored`).
    pub fn scan(fs: &dyn UpperFs, lower: &BTreeSet<String>, ignore: &dyn Fn(&str) -> bool) -> io::Result<UpperScan> {
        let mut w = Walk { fs, lower, ignore, out: BTreeMap::new(), stats: UpperScan::default() };
        w.dir("")?;
        let mut s = w.stats;
        s.ops = w.out.into_values().collect();
        Ok(s)
    }
}

// ---- the real implementation (Linux, and any unix for plain files) ----

pub struct RealUpper {
    pub root: PathBuf,
}

impl RealUpper {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        RealUpper { root: root.into() }
    }
    fn abs(&self, rel: &str) -> PathBuf {
        if rel.is_empty() { self.root.clone() } else { self.root.join(rel) }
    }
}

impl UpperFs for RealUpper {
    fn list(&self, rel: &str) -> io::Result<Vec<UpperEntry>> {
        let mut v = vec![];
        for e in std::fs::read_dir(self.abs(rel))? {
            let e = e?;
            let md = std::fs::symlink_metadata(e.path())?;
            let ft = md.file_type();
            let kind = if is_whiteout(&md) {
                EntryKind::Whiteout
            } else if ft.is_symlink() {
                EntryKind::Symlink(std::fs::read_link(e.path())?.to_string_lossy().to_string())
            } else if ft.is_dir() {
                EntryKind::Dir
            } else if ft.is_file() {
                EntryKind::File { mode: weftos_seed_store::fsx::norm_mode(weftos_seed_store::fsx::mode_of(&md)), size: md.len() }
            } else {
                continue; // fifo, socket, other device: not part of a drive
            };
            v.push(UpperEntry { name: e.file_name().to_string_lossy().to_string(), kind });
        }
        Ok(v)
    }

    fn is_opaque(&self, rel: &str) -> bool {
        xattr_probe(&self.abs(rel), "opaque").is_some_and(|v| v == b"y")
    }

    fn redirect(&self, rel: &str) -> Option<String> {
        xattr_probe(&self.abs(rel), "redirect").map(|v| String::from_utf8_lossy(&v).to_string())
    }
}

/// An overlayfs whiteout: a character device with device number 0/0. Only unix has devices; a Windows upper dir has none.
#[cfg(unix)]
fn is_whiteout(md: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    md.file_type().is_char_device() && md.rdev() == 0
}

#[cfg(not(unix))]
fn is_whiteout(_md: &std::fs::Metadata) -> bool {
    false
}

/// True when [`RealUpper`] can read overlay xattrs in this build. When false, opaque directories and
/// redirects (directory renames) are NOT seen: the caller must treat the scan as incomplete and fall
/// back to the full tree scan (`Drive::capture(.., full = true)`) until the xattr build is used.
pub const XATTR_PROBES: bool = cfg!(all(target_os = "linux", feature = "devtools"));

#[cfg(all(target_os = "linux", feature = "devtools"))]
fn xattr_probe(p: &Path, what: &str) -> Option<Vec<u8>> {
    // The safe `xattr` crate (owner decision 2026-11-08: no unsafe in our code). Only directories are probed, so its
    // symlink-following `get` reads the directory itself. `user.` first (unprivileged mounts), then `trusted.`.
    ["user", "trusted"].iter().find_map(|ns| xattr::get(p, format!("{ns}.overlay.{what}")).ok().flatten())
}

// Without the Linux + devtools build there is no xattr reader. See XATTR_PROBES.
#[cfg(not(all(target_os = "linux", feature = "devtools")))]
fn xattr_probe(_p: &Path, _what: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        dirs: HashMap<String, Vec<UpperEntry>>,
        opaque: BTreeSet<String>,
        redirects: HashMap<String, String>,
    }
    impl Fake {
        fn add(&mut self, path: &str, kind: EntryKind) -> &mut Self {
            let (dir, name) = match path.rfind('/') {
                Some(i) => (&path[..i], &path[i + 1..]),
                None => ("", path),
            };
            // make parent chain exist as Dir entries
            let mut cur = String::new();
            for seg in dir.split('/').filter(|s| !s.is_empty()) {
                let parent = cur.clone();
                cur = join(&cur, seg);
                let list = self.dirs.entry(parent).or_default();
                if !list.iter().any(|e| e.name == seg) {
                    list.push(UpperEntry { name: seg.into(), kind: EntryKind::Dir });
                }
            }
            if matches!(kind, EntryKind::Dir) {
                self.dirs.entry(path.to_string()).or_default();
                let list = self.dirs.entry(dir.to_string()).or_default();
                if !list.iter().any(|e| e.name == name) {
                    list.push(UpperEntry { name: name.into(), kind });
                }
            } else {
                self.dirs.entry(dir.to_string()).or_default().push(UpperEntry { name: name.into(), kind });
            }
            self
        }
        fn file(&mut self, p: &str) -> &mut Self {
            self.add(p, EntryKind::File { mode: 0o644, size: 1 })
        }
        fn wh(&mut self, p: &str) -> &mut Self {
            self.add(p, EntryKind::Whiteout)
        }
    }
    impl UpperFs for Fake {
        fn list(&self, rel: &str) -> io::Result<Vec<UpperEntry>> {
            Ok(self.dirs.get(rel).cloned().unwrap_or_default())
        }
        fn is_opaque(&self, rel: &str) -> bool {
            self.opaque.contains(rel)
        }
        fn redirect(&self, rel: &str) -> Option<String> {
            self.redirects.get(rel).cloned()
        }
    }

    fn lower(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|s| s.to_string()).collect()
    }
    fn none(_: &str) -> bool {
        false
    }
    fn rm(p: &str) -> UpperOp {
        UpperOp::Rm { path: p.into() }
    }
    fn put(p: &str) -> UpperOp {
        UpperOp::Put { path: p.into(), content: Content::File { mode: 0o644, size: 1 } }
    }
    fn from_lower(p: &str, old: &str) -> UpperOp {
        UpperOp::Put { path: p.into(), content: Content::Lower(old.into()) }
    }

    #[test]
    fn whiteout_file_becomes_rm_and_unknown_whiteout_is_dropped() {
        let mut f = Fake::default();
        f.wh("a.txt").wh("ghost.txt");
        let s = UpperScan::scan(&f, &lower(&["a.txt", "b.txt"]), &none).unwrap();
        assert_eq!(s.ops, vec![rm("a.txt")]);
        assert_eq!(s.whiteouts, 2);
    }

    #[test]
    fn whiteout_dir_removes_every_lower_file_below_it() {
        let mut f = Fake::default();
        f.wh("src");
        let s = UpperScan::scan(&f, &lower(&["src/a.rs", "src/x/b.rs", "srcx/c.rs", "z"]), &none).unwrap();
        assert_eq!(s.ops, vec![rm("src/a.rs"), rm("src/x/b.rs")]);
    }

    #[test]
    fn opaque_dir_replaces_lower_contents() {
        let mut f = Fake::default();
        f.add("d", EntryKind::Dir).file("d/new.txt").file("d/keep.txt");
        f.opaque.insert("d".into());
        let s = UpperScan::scan(&f, &lower(&["d/old.txt", "d/keep.txt", "e/other"]), &none).unwrap();
        // keep.txt is re-put (the caller drops it if the entry is unchanged), old.txt is removed
        assert_eq!(s.ops, vec![put("d/keep.txt"), put("d/new.txt"), rm("d/old.txt")]);
        assert_eq!(s.opaque_dirs, 1);
    }

    #[test]
    fn non_opaque_dir_merges_with_lower() {
        let mut f = Fake::default();
        f.file("d/new.txt");
        let s = UpperScan::scan(&f, &lower(&["d/old.txt"]), &none).unwrap();
        assert_eq!(s.ops, vec![put("d/new.txt")]);
    }

    #[test]
    fn nested_new_dir() {
        let mut f = Fake::default();
        f.file("a/b/c/deep.txt").file("a/top.txt");
        f.add("a/b/empty", EntryKind::Dir);
        let s = UpperScan::scan(&f, &lower(&[]), &none).unwrap();
        assert_eq!(s.ops, vec![put("a/b/c/deep.txt"), put("a/top.txt")]);
        assert_eq!(s.dirs_scanned, 5); // root, a, a/b, a/b/c, a/b/empty
    }

    #[test]
    fn rename_via_redirect_moves_lower_files_and_whiteout_removes_old() {
        // mv src lib  (absolute redirect) with one file edited afterwards and one deleted
        let mut f = Fake::default();
        f.wh("src");
        f.add("lib", EntryKind::Dir);
        f.redirects.insert("lib".into(), "/src".into());
        f.file("lib/edited.rs");
        f.wh("lib/gone.rs");
        let s = UpperScan::scan(&f, &lower(&["src/edited.rs", "src/gone.rs", "src/same.rs", "other.rs"]), &none).unwrap();
        assert_eq!(
            s.ops,
            vec![
                put("lib/edited.rs"),
                from_lower("lib/same.rs", "src/same.rs"),
                rm("src/edited.rs"),
                rm("src/gone.rs"),
                rm("src/same.rs"),
            ]
        );
        assert_eq!(s.redirects, 1);
    }

    #[test]
    fn relative_redirect_is_a_sibling_name() {
        assert_eq!(resolve_redirect("old", "pkg/new"), "pkg/old");
        assert_eq!(resolve_redirect("/pkg/old/", "x/y"), "pkg/old");
        assert_eq!(resolve_redirect("old", "new"), "old");
    }

    #[test]
    fn file_replacing_lower_dir_and_dir_replacing_lower_file() {
        let mut f = Fake::default();
        f.file("a"); // file where the lower had a directory a/
        f.file("b/x"); // directory where the lower had a file b
        f.opaque.insert("b".into());
        let s = UpperScan::scan(&f, &lower(&["a/1", "a/2", "b"]), &none).unwrap();
        assert_eq!(s.ops, vec![put("a"), rm("a/1"), rm("a/2"), rm("b"), put("b/x")]);
    }

    #[test]
    fn ignore_list_skips_puts_removals_and_subtrees() {
        let ign = |p: &str| p == "target" || p.starts_with("target/") || p == ".weft";
        let mut f = Fake::default();
        f.file("target/debug/x").file(".weft").file("keep").wh("target/old");
        let s = UpperScan::scan(&f, &lower(&["target/old"]), &ign).unwrap();
        assert_eq!(s.ops, vec![put("keep")]);
    }

    #[test]
    fn ordering_is_deterministic_whatever_the_listing_order() {
        let mut a = Fake::default();
        a.file("z").file("m/b").file("m/a").wh("c");
        let mut b = Fake::default();
        b.wh("c").file("m/a").file("m/b").file("z");
        let lo = lower(&["c"]);
        let (sa, sb) = (UpperScan::scan(&a, &lo, &none).unwrap(), UpperScan::scan(&b, &lo, &none).unwrap());
        assert_eq!(sa.ops, sb.ops);
        let paths: Vec<&str> = sa.ops.iter().map(|o| o.path()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
    }

    #[test]
    fn symlink_is_a_put() {
        let mut f = Fake::default();
        f.add("l", EntryKind::Symlink("t".into()));
        let s = UpperScan::scan(&f, &lower(&["l"]), &none).unwrap();
        assert_eq!(s.ops, vec![UpperOp::Put { path: "l".into(), content: Content::Symlink("t".into()) }]);
    }

    #[test]
    fn real_upper_reads_plain_files_dirs_and_links() {
        let base = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into());
        let root = std::path::Path::new(&base).join(format!("overlay-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("d/e")).unwrap();
        std::fs::write(root.join("d/e/f.txt"), b"hi").unwrap();
        std::fs::write(root.join("top"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("top", root.join("lnk")).unwrap();
        let s = UpperScan::scan(&RealUpper::new(&root), &lower(&[]), &none).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        // a Windows upper dir has no symlink here (creating one needs a privilege)
        let mut want = vec![put_sz("d/e/f.txt", 2), put_sz("top", 1)];
        if cfg!(unix) {
            want.insert(1, UpperOp::Put { path: "lnk".into(), content: Content::Symlink("top".into()) });
        }
        assert_eq!(s.ops, want);
    }

    fn put_sz(p: &str, size: u64) -> UpperOp {
        UpperOp::Put { path: p.into(), content: Content::File { mode: 0o644, size } }
    }

    /// The xattr crate path itself: set a label on a real directory and read it back through `xattr_probe`.
    /// Skips (prints SKIP) when the filesystem refuses user xattrs.
    #[cfg(all(target_os = "linux", feature = "devtools"))]
    #[test]
    fn xattr_probe_reads_a_real_label() {
        let d = std::env::temp_dir().join(format!("sd-xattr-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        if xattr::set(&d, "user.overlay.opaque", b"y").is_err() {
            eprintln!("SKIP: filesystem refuses user xattrs");
            let _ = std::fs::remove_dir_all(&d);
            return;
        }
        assert_eq!(xattr_probe(&d, "opaque").as_deref(), Some(&b"y"[..]));
        assert_eq!(xattr_probe(&d, "redirect"), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
