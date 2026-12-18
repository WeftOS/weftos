//! Canaries for upstream `rvf-runtime` gaps U5a/U5b/U5c, pinned at 0.5.5.
//!
//! Every `u5*` test PASSES while the defect exists. When upstream fixes one,
//! that test fails: invert it into the gate named in
//! `docs/plans/rvf-workaround-retirement-matrix.md` and retire the matching
//! WeftOS workaround. `u2_*` is a control that must stay green.

use ruvector_u5_repro::{
    observe_depth2, observe_metadata_cost, observe_signed_branch, observe_sparse_branch,
};

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("create temp dir")
}

#[test]
fn u5a_depth2_branch_drops_inherited_records() {
    let dir = dir();
    let r = observe_depth2(dir.path()).expect("build base -> child1 -> child2");

    // Depth 1 is right: child1's filter holds base (8) plus its own (4).
    assert_eq!(
        r.child1_filter_members, 8,
        "child1 filter counts only base: {r:?}"
    );
    assert_eq!(r.child1_recall, 12, "child1 reads base and itself: {r:?}");

    // Depth 2 is wrong: child2's filter is built from child1's local vectors.
    assert_eq!(
        r.child2_filter_members, 4,
        "child2 filter should be 4 (defect): {r:?}"
    );
    assert_eq!(
        r.child2_filter_has_base, 0,
        "no base id in child2 filter (defect): {r:?}"
    );
    assert_eq!(r.child2_filter_has_child1, 4, "{r:?}");
    assert_eq!(
        r.child2_recall, 4,
        "ANN read-through loses base (defect): {r:?}"
    );
    assert_eq!(
        r.child2_recall_exact, 4,
        "exact read-through loses base (defect): {r:?}"
    );

    // And the file cannot be reopened: its metadata names ids its filter hides.
    let err = r
        .child2_reopen
        .as_ref()
        .expect_err("child2 reopen should fail (defect)");
    assert!(
        err.contains("InvalidMetadata"),
        "unexpected reopen error: {err}"
    );
}

#[test]
fn u5b_branched_child_of_signed_parent_is_unsigned() {
    let dir = dir();
    let r = observe_signed_branch(dir.path()).expect("build signed parent and child");

    assert!(
        r.parent_strict_open.is_ok(),
        "control: parent opens Strict: {r:?}"
    );
    assert!(r.parent_has_signed_root_page, "{r:?}");

    assert!(
        !r.child_has_signed_root_page,
        "child has no signed root page (defect): {r:?}"
    );
    let err = r
        .child_strict_open
        .as_ref()
        .expect_err("child Strict open should fail (defect)");
    assert!(
        err.contains("UnsignedManifest"),
        "unexpected Strict error: {err}"
    );
}

#[test]
fn u5c_first_commit_on_branched_child_writes_full_metadata_snapshot() {
    let dir = dir();
    let r = observe_metadata_cost(dir.path(), 20_000).expect("measure commits");

    // Bytes, not time: wall time was the same for every commit on the CI host
    // (see the status note), but the write amplification is large and stable.
    assert!(
        r.child_first_commit_growth > 256 * 1024,
        "first commit should carry a full metadata snapshot (defect): {r:?}"
    );
    assert!(
        r.child_first_commit_growth > 10 * r.child_second_commit_growth,
        "first commit should dwarf the second (defect): {r:?}"
    );
    assert!(
        r.child_first_commit_growth > 10 * r.root_control_growth,
        "a root store pays only the delta for the same edit: {r:?}"
    );
}

#[test]
fn u2_sparse_ids_branch_ok_control() {
    let dir = dir();
    let r = observe_sparse_branch(dir.path()).expect("build sparse-id base");

    assert!(
        r.branch.is_ok(),
        "branch() must accept sparse 64-bit ids: {r:?}"
    );
    assert_eq!(r.child_filter_has, r.ids.len(), "{r:?}");
    assert_eq!(r.child_recall, r.ids.len(), "{r:?}");
    assert_eq!(
        r.reopen_recall.as_ref().ok().copied(),
        Some(r.ids.len()),
        "{r:?}"
    );
}
