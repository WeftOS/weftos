//! Compact ADR-063 edge envelopes carried by certified leaves (card E4).
//!
//! A leaf publishes a substrate write as one ADR-103 `SignedPublish` whose
//! target is the delta path (`substrate/<leaf-id>/…`) and whose payload is a
//! compact edge envelope (`weftos_substrate_envelope::compact`). The leaf
//! journal's durability, replay floor and ACK rules apply to it unchanged.
//!
//! [`LeafIngress::open_substrate_envelope`] decodes and verifies one and
//! applies nothing. The daemon's WLF1 branch instead calls
//! [`LeafIngress::decode_substrate_envelope`] and hands the envelope to the
//! shared signed-write gate with [`LeafIngress::enrolled_keys`] as its
//! registry, so the gate verifies it once and chains every refusal as
//! `substrate.write.denied`.

use weftos_leaf_types::link::SignedPublish;
use weftos_substrate_envelope::compact::CompactError;
use weftos_substrate_envelope::ed25519_dalek::VerifyingKey;
use weftos_substrate_envelope::ownership::{SUBSTRATE_ROOT, path_belongs_to};
use weftos_substrate_envelope::{
    AuthorKeys, EdgeEnvelope, IdentityClass, KeyRegistry, VerifyError,
};

use super::{Enrollment, LeafIngress, MAX_ENROLLMENT_FILE, is_leaf_id, read_bounded};

/// Why a leaf's substrate publish did not yield a verified envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EnvelopeIngestError {
    /// The publish target is not a `substrate/` path.
    #[error("leaf publish target is not a substrate path")]
    NotSubstrateTarget,
    /// The payload is not a compact edge envelope.
    #[error("leaf payload is not a compact envelope: {0}")]
    Decode(#[from] CompactError),
    /// The envelope's author is not the leaf that signed the publish.
    #[error("envelope author is not the publishing leaf")]
    AuthorMismatch,
    /// The envelope's delta path is under the leaf's own prefix but
    /// differs from the signed publish target.
    #[error("envelope path differs from the signed publish target")]
    PathMismatch,
    /// The envelope did not verify against the leaf's enrolled key.
    #[error("envelope verification failed: {0}")]
    Verify(#[from] VerifyError),
}

/// Keys come from the enrollment registry, never from the frame being
/// verified (ADR-063 amendment 2). Every enrolled ADR-103 leaf is a
/// constrained edge identity (amendment 5).
///
/// Built by [`LeafIngress::enrolled_keys`]; an author resolves only while
/// its enrollment is current at the given time.
pub struct EnrolledLeafKeys<'i> {
    ingress: &'i LeafIngress,
    now: u64,
}

impl std::fmt::Debug for EnrolledLeafKeys<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrolledLeafKeys")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl KeyRegistry for EnrolledLeafKeys<'_> {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        if !is_leaf_id(author) {
            return None;
        }
        let path = self.ingress.registry.join(format!("{author}.json"));
        let bytes = read_bounded(&path, MAX_ENROLLMENT_FILE).ok()??;
        let enrolled: Enrollment = serde_json::from_slice(&bytes).ok()?;
        if enrolled.cert.leaf_id() != author
            || !self.ingress.authorized(&enrolled, &enrolled.cert, self.now)
        {
            return None;
        }
        Some(AuthorKeys {
            ed25519: VerifyingKey::from_bytes(&enrolled.cert.leaf_pubkey).ok()?,
            ml_dsa65: None,
            class: IdentityClass::ConstrainedEdge,
        })
    }
}

impl LeafIngress {
    /// The enrolled leaves as a trusted [`KeyRegistry`] at `now` (Unix
    /// seconds): the key of a leaf whose enrollment is current, classed as
    /// a constrained edge identity.
    pub fn enrolled_keys(&self, now: u64) -> EnrolledLeafKeys<'_> {
        EnrolledLeafKeys { ingress: self, now }
    }

    /// Decode the compact edge envelope a leaf sent as a substrate publish
    /// and bind it to the signed frame, without verifying the envelope.
    /// The returned envelope borrows from `frame`.
    ///
    /// Call it after [`LeafIngress::prepare`] accepted `frame` (enrolled
    /// certificate, frame signature, replay floor), holding
    /// [`LeafIngress::lock`]. Verify the result against
    /// [`LeafIngress::enrolled_keys`], either directly or through the
    /// signed-write gate.
    ///
    /// Checks, in order: the publish target is a `substrate/` path; the
    /// payload decodes as a compact envelope; its author is the frame's
    /// leaf id; and its path is the frame's target. A path outside the
    /// leaf's own prefix is not refused here: the frame signature already
    /// confines the target to that prefix, and verification refuses such an
    /// envelope as `VerifyError::PathNotOwned`, which the signed-write gate
    /// chains as a `substrate.write.denied` event with a proven identity.
    ///
    /// # Errors
    ///
    /// The first [`EnvelopeIngestError`] in the order above; never
    /// [`EnvelopeIngestError::Verify`].
    pub fn decode_substrate_envelope<'f>(
        &self,
        frame: &'f SignedPublish,
    ) -> Result<EdgeEnvelope<'f>, EnvelopeIngestError> {
        if !frame.target.starts_with(SUBSTRATE_ROOT) {
            return Err(EnvelopeIngestError::NotSubstrateTarget);
        }
        let envelope = EdgeEnvelope::decode_compact(&frame.payload)?;
        let fields = envelope.fields();
        if fields.author() != frame.cert.leaf_id() {
            return Err(EnvelopeIngestError::AuthorMismatch);
        }
        let path = fields.delta().path();
        if path != frame.target && path_belongs_to(path, fields.author()) {
            return Err(EnvelopeIngestError::PathMismatch);
        }
        Ok(envelope)
    }

    /// Decode and verify the compact edge envelope a leaf sent as a
    /// substrate publish. The returned envelope borrows from `frame`.
    ///
    /// [`LeafIngress::decode_substrate_envelope`], then the envelope
    /// verifies (recomputed id, constrained edge class, Ed25519, own prefix)
    /// against the key in the leaf's current enrollment at `now`. It
    /// applies nothing.
    ///
    /// # Errors
    ///
    /// As [`LeafIngress::decode_substrate_envelope`], then
    /// [`EnvelopeIngestError::Verify`]. An unenrolled, revoked or expired
    /// leaf fails with `Verify(VerifyError::UnknownAuthor)`.
    pub fn open_substrate_envelope<'f>(
        &self,
        frame: &'f SignedPublish,
        now: u64,
    ) -> Result<EdgeEnvelope<'f>, EnvelopeIngestError> {
        let envelope = self.decode_substrate_envelope(frame)?;
        envelope.verify(&self.enrolled_keys(now))?;
        Ok(envelope)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ed25519_dalek::SigningKey;
    use weftos_leaf_types::link::{LeafCertificate, node_id};
    use weftos_substrate_envelope::compact;
    use weftos_substrate_envelope::{DeltaRef, EnvelopeFields, Stamp};

    use super::*;
    use crate::mesh_leaf::Prepare;

    const NOW: u64 = 10;
    const EXPIRES: u64 = 1000;

    struct Fixture {
        _dir: tempfile::TempDir,
        ingress: LeafIngress,
        cert: LeafCertificate,
        leaf: SigningKey,
        id: String,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).expect("chmod");
        }
        let parent = SigningKey::from_bytes(&[13; 32]);
        let user_id = clawft_types::project::cert::key_id(&parent.verifying_key().to_bytes());
        let machine = SigningKey::from_bytes(&[14; 32]);
        let leaf = SigningKey::from_bytes(&[15; 32]);
        let cert = LeafCertificate::issue(
            &parent,
            format!("user:{user_id}"),
            machine.verifying_key().to_bytes(),
            leaf.verifying_key().to_bytes(),
            1,
            1,
            EXPIRES,
            vec!["substrate.publish".into(), "input.publish".into()],
        )
        .expect("issue");
        let id = node_id(&cert.leaf_pubkey);
        let ingress = LeafIngress::open(dir.path(), machine).expect("open");
        fs::write(
            ingress.registry.join(format!("{id}.json")),
            serde_json::json!({"node_id": id, "cert": cert}).to_string(),
        )
        .expect("enrol");
        Fixture {
            _dir: dir,
            ingress,
            cert,
            leaf,
            id,
        }
    }

    /// A compact envelope for `path`, authored as `author`, signed by `key`.
    fn compact_bytes(author: &str, key: &SigningKey, path: &str) -> Vec<u8> {
        let fields = EnvelopeFields::new(
            author,
            Stamp {
                seq: 7,
                ts_ms: 1_764_892_800_000,
            },
            DeltaRef::replace(path, br#"{"rms":0.25}"#),
        )
        .expect("fields");
        let mut out = vec![0u8; 512];
        let (_, len) = EdgeEnvelope::sign_compact(fields, key, &mut out).expect("fits");
        out.truncate(len);
        out
    }

    fn publish(f: &Fixture, target: String, payload: Vec<u8>) -> SignedPublish {
        SignedPublish::sign(f.cert.clone(), &f.leaf, 1, target, payload).expect("sign frame")
    }

    #[test]
    fn enrolled_leaf_envelope_opens() {
        let f = fixture();
        let path = format!("substrate/{}/sensor/mic/summary", f.id);
        let mut out = vec![0u8; 512];
        let fields = EnvelopeFields::new(
            &f.id,
            Stamp { seq: 7, ts_ms: 1 },
            DeltaRef::replace(&path, b"1"),
        )
        .expect("fields");
        let (signed, len) = compact::sign_own(fields, &f.leaf, &mut out).expect("signs");
        let frame = publish(&f, path.clone(), out[..len].to_vec());

        assert_eq!(
            f.ingress.prepare(&frame, NOW).expect("prepare"),
            Prepare::New
        );
        let opened = f
            .ingress
            .open_substrate_envelope(&frame, NOW)
            .expect("opens");
        assert_eq!(opened.id(), signed.id());
        assert_eq!(opened.fields().author(), f.id);
        assert_eq!(opened.fields().delta().path(), path);
        assert_eq!(opened.fields().stamp().seq, 7);
    }

    #[test]
    fn non_substrate_target_is_refused() {
        let f = fixture();
        let path = format!("substrate/{}/v", f.id);
        let frame = publish(
            &f,
            format!("mesh.leaf.{}.input", f.id),
            compact_bytes(&f.id, &f.leaf, &path),
        );
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::NotSubstrateTarget)
        );
    }

    #[test]
    fn non_envelope_payload_is_refused() {
        let f = fixture();
        let frame = publish(&f, format!("substrate/{}/v", f.id), vec![b'{'; 80]);
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::Decode(CompactError::BadMagic))
        );
        let short = publish(&f, format!("substrate/{}/v", f.id), b"{}".to_vec());
        assert_eq!(
            f.ingress.open_substrate_envelope(&short, NOW).map(|_| ()),
            Err(EnvelopeIngestError::Decode(CompactError::Truncated))
        );
    }

    #[test]
    fn envelope_by_another_author_is_refused() {
        let f = fixture();
        let other = SigningKey::from_bytes(&[16; 32]);
        let other_id = node_id(&other.verifying_key().to_bytes());
        let path = format!("substrate/{}/v", f.id);
        let frame = publish(&f, path.clone(), compact_bytes(&other_id, &other, &path));
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::AuthorMismatch)
        );
    }

    #[test]
    fn envelope_path_must_equal_the_signed_target() {
        let f = fixture();
        let frame = publish(
            &f,
            format!("substrate/{}/b", f.id),
            compact_bytes(&f.id, &f.leaf, &format!("substrate/{}/a", f.id)),
        );
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::PathMismatch)
        );
    }

    #[test]
    fn foreign_envelope_path_is_left_to_verification() {
        let f = fixture();
        let other = node_id(&SigningKey::from_bytes(&[16; 32]).verifying_key().to_bytes());
        let foreign = format!("substrate/{other}/v");
        let mut out = vec![0u8; 512];
        let fields = EnvelopeFields::new(&f.id, Stamp { seq: 1, ts_ms: 1 }, DeltaRef::replace(&foreign, b"1"))
            .expect("fields");
        let (_, len) = EdgeEnvelope::sign_compact(fields, &f.leaf, &mut out).expect("fits");
        let frame = publish(&f, format!("substrate/{}/v", f.id), out[..len].to_vec());
        assert!(f.ingress.decode_substrate_envelope(&frame).is_ok());
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::Verify(VerifyError::PathNotOwned))
        );
    }

    #[test]
    fn envelope_signed_by_another_key_is_refused() {
        let f = fixture();
        let path = format!("substrate/{}/v", f.id);
        let forged = compact_bytes(&f.id, &SigningKey::from_bytes(&[17; 32]), &path);
        let frame = publish(&f, path, forged);
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::Verify(VerifyError::BadSignature))
        );
    }

    #[test]
    fn decode_binds_to_the_frame_but_leaves_verification_to_the_caller() {
        let f = fixture();
        let path = format!("substrate/{}/v", f.id);
        let forged = compact_bytes(&f.id, &SigningKey::from_bytes(&[17; 32]), &path);
        let frame = publish(&f, path, forged);
        let decoded = f.ingress.decode_substrate_envelope(&frame).expect("decodes");
        assert_eq!(
            decoded.verify(&f.ingress.enrolled_keys(NOW)),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn unenrolled_or_expired_leaf_is_unknown() {
        let f = fixture();
        let path = format!("substrate/{}/v", f.id);
        let frame = publish(&f, path.clone(), compact_bytes(&f.id, &f.leaf, &path));
        assert_eq!(
            f.ingress
                .open_substrate_envelope(&frame, EXPIRES + 1)
                .map(|_| ()),
            Err(EnvelopeIngestError::Verify(VerifyError::UnknownAuthor)),
            "expired"
        );
        fs::remove_file(f.ingress.registry.join(format!("{}.json", f.id))).expect("revoke");
        assert_eq!(
            f.ingress.open_substrate_envelope(&frame, NOW).map(|_| ()),
            Err(EnvelopeIngestError::Verify(VerifyError::UnknownAuthor)),
            "revoked"
        );
    }
}
