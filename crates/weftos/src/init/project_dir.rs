//! The Tapestry project directory.
//!
//! `weftos init --tapestry` writes `.tapestry/`. Projects set up before the host rename keep a
//! `.grok/` directory; it is still read, never deleted and never moved. When both exist,
//! `.tapestry/` wins.

use std::path::{Path, PathBuf};

/// The directory `weftos init --tapestry` writes, in a project or in `$HOME`.
pub const PROJECT_DIR: &str = ".tapestry";

/// The pre-rename directory: read as a fallback, never written.
pub const LEGACY_PROJECT_DIR: &str = ".grok";

/// Which project directory to read under a base directory, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct ProjectDir {
    /// `.tapestry` unless only the legacy directory exists.
    pub name: &'static str,
    /// One line for the operator, when the choice is not the plain default.
    pub notice: Option<String>,
}

/// Pick the project directory under `base`: `.tapestry` when it exists, else `.grok` when only
/// that exists, else `.tapestry` (nothing to read yet).
pub fn resolve(base: &Path) -> ProjectDir {
    let current = base.join(PROJECT_DIR).is_dir();
    let legacy = base.join(LEGACY_PROJECT_DIR).is_dir();
    match (current, legacy) {
        (true, true) => ProjectDir {
            name: PROJECT_DIR,
            notice: Some(format!(
                "{PROJECT_DIR}/ and {LEGACY_PROJECT_DIR}/ both exist in {}; using {PROJECT_DIR}/ and leaving {LEGACY_PROJECT_DIR}/ untouched",
                base.display()
            )),
        },
        (false, true) => ProjectDir {
            name: LEGACY_PROJECT_DIR,
            notice: Some(format!(
                "legacy {LEGACY_PROJECT_DIR}/ found in {}; weftos writes {PROJECT_DIR}/ and leaves {LEGACY_PROJECT_DIR}/ untouched",
                base.display()
            )),
        },
        _ => ProjectDir {
            name: PROJECT_DIR,
            notice: None,
        },
    }
}

/// Path of `rel` (relative to the project directory, such as `agents/stew.md`) to read under
/// `base`: the `.tapestry` copy if there is one, else the legacy copy, else `None`.
pub fn locate(base: &Path, rel: &str) -> Option<PathBuf> {
    [PROJECT_DIR, LEGACY_PROJECT_DIR]
        .iter()
        .map(|dir| base.join(dir).join(rel))
        .find(|p| p.exists())
}

/// Whether a project-relative path (such as `.grok/agents/stew.md`) sits under the legacy
/// directory. Such files are never deleted, whatever a lock says.
pub fn is_legacy_path(rel: &str) -> bool {
    rel.strip_prefix(LEGACY_PROJECT_DIR)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn put(base: &Path, rel: &str, text: &str) {
        let p = base.join(rel);
        fs::create_dir_all(p.parent().expect("rel has a parent")).expect("mkdir");
        fs::write(p, text).expect("write");
    }

    #[test]
    fn reads_tapestry_when_only_it_exists() {
        let t = tempfile::tempdir().expect("tempdir");
        put(t.path(), ".tapestry/agents/a.md", "new");
        let r = resolve(t.path());
        assert_eq!(r.name, ".tapestry");
        assert_eq!(r.notice, None);
        assert_eq!(
            locate(t.path(), "agents/a.md"),
            Some(t.path().join(".tapestry/agents/a.md"))
        );
    }

    #[test]
    fn falls_back_to_legacy_when_only_it_exists() {
        let t = tempfile::tempdir().expect("tempdir");
        put(t.path(), ".grok/agents/a.md", "old");
        let r = resolve(t.path());
        assert_eq!(r.name, ".grok");
        assert!(r.notice.as_deref().is_some_and(|n| n.contains("legacy .grok/")));
        assert_eq!(
            locate(t.path(), "agents/a.md"),
            Some(t.path().join(".grok/agents/a.md"))
        );
    }

    #[test]
    fn prefers_tapestry_when_both_exist_and_says_so_in_one_line() {
        let t = tempfile::tempdir().expect("tempdir");
        put(t.path(), ".tapestry/agents/a.md", "new");
        put(t.path(), ".grok/agents/a.md", "old");
        put(t.path(), ".grok/agents/only-old.md", "old");
        let r = resolve(t.path());
        assert_eq!(r.name, ".tapestry");
        let notice = r.notice.expect("both exist, so a notice");
        assert!(!notice.contains('\n'), "{notice}");
        assert!(notice.contains("using .tapestry/"), "{notice}");
        assert_eq!(
            locate(t.path(), "agents/a.md"),
            Some(t.path().join(".tapestry/agents/a.md"))
        );
        // A file only the legacy tree holds is still found.
        assert_eq!(
            locate(t.path(), "agents/only-old.md"),
            Some(t.path().join(".grok/agents/only-old.md"))
        );
        // Resolving never touches either tree.
        assert_eq!(fs::read_to_string(t.path().join(".grok/agents/a.md")).expect("read"), "old");
    }

    #[test]
    fn neither_directory_defaults_to_tapestry() {
        let t = tempfile::tempdir().expect("tempdir");
        assert_eq!(resolve(t.path()).name, ".tapestry");
        assert_eq!(locate(t.path(), "agents/a.md"), None);
    }

    #[test]
    fn legacy_path_match_is_exact_to_the_directory() {
        assert!(is_legacy_path(".grok/agents/a.md"));
        assert!(!is_legacy_path(".grokker/agents/a.md"));
        assert!(!is_legacy_path(".tapestry/agents/a.md"));
        assert!(!is_legacy_path("docs/.grok/a.md"));
    }
}
