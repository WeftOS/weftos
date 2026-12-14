//! Spill decisions for large tool output (TR-17, TR-25): threshold, file cap, line-boundary
//! truncation, the inline fallback bound and the disclosure the model gets. Node N04 (lane A).
//!
//! The text handed in is a [`Redacted`]: it has passed every transformation and the redactor
//! (TR-26, SE-23), and the type says so. The only write goes through the [`SpillStore`] port,
//! which accepts nothing else.

use std::fmt;

use crate::ports::{SpillName, SpillStore};
use crate::redacted::Redacted;

/// Whether spilling is switched on (TR-17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Spilling {
    /// On.
    #[default]
    On,
    /// Off: large output is returned inline, bounded.
    Off,
}

/// Spill bounds (TR-25, limits table; all tunable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpillConfig {
    /// Output over this many bytes is spilled; exactly this many is inline (32 KiB).
    pub threshold: usize,
    /// A spill file holds at most this many bytes (1,000,000).
    pub file_cap: usize,
    /// Inline fallback bound in bytes (16 KiB).
    pub inline_bound: usize,
    /// The switch.
    pub spilling: Spilling,
}

impl Default for SpillConfig {
    fn default() -> Self {
        Self {
            threshold: 32 * 1024,
            file_cap: 1_000_000,
            inline_bound: 16 * 1024,
            spilling: Spilling::On,
        }
    }
}

/// The line count of TR-25: newline characters, plus one if the text does not end in one.
#[must_use]
pub fn line_count(text: &str) -> usize {
    let newlines = text.bytes().filter(|b| *b == b'\n').count();
    if text.ends_with('\n') {
        newlines
    } else {
        newlines + 1
    }
}

/// The longest prefix of `text` of at most `cap` bytes that ends on a line boundary (after a
/// newline). When no newline falls inside the cap, the prefix ends on the last character
/// boundary at or under the cap.
#[must_use]
pub fn truncate_on_line(text: &str, cap: usize) -> &str {
    if text.len() <= cap {
        return text;
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    match head.rfind('\n') {
        Some(nl) => &text[..=nl],
        None => head,
    }
}

/// What the model is told about output that was spilled or truncated (TR-17, TR-25).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disclosure {
    /// Where the spill file is, when one was written.
    pub path: Option<String>,
    /// Bytes stored (in the file, or inline).
    pub stored_bytes: usize,
    /// Bytes of the original output.
    pub total_bytes: usize,
    /// Line count of the stored text.
    pub lines: usize,
    /// Whether the stored text is shorter than the original.
    pub truncated: bool,
}

impl fmt::Display for Disclosure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "Output saved to {path}: ")?;
        } else {
            f.write_str("Output shown inline: ")?;
        }
        write!(
            f,
            "{} bytes stored, {} lines, original {} bytes",
            self.stored_bytes, self.lines, self.total_bytes
        )?;
        if self.truncated {
            f.write_str("; the output was truncated")?;
        }
        Ok(())
    }
}

/// The tool result the model gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpillOutcome {
    /// At or under the threshold: the text, inline and untouched.
    Inline(String),
    /// Spilled to a file; the model gets the disclosure only.
    Spilled(Disclosure),
    /// Spilling off or failed: bounded inline text with the disclosure.
    Bounded {
        /// The bounded text.
        text: String,
        /// The disclosure.
        disclosure: Disclosure,
    },
}

impl SpillOutcome {
    /// The text handed to the model.
    #[must_use]
    pub fn model_text(&self) -> String {
        match self {
            SpillOutcome::Inline(text) => text.clone(),
            SpillOutcome::Spilled(d) => d.to_string(),
            SpillOutcome::Bounded { text, disclosure } => format!("{text}\n[{disclosure}]"),
        }
    }
}

/// Decides and performs the spill of redacted tool output (TR-25). `name` is the spill file's
/// name; `None` (or a name the store rejects) means the file cannot be created safely and the
/// bounded inline fallback applies.
pub fn spill<S: SpillStore>(
    redacted: &Redacted,
    name: Option<&SpillName>,
    config: &SpillConfig,
    store: &mut S,
) -> SpillOutcome {
    if redacted.len() <= config.threshold {
        return SpillOutcome::Inline(redacted.as_str().to_owned());
    }
    if config.spilling == Spilling::On
        && let Some(name) = name
    {
        let stored = redacted.prefix(truncate_on_line(redacted.as_str(), config.file_cap).len());
        if let Ok(written) = store.write(name, &stored) {
            return SpillOutcome::Spilled(Disclosure {
                path: Some(written.path),
                stored_bytes: stored.len(),
                total_bytes: redacted.len(),
                lines: line_count(stored.as_str()),
                truncated: stored.len() < redacted.len(),
            });
        }
    }
    bounded(redacted, config)
}

fn bounded(redacted: &Redacted, config: &SpillConfig) -> SpillOutcome {
    let text = truncate_on_line(redacted.as_str(), config.inline_bound);
    SpillOutcome::Bounded {
        text: text.to_owned(),
        disclosure: Disclosure {
            path: None,
            stored_bytes: text.len(),
            total_bytes: redacted.len(),
            lines: line_count(text),
            truncated: text.len() < redacted.len(),
        },
    }
}
