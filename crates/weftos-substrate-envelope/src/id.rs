//! The content address of an envelope.

use core::fmt;
use core::str::FromStr;

/// BLAKE3 of an envelope's v1 signing bytes (32 bytes).
///
/// `Display` and `FromStr` use 64 lowercase hex digits. Two envelopes with
/// the same id have the same signed content, which is what makes
/// `apply_signed` idempotent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EnvelopeId([u8; EnvelopeId::LEN]);

impl EnvelopeId {
    /// Length of an id in bytes.
    pub const LEN: usize = 32;

    /// Wrap raw id bytes.
    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    /// The raw id bytes.
    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }
}

impl fmt::Display for EnvelopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for EnvelopeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EnvelopeId({self})")
    }
}

/// The string was not 64 lowercase hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParseEnvelopeIdError;

impl fmt::Display for ParseEnvelopeIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("envelope id must be 64 lowercase hex digits")
    }
}

impl core::error::Error for ParseEnvelopeIdError {}

impl FromStr for EnvelopeId {
    type Err = ParseEnvelopeIdError;

    /// Parse 64 lowercase hex digits, the form `Display` writes. Uppercase
    /// is refused so each id has exactly one text form.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s.as_bytes();
        if hex.len() != Self::LEN * 2 {
            return Err(ParseEnvelopeIdError);
        }
        let mut out = [0u8; Self::LEN];
        for (byte, pair) in out.iter_mut().zip(hex.chunks_exact(2)) {
            *byte = (nibble(pair[0])? << 4) | nibble(pair[1])?;
        }
        Ok(Self(out))
    }
}

fn nibble(c: u8) -> Result<u8, ParseEnvelopeIdError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(ParseEnvelopeIdError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_the_lowercase_form_display_writes() {
        let id = EnvelopeId::from_bytes([0xab; EnvelopeId::LEN]);
        let mut text = [0u8; EnvelopeId::LEN * 2];
        for pair in text.chunks_exact_mut(2) {
            pair.copy_from_slice(b"ab");
        }
        let lower = core::str::from_utf8(&text).expect("ascii");
        assert_eq!(lower.parse::<EnvelopeId>(), Ok(id));

        text[0] = b'A';
        let mixed = core::str::from_utf8(&text).expect("ascii");
        assert_eq!(mixed.parse::<EnvelopeId>(), Err(ParseEnvelopeIdError));
        for pair in text.chunks_exact_mut(2) {
            pair.copy_from_slice(b"AB");
        }
        let upper = core::str::from_utf8(&text).expect("ascii");
        assert_eq!(upper.parse::<EnvelopeId>(), Err(ParseEnvelopeIdError));
    }
}
