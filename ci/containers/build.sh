#!/usr/bin/env bash
# Build the CI image chain with podman (rootless). Run it on the weftos-ci host, as the CI user.
#
#   ci/containers/build.sh [--check-pins] [--dry-run] [--no-cache] [LEVEL...]
#
# LEVELs, in dependency order:  base nextest wasip1b wasm tools fuzz   (default: base nextest wasip1b wasm)
# `all` builds every level. Tags (the live names on the host):
#   base     localhost/tapestry/build:1.95
#   nextest  localhost/tapestry/build:1.95-ci
#   wasip1b  localhost/tapestry/build:1.95-ci-wasip1b
#   wasm     localhost/tapestry/build:1.95-ci-wasm            (default CI image)
#   tools    localhost/tapestry/build:1.95-ci-wasm-tools      (adds bc, binaryen, zip)
#   fuzz     localhost/tapestry/build:1.95-ci-wasm-fuzz       (nightly + cargo-fuzz)
#
# It never replaces a tag that already exists unless FORCE=1: the live default image is the one every
# lane uses. To test a change, build with TAG_SUFFIX=-test, run a job against it with CI_IMAGE=..., then
# build for real.
#
# --check-pins needs no podman: it compares the wasm-bindgen version in Containerfile.wasm with the
# wasm-bindgen entry in Cargo.lock (run it from a repo checkout; exits 1 on drift).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
NAME="localhost/tapestry/build"
# The upstream base is pinned by digest (resolved 2026-12-16 from the host's local copy). The tag alone floats.
RUST_BASE_DIGEST="sha256:443dd9a3260cf23c22fc05051dd5661dd7b4028d3d25dbaffab6563b63c3539c"
RUST_BASE="docker.io/library/rust:1.95-trixie@${RUST_BASE_DIGEST}"
SUFFIX="${TAG_SUFFIX:-}"

DRY=0 NOCACHE=0 CHECK=0 LEVELS=()
for a in "$@"; do
  case "$a" in
    --dry-run) DRY=1 ;;
    --no-cache) NOCACHE=1 ;;
    --check-pins) CHECK=1 ;;
    -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
    all) LEVELS+=(base nextest wasip1b wasm tools fuzz) ;;
    base|nextest|wasip1b|wasm|tools|fuzz) LEVELS+=("$a") ;;
    *) echo "build.sh: unknown argument: $a" >&2; exit 2 ;;
  esac
done

check_pins() {
  local want have rc=0
  want="$(sed -n 's/.*cargo install wasm-bindgen-cli --version \([0-9][0-9.]*\).*/\1/p' "$HERE/Containerfile.wasm" | head -n1)"
  if [ -f "$REPO/Cargo.lock" ]; then
    have="$(awk '/^name = "wasm-bindgen"$/ {getline; sub(/version = "/,""); sub(/"/,""); print; exit}' "$REPO/Cargo.lock")"
    if [ -z "$have" ]; then echo "check-pins: no wasm-bindgen in Cargo.lock (nothing to compare)"; return 0; fi
    if [ "$want" != "$have" ]; then
      echo "check-pins: DRIFT: Containerfile.wasm installs wasm-bindgen-cli $want, Cargo.lock has wasm-bindgen $have" >&2
      rc=1
    else
      echo "check-pins: wasm-bindgen-cli $want matches Cargo.lock"
    fi
  else
    echo "check-pins: no Cargo.lock at $REPO"
  fi
  return $rc
}

if [ "$CHECK" = 1 ]; then check_pins; exit $?; fi
[ ${#LEVELS[@]} -gt 0 ] || LEVELS=(base nextest wasip1b wasm)

tag_of() {
  case "$1" in
    base) echo "$NAME:1.95$SUFFIX" ;;
    nextest) echo "$NAME:1.95-ci$SUFFIX" ;;
    wasip1b) echo "$NAME:1.95-ci-wasip1b$SUFFIX" ;;
    wasm) echo "$NAME:1.95-ci-wasm$SUFFIX" ;;
    tools) echo "$NAME:1.95-ci-wasm-tools$SUFFIX" ;;
    fuzz) echo "$NAME:1.95-ci-wasm-fuzz$SUFFIX" ;;
  esac
}

run() { if [ "$DRY" = 1 ]; then echo "DRY: $*"; else "$@"; fi; }

for lvl in "${LEVELS[@]}"; do
  tag="$(tag_of "$lvl")"
  if [ "$DRY" = 0 ] && podman image exists "$tag" && [ "${FORCE:-0}" != 1 ]; then
    echo "build.sh: $tag already exists; skipped (FORCE=1 to rebuild, TAG_SUFFIX=-test to try a change)"
    continue
  fi
  args=(podman build --pull=missing -f "$HERE/Containerfile.$lvl" -t "$tag")
  [ "$NOCACHE" = 1 ] && args+=(--no-cache)
  # Each level builds FROM the previous level's tag, so with TAG_SUFFIX set the parent must carry the
  # suffix too: rewrite the FROM through a build arg-less sed on a temp copy.
  cf="$HERE/Containerfile.$lvl"
  if [ -n "$SUFFIX" ]; then
    tmp="$(mktemp)"
    sed -e "s#^FROM localhost/tapestry/build:\([^ ]*\)#FROM localhost/tapestry/build:\1$SUFFIX#" "$cf" >"$tmp"
    args=(podman build --pull=missing -f "$tmp" -t "$tag")
    [ "$NOCACHE" = 1 ] && args+=(--no-cache)
  fi
  [ "$lvl" = base ] && args+=(--build-arg "RUST_BASE=$RUST_BASE")
  echo "build.sh: $lvl -> $tag"
  run "${args[@]}" "$HERE"
  [ -n "${tmp:-}" ] && rm -f "$tmp"
  tmp=""
done
