#!/usr/bin/env bash
# GitHub Actions runner hook: runs after every job (ACTIONS_RUNNER_HOOK_JOB_COMPLETED in the runner's .env).
# A self-hosted runner keeps its _work directory between jobs. Clear what a job could leave behind: the
# job's temp directory (artifacts staged in $RUNNER_TEMP/ci-out) and any stray container of this job.
set -u
[ -n "${RUNNER_TEMP:-}" ] && [ -d "$RUNNER_TEMP" ] && find "$RUNNER_TEMP" -mindepth 1 -maxdepth 1 -exec rm -rf {} + 2>/dev/null
if [ -n "${GITHUB_RUN_ID:-}" ]; then
  podman ps -a --format '{{.Names}}' 2>/dev/null | grep -E "^weftos-ci-[a-z]+-${GITHUB_RUN_ID}-" | xargs -r podman rm -f >/dev/null 2>&1
fi
exit 0
