#!/usr/bin/env bash
# release-dry-run must look for cargo-dist archives under $CARGO_TARGET_DIR/distrib
# (the CI lane sets CARGO_TARGET_DIR=/target), not a hard-coded $ROOT/target/distrib.
# Fake rustc + fake dist on PATH; no real build. Archives are real tar.gz > 100 KB.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
build="$here/build.sh"
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
pass=0; fail=0
ok() { if eval "$2"; then pass=$((pass+1)); else fail=$((fail+1)); echo "FAIL: $1"; fi; }

host=x86_64-unknown-linux-gnu
mkdir -p "$t/bin" "$t/tgt/distrib" "$t/pkg"
printf '#!/usr/bin/env bash\necho "host: %s"\n' "$host" >"$t/bin/rustc"
# fake dist: version query, and a successful build that emits an empty manifest.
printf '#!/usr/bin/env bash\n[ "${1:-}" = "--version" ] && echo "cargo-dist 0.31.0" && exit 0\necho "{}"\n' >"$t/bin/dist"
chmod +x "$t/bin/rustc" "$t/bin/dist"

mkarchive() { # app bin
  local d="$t/pkg/$1"; rm -rf "$d"; mkdir -p "$d"
  echo lic >"$d/LICENSE"; echo readme >"$d/README.md"
  head -c 200000 /dev/urandom >"$d/$2"
  tar -czf "$t/tgt/distrib/$1-$host.tar.gz" -C "$t/pkg" "$1"
  (cd "$t/tgt/distrib" && shasum -a 256 "$1-$host.tar.gz" >"$1-$host.tar.gz.sha256")
}
mkarchive clawft-cli weft
mkarchive clawft-weave weaver
mkarchive weftos weftos
mkarchive clawft-gui-egui weft-gui-egui


out=$(CARGO_TARGET_DIR="$t/tgt" PATH="$t/bin:$PATH" "$build" release-dry-run 2>&1) && rc=0 || rc=$?
ok "passes with CARGO_TARGET_DIR holding the archives (rc=$rc)" '[ "$rc" -eq 0 ]'
ok "no false missing-archive" '[[ $out != *"missing archive"* ]]'
ok "reports the real distrib dir" '[[ $out == *"$t/tgt/distrib"* ]]'

rm "$t/tgt/distrib/weftos-$host.tar.gz"
out=$(CARGO_TARGET_DIR="$t/tgt" PATH="$t/bin:$PATH" "$build" release-dry-run 2>&1) && rc=0 || rc=$?
ok "still fails when an archive is truly missing" '[ "$rc" -ne 0 ] && [[ $out == *"missing archive: weftos-$host.tar.gz"* ]]'

echo "release-dry-run-distrib tests: $pass passed, $fail failed"; [ "$fail" -eq 0 ]
