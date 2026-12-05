//! Path ownership: which identity may write which substrate path.
//!
//! These are the one implementation the RPC publish gate and
//! `apply_signed` share (ADR-063 amendment 6). `clawft-kernel`'s
//! `node_registry` re-exports them instead of keeping its own copies.
//!
//! Every check here first requires a canonical path
//! ([`is_canonical_path`]): no empty, `.` or `..` segment, so no leading,
//! trailing or doubled `/`. A path like `substrate/<me>/../<mesh>/acl/x`
//! has a second spelling a reader could resolve into another owner's
//! subtree, so it belongs to nobody. Owner ids must likewise be one
//! non-empty segment.

/// The root every substrate path lives under.
pub const SUBSTRATE_ROOT: &str = "substrate/";

/// Mesh-owned subtrees under `substrate/<mesh-id>/` (ADR-063 path rule 3).
const MESH_OWNED_SUBTREES: [&str; 2] = ["acl", "cluster"];

/// Whether `path` has exactly one spelling: every `/`-separated segment is
/// non-empty and neither `.` nor `..`.
///
/// Rejects the empty path, a leading or trailing `/`, `//`, and any `.` or
/// `..` segment. Allocation-free.
#[must_use]
pub fn is_canonical_path(path: &str) -> bool {
    path.split('/').all(is_segment)
}

/// The prefix every write by `owner_id` must start with:
/// `substrate/<owner-id>/`.
///
/// The trailing slash makes a `starts_with` check reject a sibling id that
/// shares a prefix (`substrate/<owner-id>x/…`). A prefix match alone is not
/// an ownership check; use [`path_belongs_to`], which also requires a
/// canonical path.
#[cfg(feature = "alloc")]
#[must_use]
pub fn required_path_prefix(owner_id: &str) -> alloc::string::String {
    alloc::format!("{SUBSTRATE_ROOT}{owner_id}/")
}

/// Whether `path` is canonical and lies under `substrate/<owner_id>/`.
/// Allocation-free.
///
/// False for a non-canonical path and for an `owner_id` that is empty,
/// `.`, `..` or contains `/`.
#[must_use]
pub fn path_belongs_to(path: &str, owner_id: &str) -> bool {
    owner_rest(path, owner_id).is_some()
}

/// Whether `path` is canonical and in the mesh-owned subtree of `mesh_id`:
/// `substrate/<mesh-id>/acl` or `substrate/<mesh-id>/cluster`, the node
/// itself or anything below it.
///
/// Only the mesh bootstrap identity may write these (ADR-057 / ADR-063). The
/// subtree root itself counts as mesh-owned, so a write to
/// `substrate/<mesh-id>/acl` cannot replace the table wholesale.
///
/// A non-canonical path returns false here, so a gate must reject
/// non-canonical paths with [`is_canonical_path`] before it reads `false`
/// as "not mesh-owned".
#[must_use]
pub fn is_mesh_owned(path: &str, mesh_id: &str) -> bool {
    let Some(rest) = owner_rest(path, mesh_id) else {
        return false;
    };
    MESH_OWNED_SUBTREES.iter().any(|subtree| {
        rest.strip_prefix(subtree)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
    })
}

/// The part of a canonical `path` after `substrate/<owner_id>/`, when it
/// has that prefix and `owner_id` is a single segment.
fn owner_rest<'p>(path: &'p str, owner_id: &str) -> Option<&'p str> {
    if !is_segment(owner_id) || owner_id.contains('/') || !is_canonical_path(path) {
        return None;
    }
    path.strip_prefix(SUBSTRATE_ROOT)?
        .strip_prefix(owner_id)?
        .strip_prefix('/')
}

/// A non-empty segment other than `.` and `..`.
fn is_segment(seg: &str) -> bool {
    !seg.is_empty() && seg != "." && seg != ".."
}
