//! The TS-25 record envelope: thirteen fields, canonical-JSON digest without `digest` and
//! `signature`, Ed25519 signature over the 32 raw digest bytes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::Error;
use crate::keys::{HostKey, KeyRegistry, hex, unhex};

/// The previous-digest of the first record of a journal or progress store.
pub(crate) const GENESIS_DIGEST: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Record kind (TS-25).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// The change.
    Prepare,
    /// Names the prepare's id and digest.
    Commit,
    /// Only in the recovery-progress store (TS-26).
    RecoveryStage,
}

/// Why a record fails integrity (TS-17, TS-26).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Integrity {
    /// Not one JSON object with exactly the thirteen fields of the right types.
    Malformed,
    /// The stored line is not the canonical form of the record.
    NotCanonical,
    /// The digest does not match.
    DigestMismatch,
    /// No signature or an unparseable one.
    Unsigned,
    /// The signature does not verify under a trusted key.
    BadSignature,
}

/// One chain-journal or recovery-progress record (TS-25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// Envelope version, 1.
    pub version: u32,
    /// Durable record id (C1).
    pub id: String,
    /// Sequence, previous plus one.
    pub seq: u64,
    /// The previous record's digest.
    pub prev_digest: String,
    /// Prepare, commit or recovery-stage.
    pub kind: Kind,
    /// The writer's fencing token (TS-15).
    pub fencing_token: u64,
    /// Owner principal (D6).
    pub principal: String,
    /// Acting bot (D6).
    pub acting_bot: String,
    /// RFC 3339 UTC, whole seconds.
    pub made_at: String,
    /// Host signing key id.
    pub key_id: String,
    /// The change, or for a commit the prepare's id and digest.
    pub body: Value,
    /// SHA-256 hex of the digest input.
    pub digest: String,
    /// Ed25519 hex over the raw digest.
    pub signature: String,
}

impl Record {
    /// The canonical digest input: the record without `digest` and `signature`.
    ///
    /// # Errors
    ///
    /// Fails if the body has no canonical form.
    pub fn digest_input(&self) -> Result<String, Error> {
        let mut v = serde_json::to_value(self)?;
        if let Value::Object(m) = &mut v {
            m.remove("digest");
            m.remove("signature");
        }
        Ok(bot_proto::canonical::value_to_canonical(&v)?)
    }

    fn computed_digest(&self) -> Result<[u8; 32], Error> {
        Ok(Sha256::digest(self.digest_input()?.as_bytes()).into())
    }

    /// Sets `digest` and `signature` with `key` (whose id must already be in `key_id`).
    ///
    /// # Errors
    ///
    /// Fails if the body has no canonical form.
    pub fn seal(&mut self, key: &HostKey) -> Result<(), Error> {
        self.key_id = key.id().to_owned();
        let d = self.computed_digest()?;
        self.digest = hex(&d);
        self.signature = hex(&key.sign(&d));
        Ok(())
    }

    /// The stored line: canonical JSON of all thirteen fields and one line feed.
    ///
    /// # Errors
    ///
    /// Fails if the body has no canonical form.
    pub fn to_line(&self) -> Result<String, Error> {
        let mut s = bot_proto::canonical::to_canonical_string(self)?;
        s.push('\n');
        Ok(s)
    }

    /// Parses one stored line (without its line feed) and checks digest and signature.
    ///
    /// # Errors
    ///
    /// Returns the integrity failure.
    pub fn parse_checked(line: &str, registry: &KeyRegistry) -> Result<Self, Integrity> {
        let rec: Self = serde_json::from_str(line).map_err(|_| Integrity::Malformed)?;
        if rec
            .to_line()
            .map_err(|_| Integrity::Malformed)?
            .trim_end_matches('\n')
            != line
        {
            return Err(Integrity::NotCanonical);
        }
        rec.check(registry)?;
        Ok(rec)
    }

    /// Checks digest and signature.
    ///
    /// # Errors
    ///
    /// Returns the integrity failure.
    pub fn check(&self, registry: &KeyRegistry) -> Result<(), Integrity> {
        let d = self.computed_digest().map_err(|_| Integrity::Malformed)?;
        if unhex::<32>(&self.digest) != Some(d) {
            return Err(Integrity::DigestMismatch);
        }
        let Some(sig) = unhex::<64>(&self.signature) else {
            return Err(Integrity::Unsigned);
        };
        if registry.verify(&self.principal, &self.key_id, &d, &sig) {
            Ok(())
        } else {
            Err(Integrity::BadSignature)
        }
    }
}
