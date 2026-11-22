//! T-HYG: the crate stays pure. No wall clock in any file under `src/`, and the crate root keeps
//! its `forbid` lint attribute, which is the compile-time guard.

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
fn crate_root_forbids_unsafe_code() {
    let lib = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))
        .expect("read lib.rs");
    assert!(
        lib.contains("#![forbid(unsafe_code)]"),
        "lib.rs must forbid unsafe_code"
    );
}
