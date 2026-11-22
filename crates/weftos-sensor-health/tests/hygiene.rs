//! T-HYG: the crate stays pure. No wall clock, no `unsafe`, in any file under `src/`.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn sources() -> Vec<(PathBuf, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.len() >= 20, "found only {} source files", files.len());
    files
        .into_iter()
        .map(|p| {
            let text = fs::read_to_string(&p).expect("read source");
            (p, text)
        })
        .collect()
}

/// True when `word` occurs in `text` as a whole identifier (not inside `unsafe_code`).
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

#[test]
fn source_has_no_wall_clock() {
    for (path, text) in sources() {
        for needle in ["SystemTime", "Instant::now", "chrono"] {
            assert!(
                !text.contains(needle),
                "{} mentions {needle}: time must come from votes and arguments",
                path.display()
            );
        }
    }
}

#[test]
fn source_has_no_unsafe() {
    for (path, text) in sources() {
        assert!(
            !has_word(&text, "unsafe"),
            "{} uses `unsafe`",
            path.display()
        );
    }
    let lib = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))
        .expect("read lib.rs");
    assert!(
        lib.contains("#![forbid(unsafe_code)]"),
        "lib.rs must forbid unsafe_code"
    );
}

#[test]
fn word_matcher_ignores_the_forbid_attribute() {
    assert!(!has_word("#![forbid(unsafe_code)]", "unsafe"));
    assert!(has_word("unsafe { x }", "unsafe"));
    assert!(has_word("pub unsafe fn f()", "unsafe"));
}
