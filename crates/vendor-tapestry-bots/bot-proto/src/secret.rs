//! Secrets the model never sees (spec 12): request data, the submit message and applier status.
//!
//! Rule SE-12: a secret value appears in no model context, log, transcript, telemetry, URL,
//! approval card, error message or tool result. In this schema a value exists in exactly one
//! type, [`SecretSubmit`], which redacts itself in `Debug` and has no reply that echoes it.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{CardId, ServerId, TimestampMs};
use crate::wire::{TooLong, check_chars};

/// Longest secret label, in characters (SE-9).
pub const SECRET_LABEL_MAX: usize = 120;
/// Longest secret description, in characters (SE-9).
pub const SECRET_DESCRIPTION_MAX: usize = 400;
/// Most secrets in one environment set (SE-5).
pub const ENV_SECRETS_MAX: usize = 100;
/// Largest single secret value, in bytes (SE-5).
pub const ENV_VALUE_MAX_BYTES: usize = 32 * 1024;
/// Largest combined size of an environment set, in bytes (SE-5).
pub const ENV_TOTAL_MAX_BYTES: usize = 96 * 1024;

/// Where a requested secret is delivered (SE-9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecretTarget {
    /// An environment variable inside the bot's computer.
    Env {
        /// The variable name.
        name: String,
    },
    /// A credential field of a connector's install variables (CN-10).
    ConnectorField {
        /// The connector.
        server: ServerId,
        /// The field.
        field: String,
    },
}

/// What a bot asks the owner for. Never holds a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRequestData {
    /// Short label, at most 120 characters.
    pub label: String,
    /// Longer description, at most 400 characters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Where the value goes.
    pub target: SecretTarget,
}

impl SecretRequestData {
    /// Checks the length limits.
    ///
    /// # Errors
    ///
    /// Returns [`TooLong`] for an oversized label or description.
    pub fn check(&self) -> Result<(), TooLong> {
        check_chars("label", &self.label, SECRET_LABEL_MAX)?;
        check_chars("description", &self.description, SECRET_DESCRIPTION_MAX)
    }
}

/// A secret value in transit from the owner's card to its destination.
///
/// `Debug` and `Display` print `[redacted]`. There is deliberately no accessor that returns a
/// `&str` to logging code; the host reads it with [`SecretValue::expose`] at the one place it
/// hands the value to the vault or applier.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretValue(String);

impl SecretValue {
    /// Wraps a value.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The raw value, for the destination only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// `mesh.bot.secret.submit` request: the owner answers a secret request card (SE-9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretSubmit {
    /// The secret request card being answered.
    pub card: CardId,
    /// The value; goes to the target only.
    pub value: SecretValue,
}

/// Reply to a submit. Carries no value; only the fixed acknowledgement that the value reached
/// its destination enters the conversation (SE-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretSubmitReply {
    /// The card that is now answered.
    pub card: CardId,
    /// Where the value went.
    pub target: SecretTarget,
    /// Whether the destination confirmed it in time.
    pub delivered: bool,
}

/// Status of the computer-environment applier (SE-7): names only, never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplierStatus {
    /// Names of the secrets in the desired set, sorted.
    pub names: Vec<String>,
    /// Whether the applied generation equals the desired one.
    pub in_sync: bool,
    /// When the last apply succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_applied_at: Option<TimestampMs>,
}

impl ApplierStatus {
    /// Builds a status from the names of a set; sorts and deduplicates them.
    #[must_use]
    pub fn from_names<'a>(
        names: impl IntoIterator<Item = &'a str>,
        in_sync: bool,
        last_applied_at: Option<TimestampMs>,
    ) -> Self {
        let mut names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        names.sort_unstable();
        names.dedup();
        Self {
            names,
            in_sync,
            last_applied_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_never_prints() {
        let v = SecretValue::new("canary-7f3a".to_owned());
        assert_eq!(format!("{v:?} {v}"), "[redacted] [redacted]");
        let submit = SecretSubmit {
            card: CardId::new("c1").expect("id"),
            value: v,
        };
        assert!(!format!("{submit:?}").contains("canary"));
    }
}
