#!/usr/bin/env bash
# GitHub Actions runner hook: runs after every job (ACTIONS_RUNNER_HOOK_JOB_COMPLETED in the runner's .env).
# A self-hosted runner keeps its _work directory between jobs. Clear what a job could leave behind: the
# job's temp directory (artifacts staged in $RUNNER_TEMP/ci-out) and any stray container of THIS job.
# Containers are named weftos-ci-<kind>-<run id>-<attempt>-<job key>-<pid> (run-in-container.sh). Several
# jobs of one run share a host, so match the job key too: matching the run id alone would kill the
# containers of every other job in the run the moment one job finished.
set -u
[ -n "${RUNNER_TEMP:-}" ] && [ -d "$RUNNER_TEMP" ] && find "$RUNNER_TEMP" -mindepth 1 -maxdepth 1 -exec rm -rf {} + 2>/dev/null
if [ -n "${GITHUB_RUN_ID:-}" ] && [ -n "${GITHUB_JOB:-}" ]; then
  job_key="$(printf '%s' "${CI_JOB_KEY:-$GITHUB_JOB}" | tr -c 'A-Za-z0-9_.-' '_')"
  pattern="^weftos-ci-[a-z]+-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT:-1}-${job_key}-[0-9]+$"
  podman ps -a --format '{{.Names}}' 2>/dev/null | grep -E "$pattern" | xargs -r podman rm -f >/dev/null 2>&1
fi
exit 0
