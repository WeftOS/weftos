//! Path ownership: which identity may write which substrate path.
//!
//! These are the one implementation the RPC publish gate and
//! `apply_signed` share (ADR-063 amendment 6). [`required_path_prefix`] and
//! [`path_belongs_to`] behave exactly like the functions of the same name in
//! `clawft-kernel`'s `node_registry` (E3 switches the kernel over to these).
//!
//! Kept quirk: like the kernel, an empty owner id owns `substrate//…`.
//! Envelope authors can never be empty ([`crate::EnvelopeFields::new`]
//! rejects it), so the quirk cannot be reached through an envelope.

/// The root every substrate path lives under.
pub const SUBSTRATE_ROOT: &str = "substrate/";

/// Mesh-owned subtrees under `substrate/<mesh-id>/` (ADR-063 path rule 3).
const MESH_OWNED_SUBTREES: [&str; 2] = ["acl", "cluster"];

/// The prefix every write by `owner_id` must start with:
/// `substrate/<owner-id>/`.
///
/// The trailing slash makes a `starts_with` check reject a sibling id that
/// shares a prefix (`substrate/<owner-id>x/…`).
#[cfg(feature = "alloc")]
#[must_use]
pub fn required_path_prefix(owner_id: &str) -> alloc::string::String {
    alloc::format!("{SUBSTRATE_ROOT}{owner_id}/")
}

/// Whether `path` lies under `substrate/<owner_id>/`. Allocation-free.
#[must_use]
pub fn path_belongs_to(path: &str, owner_id: &str) -> bool {
    owner_rest(path, owner_id).is_some()
}

/// Whether `path` is in the mesh-owned subtree of `mesh_id`:
/// `substrate/<mesh-id>/acl` or `substrate/<mesh-id>/cluster`, the node
/// itself or anything below it.
///
/// Only the mesh bootstrap identity may write these (ADR-057 / ADR-063). The
/// subtree root itself counts as mesh-owned, so a write to
/// `substrate/<mesh-id>/acl` cannot replace the table wholesale.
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

/// The part of `path` after `substrate/<owner_id>/`, when it has that prefix.
fn owner_rest<'p>(path: &'p str, owner_id: &str) -> Option<&'p str> {
    path.strip_prefix(SUBSTRATE_ROOT)?
        .strip_prefix(owner_id)?
        .strip_prefix('/')
}
