//! Signed owner approvals (MB-12, MB-13, MB-34, MB-39).
//!
//! An approval is a statement naming the exact subject (a Defer id, a start
//! order) and object (by SHA-256 digest), signed with Ed25519 by a key in
//! the node's [`ApproverSet`]. A relayed or bot-written "approved" carries no
//! such signature and is refused. The statement is signed over a fixed
//! domain plus canonical JSON, as project certificates are.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::project::canon::{canonical_json, hex_decode, hex_encode};
use crate::project::cert::key_id;

/// Domain tag signed before the statement.
pub const APPROVAL_DOMAIN: &str = "weftos-mesh-approval-v1\n";
/// Statement version.
pub const APPROVAL_VERSION: u32 = 1;
/// Longest approval lifetime accepted.
pub const MAX_APPROVAL_TTL_SECS: i64 = 24 * 3600;
/// Tolerated clock skew on `issued_at`.
pub const MAX_SKEW_SECS: i64 = 120;
/// Longest subject / object text.
pub const MAX_FIELD_LEN: usize = 512;

/// The decision an approval carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Approve.
    Allow,
    /// Refuse.
    Deny,
}

impl ApprovalDecision {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}

/// SHA-256 of `object` text, lowercase hex. The object digest an approval
/// binds to.
pub fn object_digest(object: &str) -> String {
    hex_encode(&Sha256::digest(object.as_bytes()))
}

/// The signed body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalStatement {
    /// [`APPROVAL_VERSION`].
    pub v: u32,
    /// Key id of the approver key (first 16 bytes of SHA-256, hex).
    pub approver_key_id: String,
    /// What is being decided (`defer:<defer_id>`, `bot.start:<uri>`).
    pub subject: String,
    /// Human-readable object (shown to the approver).
    pub object: String,
    /// SHA-256 hex of the exact object.
    pub object_digest: String,
    /// The decision.
    pub decision: ApprovalDecision,
    /// Issue time (`YYYY-MM-DDTHH:MM:SSZ`).
    pub issued_at: String,
    /// Expiry (`YYYY-MM-DDTHH:MM:SSZ`).
    pub expires_at: String,
    /// 32 lowercase hex characters, fresh per approval (replay guard).
    pub nonce: String,
}

impl ApprovalStatement {
    fn body(&self) -> Value {
        json!({
            "v": self.v,
            "approver_key_id": self.approver_key_id,
            "subject": self.subject,
            "object": self.object,
            "object_digest": self.object_digest,
            "decision": self.decision.as_str(),
            "issued_at": self.issued_at,
            "expires_at": self.expires_at,
            "nonce": self.nonce,
        })
    }

    /// The exact bytes the approver signs.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = APPROVAL_DOMAIN.as_bytes().to_vec();
        out.extend_from_slice(canonical_json(&self.body()).as_bytes());
        out
    }
}

/// A statement plus the approver's public key and signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedApproval {
    /// The statement.
    pub statement: ApprovalStatement,
    /// Approver public key, 64 lowercase hex.
    pub approver_pubkey: String,
    /// Ed25519 signature, 128 lowercase hex.
    pub sig: String,
}

/// Why an approval was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApprovalError {
    /// No approval was supplied where one is required.
    #[error("an owner-signed approval is required; an unsigned approval is refused")]
    Missing,
    /// Wrong statement version.
    #[error("unsupported approval version {0}")]
    Version(u32),
    /// A field is malformed.
    #[error("approval field `{0}` is malformed")]
    Malformed(&'static str),
    /// The key is not in the approver set.
    #[error("approver key {0} is not an owner key on this node")]
    UnknownApprover(String),
    /// The key id does not match the key.
    #[error("approver key id does not match the key")]
    KeyIdMismatch,
    /// Signature check failed.
    #[error("approval signature does not verify")]
    BadSignature,
    /// Signed for another subject.
    #[error("approval is for another subject")]
    WrongSubject,
    /// Signed for another object (the object changed since approval).
    #[error("approval names another object; it is void for this one")]
    WrongObject,
    /// Decision differs from the one being applied.
    #[error("approval carries decision {0}, not the one requested")]
    WrongDecision(&'static str),
    /// Expired or not yet valid.
    #[error("approval is outside its validity window")]
    Expired,
    /// Lifetime longer than [`MAX_APPROVAL_TTL_SECS`].
    #[error("approval lifetime exceeds {MAX_APPROVAL_TTL_SECS} s")]
    TooLong,
    /// The nonce was already used.
    #[error("approval was already used (nonce replay)")]
    Replay,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_ts(s: &str, f: &'static str) -> Result<DateTime<Utc>, ApprovalError> {
    let t = DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| ApprovalError::Malformed(f))?;
    if ts(t) != s {
        return Err(ApprovalError::Malformed(f));
    }
    Ok(t)
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl SignedApproval {
    /// Sign a statement (owner tooling and tests).
    pub fn sign(
        key: &SigningKey,
        subject: &str,
        object: &str,
        decision: ApprovalDecision,
        now: DateTime<Utc>,
        ttl: Duration,
        nonce: &str,
    ) -> Self {
        let pk = key.verifying_key().to_bytes();
        let statement = ApprovalStatement {
            v: APPROVAL_VERSION,
            approver_key_id: key_id(&pk),
            subject: subject.to_string(),
            object: object.to_string(),
            object_digest: object_digest(object),
            decision,
            issued_at: ts(now),
            expires_at: ts(now + ttl),
            nonce: nonce.to_string(),
        };
        let sig = key.sign(&statement.signing_bytes());
        Self {
            statement,
            approver_pubkey: hex_encode(&pk),
            sig: hex_encode(&sig.to_bytes()),
        }
    }

    /// Verify everything except the nonce's freshness, which the caller
    /// records only once this passes (so a forgery cannot burn a nonce).
    pub fn verify(
        &self,
        approvers: &ApproverSet,
        subject: &str,
        object: &str,
        decision: ApprovalDecision,
        now: DateTime<Utc>,
    ) -> Result<(), ApprovalError> {
        let s = &self.statement;
        if s.v != APPROVAL_VERSION {
            return Err(ApprovalError::Version(s.v));
        }
        if s.subject.len() > MAX_FIELD_LEN || s.object.len() > MAX_FIELD_LEN {
            return Err(ApprovalError::Malformed("subject/object"));
        }
        if !is_hex(&s.nonce, 32) {
            return Err(ApprovalError::Malformed("nonce"));
        }
        let pk: [u8; 32] =
            hex_decode(&self.approver_pubkey).ok_or(ApprovalError::Malformed("approver_pubkey"))?;
        let sig: [u8; 64] = hex_decode(&self.sig).ok_or(ApprovalError::Malformed("sig"))?;
        if key_id(&pk) != s.approver_key_id {
            return Err(ApprovalError::KeyIdMismatch);
        }
        if !approvers.contains(&pk) {
            return Err(ApprovalError::UnknownApprover(s.approver_key_id.clone()));
        }
        let vk = VerifyingKey::from_bytes(&pk)
            .map_err(|_| ApprovalError::Malformed("approver_pubkey"))?;
        vk.verify_strict(&s.signing_bytes(), &Signature::from_bytes(&sig))
            .map_err(|_| ApprovalError::BadSignature)?;
        if s.subject != subject {
            return Err(ApprovalError::WrongSubject);
        }
        if s.object_digest != object_digest(object) {
            return Err(ApprovalError::WrongObject);
        }
        if s.decision != decision {
            return Err(ApprovalError::WrongDecision(s.decision.as_str()));
        }
        let issued = parse_ts(&s.issued_at, "issued_at")?;
        let expires = parse_ts(&s.expires_at, "expires_at")?;
        if expires - issued > Duration::seconds(MAX_APPROVAL_TTL_SECS) {
            return Err(ApprovalError::TooLong);
        }
        if now + Duration::seconds(MAX_SKEW_SECS) < issued || now >= expires {
            return Err(ApprovalError::Expired);
        }
        Ok(())
    }
}

/// The owner keys whose approvals this node accepts. Edited only by the
/// owner; never written by a bot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproverSet {
    /// Key id to public key (64 lowercase hex), with an optional label.
    #[serde(default)]
    pub approvers: BTreeMap<String, ApproverEntry>,
}

/// One owner key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproverEntry {
    /// Public key, 64 lowercase hex.
    pub pubkey: String,
    /// Label (`mathew-mac`, `mathew-phone`).
    #[serde(default)]
    pub label: String,
}

impl ApproverSet {
    /// A set holding `keys`.
    pub fn from_keys(keys: &[([u8; 32], &str)]) -> Self {
        let approvers = keys
            .iter()
            .map(|(pk, label)| {
                (
                    key_id(pk),
                    ApproverEntry {
                        pubkey: hex_encode(pk),
                        label: (*label).to_string(),
                    },
                )
            })
            .collect();
        Self { approvers }
    }

    /// True when `pk` is an approver key (by id and exact key).
    pub fn contains(&self, pk: &[u8; 32]) -> bool {
        self.approvers
            .get(&key_id(pk))
            .is_some_and(|e| e.pubkey == hex_encode(pk))
    }

    /// True when the set holds a key with this id.
    pub fn has_key_id(&self, id: &str) -> bool {
        self.approvers.contains_key(id)
    }

    /// No keys.
    pub fn is_empty(&self) -> bool {
        self.approvers.is_empty()
    }
}
