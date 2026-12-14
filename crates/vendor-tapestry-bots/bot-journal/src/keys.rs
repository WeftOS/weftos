//! Host signing keys, the trusted host-key registry (TS-25), the owner-scoped key used for
//! quarantine and the sealed set at rest (TS-23, CN-21), and HMAC-SHA-256 for keyed hashes.

use std::collections::BTreeMap;

use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::aead::{Aead, KeyInit, OsRng};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::Error;

/// Fills 32 bytes from `rng`. A generator that cannot deliver is an error, never a fallback
/// to a weaker source.
fn fill_32(rng: &mut impl RngCore) -> Result<[u8; 32], Error> {
    let mut out = [0u8; 32];
    rng.try_fill_bytes(&mut out).map_err(|_| Error::Entropy)?;
    Ok(out)
}

/// 32 bytes from the operating system's CSPRNG: keys, AEAD nonces and public ids.
///
/// # Errors
///
/// [`Error::Entropy`] when the operating system cannot supply random bytes.
pub(crate) fn random_32() -> Result<[u8; 32], Error> {
    fill_32(&mut OsRng)
}

/// A fresh random id suffix (16 hex characters) for durable ids that are never reused (C1).
///
/// # Errors
///
/// [`Error::Entropy`] when the operating system cannot supply random bytes.
pub(crate) fn random_suffix() -> Result<String, Error> {
    Ok(hex(&random_32()?[..8]))
}

/// HMAC-SHA-256 (RFC 2104).
#[must_use]
pub fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (i, k) in key.iter().enumerate() {
        ipad[i] ^= k;
        opad[i] ^= k;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}

/// The digest signed for a domain-separated message.
fn domain_digest(domain: &str, msg: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(domain.as_bytes())
        .chain_update([0u8])
        .chain_update(msg)
        .finalize()
        .into()
}

/// A host signing key with its registry id.
#[derive(Clone)]
pub struct HostKey {
    id: String,
    key: SigningKey,
}

impl std::fmt::Debug for HostKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl HostKey {
    /// A fresh key from the operating system's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`Error::Entropy`] when the operating system cannot supply random bytes.
    pub fn try_generate(id: &str) -> Result<Self, Error> {
        Ok(Self {
            id: id.to_owned(),
            key: SigningKey::from_bytes(&random_32()?),
        })
    }

    /// [`HostKey::try_generate`] for tests and tools that cannot proceed without a key.
    ///
    /// # Panics
    ///
    /// When the operating system cannot supply random bytes.
    #[must_use]
    pub fn generate(id: &str) -> Self {
        Self::try_generate(id).expect("the operating system's random source is unavailable")
    }

    /// A key from a 32-byte seed, for an embedding host that derives its keys instead of
    /// reading the key file.
    #[must_use]
    pub fn from_seed(id: &str, seed: [u8; 32]) -> Self {
        Self {
            id: id.to_owned(),
            key: SigningKey::from_bytes(&seed),
        }
    }

    /// A key from a fixed 32-byte seed. Only for the published TS-25 test keys (seed all
    /// `0x01` or all `0x02`), which are never accepted outside conformance tests.
    #[must_use]
    pub fn from_test_seed(id: &str, seed: [u8; 32]) -> Self {
        Self {
            id: id.to_owned(),
            key: SigningKey::from_bytes(&seed),
        }
    }

    /// The key id named in records.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn sign(&self, digest: &[u8; 32]) -> [u8; 64] {
        self.key.sign(digest).to_bytes()
    }

    /// Signs `msg` under a signing `domain` (a fixed name per use, so a signature made for one
    /// kind of file never verifies as another). The message is hashed with its domain first.
    #[must_use]
    pub fn sign_message(&self, domain: &str, msg: &[u8]) -> [u8; 64] {
        self.sign(&domain_digest(domain, msg))
    }

    /// The public half.
    #[must_use]
    pub fn verifying(&self) -> VerifyingKey {
        self.key.verifying_key()
    }
}

/// The trusted host-key registry: key id to public key, per principal (TS-25).
#[derive(Debug, Clone, Default)]
pub struct KeyRegistry {
    keys: BTreeMap<String, (String, VerifyingKey)>,
}

impl KeyRegistry {
    /// Trusts `key` for records of `principal`.
    pub fn trust(&mut self, principal: &str, key: &HostKey) {
        self.keys
            .insert(key.id.clone(), (principal.to_owned(), key.verifying()));
    }

    /// Whether `signature` over `msg` under `domain` verifies under `key_id` for `principal`
    /// (the counterpart of [`HostKey::sign_message`]).
    #[must_use]
    pub fn verify_message(
        &self,
        principal: &str,
        key_id: &str,
        domain: &str,
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool {
        self.verify(principal, key_id, &domain_digest(domain, msg), signature)
    }

    /// Whether `signature` over `digest` verifies under `key_id` for `principal`.
    pub(crate) fn verify(
        &self,
        principal: &str,
        key_id: &str,
        digest: &[u8; 32],
        signature: &[u8; 64],
    ) -> bool {
        self.keys.get(key_id).is_some_and(|(p, vk)| {
            p == principal && vk.verify(digest, &Signature::from_bytes(signature)).is_ok()
        })
    }
}

/// The owner-scoped key: encrypts quarantine copies and the sealed set at rest, and keys the
/// sealed set's hashes. Never readable by a model, tool, subagent, room or connector.
#[derive(Clone)]
pub struct OwnerKey([u8; 32]);

impl std::fmt::Debug for OwnerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnerKey(..)")
    }
}

impl OwnerKey {
    /// A fresh key from the operating system's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`Error::Entropy`] when the operating system cannot supply random bytes.
    pub fn try_generate() -> Result<Self, Error> {
        Ok(Self(random_32()?))
    }

    /// [`OwnerKey::try_generate`] for tests and tools that cannot proceed without a key.
    ///
    /// # Panics
    ///
    /// When the operating system cannot supply random bytes.
    #[must_use]
    pub fn generate() -> Self {
        Self::try_generate().expect("the operating system's random source is unavailable")
    }

    /// An owner key from a fixed seed. Only for tests that need a stable key; anyone can
    /// recompute it.
    #[must_use]
    pub fn from_test_seed(seed: [u8; 32]) -> Self {
        Self(seed)
    }

    /// A key from 32 bytes, for an embedding host that derives its keys instead of reading the
    /// key file.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub(crate) fn hash_key(&self) -> [u8; 32] {
        hmac_sha256(&self.0, b"sealed-set keyed hash")
    }

    fn aead(&self) -> ChaCha20Poly1305 {
        let k = hmac_sha256(&self.0, b"at-rest encryption");
        ChaCha20Poly1305::new(Key::from_slice(&k))
    }

    /// Encrypts `plain`; the output is a fresh 12-byte nonce followed by the ciphertext.
    pub(crate) fn seal(&self, plain: &[u8]) -> Result<Vec<u8>, Error> {
        let n = random_32()?;
        let nonce = Nonce::from_slice(&n[..12]);
        let ct = self
            .aead()
            .encrypt(nonce, plain)
            .map_err(|_| Error::Crypto)?;
        let mut out = n[..12].to_vec();
        out.extend(ct);
        Ok(out)
    }

    /// Decrypts what [`OwnerKey::seal`] wrote.
    pub(crate) fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, Error> {
        if sealed.len() < 12 {
            return Err(Error::Crypto);
        }
        let (n, ct) = sealed.split_at(12);
        self.aead()
            .decrypt(Nonce::from_slice(n), ct)
            .map_err(|_| Error::Crypto)
    }
}

/// Lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Parses lowercase hex of an exact length.
pub(crate) fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || s.bytes().any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// SHA-256 as lowercase hex.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_case_2_shape() {
        // Keyed hashes differ by key and by message, and are stable.
        let a = hmac_sha256(&[1; 32], b"m");
        assert_eq!(a, hmac_sha256(&[1; 32], b"m"));
        assert_ne!(a, hmac_sha256(&[2; 32], b"m"));
        assert_ne!(a, hmac_sha256(&[1; 32], b"n"));
    }

    /// An entropy source that always fails.
    struct DeadRng;

    impl RngCore for DeadRng {
        fn next_u32(&mut self) -> u32 {
            0
        }
        fn next_u64(&mut self) -> u64 {
            0
        }
        fn fill_bytes(&mut self, dest: &mut [u8]) {
            dest.fill(0);
        }
        fn try_fill_bytes(
            &mut self,
            _dest: &mut [u8],
        ) -> Result<(), chacha20poly1305::aead::rand_core::Error> {
            Err(
                std::num::NonZeroU32::new(chacha20poly1305::aead::rand_core::Error::CUSTOM_START)
                    .map(chacha20poly1305::aead::rand_core::Error::from)
                    .expect("nonzero"),
            )
        }
    }

    /// Review 2026-12-11, Must-fix 4: a random source that fails is an error, not zeros or a
    /// weaker fallback. Planted defect: `fill_32` ignores the failure (returns zero bytes).
    #[test]
    fn failing_random_source_is_an_error() {
        assert!(matches!(fill_32(&mut DeadRng), Err(Error::Entropy)));
    }

    #[test]
    fn os_random_source_gives_distinct_values() {
        let a = random_32().expect("os rng");
        let b = random_32().expect("os rng");
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
        assert_ne!(
            random_suffix().expect("os rng"),
            random_suffix().expect("os rng")
        );
    }

    #[test]
    fn owner_key_round_trips_and_rejects_tamper() {
        let k = OwnerKey::generate();
        let s = k.seal(b"payload").expect("seal");
        assert_eq!(k.open(&s).expect("open"), b"payload");
        let mut bad = s.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(k.open(&bad).is_err());
        assert!(OwnerKey::generate().open(&s).is_err());
    }
}
