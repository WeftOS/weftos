//! The echo guard of spec 12 SE-16 (round 11): while a conversation holds an unsettled
//! owner-controlled string, a code-shaped token of model-written text that also occurs in such
//! a string is replaced by the GW-13 code placeholder before the text is persisted or shown.
//!
//! The guard is verbatim only and needs no known value. It runs before the redactor, which
//! stays the last transform (SE-23).

use crate::reader::PlaceholderKind;

/// The CN-20 bound: an owner-controlled string is unsettled for this long after acceptance.
pub const UNSETTLED_SECS: u64 = 60;
/// A code-shaped token has at least this many characters (tunable).
pub const MIN_TOKEN_CHARS: usize = 12;

/// The callback-code alphabet: letters, digits and `-`, `_`, `+`, `/`, `=`.
fn in_alphabet(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'=')
}

/// Whether `s` is code-shaped: only alphabet characters, long enough, with a letter and a digit.
fn code_shaped(s: &[u8]) -> bool {
    s.len() >= MIN_TOKEN_CHARS
        && s.iter().all(|&b| in_alphabet(b))
        && s.iter().any(u8::is_ascii_alphabetic)
        && s.iter().any(u8::is_ascii_digit)
}

/// Maximal runs of alphabet characters, as byte ranges.
fn runs(text: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &b) in text.iter().enumerate() {
        match (in_alphabet(b), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, text.len()));
    }
    out
}

/// Applies the guard to `text` against the unsettled owner-controlled strings (as accepted).
/// Returns the guarded text and whether anything was masked.
///
/// Each maximal alphabet run of `text` that is code-shaped and occurs whole inside an unsettled
/// string is replaced; otherwise every occurrence inside the run of a code-shaped run of an
/// unsettled string is replaced, longest first, each character at most once.
#[must_use]
pub fn guard(text: &str, unsettled: &[&str]) -> (String, bool) {
    let mut owner_tokens: Vec<&[u8]> = unsettled
        .iter()
        .flat_map(|s| {
            let b = s.as_bytes();
            runs(b).into_iter().map(move |(x, y)| &b[x..y])
        })
        .filter(|t| code_shaped(t))
        .collect();
    if owner_tokens.is_empty() {
        return (text.to_owned(), false);
    }
    owner_tokens.sort_by_key(|t| std::cmp::Reverse(t.len()));
    owner_tokens.dedup();
    let bytes = text.as_bytes();
    let mut masked: Vec<(usize, usize)> = Vec::new();
    for (rs, re) in runs(bytes) {
        let run = &bytes[rs..re];
        if run.len() < MIN_TOKEN_CHARS {
            continue;
        }
        if code_shaped(run) && owner_tokens.iter().any(|t| contains(t, run)) {
            masked.push((rs, re));
            continue;
        }
        let mut taken: Vec<(usize, usize)> = Vec::new();
        for t in &owner_tokens {
            let mut from = 0;
            while let Some(p) = find(&run[from..], t) {
                let (s, e) = (from + p, from + p + t.len());
                if !taken.iter().any(|&(a, b)| s < b && a < e) {
                    taken.push((s, e));
                }
                from = s + 1;
            }
        }
        masked.extend(taken.into_iter().map(|(s, e)| (rs + s, rs + e)));
    }
    if masked.is_empty() {
        return (text.to_owned(), false);
    }
    masked.sort_unstable();
    let placeholder = PlaceholderKind::Code.text();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (s, e) in masked {
        // Ranges are ASCII-bounded, so they fall on character boundaries.
        out.push_str(&text[at..s]);
        out.push_str(placeholder);
        at = e;
    }
    out.push_str(&text[at..]);
    (out, true)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        let p = hay[i..=hay.len() - needle.len()]
            .iter()
            .position(|&b| b == first)?;
        let at = i + p;
        if &hay[at..at + needle.len()] == needle {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "Ab3dEf6hIj9kLm2nOp5q"; // 20 characters

    #[test]
    fn se_16_guard_masks_verbatim_repeats_of_an_unsettled_code() {
        let owner = format!("here is my code {CODE} thanks");
        let (out, hit) = guard(&format!("you sent {CODE}. Also ({CODE})"), &[&owner]);
        assert!(hit);
        assert!(!out.contains(CODE), "{out}");
        assert_eq!(out.matches(PlaceholderKind::Code.text()).count(), 2);
    }

    #[test]
    fn se_16_guard_masks_a_code_inside_a_longer_run_and_a_long_enough_part() {
        let owner = format!("code {CODE}");
        let (out, _) = guard(&format!("x{CODE}y and {}", &CODE[..14]), &[&owner]);
        assert!(!out.contains(&CODE[..12]), "{out}");
    }

    #[test]
    fn se_16_guard_ignores_short_or_unshaped_tokens_and_settled_text() {
        let owner = "short QX7-CANARY1 and abcdefghijklmnop";
        let model = "QX7-CANARY1 abcdefghijklmnop";
        let (out, hit) = guard(model, &[owner]);
        assert!(
            !hit,
            "11 characters and letter-only runs are not code-shaped"
        );
        assert_eq!(out, model);
        let (out, hit) = guard(CODE, &[]);
        assert!(!hit && out == CODE);
    }
}
