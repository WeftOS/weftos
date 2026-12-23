//! One gossiped rule record, its content id and its optional loosening claim.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::governance::{GovernanceBranch, GovernanceRule, GovernanceRuleType, RuleSeverity};

/// Domain tag hashed before a record to form its [`RecordId`].
const RECORD_DOMAIN: &[u8] = b"weftos.rule_record.v1\0";
/// Domain tag signed before a record that carries a [`LooseningClaim`].
pub const LOOSENING_DOMAIN: &[u8] = b"weftos.rule_loosening.v1\0";

/// SHA-256 over the canonical encoding of a [`VersionedRule`].
///
/// Covers every field except the signer and signature, so two signatures over
/// the same content name the same record.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecordId([u8; 32]);

impl fmt::Display for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecordId({self})")
    }
}

impl From<RecordId> for String {
    fn from(id: RecordId) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for RecordId {
    type Error = hex::FromHexError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        let mut id = [0u8; 32];
        hex::decode_to_slice(s, &mut id)?;
        Ok(Self(id))
    }
}

/// Signed statement that a record replaces others, which may loosen policy.
///
/// Honoured only when `signer` is in the receiver's
/// [`LooseningAuthority`](super::LooseningAuthority) and the signature verifies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LooseningClaim {
    /// Records of the same rule id that stop applying.
    pub supersedes: BTreeSet<RecordId>,
    /// Ed25519 public key (32 bytes).
    pub signer: Vec<u8>,
    /// Ed25519 signature (64 bytes) over [`VersionedRule::loosening_bytes`].
    pub signature: Vec<u8>,
}

/// One immutable authored state of a [`GovernanceRule`].
///
/// `version`, `updated_at_unix` and `origin_node` identify and describe the
/// record. They are unauthenticated on an unsigned record, so they never decide
/// which record applies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionedRule {
    /// Author's edit counter. Informational: a higher number wins nothing.
    pub version: u64,
    /// Unix seconds of the edit, as claimed by the author.
    pub updated_at_unix: u64,
    /// Node that claims to have authored this record.
    pub origin_node: String,
    /// Rule body.
    pub rule: GovernanceRule,
    /// Records this one replaces. `None` for ordinary, tighten-only records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loosening: Option<LooseningClaim>,
}

impl VersionedRule {
    /// Construct an unsigned version 1 of a rule.
    pub fn new(rule: GovernanceRule, origin_node: impl Into<String>, now_unix: u64) -> Self {
        Self {
            version: 1,
            updated_at_unix: now_unix,
            origin_node: origin_node.into(),
            rule,
            loosening: None,
        }
    }

    /// Content id of this record.
    pub fn record_id(&self) -> RecordId {
        let mut hash = Sha256::new();
        hash.update(RECORD_DOMAIN);
        hash.update(self.encode(self.loosening.as_ref().map(|c| &c.supersedes)));
        RecordId(hash.finalize().into())
    }

    /// The exact bytes an authorised key signs for this record to supersede
    /// `supersedes`: rule id, body, version, time, origin and that set.
    pub fn loosening_bytes(&self, supersedes: &BTreeSet<RecordId>) -> Vec<u8> {
        let mut out = LOOSENING_DOMAIN.to_vec();
        out.extend(self.encode(Some(supersedes)));
        out
    }

    /// Sign this record as a replacement for `supersedes`.
    #[cfg(any(feature = "exochain", feature = "mesh"))]
    pub fn superseding(
        mut self,
        supersedes: BTreeSet<RecordId>,
        key: &ed25519_dalek::SigningKey,
    ) -> Self {
        use ed25519_dalek::Signer;
        let signature = key.sign(&self.loosening_bytes(&supersedes));
        self.loosening = Some(LooseningClaim {
            supersedes,
            signer: key.verifying_key().to_bytes().to_vec(),
            signature: signature.to_bytes().to_vec(),
        });
        self
    }

    /// Canonical encoding. Injective and infallible: every variable part is
    /// length-prefixed, so there is no serializer error to paper over.
    fn encode(&self, supersedes: Option<&BTreeSet<RecordId>>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(self.version.to_le_bytes());
        out.extend(self.updated_at_unix.to_le_bytes());
        put_str(&mut out, &self.origin_node);
        encode_rule(&mut out, &self.rule);
        match supersedes {
            None => out.push(0),
            Some(ids) => {
                out.push(1);
                put_len(&mut out, ids.len());
                for id in ids {
                    out.extend(id.0);
                }
            }
        }
        out
    }
}

/// Append the canonical encoding of a rule body.
///
/// The destructuring has no `..` on purpose: a new [`GovernanceRule`] field
/// must be added here or the signature would not cover it.
pub(super) fn encode_rule(out: &mut Vec<u8>, rule: &GovernanceRule) {
    let GovernanceRule {
        id,
        description,
        branch,
        severity,
        active,
        reference_url,
        sop_category,
        rule_type,
        action_selector,
        tool_selector,
        force_on_match,
        principal_selector,
    } = rule;
    put_str(out, id);
    put_str(out, description);
    out.push(match branch {
        GovernanceBranch::Legislative => 0,
        GovernanceBranch::Executive => 1,
        GovernanceBranch::Judicial => 2,
    });
    out.push(match severity {
        RuleSeverity::Advisory => 0,
        RuleSeverity::Warning => 1,
        RuleSeverity::Blocking => 2,
        RuleSeverity::Critical => 3,
    });
    out.push(u8::from(*active));
    put_opt(out, reference_url.as_deref());
    put_opt(out, sop_category.as_deref());
    out.push(match rule_type {
        GovernanceRuleType::General => 0,
        GovernanceRuleType::BrowserPolicy => 1,
        GovernanceRuleType::BindingThread => 2,
    });
    put_opt(out, action_selector.as_deref());
    put_opt(out, tool_selector.as_deref());
    out.push(u8::from(*force_on_match));
    put_opt(out, principal_selector.as_deref());
}

fn put_len(out: &mut Vec<u8>, len: usize) {
    out.extend((len as u64).to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_len(out, s.len());
    out.extend(s.as_bytes());
}

fn put_opt(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => out.push(0),
        Some(s) => {
            out.push(1);
            put_str(out, s);
        }
    }
}
