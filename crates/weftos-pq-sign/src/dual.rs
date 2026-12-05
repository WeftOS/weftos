//! Versioned Ed25519 + ML-DSA-65 dual signatures.
//!
//! A [`DualSignature`] carries a [`SigSuite`] tag:
//!
//! - [`SigSuite::LegacyPlaceholderV1`]: written by nodes running the
//!   `weftos-rvf-crypto` fork. The second half is an HMAC-SHAKE-256 value,
//!   not a signature. It is never checked and never counts as post-quantum;
//!   only the Ed25519 half decides validity.
//! - [`SigSuite::Ed25519MlDsa65V2`]: the second half, when present, is a
//!   real ML-DSA-65 signature over the same message under a FIPS 204
//!   context string. Neither half covers the suite tag, so a v2 signature
//!   can be relabelled; it is accepted under a post-quantum policy only
//!   through [`DualSignature::verify_pq_required_allow_v2`].
//! - [`SigSuite::Ed25519MlDsa65V3Bound`]: both halves are mandatory and
//!   both sign [`bound_signing_bytes`], which binds the domain, the suite
//!   tag and the context before the message. The ML-DSA-65 half uses
//!   [`BOUND_DOMAIN`] as its FIPS 204 context, which v2 signing refuses, so
//!   a v2 signature cannot pass as v3 even over a message that starts with
//!   the bound prefix. Produced by [`DualSignature::sign_bound`].
//!
//! Post-quantum decisions go through [`DualSignature::verify_pq_required`],
//! which takes a non-optional ML-DSA-65 key and returns `Ok` only when both
//! halves verify under the bound suite. [`DualSignature::verify`] and
//! [`Verdict::is_valid`] are classical (Ed25519-only) checks.
//!
//! The serde form is the old kernel `DualSignature` (`ed25519`, `ml_dsa65`)
//! plus a `suite` field that defaults to the legacy suite, so values
//! written by old nodes deserialize as legacy and old nodes ignore the new
//! field.

use std::borrow::Cow;

use ed25519_dalek::Signer;
use serde::{Deserialize, Serialize};

use crate::mldsa65;
use crate::{Error, Result};

/// The ML-DSA-65 context for general-purpose dual signatures.
pub const CONTEXT_DUAL_V2: &[u8] = b"weftos/dual-sig/ed25519+ml-dsa-65/v2";

/// Domain separator that starts every [`bound_signing_bytes`] string, and
/// the FIPS 204 context of every v3 ML-DSA-65 half.
pub const BOUND_DOMAIN: &[u8] = b"weftos/dual-sig/bound/v3";

/// Length of the legacy placeholder's second half.
pub const LEGACY_PLACEHOLDER_LEN: usize = 3309;

const MAGIC: &[u8; 3] = b"WDS";

/// Which algorithms produced a dual signature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SigSuite {
    /// Ed25519 + the HMAC placeholder from `weftos-rvf-crypto` (pre-ADR-129).
    #[default]
    #[serde(rename = "ed25519+hmac-placeholder/v1")]
    LegacyPlaceholderV1,
    /// Ed25519 + real ML-DSA-65 (ADR-129). The suite tag is not signed.
    #[serde(rename = "ed25519+ml-dsa-65/v2")]
    Ed25519MlDsa65V2,
    /// Ed25519 + mandatory ML-DSA-65, both over [`bound_signing_bytes`],
    /// which include this suite's tag.
    #[serde(rename = "ed25519+ml-dsa-65/v3-bound")]
    Ed25519MlDsa65V3Bound,
}

impl SigSuite {
    /// One-byte tag for the binary encoding.
    pub const fn tag(self) -> u8 {
        match self {
            Self::LegacyPlaceholderV1 => 1,
            Self::Ed25519MlDsa65V2 => 2,
            Self::Ed25519MlDsa65V3Bound => 3,
        }
    }

    /// Parse a binary tag.
    pub fn from_tag(tag: u8) -> Result<Self> {
        match tag {
            1 => Ok(Self::LegacyPlaceholderV1),
            2 => Ok(Self::Ed25519MlDsa65V2),
            3 => Ok(Self::Ed25519MlDsa65V3Bound),
            _ => Err(Error::Malformed("dual signature suite tag")),
        }
    }

    /// The stable text name, as used in serde and in RVF checkpoints.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LegacyPlaceholderV1 => "ed25519+hmac-placeholder/v1",
            Self::Ed25519MlDsa65V2 => "ed25519+ml-dsa-65/v2",
            Self::Ed25519MlDsa65V3Bound => "ed25519+ml-dsa-65/v3-bound",
        }
    }

    /// Parse the text name.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "ed25519+hmac-placeholder/v1" => Ok(Self::LegacyPlaceholderV1),
            "ed25519+ml-dsa-65/v2" => Ok(Self::Ed25519MlDsa65V2),
            "ed25519+ml-dsa-65/v3-bound" => Ok(Self::Ed25519MlDsa65V3Bound),
            _ => Err(Error::Malformed("dual signature suite name")),
        }
    }
}

/// What happened to the post-quantum half of a valid signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PqStatus {
    /// A real ML-DSA-65 signature verified.
    Verified,
    /// The second half is the legacy HMAC placeholder; it was not checked
    /// and provides no post-quantum assurance.
    LegacyPlaceholder,
    /// A real ML-DSA-65 signature is present but no verifying key was given.
    NotChecked,
    /// The signer produced no post-quantum half.
    Absent,
}

/// Why a dual signature was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RejectReason {
    /// The Ed25519 half is malformed or did not verify.
    #[error("Ed25519 signature is malformed or did not verify")]
    Ed25519,
    /// The ML-DSA-65 half is malformed or did not verify.
    #[error("ML-DSA-65 signature is malformed or did not verify")]
    MlDsa65,
    /// A legacy or Ed25519-only signature where the signer had already cut
    /// over to ML-DSA-65 (ADR-129 downgrade rule).
    #[error("legacy or Ed25519-only signature after the ML-DSA-65 cutover")]
    Downgrade,
    /// A post-quantum check found no ML-DSA-65 half, or a bound-suite
    /// signature arrived without one.
    #[error("post-quantum signature half is absent")]
    PqAbsent,
    /// A post-quantum check found the legacy HMAC-placeholder suite.
    #[error("legacy placeholder suite carries no post-quantum signature")]
    LegacySuite,
    /// A post-quantum check found the v2 suite, whose tag is not signed,
    /// without the caller opting in to v2.
    #[error("v2 suite does not bind its tag; the bound v3 suite is required")]
    UnboundSuite,
    /// The verifier does not handle this suite.
    #[error("signature suite is not supported by this verifier")]
    UnsupportedSuite,
    /// The context string is longer than the 255-byte FIPS 204 limit.
    #[error("context string is longer than 255 bytes")]
    Context,
}

/// The outcome of [`DualSignature::verify`], a classical check.
///
/// A `Valid` verdict means only that Ed25519 verified. It must not gate a
/// post-quantum decision; use [`DualSignature::verify_pq_required`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Verdict {
    /// Ed25519 verified; the status says what is known about the PQ half.
    Valid(PqStatus),
    /// The signature must not be accepted.
    Rejected(RejectReason),
}

impl Verdict {
    /// Ed25519 verified and no present half failed.
    ///
    /// This is a classical check: it is `true` for a signature with no
    /// post-quantum half, a legacy placeholder half, or an unchecked
    /// ML-DSA-65 half. It must not gate a post-quantum decision; use
    /// [`DualSignature::verify_pq_required`] for that.
    pub fn is_valid(self) -> bool {
        matches!(self, Self::Valid(_))
    }

    /// A real ML-DSA-65 signature verified, in addition to Ed25519.
    ///
    /// `true` also for the v2 suite, whose tag is not signed. Prefer
    /// [`DualSignature::verify_pq_required`], which requires the bound suite.
    pub fn is_post_quantum(self) -> bool {
        matches!(self, Self::Valid(PqStatus::Verified))
    }

    /// Valid, with a legacy placeholder second half.
    pub fn is_legacy(self) -> bool {
        matches!(self, Self::Valid(PqStatus::LegacyPlaceholder))
    }
}

/// An Ed25519 signature plus an optional post-quantum half.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DualSignature {
    /// Ed25519 signature (64 bytes).
    pub ed25519: Vec<u8>,
    /// Second half: real ML-DSA-65 for v2 and v3, the HMAC placeholder for v1.
    pub ml_dsa65: Option<Vec<u8>>,
    /// Which suite produced this signature. Missing means legacy.
    #[serde(default)]
    pub suite: SigSuite,
}

/// Whether a post-quantum check accepts the unbound v2 suite.
#[derive(Clone, Copy)]
enum V2Policy {
    Reject,
    Accept,
}

/// The bytes both halves of a v3 signature sign.
///
/// Layout: `BOUND_DOMAIN || suite tag (u8, 3) || ctx_len (u8) || ctx || msg`.
/// The domain and tag have fixed lengths and the context is length-prefixed,
/// so the message is the unambiguous remainder.
///
/// # Errors
///
/// [`Error::ContextTooLong`] when `ctx` is longer than
/// [`mldsa65::MAX_CONTEXT_LEN`] bytes.
pub fn bound_signing_bytes(ctx: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let ctx_len = u8::try_from(ctx.len()).map_err(|_| Error::ContextTooLong(ctx.len()))?;
    let mut out = Vec::with_capacity(BOUND_DOMAIN.len() + 2 + ctx.len() + msg.len());
    out.extend_from_slice(BOUND_DOMAIN);
    out.push(SigSuite::Ed25519MlDsa65V3Bound.tag());
    out.push(ctx_len);
    out.extend_from_slice(ctx);
    out.extend_from_slice(msg);
    Ok(out)
}

impl DualSignature {
    /// Sign `msg` under the v2 suite: Ed25519 over `msg` and, when `ml` is
    /// given, ML-DSA-65 over `msg` under `ctx`. The suite tag is not signed;
    /// new signers should use [`DualSignature::sign_bound`].
    ///
    /// # Errors
    ///
    /// [`Error::Malformed`] when `ctx` is [`BOUND_DOMAIN`], which is reserved
    /// for v3; otherwise an ML-DSA-65 signing failure (context over 255
    /// bytes, RNG failure).
    pub fn sign(
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::SigningKey,
        ml: Option<&mldsa65::SigningKey>,
    ) -> Result<Self> {
        if ctx == BOUND_DOMAIN {
            return Err(Error::Malformed("v2 dual signature context (reserved for v3)"));
        }
        let ml_dsa65 = match ml {
            Some(k) => Some(k.sign(msg, ctx)?.as_bytes().to_vec()),
            None => None,
        };
        Ok(Self {
            ed25519: ed.sign(msg).to_bytes().to_vec(),
            ml_dsa65,
            suite: SigSuite::Ed25519MlDsa65V2,
        })
    }

    /// Sign `msg` under the bound v3 suite: Ed25519 and ML-DSA-65 both sign
    /// [`bound_signing_bytes`]`(ctx, msg)`; the ML-DSA-65 FIPS 204 context is
    /// [`BOUND_DOMAIN`]. Both keys are required.
    ///
    /// # Errors
    ///
    /// [`Error::ContextTooLong`] for a context over 255 bytes, or an
    /// ML-DSA-65 signing failure.
    pub fn sign_bound(
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::SigningKey,
        ml: &mldsa65::SigningKey,
    ) -> Result<Self> {
        let bound = bound_signing_bytes(ctx, msg)?;
        Ok(Self {
            ed25519: ed.sign(&bound).to_bytes().to_vec(),
            ml_dsa65: Some(ml.sign(&bound, BOUND_DOMAIN)?.as_bytes().to_vec()),
            suite: SigSuite::Ed25519MlDsa65V3Bound,
        })
    }

    /// The bytes this signature's suite signs for `msg` under `ctx`, and the
    /// FIPS 204 context its ML-DSA-65 half uses.
    fn signed_bytes<'m>(
        &self,
        msg: &'m [u8],
        ctx: &'m [u8],
    ) -> std::result::Result<(Cow<'m, [u8]>, &'m [u8]), RejectReason> {
        match self.suite {
            SigSuite::LegacyPlaceholderV1 | SigSuite::Ed25519MlDsa65V2 => {
                Ok((Cow::Borrowed(msg), ctx))
            }
            SigSuite::Ed25519MlDsa65V3Bound => bound_signing_bytes(ctx, msg)
                .map(|b| (Cow::Owned(b), BOUND_DOMAIN))
                .map_err(|_| RejectReason::Context),
        }
    }

    fn ed25519_ok(&self, signed: &[u8], ed: &ed25519_dalek::VerifyingKey) -> bool {
        ed25519_dalek::Signature::from_slice(&self.ed25519)
            .is_ok_and(|sig| ed.verify_strict(signed, &sig).is_ok())
    }

    /// Classical verification against `msg`: Ed25519 is mandatory and
    /// strict; the ML-DSA-65 half is checked only for the v2 and v3 suites
    /// and only when `ml` is given.
    ///
    /// The verdict is `Valid` when the post-quantum half is absent (v1, v2),
    /// a legacy placeholder, or unchecked, so this method and
    /// [`Verdict::is_valid`] must not gate a post-quantum decision. Use
    /// [`DualSignature::verify_pq_required`] for that.
    pub fn verify(
        &self,
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::VerifyingKey,
        ml: Option<&mldsa65::VerifyingKey>,
    ) -> Verdict {
        let (signed, ml_ctx) = match self.signed_bytes(msg, ctx) {
            Ok(parts) => parts,
            Err(reason) => return Verdict::Rejected(reason),
        };
        if !self.ed25519_ok(&signed, ed) {
            return Verdict::Rejected(RejectReason::Ed25519);
        }
        let Some(pq) = &self.ml_dsa65 else {
            return match self.suite {
                SigSuite::Ed25519MlDsa65V3Bound => Verdict::Rejected(RejectReason::PqAbsent),
                SigSuite::LegacyPlaceholderV1 | SigSuite::Ed25519MlDsa65V2 => {
                    Verdict::Valid(PqStatus::Absent)
                }
            };
        };
        match self.suite {
            SigSuite::LegacyPlaceholderV1 => Verdict::Valid(PqStatus::LegacyPlaceholder),
            SigSuite::Ed25519MlDsa65V2 | SigSuite::Ed25519MlDsa65V3Bound => {
                let Ok(sig) = mldsa65::Signature::from_bytes(pq) else {
                    return Verdict::Rejected(RejectReason::MlDsa65);
                };
                match ml {
                    None => Verdict::Valid(PqStatus::NotChecked),
                    Some(vk) if vk.verify(&signed, ml_ctx, &sig).is_ok() => {
                        Verdict::Valid(PqStatus::Verified)
                    }
                    Some(_) => Verdict::Rejected(RejectReason::MlDsa65),
                }
            }
        }
    }

    /// Post-quantum verification: `Ok` only when the signature uses the
    /// bound v3 suite and both the Ed25519 and the ML-DSA-65 halves verify
    /// over [`bound_signing_bytes`]`(ctx, msg)`.
    ///
    /// # Errors
    ///
    /// - [`RejectReason::LegacySuite`] for the v1 placeholder suite.
    /// - [`RejectReason::UnboundSuite`] for v2 (see
    ///   [`DualSignature::verify_pq_required_allow_v2`]).
    /// - [`RejectReason::PqAbsent`] when the ML-DSA-65 half is missing.
    /// - [`RejectReason::Context`] for a context over 255 bytes.
    /// - [`RejectReason::Ed25519`] or [`RejectReason::MlDsa65`] when a half
    ///   is malformed or does not verify.
    ///
    /// # Examples
    ///
    /// ```
    /// use weftos_pq_sign::{DualSignature, MlDsa65SigningKey, RejectReason};
    ///
    /// let ed = ed25519_dalek::SigningKey::from_bytes(&[1; 32]);
    /// let ml = MlDsa65SigningKey::from_seed(&[2; 32]);
    /// let sig = DualSignature::sign_bound(b"msg", b"my/ctx", &ed, &ml)?;
    /// let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    /// assert_eq!(sig.verify_pq_required(b"msg", b"my/ctx", &edv, mlv), Ok(()));
    ///
    /// let v2 = DualSignature::sign(b"msg", b"my/ctx", &ed, Some(&ml))?;
    /// assert_eq!(
    ///     v2.verify_pq_required(b"msg", b"my/ctx", &edv, mlv),
    ///     Err(RejectReason::UnboundSuite)
    /// );
    /// # Ok::<(), weftos_pq_sign::Error>(())
    /// ```
    ///
    /// The ML-DSA-65 key cannot be left out:
    ///
    /// ```compile_fail
    /// use weftos_pq_sign::{DualSignature, MlDsa65SigningKey};
    ///
    /// let ed = ed25519_dalek::SigningKey::from_bytes(&[1; 32]);
    /// let ml = MlDsa65SigningKey::from_seed(&[2; 32]);
    /// let sig = DualSignature::sign_bound(b"msg", b"my/ctx", &ed, &ml).unwrap();
    /// let _ = sig.verify_pq_required(b"msg", b"my/ctx", &ed.verifying_key(), None);
    /// ```
    pub fn verify_pq_required(
        &self,
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::VerifyingKey,
        ml: &mldsa65::VerifyingKey,
    ) -> std::result::Result<(), RejectReason> {
        self.verify_both(msg, ctx, ed, ml, V2Policy::Reject)
    }

    /// Like [`DualSignature::verify_pq_required`], but also accepts the v2
    /// suite, whose tag is not signed, when both halves verify over `msg`.
    ///
    /// For verifiers of signatures made before v3 (RVF checkpoints, release
    /// manifests). A v3 signature relabelled as v2 still fails, because its
    /// halves signed the bound bytes, not `msg`.
    ///
    /// # Errors
    ///
    /// As [`DualSignature::verify_pq_required`], except that v2 is not
    /// [`RejectReason::UnboundSuite`].
    pub fn verify_pq_required_allow_v2(
        &self,
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::VerifyingKey,
        ml: &mldsa65::VerifyingKey,
    ) -> std::result::Result<(), RejectReason> {
        self.verify_both(msg, ctx, ed, ml, V2Policy::Accept)
    }

    fn verify_both(
        &self,
        msg: &[u8],
        ctx: &[u8],
        ed: &ed25519_dalek::VerifyingKey,
        ml: &mldsa65::VerifyingKey,
        v2: V2Policy,
    ) -> std::result::Result<(), RejectReason> {
        match (self.suite, v2) {
            (SigSuite::LegacyPlaceholderV1, _) => return Err(RejectReason::LegacySuite),
            (SigSuite::Ed25519MlDsa65V2, V2Policy::Reject) => {
                return Err(RejectReason::UnboundSuite);
            }
            (SigSuite::Ed25519MlDsa65V2, V2Policy::Accept)
            | (SigSuite::Ed25519MlDsa65V3Bound, _) => {}
        }
        let pq = self.ml_dsa65.as_deref().ok_or(RejectReason::PqAbsent)?;
        let (signed, ml_ctx) = self.signed_bytes(msg, ctx)?;
        if !self.ed25519_ok(&signed, ed) {
            return Err(RejectReason::Ed25519);
        }
        let sig = mldsa65::Signature::from_bytes(pq).map_err(|_| RejectReason::MlDsa65)?;
        ml.verify(&signed, ml_ctx, &sig).map_err(|_| RejectReason::MlDsa65)
    }

    /// Binary form: `"WDS" | suite tag | ed25519[64] | pq_len u16 LE | pq`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let pq = self.ml_dsa65.as_deref().unwrap_or(&[]);
        let mut out = Vec::with_capacity(3 + 1 + 64 + 2 + pq.len());
        out.extend_from_slice(MAGIC);
        out.push(self.suite.tag());
        out.extend_from_slice(&self.ed25519);
        out.extend_from_slice(&(pq.len() as u16).to_le_bytes());
        out.extend_from_slice(pq);
        out
    }

    /// Parse the binary form, checking magic, tag and every length.
    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < 3 + 1 + 64 + 2 || &b[..3] != MAGIC {
            return Err(Error::Malformed("dual signature"));
        }
        let suite = SigSuite::from_tag(b[3])?;
        let ed25519 = b[4..68].to_vec();
        let pq_len = u16::from_le_bytes([b[68], b[69]]) as usize;
        let rest = &b[70..];
        if rest.len() != pq_len {
            return Err(Error::Malformed("dual signature length"));
        }
        let ml_dsa65 = match (suite, pq_len) {
            // The bound suite always carries a real ML-DSA-65 half.
            (SigSuite::Ed25519MlDsa65V3Bound, n) if n != mldsa65::SIGNATURE_LEN => {
                return Err(Error::Malformed("dual signature PQ half length"));
            }
            (_, 0) => None,
            (_, n) if n == mldsa65::SIGNATURE_LEN || n == LEGACY_PLACEHOLDER_LEN => {
                Some(rest.to_vec())
            }
            _ => return Err(Error::Malformed("dual signature PQ half length")),
        };
        Ok(Self { ed25519, ml_dsa65, suite })
    }
}

#[cfg(test)]
#[path = "dual_tests.rs"]
mod tests;
