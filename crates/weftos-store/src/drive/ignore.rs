//! What a drive leaves out. A drive carries every file unless its owner lists it in `.weftignore`
//! at the root of the tree; the only other thing it does not carry is its own state.
//!
//! The file is read at the start of each run and syncs like any other file. Its syntax is the
//! common part of `.gitignore`: one glob per line, `#` comments, `!` to bring a path back (the last
//! matching line wins), `*`, `?` and `[...]` within one name, `**` across folders, a trailing `/`
//! for folders only, and a `/` anywhere else to anchor the pattern at the root. A folder that is
//! left out takes everything in it with it.

use std::path::Path;

use super::{DRIVE_DIR, DriveError, Result, SkipWhy, TMP_PREFIX, TOMBSTONE_DIR, is_os_metadata};

/// The name of the ignore file, at the root of a drive's tree.
pub const IGNORE_FILE: &str = ".weftignore";

#[derive(Debug, Clone)]
struct Rule {
    parts: Vec<String>,
    anchored: bool,
    dirs_only: bool,
    negated: bool,
}

/// What one run of a drive carries. The same rules apply to local files and to the store's keys.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    /// A scoped view: secrets, VCS and editor control files and OS metadata never cross it.
    guarded: bool,
    ignore: Vec<Rule>,
}

impl Rules {
    /// The rules of the drive at `dest`: its ignore file, if it has one. A file that is there but
    /// cannot be read stops the run, since syncing without it would send what it was to hold back.
    pub(crate) fn load(dest: &Path) -> Result<Self> {
        match std::fs::read_to_string(dest.join(IGNORE_FILE)) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(DriveError::Io(format!("{IGNORE_FILE} cannot be read, so nothing was synced: {e}"))),
        }
    }

    /// The fixed rules of a scoped view, which an agent works in and no file can relax.
    pub(crate) fn guarded() -> Self {
        Self { guarded: true, ignore: Vec::new() }
    }

    pub(crate) fn is_guarded(&self) -> bool {
        self.guarded
    }

    fn parse(text: &str) -> Self {
        Self { guarded: false, ignore: text.lines().filter_map(Rule::parse).collect() }
    }

    /// Why the file at `rel` is not carried, if it is not.
    pub(crate) fn check(&self, rel: &str) -> std::result::Result<(), SkipWhy> {
        if crate::overlay::validate_key(rel).is_err() {
            return Err(SkipWhy::BadPath);
        }
        if reserved(rel) {
            return Err(SkipWhy::Reserved);
        }
        // Windows would take a name such as `a.` for `a` and write one file over another.
        if cfg!(windows) && !crate::share::is_control_path(rel) && crate::share::is_dangerous_path(rel) {
            return Err(SkipWhy::UnusableName);
        }
        if self.guarded {
            return guarded_check(rel);
        }
        if self.ignored(rel, false) {
            return Err(SkipWhy::Ignored);
        }
        Ok(())
    }

    /// Is `rel` (a folder when `dir`) left out by the ignore file, itself or with a folder above it?
    pub(crate) fn ignored(&self, rel: &str, dir: bool) -> bool {
        if self.ignore.is_empty() {
            return false;
        }
        let parts: Vec<&str> = rel.split('/').collect();
        (1..=parts.len()).any(|n| {
            let is_dir = dir || n < parts.len();
            self.ignore.iter().rev().find(|r| r.hits(&parts[..n], is_dir)).is_some_and(|r| !r.negated)
        })
    }
}

/// Is `rel` part of a drive's own state, here or in the store? What is sent and what a pack may
/// name are judged by this one rule, so nothing goes up that a reader refuses.
pub(crate) fn reserved(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or("");
    // Without case: on a case-insensitive volume `.Drive/index.json` is the drive's own index.
    [DRIVE_DIR, TOMBSTONE_DIR].iter().any(|r| first.eq_ignore_ascii_case(r))
        || rel.split('/').any(|s| s.starts_with(TMP_PREFIX))
}

fn guarded_check(rel: &str) -> std::result::Result<(), SkipWhy> {
    if rel.split('/').any(is_os_metadata) {
        return Err(SkipWhy::OsMetadata);
    }
    if crate::share::is_control_path(rel) {
        return Err(SkipWhy::Dangerous);
    }
    if crate::share::is_dangerous_path(rel) {
        return Err(SkipWhy::UnusableName);
    }
    if crate::share::is_secret_path(rel) {
        return Err(SkipWhy::Secret);
    }
    Ok(())
}

impl Rule {
    fn parse(line: &str) -> Option<Self> {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (negated, line) = line.strip_prefix('!').map_or((false, line), |rest| (true, rest));
        let (dirs_only, line) = line.strip_suffix('/').map_or((false, line), |rest| (true, rest));
        let anchored = line.contains('/');
        let parts: Vec<String> = line.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect();
        (!parts.is_empty()).then_some(Self { parts, anchored, dirs_only, negated })
    }

    fn hits(&self, path: &[&str], dir: bool) -> bool {
        if self.dirs_only && !dir {
            return false;
        }
        if self.anchored {
            return folders(&self.parts, path);
        }
        path.last().is_some_and(|name| name_matches(&self.parts[0], name))
    }
}

/// Match a pattern of names against a path, `**` standing for any number of whole names. At the end
/// of a pattern it needs at least one, so `a/**` is what is in `a`, not `a` itself.
fn folders(pattern: &[String], path: &[&str]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut back: Option<(usize, usize)> = None;
    while t < path.len() {
        if pattern.get(p).is_some_and(|s| s == "**") {
            back = Some((p, t));
            p += 1;
        } else if pattern.get(p).is_some_and(|s| name_matches(s, path[t])) {
            (p, t) = (p + 1, t + 1);
        } else if let Some((bp, bt)) = back {
            (p, t) = (bp + 1, bt + 1);
            back = Some((bp, bt + 1));
        } else {
            return false;
        }
    }
    // A final `**` that took nothing has not matched; one that took names was stepped past.
    let took = back.is_some_and(|(bp, _)| bp + 1 == pattern.len());
    match &pattern[p..] {
        [] => true,
        [only] if only == "**" => took,
        _ => false,
    }
}

/// Glob one name: `*`, `?`, `[a-z]`, `[!a-z]`, and `\` before a character to take it as itself.
fn name_matches(pattern: &str, name: &str) -> bool {
    let (pat, text): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut t) = (0, 0);
    let mut back: Option<(usize, usize)> = None;
    while t < text.len() {
        if pat.get(p) == Some(&'*') {
            back = Some((p, t));
            p += 1;
        } else if let Some(next) = one(&pat, p, text[t]) {
            (p, t) = (next, t + 1);
        } else if let Some((bp, bt)) = back {
            (p, t) = (bp + 1, bt + 1);
            back = Some((bp, bt + 1));
        } else {
            return false;
        }
    }
    pat[p..].iter().all(|c| *c == '*')
}

/// Match one character against the pattern element at `p`; where the next element starts.
fn one(pat: &[char], p: usize, c: char) -> Option<usize> {
    match *pat.get(p)? {
        '?' => Some(p + 1),
        '\\' if p + 1 < pat.len() => (pat[p + 1] == c).then_some(p + 2),
        '[' => match class(pat, p, c) {
            Some((hit, next)) => hit.then_some(next),
            None => (c == '[').then_some(p + 1),
        },
        other => (other == c).then_some(p + 1),
    }
}

/// The class starting at `p`: whether `c` is in it and where it ends. `None` if it never closes.
fn class(pat: &[char], p: usize, c: char) -> Option<(bool, usize)> {
    let negated = matches!(pat.get(p + 1), Some('!' | '^'));
    let mut i = p + 1 + usize::from(negated);
    let first = i;
    let mut hit = false;
    loop {
        let lo = *pat.get(i)?;
        if lo == ']' && i > first {
            return Some((hit != negated, i + 1));
        }
        match (pat.get(i + 1), pat.get(i + 2)) {
            (Some('-'), Some(&hi)) if hi != ']' => {
                hit |= (lo..=hi).contains(&c);
                i += 3;
            }
            _ => {
                hit |= lo == c;
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(rules: &str, rel: &str) -> bool {
        Rules::parse(rules).ignored(rel, false)
    }

    #[test]
    fn a_drive_without_an_ignore_file_carries_everything_but_its_own_state() {
        let r = Rules::default();
        for rel in [".env", "a/id_rsa.key", "secrets/token", ".git/config", ".claude/settings.json", ".envrc", ".DS_Store", "a:b?.txt", "trailing."] {
            if !cfg!(windows) {
                assert_eq!(r.check(rel), Ok(()), "{rel}");
            }
        }
        for rel in [".drive/index.json", ".Drive/index.json", ".DRIVE-TOMBSTONES/y", "a/.drive.tmp.01"] {
            assert_eq!(r.check(rel), Err(SkipWhy::Reserved), "{rel}");
        }
    }

    #[test]
    fn a_view_keeps_its_own_rules() {
        let r = Rules::guarded();
        assert_eq!(r.check(".env"), Err(SkipWhy::Secret));
        assert_eq!(r.check(".git/config"), Err(SkipWhy::Dangerous));
        assert_eq!(r.check(".DS_Store"), Err(SkipWhy::OsMetadata));
        assert_eq!(r.check("a:b"), Err(SkipWhy::UnusableName));
    }

    #[test]
    fn a_name_matches_at_any_depth_and_a_path_from_the_root() {
        assert!(out("*.log", "a/b/c.log"));
        assert!(!out("*.log", "a/b/c.log.txt"));
        assert!(out("node_modules/", "a/node_modules/x/y.js"), "a folder takes what is in it");
        assert!(!out("node_modules/", "a/node_modules"), "a file of that name is not a folder");
        assert!(out("/build", "build/x"));
        assert!(!out("/build", "a/build/x"));
        assert!(out("docs/*.md", "docs/a.md"));
        assert!(!out("docs/*.md", "docs/sub/a.md"), "`*` stays within one name");
        assert!(!out("docs/*.md", "a/docs/a.md"));
    }

    #[test]
    fn double_star_crosses_folders() {
        for rel in ["x.tmp", "a/x.tmp", "a/b/c/x.tmp"] {
            assert!(out("**/x.tmp", rel), "{rel}");
        }
        assert!(out("a/**/z", "a/z") && out("a/**/z", "a/b/c/z"));
        assert!(out("a/**", "a/b") && out("a/**", "a/b/c"));
        assert!(!out("a/**\n", "a"), "the folder itself is not in itself");
        assert!(!out("a/**/z", "a/b/y"));
    }

    #[test]
    fn the_last_matching_line_wins_but_nothing_comes_back_from_a_folder_left_out() {
        assert!(!out("*.env\n!example.env", "example.env"));
        assert!(out("!example.env\n*.env", "example.env"));
        assert!(!out("logs/*\n!logs/keep", "logs/keep"));
        assert!(out("logs/\n!logs/keep", "logs/keep"));
    }

    #[test]
    fn comments_blanks_classes_and_escapes() {
        assert!(!out("# *.rs\n\n", "a.rs"));
        assert!(out("\\#x", "#x") && out("\\!y", "!y"));
        assert!(out("*.py[co]", "a.pyc") && out("*.py[co]", "a.pyo") && !out("*.py[co]", "a.py"));
        assert!(out("v[0-9]", "v7") && !out("v[!0-9]", "v7"));
        assert!(out("a?c", "abc") && !out("a?c", "ac"));
        assert!(out("odd[", "odd["));
        assert!(out("é*", "été.txt"));
    }
}
