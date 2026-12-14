//! Redaction edits and the corrected-form builder of CN-20 (round 10b), with the CT-29
//! tie-break.

use serde::{Deserialize, Serialize};

/// The placeholder kind of an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceholderKind {
    /// A sign-in code (the GW-13 placeholder).
    Code,
    /// A state value (the redactor's kind).
    State,
    /// A known secret value (spec 12).
    Secret,
}

impl PlaceholderKind {
    /// The text that replaces a span of this kind.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Code => "[sign-in code removed]",
            Self::State => "[sign-in state removed]",
            Self::Secret => "[secret removed]",
        }
    }
}

/// One redaction edit: a span of one field of the original entry, as byte offset and length,
/// and the placeholder kind. It holds no text and no value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Edit {
    /// The field's path in the original entry.
    pub field: String,
    /// Byte offset in the field.
    pub offset: u64,
    /// Byte length.
    pub len: u64,
    /// The placeholder kind.
    pub placeholder: PlaceholderKind,
    /// The registration that produced it.
    pub registration: String,
}

/// Builds the corrected form of one field: merges overlapping or adjacent spans and replaces
/// each merged span once with the placeholder of its earliest-starting edit; at the same start
/// byte the longer span wins, then the lower registration id (CT-29).
///
/// Returns `None` when a span lies outside the field or splits a UTF-8 character, which the
/// caller treats as redaction-failed (withheld).
#[must_use]
pub fn apply_edits(original: &[u8], edits: &[&Edit]) -> Option<String> {
    let mut sorted: Vec<&Edit> = edits.to_vec();
    sorted.sort_by(|a, b| {
        a.offset
            .cmp(&b.offset)
            .then(b.len.cmp(&a.len))
            .then(a.registration.cmp(&b.registration))
    });
    let mut merged: Vec<(usize, usize, PlaceholderKind)> = Vec::new();
    for e in sorted {
        let start = usize::try_from(e.offset).ok()?;
        let end = start.checked_add(usize::try_from(e.len).ok()?)?;
        if end > original.len() {
            return None;
        }
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end, e.placeholder)),
        }
    }
    let mut out = Vec::with_capacity(original.len());
    let mut at = 0;
    for (s, e, kind) in merged {
        out.extend_from_slice(original.get(at..s)?);
        out.extend_from_slice(kind.text().as_bytes());
        at = e;
    }
    out.extend_from_slice(original.get(at..)?);
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(offset: u64, len: u64, placeholder: PlaceholderKind, reg: &str) -> Edit {
        Edit {
            field: "text".into(),
            offset,
            len,
            placeholder,
            registration: reg.into(),
        }
    }

    #[test]
    fn ct_29_same_start_longer_span_wins_then_lower_registration() {
        let text = b"xx STATEABCODE yy";
        let state = edit(3, 11, PlaceholderKind::State, "reg-1");
        let code = edit(3, 6, PlaceholderKind::Code, "reg-2");
        let got = apply_edits(text, &[&code, &state]).expect("applies");
        assert_eq!(got, "xx [sign-in state removed] yy");
        let a = edit(3, 6, PlaceholderKind::Code, "reg-2");
        let b = edit(3, 6, PlaceholderKind::State, "reg-1");
        assert_eq!(
            apply_edits(text, &[&a, &b]).expect("applies"),
            "xx [sign-in state removed]BCODE yy"
        );
    }

    #[test]
    fn adjacent_spans_merge_and_bad_spans_fail() {
        let a = edit(0, 2, PlaceholderKind::Code, "r1");
        let b = edit(2, 2, PlaceholderKind::State, "r2");
        assert_eq!(
            apply_edits(b"abcdef", &[&b, &a]).expect("applies"),
            "[sign-in code removed]ef"
        );
        let out = edit(4, 9, PlaceholderKind::Code, "r1");
        assert!(apply_edits(b"abcdef", &[&out]).is_none());
    }
}
