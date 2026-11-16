//! Round 5 conformance tests: each test is named after the rule in docs/development/diff-gate.md
//! it checks. Reachability (item-position macros) and doc groups (re-judging).

use diff_gate_tokens::reach::{reach, Reach};
use diff_gate_tokens::report::{findings, Finding};
use std::collections::BTreeSet;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn built(files: &[(&str, &str)]) -> Reach {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!(
        "dgt-r5-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&p);
    let d = Dir(p);
    for (f, c) in files {
        let t = d.0.join(f);
        fs::create_dir_all(t.parent().unwrap()).unwrap();
        fs::write(t, c).unwrap();
    }
    reach(&d.0, &["src/lib.rs".to_string()])
}

const T: &str = "fn t() {}\n";

fn unknown(lib: &str) -> bool {
    let r = built(&[("src/lib.rs", lib), ("src/s_tests.rs", T)]);
    r.unknown.contains_key("src/lib.rs")
}

/// spec: item-position macros fail closed except thread_local!, compile_error!, cfg_if! and
/// local std-only macro_rules!. A local macro_rules! that reuses an allow-listed name is the
/// local macro, judged by its body.
#[test]
fn spec_local_macro_reusing_an_allow_listed_name_is_judged_by_its_body() {
    for lib in [
        // forwards to a macro the walk cannot see
        "macro_rules! cfg_if { ($n:ident) => { some_dep::decl!($n); }; }\ncfg_if!(s_tests);\n",
        "macro_rules! thread_local { ($n:ident) => { some_dep::decl!($n); }; }\nthread_local!(s_tests);\n",
        "macro_rules! compile_error { ($n:ident) => { some_dep::decl!($n); }; }\ncompile_error!(s_tests);\n",
        // declares a module itself
        "macro_rules! cfg_if { ($n:ident) => { pub mod $n; }; }\ncfg_if!(s_tests);\n",
        // defined after its call site is still the local macro for the walk (name match)
        "cfg_if!(s_tests);\nmacro_rules! cfg_if { ($n:ident) => { some_dep::decl!($n); }; }\n",
    ] {
        assert!(unknown(lib), "{lib}");
    }
    // controls: a local macro with an allow-listed name whose body is std-only, and the crate's
    // own cfg_if written as a path
    for lib in [
        "macro_rules! cfg_if { () => { pub const K: &str = stringify!(k); }; }\ncfg_if!();\n",
        "macro_rules! cfg_if { ($n:ident) => { some_dep::decl!($n); }; }\ncfg_if::cfg_if! { if #[cfg(unix)] { pub fn a() {} } }\n",
        "thread_local! { static X: u8 = 0; }\ncfg_if::cfg_if! { if #[cfg(unix)] { pub fn a() {} } }\n",
    ] {
        assert!(!unknown(lib), "{lib}");
    }
}

/// spec: alias expansions count when classifying item-position macros, also for the macros a
/// local macro_rules! body invokes.
#[test]
fn spec_alias_expansion_inside_a_local_macro_body() {
    for lib in [
        // alias of another crate's macro under a std expression-macro name
        "use some_dep::decl as println;\nmacro_rules! k { ($n:ident) => { println!($n); }; }\nk!(s_tests);\n",
        // under an item-macro name
        "use some_dep::decl as thread_local;\nmacro_rules! k { ($n:ident) => { thread_local!($n); }; }\nk!(s_tests);\n",
        // through a chain of local macros
        "use some_dep::decl as format;\nmacro_rules! a { ($n:ident) => { format!($n); }; }\nmacro_rules! k { ($n:ident) => { a!($n); }; }\nk!(s_tests);\n",
        // a $crate-less path through a renamed module
        "use some_dep as sd;\nmacro_rules! k { ($n:ident) => { sd::decl!($n); }; }\nk!(s_tests);\n",
    ] {
        assert!(unknown(lib), "{lib}");
    }
    // controls: no alias, the std macro itself
    for lib in [
        "macro_rules! k { ($n:ident) => { pub const K: &str = stringify!($n); }; }\nk!(s_tests);\n",
        "macro_rules! k { () => { pub fn f() { println!(\"x\"); } }; }\nk!();\n",
    ] {
        assert!(!unknown(lib), "{lib}");
    }
}

fn new_file(src: &str) -> Vec<Finding> {
    let n = src.split('\n').count();
    findings(src, None, &(1..=n).collect())
}

fn rules_on(fs: &[Finding], rule: &str) -> BTreeSet<usize> {
    fs.iter().filter(|f| f.rule == rule).map(|f| f.line).collect()
}

/// spec: a doc-text finding carries no token spans, so its group is the whole text of its line:
/// a row whose pattern matches that line text overlaps it.
#[test]
fn spec_doc_text_finding_group_covers_the_whole_line() {
    let fs = new_file("/// uses `std::process::Command::new(\"signal-cli\")` here\npub fn d() {}\n");
    let f = fs.iter().find(|f| f.rule == "process").expect("finding");
    assert_eq!(f.note, "doc text");
    assert_eq!(f.groups, vec![(1, f.text.len())], "{f:#?}");
}

/// spec: any added line in a doc group re-judges the whole group, grouped as rustdoc groups it.
#[test]
fn spec_added_doc_line_rejudges_the_whole_doc_group() {
    let base = "/// Runs it.\n///\n/// std::process::Command::new(\"sh\");\n/// Done.\npub fn d() {}\n";
    let head = "/// Runs it.\n/// Also this.\n///\n/// std::process::Command::new(\"sh\");\n/// Done.\npub fn d() {}\n";
    // only line 2 is added; the unchanged line 4 is judged with it
    let fs = findings(head, Some(base), &[2usize].into_iter().collect());
    assert!(rules_on(&fs, "process").contains(&4), "{fs:#?}");
    // an attribute between the doc attributes keeps one group
    let base = "/// A.\n#[inline]\n/// std::process::Command::new(\"sh\");\npub fn d() {}\n";
    let head = "/// A.\n/// Added.\n#[inline]\n/// std::process::Command::new(\"sh\");\npub fn d() {}\n";
    let fs = findings(head, Some(base), &[2usize].into_iter().collect());
    assert!(rules_on(&fs, "process").contains(&4), "{fs:#?}");
    // outer docs and the inner docs at the start of the body are one group
    let base = "/// Outer.\npub fn d() {\n    //! std::process::Command::new(\"sh\");\n}\n";
    let head = "/// Outer.\n/// Added.\npub fn d() {\n    //! std::process::Command::new(\"sh\");\n}\n";
    let fs = findings(head, Some(base), &[2usize].into_iter().collect());
    assert!(rules_on(&fs, "process").contains(&4), "{fs:#?}");
    // a block doc comment
    let base = "/**\n * std::process::Command::new(\"sh\");\n */\npub fn d() {}\n";
    let head = "/**\n * Added.\n * std::process::Command::new(\"sh\");\n */\npub fn d() {}\n";
    let fs = findings(head, Some(base), &[2usize].into_iter().collect());
    assert!(rules_on(&fs, "process").contains(&3), "{fs:#?}");
    // controls: a line added to a different group, or to code, does not re-judge this one
    let base = "/// std::process::Command::new(\"sh\");\npub fn d() {}\n\n/// Other.\npub fn e() {}\n";
    let head = "/// std::process::Command::new(\"sh\");\npub fn d() {}\n\n/// Other.\n/// Added.\npub fn e() {}\n";
    let fs = findings(head, Some(base), &[5usize].into_iter().collect());
    assert!(rules_on(&fs, "process").is_empty(), "{fs:#?}");
    let head = "/// std::process::Command::new(\"sh\");\npub fn d() {}\npub fn n() {}\n\n/// Other.\npub fn e() {}\n";
    let fs = findings(head, Some(base), &[3usize].into_iter().collect());
    assert!(rules_on(&fs, "process").is_empty(), "{fs:#?}");
}

/// spec (documented limit): docs on `mod x;` and the module file's docs are scanned one file at
/// a time, so an added line in the parent's docs does not re-judge the module file.
#[test]
fn spec_docs_on_mod_decl_alone_do_not_rejudge_the_module_file() {
    let parent_base = "/// Parent.\npub mod x;\n";
    let parent_head = "/// Parent.\n/// Added.\npub mod x;\n";
    let fs = findings(parent_head, Some(parent_base), &[2usize].into_iter().collect());
    assert!(fs.is_empty(), "{fs:#?}");
}
