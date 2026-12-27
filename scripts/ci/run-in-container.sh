#!/usr/bin/env bash
# Run one command inside the CI image under rootless podman, on the weftos-ci host.
# Every self-hosted workflow step that builds or tests goes through this wrapper.
#
#   scripts/ci/run-in-container.sh [options] -- <command> [args...]
#   scripts/ci/run-in-container.sh [options] -c '<shell string>'
#
# What the container gets
#   /src          the checkout, read-only lower layer with a throwaway writable overlay (podman `:O`),
#                 or a private copy (CI_SRC_MODE=copy). Nothing written to /src reaches the runner's
#                 workspace; a job that makes artifacts writes them to /out (see below).
#   /out          a host directory (default $RUNNER_TEMP/ci-out) for artifacts that later steps read.
#   /target       CARGO_TARGET_DIR, one volume per repo and workflow job key (survives between runs,
#                 so builds are incremental; `--fresh-target` wipes it first).
#   /cargo        CARGO_HOME, shared by every job of the repo kind (registry, git, installed tools).
#   /tmp          tmpfs, TMPDIR=/tmp. Short on purpose: a long TMPDIR breaks unix-socket tests (sun_path
#                 is 108 bytes), and a TMPDIR on slow disk fails the lock-timing tests (Tapestry
#                 regression, 2026-12).
#   /home/ci      tmpfs HOME, mode 1777: the mount is root-owned and the job is not root.
#   limits        CI_CPUS cpus (default 8), CI_MEM memory (default 20g), 8192 pids.
#   network       the host's by default; `--network none` (or CI_NETWORK=none) for egress checks.
#
# Slots: at most CI_SLOTS (6) jobs run at once on the host. The slot is an flock on
# $CI_SLOT_DIR/slot<N>.lock, the same files the lane job runner (~/ci-jobs/run-job.sh) uses, so lane
# builds and workflow jobs share the 6 slots. A job waits for a slot (up to CI_SLOT_WAIT seconds).
#
# Shell: the command runs under `bash -eo pipefail -c`, the same as a GitHub `run:` step, so the first failing
# command in a multi-line script ends the job. (Without -e a later passing command masks an earlier failure.)
#
# Exit code: the command's exit code (124 on timeout). If the command exits 0 but its output contains a
# cargo/test failure marker, the wrapper exits 1 and says which line: a status can say success while the
# log shows a failure (the 2026-11-17 lesson). The patterns are in FAIL_PATTERNS below.
#
# Secrets: names matching TOKEN, SECRET, PASSWORD, PRIVATE or CREDENTIAL are refused. A CI container
# never gets a credential.
#
# Options (each also an environment variable)
#   --job KEY          CI_JOB_KEY      workflow job key; default $GITHUB_JOB, else "adhoc"
#   --image IMAGE      CI_IMAGE        default localhost/tapestry/build:1.95-ci-wasm
#   --network none     CI_NETWORK      "none" turns the network off
#   --cpus N           CI_CPUS         default 8
#   --mem SIZE         CI_MEM          default 20g
#   --tmp-size SIZE    CI_TMP_SIZE     tmpfs /tmp size, default 8g
#   --timeout SEC      CI_TIMEOUT      default 7200
#   --fresh-target                     wipe this job's /target volume before the run
#   --env NAME[=VAL]                   pass an environment variable into the container (repeatable)
#   --src-mode MODE    CI_SRC_MODE     overlay (default) or copy
#   --no-slot                          do not take a slot (only for the self-test)
#   --dry-run          CI_DRY_RUN=1    print the podman command and exit 0
#
# Host layout (override with CI_ROOT / CI_SLOT_DIR / CI_CARGO_HOME)
#   $CI_ROOT        default $HOME/ci-runner     target/, logs/, work/
#   $CI_SLOT_DIR    default $HOME/ci-jobs       slot1..6.lock
#   cargo home      default $HOME/ci-jobs/cargo-home-<kind>  (shared with the lane job runner)
set -u
set -o pipefail

IMAGE="${CI_IMAGE:-localhost/tapestry/build:1.95-ci-wasm}"
NETWORK="${CI_NETWORK:-}"
CPUS="${CI_CPUS:-8}"
MEM="${CI_MEM:-20g}"
TMP_SIZE="${CI_TMP_SIZE:-8g}"
TIMEOUT="${CI_TIMEOUT:-7200}"
SLOTS="${CI_SLOTS:-6}"
SLOT_WAIT="${CI_SLOT_WAIT:-10800}"
SRC_MODE="${CI_SRC_MODE:-overlay}"
JOB_KEY="${CI_JOB_KEY:-${GITHUB_JOB:-adhoc}}"
DRY="${CI_DRY_RUN:-0}"
FRESH=0
USE_SLOT=1
ENVS=()
CMD=""
ARGS=()

# Cargo, test and nextest failure markers. Same set as the lane runner (run-job.sh, 2026-11-17) plus nextest.
FAIL_PATTERNS='could not compile|test result: FAILED|^error: test failed|^error: test run failed|^error: [0-9]+ targets? failed|^error: process didn.t exit successfully|^RC [A-Za-z0-9_.:-]+ [1-9][0-9]*$'

die() { echo "run-in-container: $*" >&2; exit 2; }

while [ $# -gt 0 ]; do
  case "$1" in
    --job) JOB_KEY="$2"; shift 2 ;;
    --image) IMAGE="$2"; shift 2 ;;
    --network) NETWORK="$2"; shift 2 ;;
    --cpus) CPUS="$2"; shift 2 ;;
    --mem) MEM="$2"; shift 2 ;;
    --tmp-size) TMP_SIZE="$2"; shift 2 ;;
    --timeout) TIMEOUT="$2"; shift 2 ;;
    --fresh-target) FRESH=1; shift ;;
    --env) ENVS+=("$2"); shift 2 ;;
    --src-mode) SRC_MODE="$2"; shift 2 ;;
    --no-slot) USE_SLOT=0; shift ;;
    --dry-run) DRY=1; shift ;;
    -c) CMD="$2"; shift 2 ;;
    -h|--help) sed -n '2,50p' "$0"; exit 0 ;;
    --) shift; ARGS=("$@"); break ;;
    *) die "unknown option: $1 (put the command after --)" ;;
  esac
done
if [ -z "$CMD" ]; then
  [ ${#ARGS[@]} -gt 0 ] || die "no command (use -- <command...> or -c '<script>')"
  CMD="$(printf '%q ' "${ARGS[@]}")"
fi

case "$NETWORK" in ""|none) ;; *) die "--network takes only 'none' (got '$NETWORK')" ;; esac
case "$SRC_MODE" in overlay|copy) ;; *) die "--src-mode is overlay or copy" ;; esac
JOB_KEY="$(printf '%s' "$JOB_KEY" | tr -c 'A-Za-z0-9._-' '_')"

# ---- where the checkout is, and what kind of repo it is -------------------------------------------
REPO_DIR="${CI_REPO_DIR:-${GITHUB_WORKSPACE:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}}"
[ -d "$REPO_DIR" ] || die "no checkout at $REPO_DIR"
REPO_DIR="$(cd "$REPO_DIR" && pwd -P)"
KIND="${CI_KIND:-}"
if [ -z "$KIND" ]; then
  slug="${GITHUB_REPOSITORY:-$(basename "$REPO_DIR")}"
  case "$slug" in *tapestry*) KIND=tapestry ;; *) KIND=weftos ;; esac
fi

ROOT="${CI_ROOT:-$HOME/ci-runner}"
SLOT_DIR="${CI_SLOT_DIR:-$HOME/ci-jobs}"
CARGO_DIR="${CI_CARGO_HOME:-$SLOT_DIR/cargo-home-$KIND}"
TARGET_DIR="$ROOT/target/$KIND/$JOB_KEY"
OUT_DIR="${CI_OUT_DIR:-${RUNNER_TEMP:-$ROOT/tmp}/ci-out}"
STAMP="$(date +%Y%m%d-%H%M%S)"
RUN_TAG="${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}-$JOB_KEY"
LOG_DIR="$ROOT/logs/$KIND"
LOG="$LOG_DIR/$STAMP-$RUN_TAG-$$.log"   # pid: two invocations in one second must not share a log (the failure scan reads it)
NAME="weftos-ci-$KIND-$RUN_TAG-$$"
NAME="$(printf '%s' "$NAME" | tr -c 'A-Za-z0-9_.-' '_')"

# ---- environment passed in --------------------------------------------------------------------------
PASS=(
  -e "CARGO_HOME=/cargo" -e "CARGO_TARGET_DIR=/target" -e "HOME=/home/ci" -e "TMPDIR=/tmp"
  -e "PROTOC=/usr/bin/protoc" -e "CARGO_BUILD_JOBS=$CPUS" -e "CI_OUT=/out"
  -e "PATH=/cargo/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
  -e "CI=true" -e "GITHUB_ACTIONS=true" -e "CARGO_TERM_COLOR=${CARGO_TERM_COLOR:-never}"
  -e "RUST_BACKTRACE=${RUST_BACKTRACE:-1}"
)
for v in GITHUB_SHA GITHUB_REF GITHUB_REF_NAME GITHUB_RUN_ID GITHUB_REPOSITORY GITHUB_EVENT_NAME; do
  [ -n "${!v:-}" ] && PASS+=(-e "$v=${!v}")
done
[ "$KIND" = weftos ] && PASS+=(-e "WEFTOS_RUNTIME_DIR=/tmp/weftos-test-runtime")
for e in "${ENVS[@]+"${ENVS[@]}"}"; do
  n="${e%%=*}"
  if printf '%s' "$n" | grep -Eiq 'TOKEN|SECRET|PASSWORD|PRIVATE|CREDENTIAL'; then
    die "refusing to pass '$n' into a CI container (no credentials in containers)"
  fi
  if [ "$e" = "$n" ]; then [ -n "${!n:-}" ] && PASS+=(-e "$n=${!n}"); else PASS+=(-e "$e"); fi
done

# ---- command build ----------------------------------------------------------------------------------
PROLOGUE='cd /src; mkdir -p "${WEFTOS_RUNTIME_DIR:-/tmp/rt}" /tmp; '
BODY="$PROLOGUE$CMD"
PODMAN=(podman run --rm --init --userns=keep-id --name "$NAME"
        --cpus "$CPUS" --memory "$MEM" --pids-limit 8192
        --tmpfs "/tmp:rw,size=$TMP_SIZE,mode=1777" --tmpfs "/home/ci:rw,size=2g,mode=1777"
        "${PASS[@]}" -w /src)
[ "$NETWORK" = none ] && PODMAN+=(--network none)

if [ "$DRY" = 1 ]; then
  SRCV="$REPO_DIR:/src:O"; [ "$SRC_MODE" = copy ] && SRCV="$ROOT/work/$RUN_TAG:/src"
  printf 'run-in-container (dry run): kind=%s job=%s image=%s slots=%s\n' "$KIND" "$JOB_KEY" "$IMAGE" "$SLOTS"
  printf '  %q ' "${PODMAN[@]}" -v "$SRCV" -v "$TARGET_DIR:/target" -v "$CARGO_DIR:/cargo" -v "$OUT_DIR:/out" "$IMAGE" bash -eo pipefail -c "$BODY"
  printf '\n  log: %s\n' "$LOG"
  exit 0
fi

command -v podman >/dev/null 2>&1 || die "podman not found (this wrapper runs on the weftos-ci host)"
# Rootless podman can answer "database is locked" (exit 125) when many jobs start together. That is not
# "image missing" (exit 1): retry the lookup before concluding anything.
have_image=""
for try in 1 2 3 4 5 6 7 8; do
  out="$(podman image exists "$IMAGE" 2>&1)"; rc=$?
  if [ "$rc" = 0 ]; then have_image=yes; break; fi
  if [ "$rc" = 1 ]; then break; fi
  echo "run-in-container: podman image exists failed ($rc): $out; retry $try" >&2; sleep $((try * 5))
done
[ -n "$have_image" ] || die "image $IMAGE is not on this host (build it: ci/containers/build.sh; the default is the live localhost/tapestry/build:1.95-ci-wasm)"

mkdir -p "$LOG_DIR" "$TARGET_DIR" "$CARGO_DIR" "$OUT_DIR" "$ROOT/work"
[ "$FRESH" = 1 ] && { echo "run-in-container: --fresh-target: wiping $TARGET_DIR"; find "$TARGET_DIR" -mindepth 1 -delete; }
{ echo "run-in-container $(date -Is)"; echo "  kind=$KIND job=$JOB_KEY image=$IMAGE cpus=$CPUS mem=$MEM network=${NETWORK:-host} src=$SRC_MODE"; echo "  cmd: $CMD"; } | tee -a "$LOG"

# ---- slot -------------------------------------------------------------------------------------------
if [ "$USE_SLOT" = 1 ]; then
  mkdir -p "$SLOT_DIR"
  waited=0
  while :; do
    got=""
    for s in $(seq 1 "$SLOTS"); do
      exec {SLOT_FD}>"$SLOT_DIR/slot$s.lock"
      if flock -n "$SLOT_FD"; then got="$s"; break; fi
      exec {SLOT_FD}>&-
    done
    [ -n "$got" ] && break
    if [ "$waited" -ge "$SLOT_WAIT" ]; then echo "run-in-container: no slot after ${SLOT_WAIT}s" | tee -a "$LOG"; exit 75; fi
    [ $((waited % 120)) -eq 0 ] && echo "run-in-container: waiting for a slot ($waited s) $(date -Is)" | tee -a "$LOG"
    sleep 15; waited=$((waited + 15))
  done
  echo "run-in-container: slot $got" | tee -a "$LOG"
fi

# One run of a job key at a time per target volume (two cargo runs would only queue on its own lock).
exec {TGT_FD}>"$TARGET_DIR.lock"
flock -w 3600 "$TGT_FD" || { echo "run-in-container: target volume $TARGET_DIR is busy" | tee -a "$LOG"; exit 75; }

WORK=""
cleanup() {
  podman kill "$NAME" >/dev/null 2>&1 || true
  podman rm -f "$NAME" >/dev/null 2>&1 || true
  [ -n "$WORK" ] && rm -rf "$WORK"
}
trap cleanup EXIT
trap 'echo "run-in-container: interrupted" | tee -a "$LOG"; exit 130' INT TERM HUP

SRCV="$REPO_DIR:/src:O"
if [ "$SRC_MODE" = copy ]; then
  WORK="$ROOT/work/$RUN_TAG.$$"
  rm -rf "$WORK"; mkdir -p "$WORK"
  cp -a "$REPO_DIR/." "$WORK/" || die "copy of $REPO_DIR failed"
  SRCV="$WORK:/src"
fi

START=$(date +%s)
if command -v timeout >/dev/null 2>&1; then TMO=(timeout --signal=TERM --kill-after=60 "$TIMEOUT"); else TMO=(); fi
ATTEMPT_LOG="$(mktemp)"
for try in 1 2 3 4 5; do
  "${TMO[@]+"${TMO[@]}"}" "${PODMAN[@]}" -v "$SRCV" -v "$TARGET_DIR:/target" -v "$CARGO_DIR:/cargo" -v "$OUT_DIR:/out" \
    "$IMAGE" bash -eo pipefail -c "$BODY" 2>&1 | tee -a "$LOG" "$ATTEMPT_LOG"
  RC=${PIPESTATUS[0]}
  # podman itself failed to start the container (exit 125) because its database was locked: try again.
  if [ "$RC" = 125 ] && grep -q 'database is locked' "$ATTEMPT_LOG"; then
    echo "run-in-container: podman database locked at start; retry $try" | tee -a "$LOG"; : > "$ATTEMPT_LOG"; sleep $((try * 5)); continue
  fi
  break
done
rm -f "$ATTEMPT_LOG"

# ---- status: do not trust exit 0 ---------------------------------------------------------------------
NOTE=""
if [ "$RC" -eq 0 ]; then
  # Only this run's lines: the log file is per invocation, minus our own header (its `cmd:` line may quote a pattern).
  HIT="$(grep -v '^  cmd: ' "$LOG" | grep -m1 -E "$FAIL_PATTERNS" || true)"
  if [ -n "$HIT" ]; then RC=1; NOTE=" (container exit 0, but the log shows a failure: $HIT)"; fi
fi
echo "run-in-container: exit $RC after $(( $(date +%s) - START ))s$NOTE" | tee -a "$LOG"
exit "$RC"
