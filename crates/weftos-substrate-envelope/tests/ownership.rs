//! Path ownership: the old kernel prefix rule on canonical paths, and no
//! owner at all for a non-canonical path.

#![cfg(feature = "alloc")]

use weftos_substrate_envelope::ownership::{
    is_canonical_path, is_mesh_owned, path_belongs_to, required_path_prefix,
};

/// clawft-kernel `node_registry::path_belongs_to` at 0a4443c90, verbatim in
/// behaviour: `path.starts_with(&format!("substrate/{node_id}/"))`. It
/// accepted `..` traversal; the shared helper must not.
fn kernel_path_belongs_to(path: &str, node_id: &str) -> bool {
    path.starts_with(&format!("substrate/{node_id}/"))
}

/// One non-empty segment other than `.` / `..`.
fn is_owner_segment(id: &str) -> bool {
    !id.is_empty() && id != "." && id != ".." && !id.contains('/')
}

#[test]
fn required_prefix_matches_the_kernel_form() {
    assert_eq!(required_path_prefix("n-abc"), "substrate/n-abc/");
    assert_eq!(required_path_prefix(""), "substrate//");
}

#[test]
fn prefix_collision_is_rejected() {
    // A node whose id is a prefix of another's must not write the other's tree.
    assert!(path_belongs_to("substrate/n-ab/x", "n-ab"));
    assert!(!path_belongs_to("substrate/n-abcd/x", "n-ab"));
    assert!(!path_belongs_to("substrate/n-abx", "n-ab"));
    assert!(
        !path_belongs_to("substrate/n-ab", "n-ab"),
        "the bare node, no trailing slash"
    );
    assert!(!path_belongs_to("substrate/n-ab/x", "n-abcd"));
}

#[test]
fn agrees_with_the_kernel_on_canonical_paths_only() {
    let ids = ["n-ab", "n-abcd", "a-01", "", "mesh-1", "n-ab/c"];
    let paths = [
        "substrate/n-ab/",
        "substrate/n-ab/x",
        "substrate/n-ab",
        "substrate/n-abcd/x/y",
        "substrate/n-ab/c/d",
        "substrate//x",
        "substrate/",
        "substrate",
        "Substrate/n-ab/x",
        "/substrate/n-ab/x",
        "kernel/n-ab/x",
        "substrate/a-01/acl/x",
        "",
    ];
    for id in ids {
        for path in paths {
            let canonical = is_canonical_path(path) && is_owner_segment(id);
            assert_eq!(
                path_belongs_to(path, id),
                canonical && kernel_path_belongs_to(path, id),
                "path {path:?} id {id:?}"
            );
            if canonical {
                assert_eq!(
                    path.starts_with(&required_path_prefix(id)),
                    path_belongs_to(path, id)
                );
            }
        }
    }
}

#[test]
fn mesh_owned_subtrees() {
    let mesh = "m-7";
    for owned in [
        "substrate/m-7/acl",
        "substrate/m-7/acl/substrate/n-ab/**",
        "substrate/m-7/cluster",
        "substrate/m-7/cluster/members/n-ab",
    ] {
        assert!(is_mesh_owned(owned, mesh), "{owned}");
    }
    for not_owned in [
        "substrate/m-7/aclx",
        "substrate/m-7/acl-shadow/x",
        "substrate/m-7/clusters/x",
        "substrate/m-7/sensor/acl",
        "substrate/m-77/acl/x",
        "substrate/m/acl/x",
        "substrate/m-7",
        "kernel/m-7/acl/x",
        // Non-canonical: a gate must refuse these before asking.
        "substrate/m-7/acl/",
        "substrate/m-7//acl",
    ] {
        assert!(!is_mesh_owned(not_owned, mesh), "{not_owned}");
    }
}

#[test]
fn canonical_paths() {
    for good in ["substrate/a/b", "substrate/a/b.c/..d", "x"] {
        assert!(is_canonical_path(good), "{good:?}");
    }
    for bad in [
        "",
        "/",
        "/substrate/a/b",
        "substrate/a/b/",
        "substrate//a",
        "substrate/./a",
        "substrate/a/..",
        "substrate/a/../b",
        ".",
        "..",
    ] {
        assert!(!is_canonical_path(bad), "{bad:?}");
    }
}

/// Regression (ADR-063 E3): `..`, `.` and empty segments used to pass as
/// the author's own path because the check was a bare prefix match.
#[test]
fn traversal_does_not_belong_to_anyone() {
    let me = "0123456789abcdef0123456789abcdef";
    let mesh = "m-7";
    for path in [
        format!("substrate/{me}/../{mesh}/acl/x"),
        format!("substrate/{me}/../../kernel/x"),
        format!("substrate/{me}/./x"),
        format!("substrate/{me}//x"),
        format!("substrate/{me}/x/"),
        format!("substrate/{me}/x/.."),
        format!("/substrate/{me}/x"),
    ] {
        assert!(!path_belongs_to(&path, me), "{path}");
        assert!(!path_belongs_to(&path, mesh), "{path}");
        assert!(!is_mesh_owned(&path, mesh), "{path}");
        assert!(
            kernel_path_belongs_to(&path, me) || path.starts_with('/'),
            "the old rule accepted {path}"
        );
    }
}

#[test]
fn owner_ids_must_be_one_segment() {
    for id in ["", ".", "..", "a/b"] {
        assert!(!path_belongs_to("substrate/a/b/c", id), "{id:?}");
        assert!(!is_mesh_owned("substrate/a/b/acl", id), "{id:?}");
    }
}
