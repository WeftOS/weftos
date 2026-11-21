//! Per-source outbound tokens for RuView-bound sources.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commit
//! dcb0ec87, unpushed as of 2026-11-20), file
//! `v2/crates/wifi-densepose-sensing-server/src/source_auth.rs` and the
//! RuView ADR-424 amendment "per-source authentication on the ingest route".
//! RuView is MIT-licensed (Copyright (c) 2024 rUv); its crates declare
//! `MIT OR Apache-2.0`, the same terms as WeftOS. Reuse approved by Mathew
//! Beane, 2026-11-20 8:05 PM ET.
//!
//! RuView's ingest route (`POST /api/v1/sources/readings`) can require an
//! `x-ruview-source-token` header that binds a request to one source name.
//! RuView stores only `<source> sha256:<64 hex>` digests. This module is the
//! sending side, for a node that forwards its sources' readings to RuView (the
//! planned cog bus "RuView sink"):
//!
//! - [`RuviewSourceToken::issue`] mints a token for one `source_id` the same
//!   way the daemon mints a cog's `WEFTOS_COGBUS_TOKEN` / `COGNITUM_COG_TOKEN`
//!   (32 random bytes, lower-case hex; see
//!   `clawft_kernel::workload_runtime::HostContract::fresh_token`). Unlike the
//!   cog token, it is **never handed to the cog**: the daemon's sink holds it,
//!   so a cog cannot speak to RuView as a source it does not own.
//! - [`OutboundSourceTokens`] is the node's table, loaded from a mode-0600
//!   file of `<source_id> <token>` lines. One source per token, one token per
//!   source. Fail closed: an unreadable file, a file readable by group or
//!   other, a duplicate source or a token shared by two sources yields no
//!   token for the affected sources, so nothing is sent as verified.
//! - [`RuviewSourceToken::digest_line`] / [`OutboundSourceTokens::digest_lines`]
//!   give the operator the exact lines for RuView's
//!   `RUVIEW_SOURCE_TOKENS_FILE`. Only digests are ever printed.
//! - [`DigestTable`] is RuView's verifier, ported as-is (constant-time
//!   comparison over every entry, no early exit) so the node can check that a
//!   digest file accepts the tokens it holds, and so both sides share one
//!   tested algorithm.
//!
//! Tokens and digests are never logged; `Debug` prints source ids only.
//! Malformed lines are reported by line number only.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use clawft_types::secret::SecretString;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::{Choice, ConstantTimeEq};

/// Request header RuView reads the source token from.
pub const SOURCE_TOKEN_HEADER: &str = "x-ruview-source-token";
/// RuView's environment variable naming its digest file (for operator text).
pub const RUVIEW_SOURCE_TOKENS_FILE_ENV: &str = "RUVIEW_SOURCE_TOKENS_FILE";
/// Longest token RuView accepts, bytes.
pub const MAX_TOKEN_LEN: usize = 512;
/// Shortest token this node accepts in its table, bytes.
pub const MIN_TOKEN_LEN: usize = 32;

/// The cog bus `source_id` rule (`[a-z0-9][a-z0-9._-]*`, at most 64 bytes;
/// `weftos_cogbus` keeps it private, so it is restated here). It is a subset
/// of RuView's source-name rule (`[A-Za-z0-9._-]{1,64}`), so every valid id is
/// accepted by RuView as is.
pub fn valid_source_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
}

fn valid_token(t: &str) -> bool {
    (MIN_TOKEN_LEN..=MAX_TOKEN_LEN).contains(&t.len())
        && t.bytes().all(|b| b.is_ascii_graphic())
        && !t.starts_with("sha256:")
}

fn sha256(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Why a token could not be issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTokenError {
    /// The source id breaks the cog bus `source_id` rule.
    BadSourceId,
}

impl std::fmt::Display for SourceTokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceTokenError::BadSourceId => {
                f.write_str("source id must match [a-z0-9][a-z0-9._-]{0,63}")
            }
        }
    }
}

impl std::error::Error for SourceTokenError {}

/// One source's outbound token.
#[derive(Clone)]
pub struct RuviewSourceToken {
    source_id: String,
    token: SecretString,
}

impl std::fmt::Debug for RuviewSourceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuviewSourceToken")
            .field("source_id", &self.source_id)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl RuviewSourceToken {
    /// Mint a fresh token for `source_id`: 32 random bytes, lower-case hex.
    pub fn issue(source_id: &str) -> Result<Self, SourceTokenError> {
        if !valid_source_id(source_id) {
            return Err(SourceTokenError::BadSourceId);
        }
        let mut b = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut b);
        Ok(Self {
            source_id: source_id.to_string(),
            token: SecretString::new(hex::encode(b)),
        })
    }

    /// The source this token speaks for.
    pub fn source_id(&self) -> &str {
        &self.source_id
    }

    /// The header to send: `(name, value)`. The value is the secret; pass it
    /// straight to the HTTP client and nowhere else.
    pub fn header(&self) -> (&'static str, &str) {
        (SOURCE_TOKEN_HEADER, self.token.expose())
    }

    /// Lower-case hex SHA-256 of the token.
    pub fn digest_hex(&self) -> String {
        hex::encode(sha256(self.token.expose()))
    }

    /// The line for RuView's digest file: `<source> sha256:<64 hex>`.
    pub fn digest_line(&self) -> String {
        format!("{} sha256:{}", self.source_id, self.digest_hex())
    }
}

/// Why the outbound table could not be loaded. Never carries file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadProblem {
    /// The file could not be read.
    Unreadable,
    /// The file is readable or writable by group or other (needs 0600).
    TooOpen(u32),
}

/// The node's outbound tokens, by source id.
#[derive(Clone, Default)]
pub struct OutboundSourceTokens {
    entries: BTreeMap<String, RuviewSourceToken>,
}

impl std::fmt::Debug for OutboundSourceTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.entries.keys().map(String::as_str).collect();
        f.debug_struct("OutboundSourceTokens")
            .field("sources", &names)
            .finish()
    }
}

impl OutboundSourceTokens {
    /// Parse the file body: `<source_id> <token>` per line, `#` comments.
    /// Returns the table and the 1-based numbers of the lines it refused
    /// (malformed, a digest instead of a token, a repeated source, or a token
    /// shared with another source; every line sharing a token is refused).
    pub fn parse(text: &str) -> (Self, Vec<usize>) {
        let mut rows: Vec<(usize, &str, &str)> = Vec::new();
        let mut bad = BTreeSet::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next(), parts.next()) {
                (Some(s), Some(t), None) if valid_source_id(s) && valid_token(t) => {
                    rows.push((i + 1, s, t))
                }
                _ => {
                    bad.insert(i + 1);
                }
            }
        }
        // One token per source: a repeated source refuses every line for it.
        let mut by_source: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        // One source per token: a token on two lines refuses all of them.
        let mut by_token: BTreeMap<[u8; 32], Vec<usize>> = BTreeMap::new();
        for (n, s, t) in &rows {
            by_source.entry(s).or_default().push(*n);
            by_token.entry(sha256(t)).or_default().push(*n);
        }
        for lines in by_source.values().chain(by_token.values()) {
            if lines.len() > 1 {
                bad.extend(lines.iter().copied());
            }
        }
        let entries = rows
            .into_iter()
            .filter(|(n, _, _)| !bad.contains(n))
            .map(|(_, s, t)| {
                (
                    s.to_string(),
                    RuviewSourceToken {
                        source_id: s.to_string(),
                        token: SecretString::new(t),
                    },
                )
            })
            .collect();
        (Self { entries }, bad.into_iter().collect())
    }

    /// Load from `path`. Fail closed: an unreadable file or one open to group
    /// or other gives an empty table plus the problem; malformed lines are
    /// logged by number only.
    pub fn load(path: &Path) -> (Self, Option<LoadProblem>) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            match std::fs::metadata(path) {
                Ok(m) if m.permissions().mode() & 0o077 != 0 => {
                    let mode = m.permissions().mode() & 0o777;
                    tracing::warn!(file = %path.display(), mode = format!("{mode:o}"),
                        "ruview source token file is open to group/other; no source tokens loaded (needs 0600)");
                    return (Self::default(), Some(LoadProblem::TooOpen(mode)));
                }
                Ok(_) => {}
                Err(_) => {
                    tracing::warn!(file = %path.display(), "ruview source token file unreadable; no source tokens loaded");
                    return (Self::default(), Some(LoadProblem::Unreadable));
                }
            }
        }
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let (t, bad) = Self::parse(&text);
                if !bad.is_empty() {
                    tracing::warn!(file = %path.display(), lines = ?bad,
                        "ruview source token file: lines refused (expected `<source_id> <token>`, one token per source)");
                }
                (t, None)
            }
            Err(_) => {
                tracing::warn!(file = %path.display(), "ruview source token file unreadable; no source tokens loaded");
                (Self::default(), Some(LoadProblem::Unreadable))
            }
        }
    }

    /// Number of sources with a token.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when no source has a token.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The token for `source_id`, if this node holds exactly one.
    pub fn token_for(&self, source_id: &str) -> Option<&RuviewSourceToken> {
        self.entries.get(source_id)
    }

    /// Add a freshly issued token. Refuses a source that already has one
    /// (rotate by removing first).
    pub fn insert(&mut self, token: RuviewSourceToken) -> bool {
        if self.entries.contains_key(&token.source_id) {
            return false;
        }
        self.entries.insert(token.source_id.clone(), token);
        true
    }

    /// Drop the token for `source_id`.
    pub fn remove(&mut self, source_id: &str) -> bool {
        self.entries.remove(source_id).is_some()
    }

    /// Lines for RuView's `RUVIEW_SOURCE_TOKENS_FILE`, one per source, sorted.
    /// Digests only: safe to print and to copy to the RuView host.
    pub fn digest_lines(&self) -> String {
        let mut out = String::new();
        for t in self.entries.values() {
            out.push_str(&t.digest_line());
            out.push('\n');
        }
        out
    }

    /// Write the table to `path` (mode 0600, atomic). This is the only place
    /// tokens leave memory.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut body = String::from(
            "# WeftOS outbound RuView source tokens. Secret: mode 0600, never commit.\n",
        );
        for t in self.entries.values() {
            body.push_str(&t.source_id);
            body.push(' ');
            body.push_str(t.token.expose());
            body.push('\n');
        }
        crate::dashboard_token::write_atomic(path, body.trim_end())
    }
}

/// RuView's digest table and verifier (`SourceTokens` in `source_auth.rs`),
/// ported as-is apart from the source rule (RuView's `[A-Za-z0-9._-]{1,64}`).
#[derive(Clone, Default)]
pub struct DigestTable {
    entries: Vec<(String, [u8; 32])>,
}

impl std::fmt::Debug for DigestTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: BTreeSet<&str> = self.entries.iter().map(|(s, _)| s.as_str()).collect();
        f.debug_struct("DigestTable")
            .field("sources", &names)
            .finish()
    }
}

fn ruview_source_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    (s.len() == 64 && hex::decode_to_slice(s, &mut out).is_ok()).then_some(out)
}

impl DigestTable {
    /// Parse a RuView digest file body. Returns the table and the numbers of
    /// malformed lines (plaintext tokens included).
    pub fn parse(text: &str) -> (Self, Vec<usize>) {
        let mut entries = Vec::new();
        let mut bad = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let parsed = match (parts.next(), parts.next(), parts.next()) {
                (Some(source), Some(digest), None) if ruview_source_name(source) => digest
                    .strip_prefix("sha256:")
                    .and_then(parse_hex32)
                    .map(|d| (source.to_string(), d)),
                _ => None,
            };
            match parsed {
                Some(e) => entries.push(e),
                None => bad.push(i + 1),
            }
        }
        (Self { entries }, bad)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when empty (RuView then refuses every request).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The source a token is bound to. Constant time over all entries: every
    /// digest is compared, with no early exit.
    pub fn source_for(&self, token: &str) -> Option<&str> {
        if token.is_empty() || token.len() > MAX_TOKEN_LEN {
            return None;
        }
        let digest = sha256(token);
        let mut found: Option<usize> = None;
        for (i, (_, d)) in self.entries.iter().enumerate() {
            let hit: Choice = d.ct_eq(&digest);
            if bool::from(hit) && found.is_none() {
                found = Some(i);
            }
        }
        found.map(|i| self.entries[i].0.as_str())
    }

    /// `true` when this table binds `token` to exactly its own source.
    pub fn accepts(&self, token: &RuviewSourceToken) -> bool {
        self.source_for(token.token.expose()) == Some(token.source_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Obvious test strings only; never a real token.
    const T_RADAR: &str = "test-token-radar-000000000000000000";
    const T_CSI: &str = "test-token-csi-00000000000000000000";

    fn digest_hex(token: &str) -> String {
        hex::encode(sha256(token))
    }

    fn table() -> DigestTable {
        let text = format!(
            "# radar on the venq\nradar-1 sha256:{}\ncsi-ext sha256:{}  # trailing comment\n\nbad line\nx sha256:zz\n",
            digest_hex(T_RADAR),
            digest_hex(T_CSI).to_uppercase(),
        );
        let (t, bad) = DigestTable::parse(&text);
        assert_eq!(bad, vec![5, 6]);
        t
    }

    #[test]
    fn digest_table_binds_tokens_to_sources() {
        let t = table();
        assert_eq!(t.len(), 2);
        assert_eq!(t.source_for(T_RADAR), Some("radar-1"));
        assert_eq!(t.source_for(T_CSI), Some("csi-ext"));
        assert_eq!(t.source_for(&format!("{T_RADAR} ")), None);
        assert_eq!(t.source_for("wrong"), None);
        assert_eq!(t.source_for(""), None);
        assert_eq!(t.source_for(&"a".repeat(MAX_TOKEN_LEN + 1)), None);
    }

    #[test]
    fn digest_table_refuses_plaintext_tokens() {
        let (t, bad) =
            DigestTable::parse(&format!("radar-1 {T_RADAR}\nradar-2 sha256:{T_RADAR}\n"));
        assert!(t.is_empty());
        assert_eq!(bad, vec![1, 2]);
    }

    #[test]
    fn issued_tokens_round_trip_through_ruviews_digest_format() {
        let a = RuviewSourceToken::issue("radar-1").unwrap();
        let b = RuviewSourceToken::issue("csi-node-11").unwrap();
        assert_ne!(a.header().1, b.header().1);
        assert_eq!(a.header().0, "x-ruview-source-token");
        assert_eq!(a.header().1.len(), 64);
        let mut out = OutboundSourceTokens::default();
        assert!(out.insert(a.clone()));
        assert!(out.insert(b.clone()));
        assert!(
            !out.insert(RuviewSourceToken::issue("radar-1").unwrap()),
            "second token for one source"
        );
        let lines = out.digest_lines();
        let (digests, bad) = DigestTable::parse(&lines);
        assert!(bad.is_empty());
        assert!(digests.accepts(&a) && digests.accepts(&b));
        // The digest lines never contain a token.
        assert!(!lines.contains(a.header().1) && !lines.contains(b.header().1));
        assert!(
            lines
                .lines()
                .all(|l| l.split_once(" sha256:").is_some_and(|(_, h)| h.len() == 64))
        );
    }

    #[test]
    fn issue_refuses_bad_source_ids() {
        for s in ["", "Radar", "-x", "a b", "a:b", &"a".repeat(65)] {
            assert_eq!(
                RuviewSourceToken::issue(s).unwrap_err(),
                SourceTokenError::BadSourceId,
                "{s:?}"
            );
        }
    }

    #[test]
    fn outbound_table_is_one_source_per_token_and_one_token_per_source() {
        let text = format!(
            "radar-1 {T_RADAR}\ncsi-1 {T_CSI}\ntof-1 {T_CSI}\nble-1 {T_RADAR}x\nble-1 {T_CSI}y\nshort tooshort\nradar-2 sha256:{}\n# c\n",
            digest_hex(T_RADAR)
        );
        let (t, bad) = OutboundSourceTokens::parse(&text);
        // csi-1 and tof-1 share a token: both refused. ble-1 twice: both refused.
        assert_eq!(bad, vec![2, 3, 4, 5, 6, 7]);
        assert_eq!(t.len(), 1);
        assert_eq!(t.token_for("radar-1").unwrap().header().1, T_RADAR);
        assert!(t.token_for("csi-1").is_none() && t.token_for("tof-1").is_none());
    }

    #[test]
    fn debug_output_never_contains_tokens_or_digests() {
        let (t, _) = OutboundSourceTokens::parse(&format!("radar-1 {T_RADAR}\n"));
        let tok = t.token_for("radar-1").unwrap();
        for text in [
            format!("{t:?}"),
            format!("{tok:?}"),
            format!("{:?}", table()),
        ] {
            assert!(text.contains("radar-1"));
            assert!(!text.contains(T_RADAR), "{text}");
            assert!(
                !text.to_lowercase().contains(&digest_hex(T_RADAR)),
                "{text}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_and_load_are_0600_and_load_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ruview-source-tokens");
        let mut out = OutboundSourceTokens::default();
        out.insert(RuviewSourceToken::issue("radar-1").unwrap());
        out.save(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let (back, problem) = OutboundSourceTokens::load(&path);
        assert_eq!(problem, None);
        assert_eq!(back.digest_lines(), out.digest_lines());
        // Open to group: refused entirely.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let (none, problem) = OutboundSourceTokens::load(&path);
        assert!(none.is_empty());
        assert_eq!(problem, Some(LoadProblem::TooOpen(0o640)));
        // Missing: refused entirely.
        let (none, problem) = OutboundSourceTokens::load(&dir.path().join("missing"));
        assert!(none.is_empty());
        assert_eq!(problem, Some(LoadProblem::Unreadable));
    }

    #[test]
    fn cogbus_source_ids_are_valid_ruview_source_names() {
        for s in ["radar-1", "csi-node-11", "venq.mic_0", "0abc"] {
            assert!(valid_source_id(s) && ruview_source_name(s));
        }
    }
}
