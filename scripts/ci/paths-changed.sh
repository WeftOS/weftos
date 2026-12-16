#!/usr/bin/env bash
# Print "true" when any file matching the pathspecs changed between a base and HEAD, else "false".
# A replacement for dorny/paths-filter on the self-hosted runner: no third-party action runs on the host.
#   scripts/ci/paths-changed.sh <base-sha> <pathspec>...
# A missing or unknown base counts as changed (fail open: run the gate rather than skip it).
set -u
base="${1:-}"; shift || true
if [ -z "$base" ] || printf '%s' "$base" | grep -Eqx '0+' || ! git cat-file -e "$base^{commit}" 2>/dev/null; then
  echo true; exit 0
fi
if [ -n "$(git diff --name-only "$base" HEAD -- "$@" 2>/dev/null | head -1)" ]; then echo true; else echo false; fi
