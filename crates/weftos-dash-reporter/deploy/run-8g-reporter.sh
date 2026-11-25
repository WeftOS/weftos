#!/usr/bin/env bash
# Start weft-dash-reporter on 8G in a tmux session, pinned to NUMA node 1.
# BUILD ARTIFACT ONLY. Starting it on 8G and issuing the node token BOTH wait on
# Mathew's own go (not a relayed one). Do not run this before that.
#
# Primary attach: POST https://vsgrp-cp.vercel.app/api/nodes/heartbeat with
# report.metrics (vsrgrp.metrics.v1) every 15 s; 8G dials out only.
# CPUs 32-59,96-123 = NUMA node 1 minus 60-63,124-127 (left for josh).
set -euo pipefail
BIN="${BIN:-$HOME/.local/bin/weft-dash-reporter}"
SESSION="${SESSION:-weft-dash-reporter}"
LOG_DIR="${LOG_DIR:-$HOME/.local/state/weft-dash-reporter}"
: "${WEFT_DASH_TOKEN_FILE:?set WEFT_DASH_TOKEN_FILE to the 0600 file holding the node wft_ token}"
: "${WEFT_DASH_NODE_ID:?set WEFT_DASH_NODE_ID to the node-API UUID}"
export WEFT_DASH_TOKEN_FILE WEFT_DASH_NODE_ID
export WEFT_DASH_INSTALLATION_ID="${WEFT_DASH_INSTALLATION_ID:-vsrgrp}"
export WEFT_DASH_OURS="${WEFT_DASH_OURS:-6,7}"
mkdir -p "$LOG_DIR"
if tmux has-session -t "$SESSION" 2>/dev/null; then
  echo "tmux session $SESSION already exists; not starting a second reporter" >&2
  exit 1
fi
# Fails closed (exit 2) without a readable wft_ token; the token is never printed.
tmux new-session -d -s "$SESSION" \
  "numactl --physcpubind=32-59,96-123 --membind=1 \"$BIN\" run >>\"$LOG_DIR/reporter.log\" 2>&1"
echo "started tmux session $SESSION; log $LOG_DIR/reporter.log"
