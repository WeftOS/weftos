#!/usr/bin/env bash
# Stop the reporter started by run-8g-reporter.sh. Nothing else on 8G is touched.
set -euo pipefail
SESSION="${SESSION:-weft-dash-reporter}"
tmux kill-session -t "$SESSION" 2>/dev/null || echo "no tmux session $SESSION"
