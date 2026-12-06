//! Terminal refusal of one journal entry (`WLR1`).
//!
//! A parent that will never accept a particular signed publish (bad
//! envelope signature, a path the leaf does not own, a stale envelope seq,
//! a malformed payload, a stamp older than the backlog bound) answers with
//! a [`PublishRefusal`] instead of closing the connection. The leaf checks
//! it with the same pinned mesh key as a [`PublishAck`](super::PublishAck)
//! and drops that one entry, so the entries behind it are no longer
//! blocked. The parent sends no refusal for a condition that may pass on a
//! retry; the leaf then keeps the entry, as before.
//!
//! The refusal binds the frame digest under its own signing domain, so it
//! can drop only the exact frame it names, and an ACK signature cannot be
//! replayed as a refusal or the reverse. Like the ACK it is Ed25519 only.
//!
//! Compatibility: a leaf that predates `WLR1` treats the frame as an
//! unknown push and keeps waiting for an ACK, which is what it did when the
//! parent closed the connection. A parent that predates `WLR1` never sends
//! one, so a new leaf keeps the entry and retries.

use alloc::vec::Vec;
use core::fmt;

use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};

use super::{field, verify, LinkError, OfflineJournal, SignedPublish, VERSION};

const REFUSAL_DOMAIN: &[u8] = b"weftos/leaf-refusal/v1\0";
/// Magic of a refusal frame: `WLR1 || CBOR PublishRefusal`.
pub const REFUSAL_MAGIC: &[u8; 4] = b"WLR1";

/// Why the parent will never accept one journal entry.
///
/// Carried as a single byte so a leaf verifies and drops an entry even for
/// a reason code newer than its firmware; [`RefusalReason::name`] then
/// reports `unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RefusalReason(u8);

impl RefusalReason {
    /// The substrate envelope's id or signature does not verify.
    pub const BAD_SIGNATURE: Self = Self(1);
    /// The envelope writes a path its author does not own.
    pub const NOT_OWNED: Self = Self(2);
    /// The envelope seq is at or below the author's high-water mark.
    pub const STALE_SEQ: Self = Self(3);
    /// The payload does not decode or does not match the signed target.
    pub const MALFORMED: Self = Self(4);
    /// The envelope stamp is older than the parent's backlog bound.
    pub const TOO_OLD: Self = Self(5);

    /// The wire byte.
    pub const fn code(self) -> u8 {
        self.0
    }

    /// The reason for a wire byte, including codes this build does not name.
    pub const fn from_code(code: u8) -> Self {
        Self(code)
    }

    /// A stable lowercase name, `unknown` for an unnamed code.
    pub const fn name(self) -> &'static str {
        match self.0 {
            1 => "bad_signature",
            2 => "not_owned",
            3 => "stale_seq",
            4 => "malformed",
            5 => "too_old",
            _ => "unknown",
        }
    }
}

impl fmt::Display for RefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

/// Parent-signed statement that one journal entry is refused for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishRefusal {
    pub v: u8,
    pub leaf_id: alloc::string::String,
    pub seq: u64,
    pub frame_digest: [u8; 32],
    pub reason: RefusalReason,
    pub sig: Vec<u8>,
}

impl PublishRefusal {
    /// Sign a refusal of `frame` with the mesh service key.
    pub fn sign(parent: &SigningKey, frame: &SignedPublish, reason: RefusalReason) -> Self {
        let mut refusal = Self {
            v: VERSION,
            leaf_id: frame.cert.leaf_id(),
            seq: frame.seq,
            frame_digest: frame.digest(),
            reason,
            sig: Vec::new(),
        };
        refusal.sig = parent.sign(&refusal.signed_bytes()).to_bytes().to_vec();
        refusal
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut out = Vec::from(REFUSAL_DOMAIN);
        out.push(self.v);
        field(&mut out, self.leaf_id.as_bytes());
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.frame_digest);
        out.push(self.reason.code());
        out
    }

    /// Check the refusal names `frame` and is signed by `parent`, which
    /// must be the mesh key the frame's certificate pins.
    ///
    /// # Errors
    ///
    /// [`LinkError::BadVersion`], [`LinkError::WrongParent`] for any key
    /// other than the pinned mesh key, [`LinkError::WrongLeaf`] when the
    /// leaf id, seq or frame digest differ, [`LinkError::BadSignature`].
    pub fn verify(&self, parent: &[u8; 32], frame: &SignedPublish) -> Result<(), LinkError> {
        if self.v != VERSION {
            return Err(LinkError::BadVersion);
        }
        if parent != &frame.cert.mesh_pubkey {
            return Err(LinkError::WrongParent);
        }
        if self.leaf_id != frame.cert.leaf_id() || self.seq != frame.seq || self.frame_digest != frame.digest() {
            return Err(LinkError::WrongLeaf);
        }
        verify(parent, &self.signed_bytes(), &self.sig)
    }
}

impl OfflineJournal {
    /// Drop the oldest entry on a verified refusal of it and count it in
    /// [`OfflineJournal::refused`]. Returns the dropped entry so the caller
    /// can log it. `next_seq` is unchanged, so no sequence is reused.
    ///
    /// # Errors
    ///
    /// [`LinkError::WrongAckOrder`] when the journal is empty or the
    /// refusal names another seq; otherwise as [`PublishRefusal::verify`]
    /// against the oldest entry. Nothing changes on an error.
    pub fn refuse(&mut self, refusal: &PublishRefusal) -> Result<SignedPublish, LinkError> {
        let Some(first) = self.pending.first() else { return Err(LinkError::WrongAckOrder) };
        if first.seq != refusal.seq {
            return Err(LinkError::WrongAckOrder);
        }
        refusal.verify(&first.cert.mesh_pubkey, first)?;
        self.refused = self.refused.saturating_add(1);
        Ok(self.pending.remove(0))
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::super::{node_id, LeafCertificate, PublishAck};
    use super::*;

    struct Rig {
        parent: SigningKey,
        leaf: SigningKey,
        cert: LeafCertificate,
    }

    fn rig() -> Rig {
        let parent = SigningKey::from_bytes(&[7; 32]);
        let leaf = SigningKey::from_bytes(&[9; 32]);
        let cert = LeafCertificate::issue(&parent, "user:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            parent.verifying_key().to_bytes(), leaf.verifying_key().to_bytes(), 1, 1, 1000,
            vec!["substrate.publish".into()]).expect("issue");
        Rig { parent, leaf, cert }
    }

    fn target(leaf: &SigningKey) -> alloc::string::String {
        alloc::format!("substrate/{}/sensor/x", node_id(&leaf.verifying_key().to_bytes()))
    }

    #[test]
    fn verified_refusal_drops_only_the_named_oldest_entry() {
        let r = rig();
        let mut q = OfflineJournal::default();
        let first = q.enqueue(&r.cert, &r.leaf, target(&r.leaf), vec![1]).expect("first").clone();
        let second = q.enqueue(&r.cert, &r.leaf, target(&r.leaf), vec![2]).expect("second").clone();

        let out_of_order = PublishRefusal::sign(&r.parent, &second, RefusalReason::NOT_OWNED);
        assert_eq!(q.refuse(&out_of_order), Err(LinkError::WrongAckOrder));

        let refusal = PublishRefusal::sign(&r.parent, &first, RefusalReason::STALE_SEQ);
        assert_eq!(q.refuse(&refusal), Ok(first));
        assert_eq!(q.refused, 1);
        assert_eq!(q.oldest().map(|f| f.seq), Some(2), "the next entry is no longer blocked");
        assert_eq!(q.next_seq, 3, "no sequence is reused");

        // Persisted and restored, the count survives and the journal still validates.
        let restored: OfflineJournal = crate::decode(&crate::encode(&q).expect("encode")).expect("decode");
        assert_eq!(restored.refused, 1);
        restored.validate(&r.cert).expect("valid");
    }

    #[test]
    fn forged_or_mismatched_refusal_changes_nothing() {
        let r = rig();
        let mut q = OfflineJournal::default();
        let first = q.enqueue(&r.cert, &r.leaf, target(&r.leaf), vec![1]).expect("first").clone();
        let before = q.clone();

        // Signed by a key other than the pinned mesh key.
        let forged = PublishRefusal::sign(&r.leaf, &first, RefusalReason::MALFORMED);
        assert_eq!(q.refuse(&forged), Err(LinkError::BadSignature));
        // A valid signature over a different reason no longer verifies.
        let mut altered = PublishRefusal::sign(&r.parent, &first, RefusalReason::MALFORMED);
        altered.reason = RefusalReason::NOT_OWNED;
        assert_eq!(q.refuse(&altered), Err(LinkError::BadSignature));
        // An ACK's signature cannot stand in for a refusal (separate domain).
        let ack = PublishAck::sign(&r.parent, &first);
        let mut from_ack = PublishRefusal::sign(&r.parent, &first, RefusalReason::MALFORMED);
        from_ack.sig = ack.sig;
        assert_eq!(q.refuse(&from_ack), Err(LinkError::BadSignature));
        // A refusal of a different frame with the same seq.
        let mut other = first.clone();
        other.payload.push(0);
        let wrong_frame = PublishRefusal::sign(&r.parent, &other, RefusalReason::MALFORMED);
        assert_eq!(q.refuse(&wrong_frame), Err(LinkError::WrongLeaf));
        assert_eq!(q, before);
        assert!(OfflineJournal::default().refuse(&forged).is_err(), "empty journal");
    }

    #[test]
    fn unknown_reason_codes_still_verify() {
        let r = rig();
        let mut q = OfflineJournal::default();
        let first = q.enqueue(&r.cert, &r.leaf, target(&r.leaf), vec![1]).expect("first").clone();
        let future = PublishRefusal::sign(&r.parent, &first, RefusalReason::from_code(200));
        let wire = crate::encode(&future).expect("encode");
        let decoded: PublishRefusal = crate::decode(&wire).expect("decode");
        assert_eq!(decoded.reason.name(), "unknown");
        assert!(q.refuse(&decoded).is_ok());
    }

    #[test]
    fn journal_stored_before_refusals_still_decodes() {
        #[derive(Serialize)]
        struct Stored { next_seq: u64, pending: Vec<SignedPublish> }
        let r = rig();
        let mut q = OfflineJournal::default();
        q.enqueue(&r.cert, &r.leaf, target(&r.leaf), vec![1]).expect("first");
        let old = crate::encode(&Stored { next_seq: q.next_seq, pending: q.pending.clone() }).expect("encode");
        let decoded: OfflineJournal = crate::decode(&old).expect("decode");
        assert_eq!(decoded, q);
        assert_eq!(crate::encode(&q).expect("encode"), old, "no refusals: byte-identical to the old form");
    }

    #[test]
    fn stamping_waits_for_a_clock_past_the_certificate_issue_time() {
        let r = rig();
        // issued_at is 1 s after the epoch; a fresh ESP32 clock reads 0.
        assert_eq!(r.cert.synced_wall_ms(0), Err(LinkError::ClockNotSynced));
        assert_eq!(r.cert.synced_wall_ms(999), Err(LinkError::ClockNotSynced));
        assert_eq!(r.cert.synced_wall_ms(1_000), Ok(1_000));
    }
}
