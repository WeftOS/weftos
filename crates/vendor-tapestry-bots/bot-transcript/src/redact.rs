//! Redaction on every persistence path of this crate (TS-19, TS-12). Node N13.
//!
//! The secret redactor (spec 12 SE-16) runs before every write this crate makes: entries,
//! updates, state pointers, checkpoints and card outcomes go through [`Redacting`], a journal
//! wrapper; exports and projection rows that leave the host go through [`outbound_row`] and
//! [`export`]. A failing redactor fails the write and nothing is appended (fail closed).
//!
//! Runner changes (`JournalChange`) are typed records of ids, digests and codes with no free
//! text field, so they pass unchanged.

use std::collections::BTreeMap;

use bot_core::ports::{
    Appended, Committed, EntryRead, EntryWrite, Gate, GateOutcome, Journal, JournalWrite,
};
use bot_core::prompt::{Redact, RedactFailed};
use bot_proto::ids::{EntryId, Generation, OperationId, Seq};

use bot_journal::StoreRedactor;

use crate::adapter::StoreJournal;
use crate::projection::{RESERVED_PREFIX, Row};
use crate::transcript::Copy;

/// The redactor failed: the write it guarded does not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("redaction failed for field `{field}`")]
pub struct RedactError {
    /// The field that could not be redacted.
    pub field: String,
}

/// The secret redactor (spec 12 SE-16) as this crate uses it.
pub trait Redactor {
    /// Redacts one field's text.
    ///
    /// # Errors
    ///
    /// [`RedactError`] when the text cannot be redacted; the caller must not persist it.
    fn redact(&self, field: &str, text: &str) -> Result<String, RedactError>;

    /// Redacts every field of a map; reserved fields (ids, revisions, flags) included.
    ///
    /// # Errors
    ///
    /// The first field that cannot be redacted.
    fn redact_fields(
        &self,
        fields: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, RedactError> {
        fields
            .iter()
            .map(|(k, v)| Ok((k.clone(), self.redact(k, v)?)))
            .collect()
    }
}

/// The journal's own redactor: the store's sealed set (registered values).
impl Redactor for StoreJournal {
    fn redact(&self, field: &str, text: &str) -> Result<String, RedactError> {
        self.store().redact(field, text).map_err(|_| RedactError {
            field: field.to_owned(),
        })
    }
}

/// A redactor over a fixed list of secrets, each replaced by a placeholder. For hosts without
/// a store-backed sealed set, and for tests. Its `Debug` output shows the count only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretList {
    /// Longest first, so a secret that contains another is replaced whole.
    secrets: Vec<String>,
}

impl std::fmt::Debug for SecretList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretList")
            .field(
                "secrets",
                &format_args!("<{} redacted>", self.secrets.len()),
            )
            .finish()
    }
}

/// The placeholder [`SecretList`] writes in place of a secret.
pub const PLACEHOLDER: &str = "[redacted]";

impl SecretList {
    /// A redactor for `secrets`; empty strings and duplicates are ignored.
    #[must_use]
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut secrets: Vec<String> = secrets.into_iter().filter(|s| !s.is_empty()).collect();
        // Longest first: with "abc" and "abcdef", replacing "abc" first would leave "def".
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        Self { secrets }
    }
}

impl Redactor for SecretList {
    fn redact(&self, _field: &str, text: &str) -> Result<String, RedactError> {
        Ok(self.replace_all(text))
    }
}

/// The text with each secret, in the bytes as given and in their percent-decoded form (the
/// same two views the store's sealed set scans), replaced by [`PLACEHOLDER`]. Matching spans
/// that overlap or touch become one placeholder.
impl SecretList {
    fn replace_all(&self, text: &str) -> String {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let bytes = text.as_bytes();
        let decoded = percent_decode(bytes);
        for secret in &self.secrets {
            let needle = secret.as_bytes();
            for (start, _) in text.match_indices(secret.as_str()) {
                spans.push((start, start + needle.len()));
            }
            if let Some((dec, map)) = &decoded {
                let mut from = 0;
                while let Some(i) = find(&dec[from..], needle) {
                    let at = from + i;
                    spans.push((map[at].0, map[at + needle.len() - 1].1));
                    from = at + 1;
                }
            }
        }
        spans.sort_unstable();
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        let mut iter = spans.into_iter().peekable();
        while let Some((start, mut end)) = iter.next() {
            while let Some(&(next, next_end)) = iter.peek() {
                if next > end {
                    break;
                }
                end = end.max(next_end);
                iter.next();
            }
            if start < done || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            out.push_str(&text[done..start]);
            out.push_str(PLACEHOLDER);
            done = end;
        }
        out.push_str(&text[done..]);
        out
    }
}

/// Percent-decodes `bytes`, keeping for each decoded byte the span of original bytes it came
/// from. `None` when nothing was encoded.
/// Decoded bytes, and for each the span of original bytes it came from.
type Decoded = (Vec<u8>, Vec<(usize, usize)>);

fn percent_decode(bytes: &[u8]) -> Option<Decoded> {
    fn hexval(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut map = Vec::with_capacity(bytes.len());
    let mut any = false;
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| Some(hexval(*bytes.get(i + 1)?)? * 16 + hexval(*bytes.get(i + 2)?)?))
            .flatten();
        if let Some(b) = decoded {
            out.push(b);
            map.push((i, i + 3));
            i += 3;
            any = true;
        } else {
            out.push(bytes[i]);
            map.push((i, i + 1));
            i += 1;
        }
    }
    any.then_some((out, map))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Redact for SecretList {
    fn redact(&self, text: &str) -> Result<String, RedactFailed> {
        Ok(self.replace_all(text))
    }
}

/// The store's redactor (the owner's sealed set) as the host uses it: one handle, cloned into
/// every path that persists or publishes text. It implements both this crate's
/// [`Redactor`] (fields) and the core's [`Redact`] (text, as field `text`), so
/// [`bot_core::redacted::Redacted::through`] accepts it.
#[derive(Debug, Clone)]
pub struct HostRedactor(StoreRedactor);

impl HostRedactor {
    /// Wraps the store's redactor handle.
    #[must_use]
    pub fn new(inner: StoreRedactor) -> Self {
        Self(inner)
    }
}

impl Redactor for HostRedactor {
    fn redact(&self, field: &str, text: &str) -> Result<String, RedactError> {
        self.0.redact(field, text).map_err(|_| RedactError {
            field: field.to_owned(),
        })
    }
}

impl Redact for HostRedactor {
    fn redact(&self, text: &str) -> Result<String, RedactFailed> {
        self.0.redact("text", text).map_err(|_| RedactFailed)
    }
}

/// A journal failure, or a refused write because redaction failed.
#[derive(Debug, thiserror::Error)]
pub enum RedactingError<E: std::error::Error + 'static> {
    /// The journal failed.
    #[error("journal failed")]
    Journal(#[source] E),
    /// Redaction failed; nothing was written.
    #[error(transparent)]
    Redaction(#[from] RedactError),
}

/// A journal whose every append is redacted first (TS-19). Reads pass through.
#[derive(Debug)]
pub struct Redacting<J, R> {
    inner: J,
    redactor: R,
}

impl<J, R> Redacting<J, R> {
    /// Wraps `inner` with `redactor`.
    pub fn new(inner: J, redactor: R) -> Self {
        Self { inner, redactor }
    }

    /// The wrapped journal.
    pub fn inner(&self) -> &J {
        &self.inner
    }

    /// The redactor.
    pub fn redactor(&self) -> &R {
        &self.redactor
    }

    /// Gives the wrapped journal back.
    pub fn into_inner(self) -> J {
        self.inner
    }
}

impl<J: Journal, R: Redactor> Redacting<J, R> {
    fn clean(&self, write: &JournalWrite) -> Result<JournalWrite, RedactError> {
        Ok(match write {
            JournalWrite::Entry(e) => JournalWrite::Entry(EntryWrite {
                fields: self.redactor.redact_fields(&e.fields)?,
                ..e.clone()
            }),
            JournalWrite::Change(c) => JournalWrite::Change(c.clone()),
        })
    }
}

impl<J: Journal, R: Redactor> Journal for Redacting<J, R> {
    type Error = RedactingError<J::Error>;

    fn append(&mut self, write: &JournalWrite) -> Result<Appended, Self::Error> {
        let clean = self.clean(write)?;
        self.inner.append(&clean).map_err(RedactingError::Journal)
    }

    fn append_gated(
        &mut self,
        gate: &Gate,
        write: &JournalWrite,
    ) -> Result<GateOutcome, Self::Error> {
        let clean = self.clean(write)?;
        self.inner
            .append_gated(gate, &clean)
            .map_err(RedactingError::Journal)
    }

    fn generation(&self, pointer: &str) -> Result<Generation, Self::Error> {
        self.inner
            .generation(pointer)
            .map_err(RedactingError::Journal)
    }

    fn lookup_op(&self, op: &OperationId) -> Result<Option<Committed>, Self::Error> {
        self.inner.lookup_op(op).map_err(RedactingError::Journal)
    }

    fn read_entry(&self, entry: &EntryId) -> Result<Option<EntryRead>, Self::Error> {
        self.inner
            .read_entry(entry)
            .map_err(RedactingError::Journal)
    }

    fn since(&self, after: Seq) -> Result<Vec<Committed>, Self::Error> {
        self.inner.since(after).map_err(RedactingError::Journal)
    }

    fn watermark(&self) -> Seq {
        self.inner.watermark()
    }
}

/// A projection row prepared to leave the host (an event, a page, a snapshot): its content
/// passes the redactor last (TS-19 projections, SE-23).
///
/// # Errors
///
/// [`RedactError`]: the row must not be sent.
pub fn outbound_row(row: &Row, redactor: &impl Redactor) -> Result<Row, RedactError> {
    let fields = row
        .fields
        .iter()
        .filter(|(k, _)| !k.starts_with(RESERVED_PREFIX))
        .map(|(k, v)| Ok((k.clone(), redactor.redact(k, v)?)))
        .collect::<Result<_, RedactError>>()?;
    Ok(Row {
        fields,
        ..row.clone()
    })
}

/// An export of a consistent copy (TS-8, TS-19 exports): every entry field passes the
/// redactor, so an export never holds a secret even from a journal written before the secret
/// was registered.
///
/// # Errors
///
/// [`RedactError`]: nothing is exported.
pub fn export(copy: &Copy, redactor: &impl Redactor) -> Result<Copy, RedactError> {
    let records = copy
        .records
        .iter()
        .map(|c| {
            let write = match &c.write {
                JournalWrite::Entry(e) => JournalWrite::Entry(EntryWrite {
                    fields: redactor.redact_fields(&e.fields)?,
                    ..e.clone()
                }),
                JournalWrite::Change(ch) => JournalWrite::Change(ch.clone()),
            };
            Ok(Committed { write, ..c.clone() })
        })
        .collect::<Result<_, RedactError>>()?;
    Ok(Copy {
        through: copy.through,
        records,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_does_not_print_secrets() {
        let list = SecretList::new(["CANARY-SECRET-1".to_owned()]);
        let shown = format!("{list:?}");
        assert!(!shown.contains("CANARY"), "{shown}");
    }

    #[test]
    fn overlapping_secrets_redact_the_longest_first() {
        let list = SecretList::new(["abc".to_owned(), "abcdef".to_owned()]);
        let out = Redactor::redact(&list, "text", "x abcdef y").expect("redacts");
        assert_eq!(out, format!("x {PLACEHOLDER} y"));
    }

    #[test]
    fn a_percent_encoded_secret_is_redacted_like_the_sealed_set_does() {
        let list = SecretList::new(["Zk4 Qm8&Rt2".to_owned()]);
        for text in [
            "q=Zk4%20Qm8%26Rt2&x=1",
            "q=Zk4 Qm8%26Rt2",
            "q=%5ak4%20Qm8&Rt2",
            "q=Zk4 Qm8&Rt2",
        ] {
            let out = Redactor::redact(&list, "text", text).expect("redacts");
            assert!(
                !out.contains("Rt2") && !out.contains("%26Rt"),
                "{text}: {out}"
            );
            assert!(out.contains(PLACEHOLDER), "{text}: {out}");
        }
        // Text without the secret is left alone, even when it holds percent escapes.
        let clean = "q=100%25 sure%20thing";
        assert_eq!(
            Redactor::redact(&list, "text", clean).expect("redacts"),
            clean
        );
    }
}
