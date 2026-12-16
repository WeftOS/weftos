//! Name checks for the read-only store browse actions (WO-067).
//!
//! Every object name, prefix and cursor that arrives in a dashboard action is untrusted. A name
//! must already be in canonical form: it is refused, never rewritten, so the name that was checked
//! is the name the store is asked for.
//!
//! Also here: the dashboard's own filter on action results. `report_node_action_result` refuses a
//! result whose text has a quoted string containing `token`, `secret`, `key` or `password` followed
//! by a colon (migration `202610050010_node_actions.sql`). File content can trip it, so the
//! browse handler checks its result against the same rule before posting it.

/// Longest object name or prefix, in bytes (the store's own key limit).
pub const MAX_NAME: usize = 512;
/// Longest path segment, in bytes (RustFS and the file systems under it).
pub const MAX_SEGMENT: usize = 255;

fn bad(what: &str, why: &str) -> Result<(), String> {
    Err(format!("invalid {what}: {why}"))
}

/// No NUL, no control character (C0, DEL, C1), no backslash.
fn plain_chars(s: &str, what: &str) -> Result<(), String> {
    if s.chars().any(|c| c.is_control()) {
        return bad(what, "no control characters");
    }
    if s.contains('\\') {
        return bad(what, "no backslash");
    }
    Ok(())
}

fn segments_ok(segs: &[&str], what: &str) -> Result<(), String> {
    for s in segs {
        if s.is_empty() {
            return bad(what, "no empty segments ('//')");
        }
        if *s == "." || *s == ".." {
            return bad(what, "no '.' or '..' segments");
        }
        if s.len() > MAX_SEGMENT {
            return bad(what, "no segment over 255 bytes");
        }
    }
    Ok(())
}

/// An object name: 1 to [`MAX_NAME`] bytes, relative (no leading `/`), no trailing `/`, no empty,
/// `.` or `..` segment, no control character or backslash.
pub fn object(s: &str) -> Result<(), String> {
    const W: &str = "object name";
    if s.is_empty() || s.len() > MAX_NAME {
        return bad(W, "1 to 512 bytes");
    }
    plain_chars(s, W)?;
    if s.starts_with('/') {
        return bad(W, "must be relative (no leading '/')");
    }
    if s.ends_with('/') {
        return bad(W, "names a folder (trailing '/'); list it instead");
    }
    segments_ok(&s.split('/').collect::<Vec<_>>(), W)
}

/// A listing prefix: empty (the whole store) or a folder, which ends with `/`. Its segments follow
/// the object rules. Ending in `/` means `docs/` can never match `docs-private/`.
pub fn prefix(s: &str) -> Result<(), String> {
    const W: &str = "prefix";
    if s.is_empty() {
        return Ok(());
    }
    if s.len() > MAX_NAME {
        return bad(W, "at most 512 bytes");
    }
    plain_chars(s, W)?;
    if s.starts_with('/') {
        return bad(W, "must be relative (no leading '/')");
    }
    let Some(body) = s.strip_suffix('/') else {
        return bad(W, "must be empty or end with '/'");
    };
    segments_ok(&body.split('/').collect::<Vec<_>>(), W)
}

/// A paging cursor (`after`): a name as returned in `next_after` by an earlier page. That is an
/// object name, or, when the page collapsed folders and ended on one, a folder: the object rules
/// with exactly one trailing `/` (checked as a prefix, so `a//` and a bare `/` are still refused).
pub fn cursor(s: &str) -> Result<(), String> {
    if s.ends_with('/') {
        return prefix(s).map_err(|e| e.replace("prefix", "after"));
    }
    object(s).map_err(|e| e.replace("object name", "after"))
}

/// The dashboard's result filter: true when `text` holds a quoted string containing `token`,
/// `secret`, `key` or `password` (any case) followed, after optional whitespace, by `:`. Same
/// semantics as the regex `"[^"]*(token|secret|key|password)[^"]*"[[:space:]]*:`: the class
/// `[^"]` cannot cross a quote, so each candidate runs from one `"` to the very next `"`.
pub fn trips_dashboard_filter(text: &str) -> bool {
    const WORDS: [&str; 4] = ["token", "secret", "key", "password"];
    let b = text.as_bytes();
    let quotes: Vec<usize> = b.iter().enumerate().filter(|(_, c)| **c == b'"').map(|(i, _)| i).collect();
    for w in quotes.windows(2) {
        let (open, close) = (w[0], w[1]);
        let inner = text[open + 1..close].to_ascii_lowercase();
        if !WORDS.iter().any(|x| inner.contains(x)) {
            continue;
        }
        // POSIX [[:space:]] is also vertical tab, which is_ascii_whitespace leaves out.
        let rest = b[close + 1..].iter().find(|c| !(c.is_ascii_whitespace() || **c == 0x0b));
        if rest == Some(&b':') {
            return true;
        }
    }
    false
}
