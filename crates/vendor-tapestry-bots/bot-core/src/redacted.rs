//! Text that has been through the secret redactor (spec 12 SE-16, SE-22, TR-26).
//!
//! [`Redacted`] has a private field and no public constructor from a plain string. The only
//! ways to make one are [`Redacted::through`], which runs a [`Redact`] implementation over the
//! text, and [`Redacted::literal`], which accepts only a `&'static str` (program text, such as
//! a fixed owner notice, cannot hold a run-time secret). The spill port, the delivery port and
//! the other persistence points take `&Redacted`, so a path that skips the redactor does not
//! compile: the compiler enforces what TR-26 says in prose.
//!
//! ```compile_fail
//! // The field is private: raw text cannot be dressed up as redacted text.
//! let _ = bot_core::redacted::Redacted(String::from("raw"));
//! ```

use std::fmt;

use crate::prompt::{Redact, RedactFailed};

/// Text that passed the redactor, or fixed program text.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Redacted(String);

impl Redacted {
    /// Runs `redactor` over `text`. This is the one way to turn run-time text into a
    /// [`Redacted`].
    ///
    /// # Errors
    ///
    /// [`RedactFailed`] when the redactor could not run; the text must be withheld.
    pub fn through(redactor: &impl Redact, text: &str) -> Result<Self, RedactFailed> {
        redactor.redact(text).map(Self)
    }

    /// Fixed program text. Only a `&'static str` is accepted: a literal in the source cannot
    /// carry a secret that was registered while the program ran.
    #[must_use]
    pub fn literal(text: &'static str) -> Self {
        Self(text.to_owned())
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The text's length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The first `end` bytes (`end` on a character boundary). A prefix of redacted text is
    /// redacted text: removing bytes cannot add a secret.
    pub(crate) fn prefix(&self, end: usize) -> Self {
        Self(self.0[..end].to_owned())
    }
}

impl AsRef<str> for Redacted {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Redacted({:?})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mask(&'static str);

    impl Redact for Mask {
        fn redact(&self, text: &str) -> Result<String, RedactFailed> {
            Ok(text.replace(self.0, "[redacted]"))
        }
    }

    struct Down;

    impl Redact for Down {
        fn redact(&self, _: &str) -> Result<String, RedactFailed> {
            Err(RedactFailed)
        }
    }

    #[test]
    fn through_runs_the_redactor_and_a_failure_yields_nothing() {
        let r = Redacted::through(&Mask("sk-1"), "key sk-1 end").expect("redacts");
        assert_eq!(r.as_str(), "key [redacted] end");
        assert!(Redacted::through(&Down, "anything").is_err());
        assert_eq!(Redacted::literal("fixed").len(), 5);
    }
}
