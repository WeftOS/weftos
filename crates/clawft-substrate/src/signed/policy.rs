//! Who may write which path (ADR-063 path rules 2-4).

use std::fmt;

use weftos_substrate_envelope::ownership::{SUBSTRATE_ROOT, is_mesh_owned, path_belongs_to};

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
    /// [`InvalidWritePolicy`] when either id is empty or contains `/`: such
    /// an id would make `substrate/<mesh-id>/acl` match the wrong subtree.
    pub fn new(
        mesh_id: impl Into<String>,
        mesh_bootstrap: impl Into<String>,
    ) -> Result<Self, InvalidWritePolicy> {
        let mesh_id = mesh_id.into();
        let mesh_bootstrap = mesh_bootstrap.into();
        let is_segment = |id: &str| !id.is_empty() && !id.contains('/');
        if !is_segment(&mesh_id) || !is_segment(&mesh_bootstrap) {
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

/// A [`WritePolicy`] id was empty or contained `/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InvalidWritePolicy;

impl fmt::Display for InvalidWritePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("mesh id and bootstrap id must be non-empty and contain no '/'")
    }
}

impl std::error::Error for InvalidWritePolicy {}

/// ADR-063 path rules 2-4, plus a canonical-path check.
pub(super) fn check_write_policy(
    author: &str,
    path: &str,
    policy: &WritePolicy,
) -> Result<(), DenialReason> {
    if !is_canonical(path) {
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

/// No empty, `.` or `..` segment and no trailing `/`, so one path has one
/// spelling and no reader can resolve it into another owner's subtree.
fn is_canonical(path: &str) -> bool {
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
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
    fn canonical_paths() {
        assert!(is_canonical("substrate/a/b"));
        for bad in [
            "",
            "substrate//a",
            "substrate/a/",
            "substrate/./a",
            "substrate/a/../b",
        ] {
            assert!(!is_canonical(bad), "{bad:?}");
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
    }
}
