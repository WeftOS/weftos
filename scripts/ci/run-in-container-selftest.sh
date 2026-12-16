#!/usr/bin/env bash
# Self-test for scripts/ci/run-in-container.sh. Runs on the weftos-ci host (needs podman and the CI image).
# Each case runs a tiny command through the wrapper and checks the exit code it reports.
# Usage: scripts/ci/run-in-container-selftest.sh [IMAGE]
# It takes a slot per case. Run it after any change to the wrapper (no workflow runs it).
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
W="$HERE/run-in-container.sh"
export CI_JOB_KEY="selftest"
export CI_REPO_DIR="${CI_REPO_DIR:-$(cd "$HERE/../.." && pwd)}"
[ -n "${1:-}" ] && export CI_IMAGE="$1"
FAILS=0
OUTF="$(mktemp)"
check() { # name expected-rc cmd...
  local name="$1" want="$2"; shift 2
  "$W" "$@" >"$OUTF" 2>&1; local got=$?
  if [ "$got" = "$want" ]; then printf 'ok    %-28s rc=%s\n' "$name" "$got"
  else printf 'FAIL  %-28s want rc=%s got rc=%s\n' "$name" "$want" "$got"; sed 's/^/        /' "$OUTF" | tail -15; FAILS=$((FAILS+1)); fi
}
check pass                0 -- true
check exit-code-3         3 -c 'exit 3'
check pipefail            1 -c 'false | cat'
check errexit-first-fails  1 -c 'false; echo reached-after-false'
check errexit-or-handled   0 -c 'false || true; echo ok'
check hidden-test-failure 1 -c 'echo "test result: FAILED. 1 passed; 1 failed"; exit 0'
check hidden-compile-fail 1 -c 'echo "error: could not compile \`x\` (lib)"; true'
check hidden-RC-line      1 -c 'echo "RC job 101"; true'
check nextest-failure     1 -c 'echo "error: test run failed"; true'
check tmpfs-short-tmpdir  0 -c 'test "$TMPDIR" = /tmp && test "$(df -P /tmp | tail -1 | cut -d" " -f1)" = tmpfs && test ${#TMPDIR} -lt 20'
check unix-socket-in-tmp  0 -c 'python3 -c "import socket,os; s=socket.socket(socket.AF_UNIX); s.bind(os.environ[\"TMPDIR\"]+\"/s.sock\"); print(\"bound\")"'
check src-not-persisted   0 -c 'touch /src/.selftest-write && test -f /src/.selftest-write'
check src-write-isolated  0 -c 'test ! -e /src/.selftest-write'
check shared-cargo-home   0 -c 'test "$CARGO_HOME" = /cargo && test -w /cargo && echo ok > /cargo/.selftest && test -f /cargo/.selftest'
check target-volume       0 -c 'test "$CARGO_TARGET_DIR" = /target && test -w /target'
check runtime-dir         0 -c 'test -d "$WEFTOS_RUNTIME_DIR" || test "${CI_KIND:-}" = tapestry'
check network-default      0 -c 'timeout 10 bash -c "exec 3<>/dev/tcp/index.crates.io/443"'
check network-none-egress 0 --network none -c '! (timeout 5 bash -c "exec 3<>/dev/tcp/1.1.1.1/443") 2>/dev/null'
check secret-refused      2 --env GH_TOKEN=x -- true
rm -f "$OUTF"
[ "$FAILS" = 0 ] && echo "selftest: all passed" || { echo "selftest: $FAILS failed"; exit 1; }
