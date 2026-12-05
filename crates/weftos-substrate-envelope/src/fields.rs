//! The signed fields of an envelope and their v1 signing-bytes encoding.

use core::fmt;
use core::str;

use crate::id::EnvelopeId;

/// The first line of every v1 signing-bytes string.
///
/// Changing it, or any part of the framing below, is a v1 to v2 wire break:
/// every existing id and signature stops verifying.
pub const SIGNING_TAG: &[u8] = b"weftos.substrate.env.v1\n";

/// Length of an author id: a kernel node id, 32 lowercase hex characters
/// (`clawft-kernel` `node_id::is_node_id`).
pub const AUTHOR_ID_LEN: usize = 32;

/// Largest decimal rendering of a `u64` (`18446744073709551615`).
const MAX_DECIMAL_DIGITS: usize = 20;

/// The signature suite an envelope is signed under.
///
/// The suite is the second line of the signing bytes, so it is covered by
/// the id and by every signature: an envelope cannot be relabelled from one
/// suite to another (for example, a dual envelope stripped to its Ed25519
/// half) without changing its id and breaking its signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum EnvelopeSuite {
    /// Ed25519 only: the constrained edge form ([`crate::EdgeEnvelope`]).
    Ed25519,
    /// Ed25519 + ML-DSA-65: the dual form, signed with the context-bound
    /// v3 dual suite (`weftos_pq_sign::SigSuite::Ed25519MlDsa65V3Bound`).
    Ed25519MlDsa65V3,
}

impl EnvelopeSuite {
    /// The text written on the suite line.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::Ed25519MlDsa65V3 => "ed25519+ml-dsa-65.v3",
        }
    }

    fn from_line(line: &[u8]) -> Option<Self> {
        match line {
            b"ed25519" => Some(Self::Ed25519),
            b"ed25519+ml-dsa-65.v3" => Some(Self::Ed25519MlDsa65V3),
            _ => None,
        }
    }
}

impl fmt::Display for EnvelopeSuite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The substrate operation an envelope carries (the `StateDelta` verbs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum DeltaOp {
    /// Append a value to a list-shaped path.
    Append,
    /// Replace the value at a path.
    Replace,
    /// Remove the value at a path. Carries no value bytes.
    Remove,
}

impl DeltaOp {
    /// The lowercase name written on the op line (matches the
    /// `StateDelta` serde tag).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Replace => "replace",
            Self::Remove => "remove",
        }
    }

    fn from_line(line: &[u8]) -> Option<Self> {
        match line {
            b"append" => Some(Self::Append),
            b"replace" => Some(Self::Replace),
            b"remove" => Some(Self::Remove),
            _ => None,
        }
    }
}

impl fmt::Display for DeltaOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The author's ordering stamp: per-author `seq` and wall-clock `ts_ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Stamp {
    /// Per-author monotonic sequence number (replay high-water mark, E2).
    pub seq: u64,
    /// Author wall clock, milliseconds since the Unix epoch.
    pub ts_ms: u64,
}

/// A borrowed delta: op, path and the value's exact serialized bytes.
///
/// The value bytes are opaque and are signed exactly as sent (ADR-063
/// amendment 1); there is no canonicalisation. A remove carries no value,
/// which the constructors make unrepresentable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DeltaRef<'a> {
    op: DeltaOp,
    path: &'a str,
    value_bytes: &'a [u8],
}

impl<'a> DeltaRef<'a> {
    /// An append of `value_bytes` at `path`.
    pub const fn append(path: &'a str, value_bytes: &'a [u8]) -> Self {
        Self {
            op: DeltaOp::Append,
            path,
            value_bytes,
        }
    }

    /// A replace of the value at `path` with `value_bytes`.
    pub const fn replace(path: &'a str, value_bytes: &'a [u8]) -> Self {
        Self {
            op: DeltaOp::Replace,
            path,
            value_bytes,
        }
    }

    /// A remove of the value at `path`.
    pub const fn remove(path: &'a str) -> Self {
        Self {
            op: DeltaOp::Remove,
            path,
            value_bytes: &[],
        }
    }

    /// The operation.
    pub const fn op(&self) -> DeltaOp {
        self.op
    }

    /// The absolute topic-rooted path.
    pub const fn path(&self) -> &'a str {
        self.path
    }

    /// The value's serialized bytes, exactly as signed. Empty for a remove.
    pub const fn value_bytes(&self) -> &'a [u8] {
        self.value_bytes
    }
}

/// Which part of the signing bytes was malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Field {
    /// The `weftos.substrate.env.v1` tag line.
    Tag,
    /// The suite line.
    Suite,
    /// The author line.
    Author,
    /// The seq line.
    Seq,
    /// The ts_ms line.
    TsMs,
    /// The op line.
    Op,
    /// The length-prefixed path.
    Path,
    /// The length-prefixed value bytes.
    Value,
    /// Bytes after the value.
    Trailing,
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tag => "tag",
            Self::Suite => "suite",
            Self::Author => "author",
            Self::Seq => "seq",
            Self::TsMs => "ts_ms",
            Self::Op => "op",
            Self::Path => "path",
            Self::Value => "value",
            Self::Trailing => "trailing bytes",
        })
    }
}

/// Why envelope fields could not be built, encoded or parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldError {
    /// The author id is not a full node id (32 lowercase hex characters).
    InvalidAuthor,
    /// The caller's buffer cannot hold the signing bytes.
    BufferTooSmall {
        /// Bytes the signing bytes need.
        needed: usize,
        /// Bytes the buffer has.
        available: usize,
    },
    /// The signing bytes are malformed or non-canonical at this field.
    Malformed(Field),
    /// A remove op carries value bytes.
    RemoveWithValue,
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAuthor => {
                f.write_str("author id is not a 32-character lowercase hex node id")
            }
            Self::BufferTooSmall { needed, available } => {
                write!(
                    f,
                    "signing bytes need {needed} bytes, buffer has {available}"
                )
            }
            Self::Malformed(field) => write!(f, "malformed signing bytes at {field}"),
            Self::RemoveWithValue => f.write_str("remove op carries value bytes"),
        }
    }
}

impl core::error::Error for FieldError {}

/// The signed content of an envelope: author, stamp and delta.
///
/// The v1 signing bytes for a given [`EnvelopeSuite`] are, in order:
///
/// ```text
/// weftos.substrate.env.v1\n
/// {suite}\n
/// {author}\n
/// {seq}\n
/// {ts_ms}\n
/// {op}\n
/// {path_byte_len}:{path}{value_byte_len}:{value_bytes}
/// ```
///
/// Numbers are unsigned decimal with no sign and no leading zeros. The
/// author is a full kernel node id (32 lowercase hex characters), so it can
/// hold no newline or `/`; the path and value are length-prefixed, so
/// newlines, colons or digits inside them can never forge a field boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EnvelopeFields<'a> {
    author: &'a str,
    stamp: Stamp,
    delta: DeltaRef<'a>,
}

impl<'a> EnvelopeFields<'a> {
    /// Validate and bundle the fields.
    ///
    /// # Errors
    ///
    /// [`FieldError::InvalidAuthor`] unless `author` is exactly
    /// [`AUTHOR_ID_LEN`] lowercase hex characters. Short ids (such as the
    /// 24-bit `n-<blake3[0..3]>` form) are refused: they are cheap to
    /// collide.
    pub fn new(author: &'a str, stamp: Stamp, delta: DeltaRef<'a>) -> Result<Self, FieldError> {
        let is_node_id = author.len() == AUTHOR_ID_LEN
            && author
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !is_node_id {
            return Err(FieldError::InvalidAuthor);
        }
        Ok(Self {
            author,
            stamp,
            delta,
        })
    }

    /// The author's node id.
    pub const fn author(&self) -> &'a str {
        self.author
    }

    /// The author's seq and ts_ms.
    pub const fn stamp(&self) -> Stamp {
        self.stamp
    }

    /// The delta.
    pub const fn delta(&self) -> DeltaRef<'a> {
        self.delta
    }

    /// Length in bytes of the v1 signing bytes under `suite`.
    #[must_use]
    pub fn encoded_len(&self, suite: EnvelopeSuite) -> usize {
        let mut len = 0usize;
        self.emit(suite, |chunk| len = len.saturating_add(chunk.len()));
        len
    }

    /// Write the v1 signing bytes under `suite` into `buf` and return their
    /// length.
    ///
    /// # Errors
    ///
    /// [`FieldError::BufferTooSmall`] when `buf` is shorter than
    /// [`encoded_len`](Self::encoded_len); `buf` is left untouched.
    pub fn encode_into(&self, suite: EnvelopeSuite, buf: &mut [u8]) -> Result<usize, FieldError> {
        let needed = self.encoded_len(suite);
        let available = buf.len();
        let Some(out) = buf.get_mut(..needed) else {
            return Err(FieldError::BufferTooSmall { needed, available });
        };
        let mut pos = 0usize;
        self.emit(suite, |chunk| {
            // `out` is exactly `encoded_len` bytes, computed by this same emitter.
            out[pos..pos + chunk.len()].copy_from_slice(chunk);
            pos += chunk.len();
        });
        Ok(needed)
    }

    /// The v1 signing bytes under `suite` as an owned vector.
    #[cfg(feature = "alloc")]
    #[must_use]
    pub fn to_signing_bytes(&self, suite: EnvelopeSuite) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec::Vec::with_capacity(self.encoded_len(suite));
        self.emit(suite, |chunk| out.extend_from_slice(chunk));
        out
    }

    /// The envelope id under `suite`: BLAKE3 of the signing bytes, streamed
    /// with no buffer.
    #[must_use]
    pub fn id(&self, suite: EnvelopeSuite) -> EnvelopeId {
        let mut hasher = blake3::Hasher::new();
        self.emit(suite, |chunk| {
            hasher.update(chunk);
        });
        EnvelopeId::from_bytes(*hasher.finalize().as_bytes())
    }

    /// Parse v1 signing bytes, borrowing from `bytes`.
    ///
    /// Parsing is strict: the result re-encodes to exactly `bytes`. Leading
    /// zeros, a length prefix that disagrees with the bytes present, an
    /// unknown suite or op, a non-UTF-8 path and trailing bytes are all
    /// rejected.
    ///
    /// # Errors
    ///
    /// [`FieldError::Malformed`] naming the first bad field,
    /// [`FieldError::InvalidAuthor`] or [`FieldError::RemoveWithValue`].
    pub fn parse(bytes: &'a [u8]) -> Result<(EnvelopeSuite, Self), FieldError> {
        let malformed = FieldError::Malformed;
        let rest = bytes
            .strip_prefix(SIGNING_TAG)
            .ok_or(malformed(Field::Tag))?;

        let (suite, rest) = take_line(rest).ok_or(malformed(Field::Suite))?;
        let suite = EnvelopeSuite::from_line(suite).ok_or(malformed(Field::Suite))?;

        let (author, rest) = take_line(rest).ok_or(malformed(Field::Author))?;
        let author = str::from_utf8(author).map_err(|_| FieldError::InvalidAuthor)?;

        let (seq, rest) = take_line(rest).ok_or(malformed(Field::Seq))?;
        let seq = parse_decimal(seq).ok_or(malformed(Field::Seq))?;

        let (ts_ms, rest) = take_line(rest).ok_or(malformed(Field::TsMs))?;
        let ts_ms = parse_decimal(ts_ms).ok_or(malformed(Field::TsMs))?;

        let (op, rest) = take_line(rest).ok_or(malformed(Field::Op))?;
        let op = DeltaOp::from_line(op).ok_or(malformed(Field::Op))?;

        let (path, rest) = take_length_prefixed(rest).ok_or(malformed(Field::Path))?;
        let path = str::from_utf8(path).map_err(|_| malformed(Field::Path))?;

        let (value_bytes, rest) = take_length_prefixed(rest).ok_or(malformed(Field::Value))?;
        if !rest.is_empty() {
            return Err(malformed(Field::Trailing));
        }

        let delta = match op {
            DeltaOp::Append => DeltaRef::append(path, value_bytes),
            DeltaOp::Replace => DeltaRef::replace(path, value_bytes),
            DeltaOp::Remove if value_bytes.is_empty() => DeltaRef::remove(path),
            DeltaOp::Remove => return Err(FieldError::RemoveWithValue),
        };
        Ok((suite, Self::new(author, Stamp { seq, ts_ms }, delta)?))
    }

    /// Feed the v1 signing bytes to `sink` in order. The single definition
    /// of the format: length, encoding and hashing all go through it.
    fn emit(&self, suite: EnvelopeSuite, mut sink: impl FnMut(&[u8])) {
        let mut digits = [0u8; MAX_DECIMAL_DIGITS];
        sink(SIGNING_TAG);
        sink(suite.as_str().as_bytes());
        sink(b"\n");
        sink(self.author.as_bytes());
        sink(b"\n");
        sink(render_decimal(self.stamp.seq, &mut digits));
        sink(b"\n");
        sink(render_decimal(self.stamp.ts_ms, &mut digits));
        sink(b"\n");
        sink(self.delta.op.as_str().as_bytes());
        sink(b"\n");
        for part in [self.delta.path.as_bytes(), self.delta.value_bytes] {
            sink(render_decimal(usize_to_u64(part.len()), &mut digits));
            sink(b":");
            sink(part);
        }
    }
}

/// `usize` is at most 64 bits on every Rust target, so this never truncates.
const fn usize_to_u64(n: usize) -> u64 {
    n as u64
}

/// Render `n` in decimal into the tail of `buf` and return that tail.
fn render_decimal(mut n: u64, buf: &mut [u8; MAX_DECIMAL_DIGITS]) -> &[u8] {
    let mut start = buf.len();
    loop {
        start -= 1;
        // `n % 10` is below 10, so the narrowing is lossless.
        buf[start] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    &buf[start..]
}

/// Parse a canonical unsigned decimal: digits only, no leading zero unless
/// the value is zero, no overflow.
fn parse_decimal(digits: &[u8]) -> Option<u64> {
    match digits {
        [] | [b'0', _, ..] => None,
        _ => digits.iter().try_fold(0u64, |acc, &d| {
            if !d.is_ascii_digit() {
                return None;
            }
            acc.checked_mul(10)?.checked_add(u64::from(d - b'0'))
        }),
    }
}

/// Split off one newline-terminated line (without the newline).
fn take_line(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = bytes.iter().position(|&b| b == b'\n')?;
    Some((&bytes[..end], &bytes[end + 1..]))
}

/// Split off one `{len}:{bytes}` item.
fn take_length_prefixed(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = bytes.iter().position(|&b| b == b':')?;
    let len = usize::try_from(parse_decimal(&bytes[..colon])?).ok()?;
    let body = &bytes[colon + 1..];
    if body.len() < len {
        return None;
    }
    Some(body.split_at(len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_round_trips_at_the_edges() {
        let mut buf = [0u8; MAX_DECIMAL_DIGITS];
        for n in [
            0,
            1,
            9,
            10,
            99,
            100,
            u64::from(u32::MAX),
            u64::MAX - 1,
            u64::MAX,
        ] {
            let text = render_decimal(n, &mut buf);
            assert_eq!(parse_decimal(text), Some(n), "n = {n}");
        }
    }

    #[test]
    fn decimal_rejects_non_canonical_forms() {
        for bad in [
            &b""[..],
            b"00",
            b"01",
            b"+1",
            b"-1",
            b" 1",
            b"1a",
            b"18446744073709551616",
        ] {
            assert_eq!(parse_decimal(bad), None, "input {bad:?}");
        }
    }

    #[test]
    fn length_prefix_lie_is_refused() {
        assert_eq!(take_length_prefixed(b"3:ab"), None);
        assert_eq!(take_length_prefixed(b"2:ab"), Some((&b"ab"[..], &b""[..])));
        assert_eq!(take_length_prefixed(b"2ab"), None);
    }
}
