//! Trusted key lookup. Keys come from a registry, never from an envelope
//! (ADR-063 amendment 2).

/// What kind of identity an author is registered as.
///
/// Only [`IdentityClass::ConstrainedEdge`] may use the Ed25519-only edge
/// form (ADR-063 amendment 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdentityClass {
    /// A registered constrained edge publisher (an ESP32-class node).
    ConstrainedEdge,
    /// Any other registered identity (a daemon node). Dual-signs only.
    Daemon,
}

/// The registered public keys and class of one author.
///
/// Built with [`AuthorKeys::new`] and [`AuthorKeys::with_ml_dsa65`]; the
/// fields stay public to read and update.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AuthorKeys {
    /// The Ed25519 key.
    pub ed25519: ed25519_dalek::VerifyingKey,
    /// The ML-DSA-65 key, when the registry binds one to this author.
    /// The dual form is refused without it.
    pub ml_dsa65: Option<weftos_pq_sign::MlDsa65VerifyingKey>,
    /// The class the author is registered as.
    pub class: IdentityClass,
}

impl AuthorKeys {
    /// An author registered with an Ed25519 key only.
    pub fn new(ed25519: ed25519_dalek::VerifyingKey, class: IdentityClass) -> Self {
        Self {
            ed25519,
            ml_dsa65: None,
            class,
        }
    }

    /// Bind the author's registered ML-DSA-65 key.
    #[must_use]
    pub fn with_ml_dsa65(mut self, key: weftos_pq_sign::MlDsa65VerifyingKey) -> Self {
        self.ml_dsa65 = Some(key);
        self
    }
}

/// Resolves an author's node id to its registered keys and class.
///
/// Implementations back onto the node registry. Return `None` for an
/// author that is not registered; never derive keys from an envelope.
pub trait KeyRegistry {
    /// The registered keys and class of `author`, if registered.
    fn author_keys(&self, author: &str) -> Option<AuthorKeys>;

    /// The keys to check a relayed edge envelope by `author` with, given
    /// the Ed25519 `key` the relay seal carries (ADR-063 E5).
    ///
    /// An edge identity enrolled at another node is in no local registry,
    /// so its key travels in the relay's dual-signed seal. It is trusted
    /// only if it is self-certifying: the implementation must check that
    /// `key` derives to `author` (the node-id derivation) and that
    /// `author` is not a registered daemon, and then return it as an
    /// [`IdentityClass::ConstrainedEdge`] identity.
    ///
    /// # Errors
    ///
    /// The default refuses every relayed edge envelope
    /// ([`VerifyError::UnknownAuthor`]): a registry that cannot derive ids
    /// fails closed. Implementations return
    /// [`VerifyError::RelayedKeyMismatch`] for a key that does not derive
    /// to `author` or an `author` registered as a daemon.
    ///
    /// [`VerifyError::UnknownAuthor`]: crate::VerifyError::UnknownAuthor
    /// [`VerifyError::RelayedKeyMismatch`]: crate::VerifyError::RelayedKeyMismatch
    fn relayed_edge_keys(
        &self,
        author: &str,
        key: &ed25519_dalek::VerifyingKey,
    ) -> Result<AuthorKeys, crate::VerifyError> {
        let _ = (author, key);
        Err(crate::VerifyError::UnknownAuthor)
    }
}
