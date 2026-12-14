//! Hybrid post-quantum Noise suite for the mesh (ADR-024, amendment
//! 2026-12-13; cards 262cfa0c and 0901c6c3).
//!
//! The suite is [`HYBRID_NOISE_PARAMS`], `Noise_XXpsk3_25519_ChaChaPoly_SHA256`,
//! with an ephemeral ML-KEM-768 exchange carried in the first two handshake
//! payloads:
//!
//! ```text
//! -> e,                [MAGIC || ek]          ek: fresh ML-KEM-768 encapsulation key
//! <- e, ee, s, es,     [MAGIC || ct]          ct: encapsulation to ek (encrypted)
//! -> s, se, psk                               psk = psk_from_kem(ss, ek, ct)
//! ```
//!
//! Noise mixes the psk into its chaining key with `MixKeyAndHash`, so the
//! transport keys depend on the X25519 exchanges *and* the ML-KEM-768
//! shared secret: recording a session and later breaking X25519 is not
//! enough to read it. `ek` and `ct` are handshake payloads, so they are in
//! the handshake hash that admission signs, and they are also bound into the
//! psk derivation.
//!
//! Every handshake uses a fresh ML-KEM key pair (forward secrecy); nothing
//! here is stored. The responder tells the suites apart by the length of
//! the first message: a classical XX first message is exactly
//! [`CLASSICAL_MSG1_LEN`] bytes.

use hkdf::Hkdf;
use ml_kem::kem::Decapsulate;
use ml_kem::{DecapsulationKey768, EncapsulationKey768, KeyExport, MlKem768};
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Noise parameters of the hybrid suite.
pub const HYBRID_NOISE_PARAMS: &str = "Noise_XXpsk3_25519_ChaChaPoly_SHA256";

/// Noise parameters of the classical suite.
pub const CLASSICAL_NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";

/// psk slot the hybrid suite uses (`psk3`: end of the third message).
pub const PSK_LOCATION: usize = 3;

/// ML-KEM-768 encapsulation key length (FIPS 203).
pub const MLKEM768_EK_LEN: usize = 1184;

/// ML-KEM-768 ciphertext length (FIPS 203).
pub const MLKEM768_CT_LEN: usize = 1088;

/// Tag in front of `ek` and `ct` in the handshake payloads; the trailing
/// byte is the suite version.
pub const PAYLOAD_MAGIC: [u8; 4] = *b"WPQ\x01";

/// Length of a classical XX first message: the 32-byte ephemeral key and an
/// empty, unencrypted payload.
pub const CLASSICAL_MSG1_LEN: usize = 32;

/// HKDF salt for the psk (domain separation from every other HKDF use).
const PSK_SALT: &[u8] = b"weftos/mesh-noise/xxpsk3-mlkem768/v1";

/// Errors of the hybrid exchange. None of them carry secret material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PqError {
    /// A payload did not start with [`PAYLOAD_MAGIC`] or had the wrong length.
    #[error("malformed hybrid handshake payload: {0}")]
    Payload(&'static str),
    /// The peer's encapsulation key failed the FIPS 203 input checks.
    #[error("invalid ML-KEM-768 encapsulation key")]
    InvalidKey,
}

/// One handshake's ephemeral ML-KEM-768 key pair (initiator side). The
/// decapsulation key is zeroed on drop by `ml-kem`.
pub struct KemEphemeral {
    dk: DecapsulationKey768,
}

impl KemEphemeral {
    /// A fresh key pair from the OS random source.
    pub fn generate() -> Self {
        let mut seed = Zeroizing::new([0_u8; 64]);
        rand::rngs::OsRng.fill_bytes(&mut seed[..]);
        Self::from_seed(&seed)
    }

    /// The key pair for a 64-byte seed (`d || z`, FIPS 203). Private: a
    /// caller-chosen seed would make the key pair predictable, so only
    /// [`generate`](Self::generate) and this module's tests use it.
    fn from_seed(seed: &[u8; 64]) -> Self {
        Self {
            dk: DecapsulationKey768::from_seed(ml_kem::Seed::from(*seed)),
        }
    }

    /// The encapsulation key bytes (sent in the first message).
    pub fn encapsulation_key(&self) -> Vec<u8> {
        self.dk.encapsulation_key().to_bytes().to_vec()
    }

    /// Recover the shared secret from the responder's ciphertext. ML-KEM
    /// rejects implicitly: a wrong ciphertext gives an unrelated secret,
    /// and the mismatch shows when the third Noise message fails to decrypt.
    ///
    /// # Errors
    /// [`PqError::Payload`] when `ct` has the wrong length.
    fn decapsulate(&self, ct: &[u8]) -> Result<Zeroizing<[u8; 32]>, PqError> {
        let ct = ml_kem::Ciphertext::<MlKem768>::try_from(ct)
            .map_err(|_| PqError::Payload("ciphertext length"))?;
        let shared = self.dk.decapsulate(&ct);
        let mut out = Zeroizing::new([0_u8; 32]);
        out.copy_from_slice(&shared);
        Ok(out)
    }
}

impl std::fmt::Debug for KemEphemeral {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KemEphemeral(..)")
    }
}

/// The responder's half of the hybrid exchange: encapsulate to the
/// initiator's `ek` with fresh randomness and derive the Noise psk. Returns
/// the ciphertext to send and the psk to mix in. [`NoiseChannel::respond`]
/// calls this and nothing else to obtain its psk.
///
/// [`NoiseChannel::respond`]: crate::mesh_noise::NoiseChannel::respond
///
/// # Errors
/// [`PqError::Payload`] for a wrong key length, [`PqError::InvalidKey`]
/// for a key that fails the FIPS 203 modulus check.
pub fn responder_psk(ek: &[u8]) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>), PqError> {
    let mut m = Zeroizing::new([0_u8; 32]);
    rand::rngs::OsRng.fill_bytes(&mut m[..]);
    responder_psk_with(ek, &m)
}

/// [`responder_psk`] with the encapsulation randomness `m` given, so a test
/// can pin it. Private: a caller-chosen `m` makes the shared secret
/// predictable.
fn responder_psk_with(ek: &[u8], m: &[u8; 32]) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>), PqError> {
    let (ct, shared) = encapsulate_with(ek, m)?;
    let psk = psk_from_kem(&shared, ek, &ct);
    Ok((ct, psk))
}

/// The initiator's half: decapsulate the responder's `ct` with the
/// handshake's ephemeral `kem` and derive the same psk. [`NoiseChannel::initiate`]
/// calls this and nothing else to obtain its psk.
///
/// [`NoiseChannel::initiate`]: crate::mesh_noise::NoiseChannel::initiate
///
/// # Errors
/// [`PqError::Payload`] when `ct` has the wrong length.
pub fn initiator_psk(
    kem: &KemEphemeral,
    ek: &[u8],
    ct: &[u8],
) -> Result<Zeroizing<[u8; 32]>, PqError> {
    let shared = kem.decapsulate(ct)?;
    Ok(psk_from_kem(&shared, ek, ct))
}

/// Encapsulate to `ek` with the randomness `m` (FIPS 203 `ML-KEM.Encaps`
/// internals). Private for the same reason as [`responder_psk_with`].
fn encapsulate_with(ek: &[u8], m: &[u8; 32]) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>), PqError> {
    let encoded = ml_kem::Key::<EncapsulationKey768>::try_from(ek)
        .map_err(|_| PqError::Payload("encapsulation key length"))?;
    let ek = EncapsulationKey768::new(&encoded).map_err(|_| PqError::InvalidKey)?;
    let (ct, shared) = ek.encapsulate_deterministic(&(*m).into());
    let mut out = Zeroizing::new([0_u8; 32]);
    out.copy_from_slice(&shared);
    Ok((ct.to_vec(), out))
}

/// The Noise psk for a session: HKDF-SHA256 with salt [`PSK_SALT`], the
/// ML-KEM shared secret as input key material, and `SHA-256(ek) ||
/// SHA-256(ct)` as info, so the psk is bound to this exact exchange.
fn psk_from_kem(shared: &[u8; 32], ek: &[u8], ct: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut info = [0_u8; 64];
    info[..32].copy_from_slice(&Sha256::digest(ek));
    info[32..].copy_from_slice(&Sha256::digest(ct));
    let mut psk = Zeroizing::new([0_u8; 32]);
    Hkdf::<Sha256>::new(Some(PSK_SALT), shared)
        .expand(&info, &mut psk[..])
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    psk
}

/// The first-message payload: [`PAYLOAD_MAGIC`] then `ek`.
pub fn encode_offer(ek: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PAYLOAD_MAGIC.len() + ek.len());
    out.extend_from_slice(&PAYLOAD_MAGIC);
    out.extend_from_slice(ek);
    out
}

/// The `ek` inside a first-message payload.
///
/// # Errors
/// [`PqError::Payload`] for a missing tag or a wrong length.
pub fn parse_offer(payload: &[u8]) -> Result<&[u8], PqError> {
    parse_tagged(payload, MLKEM768_EK_LEN, "offer")
}

/// The second-message payload: [`PAYLOAD_MAGIC`] then `ct`.
pub fn encode_reply(ct: &[u8]) -> Vec<u8> {
    encode_offer(ct)
}

/// The `ct` inside a second-message payload.
///
/// # Errors
/// [`PqError::Payload`] for a missing tag or a wrong length.
pub fn parse_reply(payload: &[u8]) -> Result<&[u8], PqError> {
    parse_tagged(payload, MLKEM768_CT_LEN, "reply")
}

fn parse_tagged<'p>(
    payload: &'p [u8],
    len: usize,
    what: &'static str,
) -> Result<&'p [u8], PqError> {
    let body = payload
        .strip_prefix(&PAYLOAD_MAGIC[..])
        .ok_or(PqError::Payload(what))?;
    if body.len() != len {
        return Err(PqError::Payload(what));
    }
    Ok(body)
}

#[cfg(test)]
#[path = "mesh_pq_tests.rs"]
mod tests;
