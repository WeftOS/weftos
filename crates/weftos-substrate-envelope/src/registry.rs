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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorKeys {
    /// The Ed25519 key.
    pub ed25519: ed25519_dalek::VerifyingKey,
    /// The ML-DSA-65 key, when the registry binds one to this author.
    /// The dual form is refused without it.
    pub ml_dsa65: Option<weftos_pq_sign::MlDsa65VerifyingKey>,
    /// The class the author is registered as.
    pub class: IdentityClass,
}

/// Resolves an author's node id to its registered keys and class.
///
/// Implementations back onto the node registry. Return `None` for an
/// author that is not registered; never derive keys from an envelope.
pub trait KeyRegistry {
    /// The registered keys and class of `author`, if registered.
    fn author_keys(&self, author: &str) -> Option<AuthorKeys>;
}
