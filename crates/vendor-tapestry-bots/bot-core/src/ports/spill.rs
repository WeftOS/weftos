//! The spill store port: large tool output written to the bot's tool-output directory.

use std::fmt;

use crate::redacted::Redacted;

/// A spill file name inside the bot's tool-output directory. It cannot name a path outside
/// that directory (TR-25): it has no separator, no `..`, no control character and is not
/// empty.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpillName(String);

/// A spill file name that would leave the tool-output directory.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid spill file name {0:?}")]
pub struct SpillNameError(pub String);

impl SpillName {
    /// Validates a file name.
    ///
    /// # Errors
    ///
    /// The name is empty, is `.` or `..`, or holds a path separator or a control character.
    pub fn try_new(name: &str) -> Result<Self, SpillNameError> {
        let bad = name.is_empty()
            || name == "."
            || name == ".."
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control);
        if bad {
            return Err(SpillNameError(name.to_owned()));
        }
        Ok(Self(name.to_owned()))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SpillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A written spill file, as the model is told about it (TR-17, TR-25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillRef {
    /// The path the model can read the file at.
    pub path: String,
    /// Bytes stored.
    pub bytes: u64,
}

/// The bot's tool-output directory (TR-17, TR-25). The spill decision, the cap and the
/// truncation disclosure are pure (`crate::spill`); only the write is here. The text is a
/// [`Redacted`]: it has passed every transformation and then the redactor (TR-26, SE-23), and
/// no other text can be written.
pub trait SpillStore {
    /// A write failure: the caller falls back to bounded inline text (TR-25).
    type Error: std::error::Error + Send + Sync + 'static;

    /// Writes `text` durably under `name`, replacing nothing: a name already used is an
    /// error.
    ///
    /// # Errors
    ///
    /// The file could not be created safely (write failure, disk pressure, name in use).
    fn write(&mut self, name: &SpillName, text: &Redacted) -> Result<SpillRef, Self::Error>;

    /// Removes every spill file of the conversation (explicit cleanup or removal with the
    /// conversation, TR-25).
    ///
    /// # Errors
    ///
    /// A file could not be removed.
    fn remove_all(&mut self) -> Result<(), Self::Error>;
}
