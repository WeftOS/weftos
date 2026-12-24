//! Proof attestations: a chain record of what was proved about which source
//! (ADR-136).
//!
//! An attestation is **evidence**. Nothing reads it to decide anything, and
//! this module does not re-check a proof. It only refuses a record that could
//! not inform a later reader: an axiom outside the permitted set, a rejecting
//! checker, no accepting checker, or a hash that is not a hash.

use serde::{Deserialize, Serialize};

use crate::chain::{ChainEvent, ChainManager};

/// Chain source of an attestation. Kernel-reserved
/// ([`crate::chain::KERNEL_SOURCES`]), so only `chain.attest` writes it.
pub const SOURCE: &str = "formal";
/// Chain kind of an attestation.
pub const KIND: &str = "lean.proof.attested";
/// The payload version written and accepted.
pub const SCHEMA: u32 = 1;
/// The axioms a proof may rest on.
pub const PERMITTED_AXIOMS: [&str; 3] = ["propext", "Quot.sound", "Classical.choice"];

const MAX_FILES: usize = 512;
const MAX_THEOREMS: usize = 4096;
const MAX_CHECKERS: usize = 16;
const MAX_TEXT: usize = 256;

/// What was proved, about which files, and who checked it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofAttestation {
    /// Payload version, [`SCHEMA`].
    pub schema: u32,
    /// Git commit the hashed files were read from.
    pub commit: String,
    /// The Rust files the specification models.
    pub subject: Vec<HashedFile>,
    /// The specification's own sources.
    pub spec: Vec<HashedFile>,
    /// Names of the theorems that were checked.
    pub theorems: Vec<String>,
    /// Axioms the theorems rest on.
    pub axioms: Vec<String>,
    /// Lean toolchain that built the proofs.
    pub lean: String,
    /// One entry per proof checker that ran.
    pub checkers: Vec<CheckerVerdict>,
}

/// A repository file and the SHA-256 of its contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HashedFile {
    /// Path relative to the repository root.
    pub path: String,
    /// SHA-256, 64 lowercase hex characters.
    pub sha256: String,
}

/// What one proof checker said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckerVerdict {
    /// Checker name, for example `lean-kernel`.
    pub checker: String,
    /// Checker version.
    pub version: String,
    /// Its answer.
    pub result: CheckResult,
}

/// A checker's answer. `Declined` is not `Accepted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum CheckResult {
    /// The checker accepted every declaration.
    Accepted,
    /// The checker rejected one.
    Rejected,
    /// The checker did not finish or does not support the input.
    Declined,
}

/// Why an attestation was not recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AttestationError {
    /// The payload version is not [`SCHEMA`].
    #[error("unsupported attestation schema {0}")]
    Schema(u32),
    /// A list that must have entries is empty.
    #[error("'{0}' is empty")]
    Empty(&'static str),
    /// A list or a string is over its bound.
    #[error("'{0}' is too large")]
    TooLarge(&'static str),
    /// A commit or file hash is not lowercase hex of the right length.
    #[error("'{0}' is not a lowercase hex digest")]
    NotADigest(&'static str),
    /// A file path is absolute or leaves the repository.
    #[error("file path '{0}' is not a path inside the repository")]
    Path(String),
    /// An axiom outside [`PERMITTED_AXIOMS`].
    #[error("axiom '{0}' is not permitted")]
    Axiom(String),
    /// A checker rejected the proofs.
    #[error("checker '{0}' rejected the proofs")]
    Rejected(String),
    /// No checker accepted the proofs.
    #[error("no checker accepted the proofs")]
    NoneAccepted,
    /// The record could not be encoded for the chain.
    #[error("cannot encode the attestation: {0}")]
    Encode(String),
}

impl ProofAttestation {
    /// Check that this record is fit to be written.
    ///
    /// # Errors
    ///
    /// The first [`AttestationError`] that applies.
    pub fn validate(&self) -> Result<(), AttestationError> {
        if self.schema != SCHEMA {
            return Err(AttestationError::Schema(self.schema));
        }
        if !is_hex(&self.commit, 40) && !is_hex(&self.commit, 64) {
            return Err(AttestationError::NotADigest("commit"));
        }
        check_files("subject", &self.subject)?;
        check_files("spec", &self.spec)?;
        check_count("theorems", self.theorems.len(), MAX_THEOREMS)?;
        for theorem in &self.theorems {
            check_text("theorems", theorem)?;
        }
        if let Some(axiom) = self
            .axioms
            .iter()
            .find(|a| !PERMITTED_AXIOMS.contains(&a.as_str()))
        {
            return Err(AttestationError::Axiom(
                axiom.chars().take(MAX_TEXT).collect(),
            ));
        }
        if self.axioms.len() > PERMITTED_AXIOMS.len() {
            return Err(AttestationError::TooLarge("axioms"));
        }
        check_text("lean", &self.lean)?;
        check_count("checkers", self.checkers.len(), MAX_CHECKERS)?;
        for verdict in &self.checkers {
            check_text("checker", &verdict.checker)?;
            check_text("version", &verdict.version)?;
        }
        if let Some(v) = self
            .checkers
            .iter()
            .find(|v| v.result == CheckResult::Rejected)
        {
            return Err(AttestationError::Rejected(v.checker.clone()));
        }
        if !self
            .checkers
            .iter()
            .any(|v| v.result == CheckResult::Accepted)
        {
            return Err(AttestationError::NoneAccepted);
        }
        Ok(())
    }

    /// Validate and append to `chain`. The caller confirms the event is on
    /// disk before reporting it.
    ///
    /// # Errors
    ///
    /// As [`ProofAttestation::validate`]; nothing is appended on an error.
    pub fn record(&self, chain: &ChainManager) -> Result<ChainEvent, AttestationError> {
        self.validate()?;
        let payload =
            serde_json::to_value(self).map_err(|e| AttestationError::Encode(e.to_string()))?;
        Ok(chain.append(SOURCE, KIND, Some(payload)))
    }
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_count(field: &'static str, len: usize, max: usize) -> Result<(), AttestationError> {
    match len {
        0 => Err(AttestationError::Empty(field)),
        n if n > max => Err(AttestationError::TooLarge(field)),
        _ => Ok(()),
    }
}

fn check_text(field: &'static str, s: &str) -> Result<(), AttestationError> {
    check_count(field, s.len(), MAX_TEXT)
}

fn check_files(field: &'static str, files: &[HashedFile]) -> Result<(), AttestationError> {
    check_count(field, files.len(), MAX_FILES)?;
    for file in files {
        check_text(field, &file.path)?;
        let inside = !file.path.starts_with('/')
            && !file.path.contains('\\')
            && file
                .path
                .split('/')
                .all(|part| !matches!(part, "" | "." | ".."));
        if !inside {
            return Err(AttestationError::Path(file.path.clone()));
        }
        if !is_hex(&file.sha256, 64) {
            return Err(AttestationError::NotADigest(field));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "formal_attestation_tests.rs"]
mod tests;
