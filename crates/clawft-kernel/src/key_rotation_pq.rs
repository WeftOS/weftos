//! ML-DSA-65 half of node key rotation: the one-time PQ cutover and the
//! downgrade rule after it (WEFT-107, audit F6).

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use weftos_pq_sign::mldsa65;

use super::{CANONICAL_PREFIX, KeyRotationError, KeyRotationPayload, bytes_to_hex, hex_to_bytes};
use ed25519_dalek::Signer;

/// FIPS 204 context of the ML-DSA-65 signatures on a node key rotation.
pub const KEY_ROTATION_PQ_CONTEXT: &[u8] = b"weftos/key-rotation/ml-dsa-65/v2";

/// Domain prefix of the v2 canonical message (the v1 prefix with `v2`).
const CANONICAL_PREFIX_PQ: &str = "weftos-key-rotation:v2";

/// The ML-DSA-65 half of a key-rotation payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PqHandover {
    /// The node's ML-DSA-65 verifying key from this rotation on (hex).
    pub mldsa65_vk_hex: String,
    /// ML-DSA-65 signature over the v2 canonical message by that key (hex).
    pub new_mldsa65_signature_hex: String,
    /// ML-DSA-65 signature by the node's previous ML-DSA-65 key (hex).
    /// Absent on the node's cutover rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_mldsa65_signature_hex: Option<String>,
}

fn pq_err(why: &str) -> KeyRotationError {
    KeyRotationError::PqInvalid(why.to_owned())
}

fn parse_sig(hex: &str) -> Result<mldsa65::Signature, KeyRotationError> {
    let raw = hex_to_bytes(hex).map_err(|_| pq_err("signature is not hex"))?;
    mldsa65::Signature::from_bytes(&raw).map_err(|_| pq_err("signature has the wrong length"))
}

impl PqHandover {
    /// The ML-DSA-65 key this handover binds to the node.
    pub fn verifying_key(&self) -> Result<mldsa65::VerifyingKey, KeyRotationError> {
        let raw = hex_to_bytes(&self.mldsa65_vk_hex).map_err(|_| pq_err("verifying key is not hex"))?;
        mldsa65::VerifyingKey::from_bytes(&raw).map_err(|_| pq_err("verifying key has the wrong length"))
    }

    /// Check the new key's possession signature over `msg` and the shape of
    /// the previous key's signature (which only a verifier holding the pinned
    /// key can check, in [`check_pq_chain`]).
    pub(super) fn verify_possession(&self, msg: &[u8]) -> Result<(), KeyRotationError> {
        let vk = self.verifying_key()?;
        let sig = parse_sig(&self.new_mldsa65_signature_hex)?;
        vk.verify(msg, KEY_ROTATION_PQ_CONTEXT, &sig)
            .map_err(|_| pq_err("new-key ML-DSA-65 signature does not verify"))?;
        if let Some(old) = &self.old_mldsa65_signature_hex {
            parse_sig(old)?;
        }
        Ok(())
    }
}

impl KeyRotationPayload {
    /// The bytes both Ed25519 keys (and, for a PQ payload, both ML-DSA-65
    /// keys) sign: the v1 canonical message, or for a PQ payload the v2 one,
    /// which adds the new ML-DSA-65 key.
    pub fn signed_message(&self, old_pubkey: &[u8; 32], new_pubkey: &[u8; 32]) -> Vec<u8> {
        let v1 = Self::canonical_message(old_pubkey, new_pubkey, self.grace_period_secs, self.rotated_at_unix);
        match &self.pq {
            None => v1,
            Some(h) => {
                let body = &v1[CANONICAL_PREFIX.len()..];
                let mut out = CANONICAL_PREFIX_PQ.as_bytes().to_vec();
                out.extend_from_slice(body);
                out.extend_from_slice(format!("\nnew_mldsa65_vk:{}", h.mldsa65_vk_hex).as_bytes());
                out
            }
        }
    }
}

/// Build a PQ key-rotation payload: Ed25519 by both keys and ML-DSA-65 by
/// `new_ml` and, after the cutover, by `old_ml` (the node's current
/// ML-DSA-65 key). `old_ml = None` makes this the node's cutover rotation.
///
/// # Errors
///
/// [`KeyRotationError::PqInvalid`] when ML-DSA-65 signing fails (RNG).
pub fn build_pq_key_rotation_payload(
    old_key: &SigningKey,
    new_key: &SigningKey,
    old_ml: Option<&mldsa65::SigningKey>,
    new_ml: &mldsa65::SigningKey,
    grace_period_secs: u64,
    rotated_at_unix: u64,
) -> Result<KeyRotationPayload, KeyRotationError> {
    let old_pubkey = old_key.verifying_key().to_bytes();
    let new_pubkey = new_key.verifying_key().to_bytes();
    let mut payload = KeyRotationPayload {
        old_pubkey_hex: bytes_to_hex(&old_pubkey),
        new_pubkey_hex: bytes_to_hex(&new_pubkey),
        old_signature_hex: String::new(),
        new_signature_hex: String::new(),
        grace_period_secs,
        rotated_at_unix,
        pq: Some(PqHandover {
            mldsa65_vk_hex: bytes_to_hex(new_ml.verifying_key().as_bytes()),
            new_mldsa65_signature_hex: String::new(),
            old_mldsa65_signature_hex: None,
        }),
    };
    let msg = payload.signed_message(&old_pubkey, &new_pubkey);
    let sign_ml = |k: &mldsa65::SigningKey| {
        k.sign(&msg, KEY_ROTATION_PQ_CONTEXT)
            .map(|s| bytes_to_hex(s.as_bytes()))
            .map_err(|e| KeyRotationError::PqInvalid(e.to_string()))
    };
    let new_ml_sig = sign_ml(new_ml)?;
    let old_ml_sig = old_ml.map(sign_ml).transpose()?;
    payload.old_signature_hex = bytes_to_hex(&old_key.sign(&msg).to_bytes());
    payload.new_signature_hex = bytes_to_hex(&new_key.sign(&msg).to_bytes());
    if let Some(h) = payload.pq.as_mut() {
        h.new_mldsa65_signature_hex = new_ml_sig;
        h.old_mldsa65_signature_hex = old_ml_sig;
    }
    Ok(payload)
}

/// Apply the cutover rule to a rotation whose signatures already verified
/// over `msg`, given the ML-DSA-65 key pinned for the node (`None` before
/// its cutover). Returns the key to pin afterwards.
///
/// After the cutover an Ed25519-only rotation, or a PQ rotation without the
/// pinned key's signature, is [`KeyRotationError::Downgrade`]. Before it, a
/// PQ rotation is the cutover and pins its key; one that also carries a
/// previous-key signature (this verifier missed the node's cutover) pins its
/// key on the strength of the trusted Ed25519 key, as for a first rotation.
pub(super) fn check_pq_chain(
    handover: Option<&PqHandover>,
    pinned: Option<&mldsa65::VerifyingKey>,
    msg: &[u8],
) -> Result<Option<mldsa65::VerifyingKey>, KeyRotationError> {
    match (handover, pinned) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(KeyRotationError::Downgrade),
        (Some(h), None) => h.verifying_key().map(Some),
        (Some(h), Some(vk)) => {
            let old = h.old_mldsa65_signature_hex.as_deref().ok_or(KeyRotationError::Downgrade)?;
            vk.verify(msg, KEY_ROTATION_PQ_CONTEXT, &parse_sig(old)?)
                .map_err(|_| pq_err("previous-key ML-DSA-65 signature does not verify"))?;
            h.verifying_key().map(Some)
        }
    }
}
