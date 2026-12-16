#!/usr/bin/env bash
# Disk hygiene for the weftos-ci host. Run from cron or by hand as the CI user.
#   scripts/ci/prune-ci-root.sh [--apply]
# Removes per-job target volumes not used for CI_PRUNE_DAYS days (default 7), run logs older than 30 days,
# leftover work copies, and stopped containers. Without --apply it only prints what it would remove.
# It never touches ~/ci-jobs/<lane> (lane builds are cleaned by their lanes) or the shared cargo homes.
set -u
ROOT="${CI_ROOT:-$HOME/ci-runner}"
DAYS="${CI_PRUNE_DAYS:-7}"
APPLY=0; [ "${1:-}" = "--apply" ] && APPLY=1
act() { if [ "$APPLY" = 1 ]; then "$@"; else echo "would: $*"; fi; }
echo "ci-root: $(du -sh "$ROOT" 2>/dev/null | cut -f1) used; disk: $(df -h "$HOME" | tail -1 | awk '{print $4" free"}')"
for d in "$ROOT"/target/*/*/; do
  [ -d "$d" ] || continue
  if [ -z "$(find "$d" -maxdepth 1 -mtime "-$DAYS" -print -quit 2>/dev/null)" ] && \
     [ -z "$(find "$d" -mindepth 1 -maxdepth 3 -newermt "-$DAYS days" -print -quit 2>/dev/null)" ]; then
    echo "stale target ($(du -sh "$d" | cut -f1)): $d"; act rm -rf "$d"
  fi
done
act find "$ROOT/logs" -type f -mtime +30 -delete
act find "$ROOT/work" -mindepth 1 -maxdepth 1 -mtime +1 -exec rm -rf {} +
act podman container prune -f
