#!/usr/bin/env bash
# Stop the 8G node daemon started by run-8g-daemon.sh (and with it the placed publisher).
set -euo pipefail
WEAVER="${WEAVER:-$HOME/.local/bin/weaver}"
SESSION="${SESSION:-weft-8g-node}"
# INSTANCE = the placed instance id of weft-dash-reporter (see `weaver workload status`).
if [ -n "${INSTANCE:-}" ]; then "$WEAVER" workload stop "$INSTANCE" || true; fi
"$WEAVER" kernel stop 2>/dev/null || true
tmux kill-session -t "$SESSION" 2>/dev/null || true
