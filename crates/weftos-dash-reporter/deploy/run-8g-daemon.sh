#!/usr/bin/env bash
# Start the 8G user-space WeftOS node daemon in a tmux session, pinned to NUMA node 1.
# BUILD ARTIFACT ONLY: do not run on 8G without Mathew's explicit go.
#
# The publisher cog (weft-dash-reporter) is placed BY this daemon and inherits its
# CPU affinity and memory policy, so pinning the daemon pins the publisher.
# CPUs 32-59,96-123 = NUMA node 1 minus 60-63,124-127 (left for josh).
set -euo pipefail
WEAVER="${WEAVER:-$HOME/.local/bin/weaver}"
SESSION="${SESSION:-weft-8g-node}"
LOG_DIR="${LOG_DIR:-$HOME/.weftos/logs}"
mkdir -p "$LOG_DIR"
if tmux has-session -t "$SESSION" 2>/dev/null; then
  echo "tmux session $SESSION already exists; not starting a second daemon" >&2
  exit 1
fi
tmux new-session -d -s "$SESSION" \
  "numactl --physcpubind=32-59,96-123 --membind=1 \
     \"$WEAVER\" kernel start --profile user --foreground \
     >>\"$LOG_DIR/weaver-8g.log\" 2>&1"
echo "started tmux session $SESSION; log $LOG_DIR/weaver-8g.log"
