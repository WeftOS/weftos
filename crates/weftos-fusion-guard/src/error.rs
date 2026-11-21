//! Errors for the fusion guard.

use thiserror::Error;

/// A rejected guard parameter or input.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GuardError {
    /// A configuration value is out of range.
    #[error("invalid {field}: {reason}")]
    InvalidParameter {
        /// Which field.
        field: &'static str,
        /// Why.
        reason: String,
    },
}

/// Result alias for guard operations.
pub type Result<T> = core::result::Result<T, GuardError>;
