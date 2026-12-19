#!/usr/bin/env bash
# vendor-marks-check.sh — fail when a third-party vendor name appears outside the allowlist.
#
# WeftOS names things by role, not by vendor (hosted API, voice host, agent host). This
# gate keeps the vendor and product names that were removed in the 2026-11 vendor-name pass
# from coming back into code, config, scripts, live docs or file names.
#
# Scans every tracked and untracked-but-not-ignored text file, and every path. A file that
# holds a term must be listed in config/vendor-marks-allowlist.txt with a line cap, so a
# listed file cannot gain more hits. The list holds only history documents, third-party
# interface names that cannot be renamed, and the deliberate deprecated aliases.
#
# Usage: scripts/vendor-marks-check.sh            scan, exit 1 on a violation
#        scripts/vendor-marks-check.sh --list     print "<count> <path>" for every file with a hit
#        scripts/vendor-marks-check.sh --self-test plant a term in a scratch dir, prove it fails
# Environment: VENDOR_MARKS_ALLOWLIST overrides the allowlist path (used by --self-test).
# Exit: 0 clean, 1 violation, 2 usage or setup error.
#
# The check prints file:line and the matched term only, never the surrounding line.

set -uo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || { echo "vendor-marks-check: not in a git repo" >&2; exit 2; }
cd "$ROOT" || exit 2
SELF="scripts/vendor-marks-check.sh"
ALLOWLIST="${VENDOR_MARKS_ALLOWLIST:-config/vendor-marks-allowlist.txt}"

# Perl-compatible. Whole-word xai / grok in any case, plus a camelCase or snake_case join
# (VoiceXaiConfig, is_grok, xai_s2s), the x.ai domain, and spacex. `ngrok` and English
# words that merely contain the letters are not matched: no letter may precede the term
# unless it is the lower-to-upper camelCase boundary.
TERM_RE='(?i:x\.ai\b|spacex)|(?i:(?<![a-z])(?:xai|grok))|(?<=[a-z])(?:Xai|XAI|Grok|GROK)|(?<=_)(?i:xai|grok)'

scan_files() {
  # tracked + untracked (not ignored), minus deletions, minus this script and the allowlist
  git ls-files -z --cached --others --exclude-standard \
    | while IFS= read -r -d '' f; do
        [ -e "$f" ] && printf '%s\0' "$f"
      done \
    | grep -zv -e "^${SELF}$" -e "^${ALLOWLIST}$"
}

# file<TAB>line<TAB>term for every hit in file contents. Binary files and base64
# integrity lines (sha512-...) are skipped. perl, not grep -P: BSD grep has no -P.
content_hits() {
  scan_files | xargs -0 perl -ne '
    BEGIN { $re = qr/'"$TERM_RE"'/ }
    if ($ARGV ne $prev) { $prev = $ARGV; $bin = -B $ARGV; }
    next if $bin;
    next if /sha(?:256|384|512)-[A-Za-z0-9+\/=]{20,}/;
    while (/$re/g) { print "$ARGV\t$.\t$&\n"; }
    close ARGV if eof;
  ' 2>/dev/null
}

# paths whose own name holds a term
path_hits() {
  scan_files | tr '\0' '\n' | perl -ne 'BEGIN { $re = qr/'"$TERM_RE"'/ } chomp; print "$_\t0\tpath\n" if /$re/'
}

if [ "${1:-}" = "--self-test" ]; then
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/vendor-marks.XXXXXX")" || exit 2
  trap 'rm -rf "$tmp"' EXIT
  git init -q "$tmp/r" && mkdir -p "$tmp/r/scripts" "$tmp/r/config"
  cp "$ROOT/$SELF" "$tmp/r/scripts/" && : > "$tmp/r/config/vendor-marks-allowlist.txt"
  printf 'a clean line\nngrok is a tunnel, not a mark\n' > "$tmp/r/clean.txt"
  ( cd "$tmp/r" && bash scripts/vendor-marks-check.sh >/dev/null ) || { echo "self-test FAILED: clean tree rejected"; exit 1; }
  for planted in 'provider xai here' 'let isGrok = 1' 'wss://api.x.ai/v1' 'voice_xai_config' 'SpaceX'; do
    printf '%s\n' "$planted" > "$tmp/r/planted.txt"
    ( cd "$tmp/r" && bash scripts/vendor-marks-check.sh >/dev/null 2>&1 ) \
      && { echo "self-test FAILED: planted term not caught: $planted"; exit 1; }
  done
  rm -f "$tmp/r/planted.txt"; : > "$tmp/r/xai-notes.txt"
  ( cd "$tmp/r" && bash scripts/vendor-marks-check.sh >/dev/null 2>&1 ) \
    && { echo "self-test FAILED: term in a file name not caught"; exit 1; }
  echo "vendor-marks-check: self-test ok (clean passes; 5 planted terms and a file name fail)"
  exit 0
fi

if [ "${1:-}" = "--list" ]; then
  { content_hits; path_hits; } | awk -F'\t' '{ c[$1]++ } END { for (f in c) printf "%d %s\n", c[f], f }' | sort -k2
  exit 0
fi
[ $# -eq 0 ] || { echo "usage: $0 [--list|--self-test]" >&2; exit 2; }
[ -r "$ALLOWLIST" ] || { echo "vendor-marks-check: missing $ALLOWLIST" >&2; exit 2; }

# allowlist lines: "<path> <max-lines|*>   # reason"; '#' and blank lines ignored.
# awk, not associative arrays: this runs under bash 3.2 on macOS too.
hits="$({ content_hits; path_hits; })"
printf '%s\n' "$hits" | awk -F'\t' -v allow="$ALLOWLIST" '
  BEGIN {
    while ((getline line < allow) > 0) {
      sub(/#.*/, "", line); n = split(line, w, /[ \t]+/)
      if (n >= 2 && w[1] != "") cap[w[1]] = w[2]
    }
  }
  NF >= 3 { c[$1]++; if (!($1 in first)) first[$1] = $1 ":" $2 " (" $3 ")" }
  END {
    bad = 0; files = 0
    for (f in c) {
      files++
      if (!(f in cap)) { printf "FAIL  %s: %d hit(s), not in the allowlist; first at %s\n", f, c[f], first[f]; bad = 1 }
      else if (cap[f] != "*" && c[f] + 0 > cap[f] + 0) { printf "FAIL  %s: %d hit(s), allowlist cap is %s; first at %s\n", f, c[f], cap[f], first[f]; bad = 1 }
    }
    for (f in cap) if (!(f in c)) printf "note  %s: allowlisted but has no hits; remove the line\n", f
    if (bad) { print "vendor-marks-check: FAILED. Name the thing by its role (hosted, tapestry host), or add a"; print "capped line with a reason to " allow " if it is a history document or a third-party name."; exit 1 }
    printf "vendor-marks-check: clean (%d allowlisted file(s) hold terms, all within their caps)\n", files
  }'
