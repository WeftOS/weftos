//! Who may write which path (ADR-063 path rules 2-4).

use std::fmt;

use weftos_substrate_envelope::AUTHOR_ID_LEN;
use weftos_substrate_envelope::ownership::{
    SUBSTRATE_ROOT, is_canonical_path, is_mesh_owned, path_belongs_to,
};

use super::DenialReason;

/// Who may write the mesh-owned subtrees. Supplied by the caller: the
/// substrate holds no mesh knowledge of its own.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WritePolicy {
    mesh_id: String,
    mesh_bootstrap: String,
}

impl WritePolicy {
    /// A policy for mesh `mesh_id` whose bootstrap identity is the node id
    /// `mesh_bootstrap`.
    ///
    /// # Errors
    ///
    /// [`InvalidWritePolicy`] when `mesh_id` is empty or contains `/` (it
    /// would make `substrate/<mesh-id>/acl` match the wrong subtree), or
    /// `mesh_bootstrap` is not a full node id (32 lowercase hex characters,
    /// the only form an envelope author can take, so any other value would
    /// silently lock the mesh-owned subtrees).
    pub fn new(
        mesh_id: impl Into<String>,
        mesh_bootstrap: impl Into<String>,
    ) -> Result<Self, InvalidWritePolicy> {
        let mesh_id = mesh_id.into();
        let mesh_bootstrap = mesh_bootstrap.into();
        let is_node_id = |id: &str| {
            id.len() == AUTHOR_ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        if mesh_id.is_empty() || mesh_id.contains('/') || !is_node_id(&mesh_bootstrap) {
            return Err(InvalidWritePolicy);
        }
        Ok(Self {
            mesh_id,
            mesh_bootstrap,
        })
    }

    /// The mesh id whose `acl` and `cluster` subtrees are mesh-owned.
    pub fn mesh_id(&self) -> &str {
        &self.mesh_id
    }

    /// The node id of the mesh bootstrap identity.
    pub fn mesh_bootstrap(&self) -> &str {
        &self.mesh_bootstrap
    }
}

/// A [`WritePolicy`] mesh id was empty or contained `/`, or its bootstrap
/// id was not a full node id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InvalidWritePolicy;

impl fmt::Display for InvalidWritePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("mesh id must be a non-empty path segment and bootstrap id a full node id")
    }
}

impl std::error::Error for InvalidWritePolicy {}

/// ADR-063 path rules 2-4, plus a canonical-path check.
pub(super) fn check_write_policy(
    author: &str,
    path: &str,
    policy: &WritePolicy,
) -> Result<(), DenialReason> {
    // First: the ownership helpers answer `false` for a non-canonical
    // path, which must not read as "not mesh-owned".
    if !is_canonical_path(path) {
        return Err(DenialReason::NonCanonicalPath);
    }
    if is_mesh_owned(path, &policy.mesh_id) {
        return if author == policy.mesh_bootstrap {
            Ok(())
        } else {
            Err(DenialReason::MeshOwnedRequiresBootstrap)
        };
    }
    if path_belongs_to(path, author) || explicit_grant_permits(author, path) {
        return Ok(());
    }
    if path_owner(path).is_some() {
        Err(DenialReason::ForeignPrefix)
    } else {
        Err(DenialReason::Unowned)
    }
}

/// Extension point for ADR-066 capability tokens, which would let an
/// author write outside its own prefix. Not built: denies every write.
fn explicit_grant_permits(_author: &str, _path: &str) -> bool {
    false
}

/// The `<id>` of a `substrate/<id>/…` path.
fn path_owner(path: &str) -> Option<&str> {
    let (owner, _) = path.strip_prefix(SUBSTRATE_ROOT)?.split_once('/')?;
    (!owner.is_empty()).then_some(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> WritePolicy {
        WritePolicy::new("mesh", "b".repeat(32)).expect("valid policy")
    }

    #[test]
    fn non_canonical_paths_are_refused_before_ownership() {
        let a = "a".repeat(32);
        let p = policy();
        for bad in [
            format!("substrate/{a}/../mesh/acl/x"),
            format!("substrate/{a}//x"),
            format!("substrate/{a}/x/"),
            format!("substrate/{a}/./x"),
            String::new(),
        ] {
            assert_eq!(
                check_write_policy(&a, &bad, &p),
                Err(DenialReason::NonCanonicalPath),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn policy_rules() {
        let a = "a".repeat(32);
        let boot = "b".repeat(32);
        let p = policy();
        let own = format!("substrate/{a}/x");
        assert_eq!(check_write_policy(&a, &own, &p), Ok(()));
        assert_eq!(
            check_write_policy(&boot, "substrate/mesh/acl/r", &p),
            Ok(())
        );
        assert_eq!(
            check_write_policy(&a, "substrate/mesh/cluster", &p),
            Err(DenialReason::MeshOwnedRequiresBootstrap)
        );
        assert_eq!(
            check_write_policy(&boot, &own, &p),
            Err(DenialReason::ForeignPrefix)
        );
        assert_eq!(
            check_write_policy(&a, "kernel/logs", &p),
            Err(DenialReason::Unowned)
        );
    }

    #[test]
    fn mesh_id_equal_to_author_does_not_bypass_bootstrap_rule() {
        let a = "a".repeat(32);
        let p = WritePolicy::new(a.clone(), "b".repeat(32)).expect("valid policy");
        assert_eq!(
            check_write_policy(&a, &format!("substrate/{a}/acl/x"), &p),
            Err(DenialReason::MeshOwnedRequiresBootstrap)
        );
    }

    #[test]
    fn invalid_policy_ids_are_refused() {
        assert_eq!(WritePolicy::new("", "b"), Err(InvalidWritePolicy));
        assert_eq!(WritePolicy::new("m/x", "b"), Err(InvalidWritePolicy));
        assert_eq!(WritePolicy::new("m", ""), Err(InvalidWritePolicy));
        assert_eq!(
            WritePolicy::new("m", "B".repeat(32)),
            Err(InvalidWritePolicy)
        );
        assert_eq!(
            WritePolicy::new("m", "b".repeat(31)),
            Err(InvalidWritePolicy)
        );
    }
}
