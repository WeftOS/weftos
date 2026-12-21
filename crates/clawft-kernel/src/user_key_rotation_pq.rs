//! ML-DSA-65 half of user-key rotation records: the one-time PQ cutover
//! and the downgrade rule after it (ADR-103 A13, audit F6).

use chrono::{DateTime, Utc};
use clawft_types::project::canon::hex_encode;
use clawft_types::project::cert::{key_id, ts};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use weftos_pq_sign::{DualSignature, mldsa65};

use super::{
    ROTATION_PQ_CONTEXT, ROTATION_VERSION_PQ, RotationError, RotationRecord, UserKeyHistory,
};

/// Decode lowercase hex of any length (ML-DSA-65 keys and signatures).
fn hex_vec(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.bytes().any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Short public fingerprint of an ML-DSA-65 verifying key (first 8 bytes of
/// its SHA-256, hex): enough to tell two keys apart in a message.
pub fn mldsa65_fingerprint(vk: &mldsa65::VerifyingKey) -> String {
    use sha2::{Digest, Sha256};
    hex_encode(&Sha256::digest(vk.as_bytes())[..8])
}

impl RotationRecord {
    /// Sign a version-2 handover with both Ed25519 keys and ML-DSA-65.
    ///
    /// `old_ml` is the identity's current ML-DSA-65 key and must be given
    /// for every record after the cutover; `None` makes this record the
    /// identity's cutover. `new_ml` is the ML-DSA-65 key that goes with
    /// `new` from now on.
    ///
    /// # Errors
    ///
    /// An ML-DSA-65 signing failure (operating system RNG).
    pub fn sign_pq(
        old: &SigningKey,
        new: &SigningKey,
        old_ml: Option<&mldsa65::SigningKey>,
        new_ml: &mldsa65::SigningKey,
        prev: Option<&RotationRecord>,
        rotated_at: DateTime<Utc>,
    ) -> Result<Self, weftos_pq_sign::Error> {
        let (op, np) = (old.verifying_key().to_bytes(), new.verifying_key().to_bytes());
        let mut r = Self {
            v: ROTATION_VERSION_PQ,
            seq: prev.map_or(1, |p| p.seq + 1),
            old_pubkey: hex_encode(&op),
            old_key_id: key_id(&op),
            new_pubkey: hex_encode(&np),
            new_key_id: key_id(&np),
            rotated_at: ts(rotated_at),
            prev: prev.map(Self::hash),
            sig_old: String::new(),
            sig_new: String::new(),
            new_mldsa65_vk: Some(hex_encode(new_ml.verifying_key().as_bytes())),
            sig_pq_old: None,
            sig_pq_new: None,
        };
        let bytes = r.signed_bytes();
        r.sig_old = hex_encode(&old.sign(&bytes).to_bytes());
        r.sig_new = hex_encode(&new.sign(&bytes).to_bytes());
        r.sig_pq_new = Some(hex_encode(new_ml.sign(&bytes, ROTATION_PQ_CONTEXT)?.as_bytes()));
        r.sig_pq_old = match old_ml {
            Some(k) => Some(hex_encode(k.sign(&bytes, ROTATION_PQ_CONTEXT)?.as_bytes())),
            None => None,
        };
        Ok(r)
    }

    /// Whether this is a version-2 (ML-DSA-65 carrying) record.
    pub fn is_pq(&self) -> bool {
        self.v == ROTATION_VERSION_PQ
    }

    /// The ML-DSA-65 key this record binds to `new_pubkey`, when version 2.
    fn new_pq_key(&self) -> Result<Option<mldsa65::VerifyingKey>, RotationError> {
        let bad = |why: &str| RotationError::Malformed { seq: self.seq, why: why.to_owned() };
        self.new_mldsa65_vk
            .as_deref()
            .map(|h| {
                let raw = hex_vec(h).ok_or_else(|| bad("new_mldsa65_vk is not lowercase hex"))?;
                mldsa65::VerifyingKey::from_bytes(&raw).map_err(|_| bad("new_mldsa65_vk is not an ML-DSA-65 key"))
            })
            .transpose()
    }

    fn pq_sig_ok(&self, sig_hex: &str, vk: &mldsa65::VerifyingKey) -> bool {
        hex_vec(sig_hex)
            .and_then(|raw| mldsa65::Signature::from_bytes(&raw).ok())
            .is_some_and(|sig| vk.verify(&self.signed_bytes(), ROTATION_PQ_CONTEXT, &sig).is_ok())
    }

    /// Version 2 shape and the new ML-DSA-65 key's possession signature.
    pub(super) fn verify_pq_new(&self) -> Result<(), RotationError> {
        let vk = self.new_pq_key()?.ok_or_else(|| RotationError::Malformed {
            seq: self.seq,
            why: "a version 2 record has no new_mldsa65_vk".into(),
        })?;
        let sig = self.sig_pq_new.as_deref().ok_or_else(|| RotationError::Malformed {
            seq: self.seq,
            why: "a version 2 record has no sig_pq_new".into(),
        })?;
        if !self.pq_sig_ok(sig, &vk) {
            return Err(RotationError::BadSignature { seq: self.seq, which: "new ML-DSA-65" });
        }
        Ok(())
    }

    /// Check this record against the identity's ML-DSA-65 key before it
    /// (`None` before the cutover) and return the key after it.
    ///
    /// After the cutover a version-1 record, or a version-2 record without
    /// the previous key's signature, is [`RotationError::Downgrade`]. Call
    /// after [`RotationRecord::verify`].
    pub(super) fn check_pq_chain(
        &self,
        before: Option<&mldsa65::VerifyingKey>,
    ) -> Result<Option<mldsa65::VerifyingKey>, RotationError> {
        let downgrade = || RotationError::Downgrade { seq: self.seq };
        match (before, self.sig_pq_old.as_deref()) {
            (Some(_), _) if !self.is_pq() => return Err(downgrade()),
            (Some(_), None) => return Err(downgrade()),
            (Some(vk), Some(sig)) if !self.pq_sig_ok(sig, vk) => {
                return Err(RotationError::BadSignature { seq: self.seq, which: "old ML-DSA-65" });
            }
            (None, Some(_)) => {
                return Err(RotationError::Broken {
                    seq: self.seq,
                    why: "sig_pq_old without an ML-DSA-65 key before this record".into(),
                });
            }
            _ => {}
        }
        self.new_pq_key()
    }
}

impl UserKeyHistory {
    /// The ML-DSA-65 key bound to the current user key, after the cutover.
    pub fn current_mldsa65(&self) -> Option<&mldsa65::VerifyingKey> {
        self.current_mldsa65.as_ref()
    }

    /// Check the ML-DSA-65 key this daemon holds against the one the
    /// history binds to the current user key. A history before the cutover
    /// binds none, so there is nothing to compare.
    ///
    /// # Errors
    ///
    /// [`RotationError::PqKeyMismatch`] when the history binds another key.
    pub fn check_held_mldsa65(&self, held: &mldsa65::VerifyingKey) -> Result<(), RotationError> {
        match &self.current_mldsa65 {
            Some(bound) if bound != held => Err(RotationError::PqKeyMismatch {
                key_id: key_id(&self.current),
                held: mldsa65_fingerprint(held),
            }),
            _ => Ok(()),
        }
    }

    /// The rotation point of the identity's PQ cutover record, if any.
    pub fn cutover_at(&self) -> Option<DateTime<Utc>> {
        self.cutover_at
    }

    /// The ML-DSA-65 key bound to `pubkey` (current or retired), if any.
    pub fn mldsa65_for(&self, pubkey: &[u8; 32]) -> Option<&mldsa65::VerifyingKey> {
        if pubkey == &self.current {
            return self.current_mldsa65.as_ref();
        }
        self.retired.iter().find(|r| &r.pubkey == pubkey).and_then(|r| r.mldsa65.as_ref())
    }

    /// May `pubkey` have sealed `msg` (dated `at`) with the dual signature
    /// `sig` under `ctx`? `pubkey` must have an ML-DSA-65 key bound in this
    /// history, `sig` must pass [`DualSignature::verify_pq_required`] under
    /// both keys, and a retired key must be inside its rotation point. This
    /// is how retired-key material dated after the cutover is accepted.
    pub fn accepts_dual(
        &self,
        pubkey: &[u8; 32],
        at: DateTime<Utc>,
        msg: &[u8],
        ctx: &[u8],
        sig: &DualSignature,
    ) -> bool {
        let in_time = pubkey == &self.current
            || self.retired.iter().any(|r| &r.pubkey == pubkey && at <= r.rotated_at);
        let Some(ml) = self.mldsa65_for(pubkey) else {
            return false;
        };
        in_time
            && VerifyingKey::from_bytes(pubkey).is_ok_and(|ed| sig.verify_pq_required(msg, ctx, &ed, ml).is_ok())
    }
}
