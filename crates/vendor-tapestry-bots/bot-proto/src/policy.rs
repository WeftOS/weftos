//! The v1 single-owner policy (owner decision 2026-12-09: multiplayer-ready, single-owner v1).
//!
//! Every record names a `principal` (the human it acts for) and an `actor_bot` (the bot acting).
//! The schema accepts any principal: a record naming a second person parses and round-trips.
//! v1 then refuses it here, with a typed error, so lifting the limit later is a policy change,
//! not a schema change.

use crate::error::ErrorCode;
use crate::ids::PrincipalId;

/// A record that names one or more principals.
pub trait Principals {
    /// Every principal the record names, with the field it sits in.
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)>;
}

/// A record was refused by the v1 single-owner policy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PolicyError {
    /// A principal other than the owner appeared.
    #[error("principal {principal} in `{field}` is not the owner; v1 admits only the owner")]
    ForeignPrincipal {
        /// The field that named it.
        field: &'static str,
        /// The principal that was refused.
        principal: PrincipalId,
    },
}

impl PolicyError {
    /// The wire code for this refusal.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            PolicyError::ForeignPrincipal { .. } => ErrorCode::PrincipalNotAdmitted,
        }
    }

    /// The field the refusal is about.
    #[must_use]
    pub const fn field(&self) -> &'static str {
        match self {
            PolicyError::ForeignPrincipal { field, .. } => field,
        }
    }
}

/// The v1 policy: the deployment has one owner and admits no other principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V1Policy {
    /// The only principal v1 admits.
    pub owner: PrincipalId,
}

impl V1Policy {
    /// A policy for `owner`.
    #[must_use]
    pub fn new(owner: PrincipalId) -> Self {
        Self { owner }
    }

    /// Admits `record` only if every principal it names is the owner.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::ForeignPrincipal`] for the first other principal found.
    pub fn check<T: Principals + ?Sized>(&self, record: &T) -> Result<(), PolicyError> {
        for (field, principal) in record.principals() {
            if *principal != self.owner {
                return Err(PolicyError::ForeignPrincipal {
                    field,
                    principal: principal.clone(),
                });
            }
        }
        Ok(())
    }
}
