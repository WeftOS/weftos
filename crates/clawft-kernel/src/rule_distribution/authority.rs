//! Who may loosen a distributed rule.

use super::record::{LooseningClaim, VersionedRule};

/// A key that cannot be put in a [`LooseningAuthority`].
#[cfg(any(feature = "exochain", feature = "mesh"))]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a usable ed25519 public key: {}", hex::encode(.0))]
pub struct InvalidAuthorityKey(pub [u8; 32]);

/// Ed25519 keys whose signature lets a record supersede others.
///
/// Empty by default, and then nothing ever loosens. Builds without an Ed25519
/// feature (`exochain` or `mesh`) can only have the empty set.
#[derive(Debug, Clone, Default)]
pub struct LooseningAuthority {
    #[cfg(any(feature = "exochain", feature = "mesh"))]
    keys: Vec<ed25519_dalek::VerifyingKey>,
}

impl LooseningAuthority {
    /// Authorise exactly `keys`.
    ///
    /// # Errors
    ///
    /// Refuses the whole set if any key is malformed or of small order.
    #[cfg(any(feature = "exochain", feature = "mesh"))]
    pub fn from_keys(
        keys: impl IntoIterator<Item = [u8; 32]>,
    ) -> Result<Self, InvalidAuthorityKey> {
        let keys = keys
            .into_iter()
            .map(|raw| {
                ed25519_dalek::VerifyingKey::from_bytes(&raw)
                    .ok()
                    .filter(|key| !key.is_weak())
                    .ok_or(InvalidAuthorityKey(raw))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { keys })
    }

    /// Whether `claim` on `record` is signed by one of these keys.
    #[cfg(any(feature = "exochain", feature = "mesh"))]
    pub(super) fn authorises(&self, record: &VersionedRule, claim: &LooseningClaim) -> bool {
        let Some(key) = self
            .keys
            .iter()
            .find(|key| key.as_bytes().as_slice() == claim.signer)
        else {
            return false;
        };
        let Ok(signature) = ed25519_dalek::Signature::from_slice(&claim.signature) else {
            return false;
        };
        key.verify_strict(&record.loosening_bytes(&claim.supersedes), &signature)
            .is_ok()
    }

    /// Without a verifier no claim can be checked, so none is honoured.
    #[cfg(not(any(feature = "exochain", feature = "mesh")))]
    pub(super) fn authorises(&self, _record: &VersionedRule, _claim: &LooseningClaim) -> bool {
        false
    }
}
