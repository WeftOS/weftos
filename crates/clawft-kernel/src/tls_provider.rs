//! The rustls crypto provider for every TLS connection the kernel makes:
//! aws-lc-rs, which offers the hybrid post-quantum key exchange
//! X25519MLKEM768 first (audit F3, card ad937cd5).
//!
//! The ring provider has no ML-KEM, so a ring client never offers a
//! post-quantum group and recorded traffic can be decrypted later by a
//! quantum computer. Peers without X25519MLKEM768 still negotiate X25519.
//!
//! [`install_process_default`] makes this the process-wide default, which
//! reqwest, tokio-tungstenite and lettre pick up; binaries call it first
//! thing in `main`.

use std::sync::Arc;

use rustls::NamedGroup;
use rustls::crypto::CryptoProvider;

/// The hybrid group this provider offers first.
pub const PQ_GROUP: NamedGroup = NamedGroup::X25519MLKEM768;

/// A fresh aws-lc-rs provider with X25519MLKEM768 preferred.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Install [`provider`] as the process-wide default, unless a default is
/// already installed. Returns whether the default in force offers
/// [`PQ_GROUP`].
pub fn install_process_default() -> bool {
    // An Err means another default won the race; report what is in force.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    CryptoProvider::get_default().is_some_and(|p| offers_pq(p))
}

/// Whether `provider` offers [`PQ_GROUP`] at all.
pub fn offers_pq(provider: &CryptoProvider) -> bool {
    provider.kx_groups.iter().any(|g| g.name() == PQ_GROUP)
}

#[cfg(test)]
#[path = "tls_provider_tests.rs"]
mod tests;
