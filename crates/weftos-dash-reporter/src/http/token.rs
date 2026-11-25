//! The node token: read from its file on every use, never logged, written atomically on rotation.

use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Prefix of every node token.
pub const PREFIX: &str = "wft_";
/// Hex digits after the prefix.
const HEX_LEN: usize = 64;

/// A validated `wft_` + 64 lowercase hex token. `Debug` and `Display` redact it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// Validates a token string (surrounding whitespace is ignored).
    ///
    /// # Errors
    ///
    /// [`TokenError::Malformed`] when it is not `wft_` followed by 64 lowercase hex digits.
    pub fn parse(raw: &str) -> Result<Self, TokenError> {
        let t = raw.trim();
        let ok = t.len() == PREFIX.len() + HEX_LEN
            && t.starts_with(PREFIX)
            && t[PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if ok {
            Ok(Self(t.to_owned()))
        } else {
            Err(TokenError::Malformed)
        }
    }

    /// The `Authorization` header value.
    #[must_use]
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// Reads and validates the token file.
    ///
    /// # Errors
    ///
    /// [`TokenError::Unreadable`] when the file cannot be read, [`TokenError::Malformed`]
    /// when its content is not a token. Neither error carries the file content.
    pub fn read(path: &Path) -> Result<Self, TokenError> {
        let raw =
            fs::read_to_string(path).map_err(|e| TokenError::Unreadable(e.kind().to_string()))?;
        Self::parse(&raw)
    }

    /// Replaces the token file atomically (temp file in the same directory, mode 0600,
    /// fsync, rename).
    ///
    /// # Errors
    ///
    /// Any I/O error; the old file is left in place when the rename did not happen.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let res = f
            .write_all(format!("{}\n", self.0).as_bytes())
            .and_then(|()| f.sync_all());
        drop(f);
        if let Err(e) = res.and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(wft_…redacted)")
    }
}

/// True when the token file is readable by group or others (it should be 0600).
#[must_use]
pub fn too_open(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o077 != 0)
        .unwrap_or(false)
}

/// Why a token could not be had. Never carries token material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenError {
    /// The file could not be read (the I/O error kind).
    Unreadable(String),
    /// The content is not `wft_` + 64 lowercase hex.
    Malformed,
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(k) => write!(f, "token file unreadable ({k})"),
            Self::Malformed => f.write_str("token file does not hold a wft_ + 64 hex token"),
        }
    }
}

impl std::error::Error for TokenError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> String {
        format!("wft_{}", "a1".repeat(32))
    }

    #[test]
    fn parses_and_redacts() {
        let t = Token::parse(&format!("  {}\n", good())).expect("valid token");
        assert_eq!(format!("{t:?}"), "Token(wft_…redacted)");
        assert!(t.bearer().starts_with("Bearer wft_"));
    }

    #[test]
    fn rejects_bad_shapes() {
        for bad in [
            "",
            "wft_",
            "wft_ABC",
            &format!("wft_{}", "A1".repeat(32)),
            &format!("xft_{}", "a1".repeat(32)),
        ] {
            assert_eq!(
                Token::parse(bad),
                Err(TokenError::Malformed),
                "input {bad:?}"
            );
        }
    }

    #[test]
    fn write_is_0600_and_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("node.token");
        let t = Token::parse(&good()).expect("valid");
        t.write(&p).expect("write");
        assert_eq!(Token::read(&p).expect("read back"), t);
        assert!(!too_open(&p));
        assert_eq!(
            fs::read_dir(dir.path()).expect("ls").count(),
            1,
            "no temp file left"
        );
    }
}
