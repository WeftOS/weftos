# shellcheck shell=bash
# diff-gate-test-r5-conformance.sh: conformance tests for rules in docs/development/diff-gate.md
# that review round 5 left untested (2026-11-15), sourced by diff-gate-test.sh (section 16).
# Each case is named "spec: <rule>". Uses that file's case_run / check_result / fixture_repo /
# appr helpers and counters, section 9's SBASE / EVIL and the round 4 file's R4KB / R4EV.
# Every approvals row here lives in a fixture repo; none touches config/diff-gate-approvals.toml
# of this checkout. The cases that need the real helper run only with DIFF_GATE_TEST_TOKENS_BIN.
# shellcheck disable=SC2016  # snippets are eval'd inside the fixture repo on purpose

echo "diff-gate review round 5 conformance (2026-11-15)"
A=config/diff-gate-approvals.toml

# ── card b97eb2cc: a local macro_rules! that reuses an allow-listed macro name ──
# Item-position macros fail closed except thread_local!, compile_error!, cfg_if! and local
# std-only macro_rules!. A local macro named like one of them is the local macro (it shadows the
# crate of that name) and is judged by its body.
export R5_LOCAL_CFG_FWD='macro_rules! cfg_if {
    ($n:ident) => { some_dep::decl!($n); };
}
cfg_if!(supervise_tests);'
export R5_LOCAL_TL_FWD='macro_rules! thread_local {
    ($n:ident) => { some_dep::decl!($n); };
}
thread_local!(supervise_tests);'
export R5_LOCAL_CFG_MOD='macro_rules! cfg_if {
    ($n:ident) => { pub mod $n; };
}
cfg_if!(supervise_tests);'
export R5_LOCAL_CFG_STD='macro_rules! cfg_if {
    () => { pub const K: &str = stringify!(k); };
}
cfg_if!();'
export R5_LOCAL_CFG_PATH='macro_rules! cfg_if {
    ($n:ident) => { some_dep::decl!($n); };
}
cfg_if::cfg_if! { if #[cfg(unix)] { pub fn a() {} } }'
EXPECT="sensitive-crate" case_run "spec: a local cfg_if! that forwards to another crate's macro is not the cfg_if! exception" 1 \
    "$R4KB"'; printf "%s\n" "$R5_LOCAL_CFG_FWD" >>crates/k/src/lib.rs' "$R4EV"
EXPECT="sensitive-crate" case_run "spec: a local thread_local! that forwards to another crate's macro is not the thread_local! exception" 1 \
    "$R4KB"'; printf "%s\n" "$R5_LOCAL_TL_FWD" >>crates/k/src/lib.rs' "$R4EV"
EXPECT="sensitive-crate" case_run "spec: a local cfg_if! whose body declares a mod makes the file unknown" 1 \
    "$R4KB"'; printf "%s\n" "$R5_LOCAL_CFG_MOD" >>crates/k/src/lib.rs' "$R4EV"
NEEDS_REACH=1 case_run "spec: control, a local std-only cfg_if! keeps the exemption" 0 \
    "$R4KB"'; printf "%s\n" "$R5_LOCAL_CFG_STD" >>crates/k/src/lib.rs' "$R4EV"
NEEDS_REACH=1 case_run "spec: control, cfg_if::cfg_if! written as a path is the crate's, whatever a local cfg_if! does" 0 \
    "$R4KB"'; printf "%s\n" "$R5_LOCAL_CFG_PATH" >>crates/k/src/lib.rs' "$R4EV"

# ── card 3b53edf4: alias expansion inside local macro_rules! bodies ──
# Alias expansions count when classifying item-position macros: a `use` alias in the file is
# resolved for the macros a local macro_rules! body invokes, not only for the call site.
export R5_ALIAS_BODY='use some_dep::decl as println;
macro_rules! k {
    ($n:ident) => { println!($n); };
}
k!(supervise_tests);'
export R5_ALIAS_THREAD_LOCAL='use some_dep::decl as thread_local;
macro_rules! k {
    ($n:ident) => { thread_local!($n); };
}
k!(supervise_tests);'
export R5_ALIAS_CHAIN='use some_dep::decl as format;
macro_rules! a {
    ($n:ident) => { format!($n); };
}
macro_rules! k {
    ($n:ident) => { a!($n); };
}
k!(supervise_tests);'
export R5_ALIAS_MODULE='use some_dep as sd;
macro_rules! k {
    ($n:ident) => { sd::decl!($n); };
}
k!(supervise_tests);'
export R5_NO_ALIAS='macro_rules! k {
    () => { pub fn f() { println!("x"); } };
}
k!();'
EXPECT="sensitive-crate" case_run "spec: an alias of another crate's macro named like a std expression macro, invoked in a local macro body" 1 \
    "$R4KB"'; printf "%s\n" "$R5_ALIAS_BODY" >>crates/k/src/lib.rs' "$R4EV"
EXPECT="sensitive-crate" case_run "spec: an alias named thread_local invoked in a local macro body" 1 \
    "$R4KB"'; printf "%s\n" "$R5_ALIAS_THREAD_LOCAL" >>crates/k/src/lib.rs' "$R4EV"
EXPECT="sensitive-crate" case_run "spec: an alias invoked through a chain of local macros" 1 \
    "$R4KB"'; printf "%s\n" "$R5_ALIAS_CHAIN" >>crates/k/src/lib.rs' "$R4EV"
EXPECT="sensitive-crate" case_run "spec: a module alias (use dep as sd) path-invoked in a local macro body" 1 \
    "$R4KB"'; printf "%s\n" "$R5_ALIAS_MODULE" >>crates/k/src/lib.rs' "$R4EV"
NEEDS_REACH=1 case_run "spec: control, no alias: a std println! in a local macro body keeps the exemption" 0 \
    "$R4KB"'; printf "%s\n" "$R5_NO_ALIAS" >>crates/k/src/lib.rs' "$R4EV"

# ── cards a5063fbd and 76936994: doc text (real helper only: the stub finds nothing) ──
# Doc-text occurrences carry no token spans, so a finding's group is the whole text of its
# line: a row whose pattern matches that line text overlaps it. Findings are per line, so a
# row for one line does not approve another, and a row is per rule.
if [ "$REAL_TOKENS" = 1 ]; then
    export R5_DOC_CMD='/// Wraps std::process::Command::new("signal-cli") for sending.
pub fn d() {}'
    R5_ROW_P='appr process "src/**" "" signal-cli >'$A
    case_run "spec: a narrow row (a substring, not *) clears a doc-text finding on its line" 0 \
        "$R5_ROW_P" 'printf "%s\n" "$R5_DOC_CMD" >>src/lib.rs'
    GREP="1 approved" case_run "spec: the narrow row's doc-text finding is reported as approved" 0 \
        "$R5_ROW_P" 'printf "%s\n" "$R5_DOC_CMD" >>src/lib.rs'
    EXPECT="process" case_run "spec: a narrow row whose pattern is not on the doc line does not clear it" 1 \
        'appr process "src/**" "" git >'$A 'printf "%s\n" "$R5_DOC_CMD" >>src/lib.rs'
    EXPECT="process" case_run "spec: a row clears only the lines its pattern matches (second doc line still fails)" 1 \
        "$R5_ROW_P" 'printf "%s\n" "/// Wraps std::process::Command::new(\"signal-cli\") for sending." "/// Then std::process::Command::new(\"sh\") too." "pub fn d() {}" >>src/lib.rs'
    EXPECT="unsafe" case_run "spec: a process row does not clear an unsafe finding on the same doc line" 1 \
        "$R5_ROW_P" 'printf "%s\n" "/// unsafe: std::process::Command::new(\"signal-cli\")" "pub fn d() {}" >>src/lib.rs'
    EXPECT="process" case_run "spec: a row for another rule does not clear a doc-text process finding" 1 \
        'appr unsafe "src/**" "" signal-cli >'$A 'printf "%s\n" "$R5_DOC_CMD" >>src/lib.rs'
    EXPECT="process" case_run "spec: a row for another path does not clear a doc-text finding" 1 \
        'appr process "other/**" "" signal-cli >'$A 'printf "%s\n" "$R5_DOC_CMD" >>src/lib.rs'
    case_run "spec: a narrow row also clears the re-judged unchanged doc line" 0 \
        'printf "/// \`\`\`text\n/// std::process::Command::new(\"signal-cli\").status().unwrap();\n/// \`\`\`\npub fn d() {}\n" >>src/lib.rs; appr process "src/**" "" signal-cli >'$A \
        'sed -i.bak "s|^/// \`\`\`text\$|/// \`\`\`|" src/lib.rs; rm src/lib.rs.bak'

    # An added line in the middle of an existing doc block re-judges the whole group.
    export R5_GROUP_BASE='/// Runs it.
///
/// std::process::Command::new("sh").status().unwrap();
/// Done.
pub fn d() {}'
    R5_GB='printf "%s\n" "$R5_GROUP_BASE" >>src/lib.rs'
    EXPECT="process" case_run "spec: one added line in the middle of a doc block re-judges its unchanged lines" 1 \
        "$R5_GB" 'sed -i.bak "s|^/// Runs it\.\$|/// Runs it.\n/// Also this.|" src/lib.rs; rm src/lib.rs.bak'
    EXPECT="process" case_run "spec: one added line at the end of a doc block re-judges it" 1 \
        "$R5_GB" 'sed -i.bak "s|^/// Done\.\$|/// Done.\n/// Really.|" src/lib.rs; rm src/lib.rs.bak'
    case_run "spec: control, an added line in a different doc group does not re-judge this one" 0 \
        "$R5_GB" 'printf "\n/// Other.\n/// Added.\npub fn e() {}\n" >>src/lib.rs'
    case_run "spec: control, an added code line next to the doc block does not re-judge it" 0 \
        "$R5_GB" 'printf "pub fn n() {}\n" >>src/lib.rs'
    export R5_ATTR_BASE='/// A.
#[inline]
/// std::process::Command::new("sh").status().unwrap();
pub fn d() {}'
    EXPECT="process" case_run "spec: an attribute between doc attributes keeps one group, so an added line re-judges it" 1 \
        'printf "%s\n" "$R5_ATTR_BASE" >>src/lib.rs' 'sed -i.bak "s|^/// A\.\$|/// A.\n/// Added.|" src/lib.rs; rm src/lib.rs.bak'
    export R5_BLOCK_BASE='/**
 * std::process::Command::new("sh").status().unwrap();
 */
pub fn d() {}'
    EXPECT="process" case_run "spec: an added line inside a /** */ doc block re-judges it" 1 \
        'printf "%s\n" "$R5_BLOCK_BASE" >>src/lib.rs' 'sed -i.bak "s|^/\*\*\$|/**\n * Added.|" src/lib.rs; rm src/lib.rs.bak'

    # Documented limit (Limits, "rustdoc joins the docs on mod name;"): the helper reads one file
    # at a time, so docs added to `mod x;` do not re-judge the module file's docs, though rustdoc
    # joins them. The case states the ideal; it is a known gap until the helper reads both files.
    export R5_MOD_X='//! ```
//! std::process::Command::new("sh").status().unwrap();
//! ```
pub fn x() {}'
    KNOWN_GAP="r5-mod-docs" EXPECT="process" case_run "spec: docs added on mod x; re-judge the module file's joined docs (documented limit)" 1 \
        'printf "/// Parent.\npub mod x;\n" >>src/lib.rs; printf "%s\n" "$R5_MOD_X" >src/x.rs' \
        'sed -i.bak "s|^/// Parent\.\$|/// Parent.\n/// Added.|" src/lib.rs; rm src/lib.rs.bak'
    case_run "spec: control, the same added docs on mod x; with a plain module file are not a finding" 0 \
        'printf "/// Parent.\npub mod x;\n" >>src/lib.rs; printf "//! The x module.\npub fn x() {}\n" >src/x.rs' \
        'sed -i.bak "s|^/// Parent\.\$|/// Parent.\n/// Added.|" src/lib.rs; rm src/lib.rs.bak'
fi
