# weftos-ci runner: install and operations guide

Audience: the repo owner. Everything here is a step you run yourself. Nothing in the repo registers a runner,
and no agent holds a registration token.

The CI for this repo runs on one host, the `weftos-ci` WSL distro (rootless podman), through GitHub
self-hosted runners labelled `weftos-ci`. Every build and test step runs inside the CI container image
through `scripts/ci/run-in-container.sh`. The same host and slot pool serve the Tapestry repo
(`docs/tapestry/ci-runner.md` there points back to this guide).

Contents

1. [How it fits together](#1-how-it-fits-together)
2. [Before you start](#2-before-you-start)
3. [Fork pull requests (public repo): read this first](#3-fork-pull-requests-public-repo-read-this-first)
4. [Runner groups and registration](#4-runner-groups-and-registration)
5. [Install a runner](#5-install-a-runner)
6. [Keep it running (systemd, WSL)](#6-keep-it-running-systemd-wsl)
7. [Capacity: 6 slots](#7-capacity-6-slots)
8. [Cleanup](#8-cleanup)
9. [Recover a stuck job](#9-recover-a-stuck-job)
10. [Images: rebuild and pin](#10-images-rebuild-and-pin)
11. [Branch protection and required checks](#11-branch-protection-and-required-checks)
12. [Which jobs stay on GitHub-hosted runners](#12-which-jobs-stay-on-github-hosted-runners)

## 1. How it fits together

- A workflow job says `runs-on: [self-hosted, weftos-ci]`. GitHub hands it to a runner process on the host.
- The job checks out the repo into the runner's `_work` directory, then calls
  `scripts/ci/run-in-container.sh -- <command>` (or `-c '<script>'`).
- The wrapper takes one of 6 slot locks, starts a throwaway container from the CI image, mounts the checkout
  read-only with a writable overlay that is thrown away, and runs the command. The container gets a tmpfs
  `/tmp` and `HOME`, a persistent per-job cargo target volume, a shared cargo home, and `/out` for artifacts.
  It never receives a token or a secret: environment names matching TOKEN, SECRET, PASSWORD, PRIVATE or
  CREDENTIAL are refused.
- The command runs under `bash -eo pipefail -c`, the same as a GitHub `run:` step: the first failing command in a
  multi-line script ends the job. (Without `-e` a later passing command hides an earlier failure; the first
  validation run reported two red gates as green that way.)
- The wrapper's exit code is the command's. If the command exits 0 but the log holds a cargo or test failure
  marker (`could not compile`, `test result: FAILED`, `error: test run failed`, ...), the wrapper exits 1 and
  names the line.
- Artifacts leave the container through `/out`, which is `$RUNNER_TEMP/ci-out` on the host. Later host steps
  (`actions/upload-artifact`) read from there.

Workflows that use this: `pr-gates.yml`, `diff-gate.yml`, `wasm-build.yml`, `wasm-browser.yml`,
`mcp-server-smoke.yml`, `benchmarks.yml`, `fuzz-nightly.yml`, `site-facts.yml`, `docs-assets.yml`,
`nightly.yml`.

## 2. Before you start

On the host, as the CI user (a dedicated `ci` user in the `weftos-ci` distro is cleaner than your own login if you
want the runners separate from your own login):

```sh
podman --version                       # 5.x, rootless
systemctl --user is-system-running     # "running"; /etc/wsl.conf has [boot] systemd=true
loginctl show-user "$USER" | grep Linger   # Linger=yes (section 6 if not)
podman image exists localhost/tapestry/build:1.95-ci-wasm && echo image ok
```

Images needed by some jobs beyond the base CI image are built from `ci/containers/` (section 10). Jobs that
need them fail loudly when the image is missing; they never fall back silently.

Packages the runner itself needs on the host (not in the container): `git`, `curl`, `jq`, `tar`, `gh`, and a
rustup toolchain with `cargo` in `~/.cargo/bin`. Only the diff gate needs the last two: it runs natively, builds
its token helper (`tools/diff-gate-tokens`) with `cargo`, reads manifests with `cargo metadata`, and looks up the
`diff-gate-approved` label with `gh`. The runner unit puts `~/.cargo/bin` on its `PATH`. Everything else (Rust,
Node, protoc, clang) comes from the CI image. The host needs no Docker.

## 3. Fork pull requests (public repo): read this first

`WeftOS/weftos` is public. Anyone can open a pull request from a fork, and a pull request runs the code in the
fork's branch. On a self-hosted runner that means a stranger's code runs on your host. The workflows are built
so that never happens, and these repo settings back it up. Please set them.

What the workflows do:

- Every self-hosted job carries this guard, so a fork pull request skips it:
  `if: github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository`
- Fork pull requests get a hosted lint-only job (`fork-pr-lint`: `cargo metadata --locked`, so the lockfile must be consistent; no format check, the tree is not rustfmt-clean)
  on a GitHub-hosted runner with a read-only token. Those run no build script and no proc macro.
- No workflow uses `pull_request_target` with a checkout of the pull request head. The `workflow_run` workflows
  (`site-facts.yml`, `docs-assets.yml`) act only when the triggering run came from this repository.
- Workflows default to `permissions: contents: read`. Jobs that need more (benchmarks comment on PRs,
  `docs-assets` publish, the release workflows) say so at job level; the ones that run on the self-hosted
  runner never put the token into the container.
- `diff-gate.yml` picks its runner by expression: a fork pull request runs the gate on a hosted runner, anything
  else on `weftos-ci`. The gate script comes from the protected base, not from the pull request.

Settings you set in the GitHub UI (Settings, then Actions, then General):

1. Fork pull request workflows from outside collaborators: **Require approval for all outside collaborators**.
2. Fork pull request workflows in private repositories (Tapestry is private, so this matters less there):
   leave **Send write tokens to workflows from pull requests** and **Send secrets and variables to workflows
   from pull requests** unchecked.
3. Runner groups (section 4): the `weftos-ci` group allows the repository by name, not "all repositories".

No credential in the container: the container mounts the checkout, including `.git/config`, so every
self-hosted job checks out with `persist-credentials: false`. Without it `actions/checkout` leaves the job
token in `.git/config` as an extraheader, where any command in the container could read it. The wrapper also
refuses env names that look like tokens or secrets. The diff gate runs natively, not in a container, and never
fetches after the checkout (`fetch-depth: 0` brings the history), so it does not need the stored token either.
Keep that setting on any new self-hosted job.

Trust note, a decision for you: a pull request from a branch **in this repository** is treated as trusted and
runs on the host. That includes branches opened by Dependabot or by anyone you have given write access. If you
want Dependabot pull requests on hosted runners only, add `github.actor != 'dependabot[bot]'` to the guard.

## 4. Runner groups and registration

You register the runner. The repo holds no token and no step does it for you.

Two ways, pick one per repo:

**A. Organization runner group (recommended for the shared host).** In the org settings, Actions, Runner groups:
create a group `weftos-ci`, select the repository `weftos` by name, and turn on **Allow public repositories**
(a public repo cannot use an org group without it). Repeat in the org that owns the private Tapestry repo with a
group that selects only that repo; do not enable the public-repositories switch there.

**B. Repository-level runners.** Settings, Actions, Runners, New self-hosted runner, in each repo. No group,
simplest, no org admin needed.

The registration token comes from the GitHub UI (the New self-hosted runner page, or the runner group's page).
It is valid for one hour and is yours: never paste it into a chat, a ticket, a script or a workflow. Use it once
on the host in the next section.

## 5. Install a runner

The host runs 6 runner processes per repo (see section 7). Do the steps below for `weftos-1` through
`weftos-6`; the Tapestry repo uses `tapestry-1` through `tapestry-6`. The GitHub UI page for "New self-hosted
runner" shows the exact download URL and checksum for the current runner version; use those.

```sh
# As the CI user. N is 1..6.
mkdir -p ~/actions-runners/weftos-N && cd ~/actions-runners/weftos-N
# Download and verify the runner tarball exactly as the New self-hosted runner page shows (curl, sha256sum, tar xzf).

# Register. The token is pasted at the prompt or passed once in the environment of this one command.
./config.sh --url https://github.com/<org>/<repo> \
            --labels weftos-ci \
            --name "weftos-ci-weftos-N" \
            --runnergroup weftos-ci \
            --work _work \
            --unattended
# For repository-level runners (way B) leave out --runnergroup.
```

The label `weftos-ci` is the only custom label; `self-hosted` is added by GitHub. Persistent runners (not
`--ephemeral`) are intended: the per-job target volumes live on the host, so builds stay incremental.

Set the post-job hook so the runner's temp directory and any stray container are cleared after every job.
Copy `scripts/ci/job-completed-hook.sh` to a stable place first (a repo checkout moves):

```sh
mkdir -p ~/ci-runner/bin
cp <repo>/scripts/ci/job-completed-hook.sh <repo>/scripts/ci/prune-ci-root.sh ~/ci-runner/bin/
chmod +x ~/ci-runner/bin/*.sh
echo "ACTIONS_RUNNER_HOOK_JOB_COMPLETED=$HOME/ci-runner/bin/job-completed-hook.sh" >> ~/actions-runners/weftos-N/.env
# The runner reads PATH from its .env file or its .path snapshot, not from the unit: put cargo on it for the diff gate.
echo "PATH=$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" >> ~/actions-runners/weftos-N/.env
```

Then start it under systemd (next section) rather than with `run.sh` in a terminal.

To remove a runner you need a removal token, also from the UI: stop its unit, then
`./config.sh remove --token <removal token>` in its directory.

## 6. Keep it running (systemd, WSL)

The distro already has `systemd=true` in `/etc/wsl.conf` and the user lingers (verified on this host). Check
again after any rebuild of the distro:

```sh
loginctl show-user "$USER" | grep Linger          # Linger=yes
sudo loginctl enable-linger "$USER"               # only if it says no
```

Install the unit and start the runners:

```sh
mkdir -p ~/.config/systemd/user
cp <repo>/ci/systemd/weftos-ci-runner@.service ~/.config/systemd/user/
systemctl --user daemon-reload
for n in 1 2 3 4 5 6; do systemctl --user enable --now weftos-ci-runner@weftos-$n.service; done
systemctl --user list-units 'weftos-ci-runner@*'
journalctl --user -u weftos-ci-runner@weftos-1 -f       # the runner's log
```

The instance name after the `@` is the runner's directory name under `~/actions-runners/`.

WSL stops a distro (and its user services) when nothing is attached to it, even with systemd enabled. To
survive a Windows reboot or an idle spell, make Windows start the distro and keep one process alive. Both are
one-time steps on the Windows side, not repo changes:

1. A scheduled task, trigger "At startup" (run whether or not a user is logged in), action:
   `wsl.exe -d weftos-ci -u <ci-user> --exec /bin/sleep infinity`
2. In `%UserProfile%\.wslconfig`, under `[wsl2]`, `vmIdleTimeout=-1` on WSL versions that support it.

Not verified here: the Windows-side task and `.wslconfig` (this guide was written from the Linux side only).
After you set them, reboot Windows once and confirm `systemctl --user list-units 'weftos-ci-runner@*'` shows
the runners active without anyone logging in, and that the runners show as Idle in the GitHub UI.

## 7. Capacity: 6 slots

The host runs at most 6 containers at once. The limit is a set of file locks, `~/ci-jobs/slot1.lock` to
`slot6.lock`, taken by `run-in-container.sh` for the life of the container. The same locks are used by the lane
job runner (`~/ci-jobs/run-job.sh`), so interactive lane builds and workflow jobs share the 6 slots and never
oversubscribe the machine. A job that finds all 6 taken waits (up to 3 hours by default) and says so in its log.

Each container is capped at 8 CPUs, 20 GB of memory and 8192 processes. Six at once on a 24-thread host
oversubscribes the CPU by design; they share, the limits stop a single job taking everything.

Runner processes: 6 per repo is a reasonable maximum (a fan-out of 6 jobs in one workflow). Twelve runner
processes in total are fine: a runner whose job is waiting for a slot costs only an idle process. Fewer runners
per repo is a smaller maximum fan-out; the slot locks cap the machine either way.

To change the slot count for the wrapper, set `CI_SLOTS` (and create the extra lock files); do not change it
without also changing the lane runner.

## 8. Cleanup

What accumulates and where:

| What | Where | Cleaned by |
|---|---|---|
| Runner workspace (the checkout) | `~/actions-runners/<runner>/_work/` | The runner re-uses and wipes it per job (`actions/checkout` cleans). |
| Job temp and artifacts staged in `/out` | `$RUNNER_TEMP`, under `_work/_temp` | The post-job hook (`job-completed-hook.sh`). |
| Per-job cargo target volumes | `~/ci-runner/target/<kind>/<job>/` | `prune-ci-root.sh` (volumes unused for 7 days). |
| Run logs | `~/ci-runner/logs/<kind>/` | `prune-ci-root.sh` (older than 30 days). |
| Cargo registry, git and installed tools | `~/ci-jobs/cargo-home-<kind>/` | Not pruned; wipe it by hand if it grows. |
| Stopped containers, dangling images | podman storage | `prune-ci-root.sh` (stopped containers). |

Preview, then schedule:

```sh
~/ci-runner/bin/prune-ci-root.sh              # dry run: prints what it would remove
~/ci-runner/bin/prune-ci-root.sh --apply

cp <repo>/ci/systemd/weftos-ci-prune.service <repo>/ci/systemd/weftos-ci-prune.timer ~/.config/systemd/user/
systemctl --user daemon-reload && systemctl --user enable --now weftos-ci-prune.timer
```

Disk check: `df -h ~` and `du -sh ~/ci-runner ~/ci-jobs/cargo-home-* ~/.local/share/containers`. A cold cargo
target for the workspace is large; if the disk is under 15% free, `prune-ci-root.sh --apply` first, then wipe
the biggest `~/ci-runner/target/<kind>/<job>` by hand. A wiped target only costs one slow build.

The prune script never touches `~/ci-jobs/<lane>` (agent lane scratch, cleaned by the lanes) or the images.

## 9. Recover a stuck job

Start with what is running:

```sh
podman ps --format '{{.Names}}\t{{.Status}}\t{{.RunningFor}}'     # containers are named weftos-ci-<kind>-<run>-<job>-<pid>
ls -l ~/ci-jobs/slot*.lock; flock -n ~/ci-jobs/slot1.lock true && echo "slot1 free" || echo "slot1 held"
journalctl --user -u 'weftos-ci-runner@*' --since '2 hours ago' | tail -50
```

1. **Cancel in GitHub first.** Cancel the run in the Actions tab. The runner stops the step; the wrapper traps
   the signal and kills its container. Wait a minute and re-check `podman ps`.
2. **A container outlives its job.** Kill that one by name (never `pkill` by pattern; that can kill another
   job's build): `podman kill weftos-ci-weftos-<run>-<job>-<pid>` then `podman rm -f` the same name.
3. **A runner shows Offline or the job hangs "Waiting for a runner".** `systemctl --user status
   weftos-ci-runner@weftos-N`, then `systemctl --user restart weftos-ci-runner@weftos-N`. A job that was
   running on it fails and is retried by re-running the job in the UI.
4. **All 6 slots held but nothing is running.** A lock is released when its process exits, so a held lock means
   a live process. Find the holder: `fuser -v ~/ci-jobs/slot*.lock` (or `lsof ~/ci-jobs/slotN.lock`), and kill
   that PID only if its job is confirmed dead. Lane builds started from `~/ci-jobs/run-job.sh` hold slots too.
5. **"database is locked" from podman** under heavy load: the wrapper retries; if it keeps failing, the host is
   overloaded. Check `uptime` and `podman ps`; let jobs finish, do not restart podman mid-job.
6. **Disk full.** Section 8.
7. **A job passes but the log shows a failure.** The wrapper turns that into exit 1. If a workflow step prints
   one of the markers but is not run through the wrapper, wrap it.
8. **Nothing works and you want a clean slate.** Stop the runners
   (`for n in 1 2 3 4 5 6; do systemctl --user stop weftos-ci-runner@weftos-$n; done`), `podman rm -f
   $(podman ps -aq)`, `rm -rf ~/ci-runner/target/*/*`, start the runners again. This loses only caches.

## 10. Images: rebuild and pin

`ci/containers/README.md` has the full detail. Short form:

- The live base image is `localhost/tapestry/build:1.95-ci-wasm`. Do not rebuild it casually: the workflows,
  the lane job runner and the Tapestry CI all use it. The Containerfiles under `ci/containers/` reproduce the
  layer chain (base, nextest, wasip1b, wasm) so it can be rebuilt on a fresh host.
- Two additive images extend it. They are tags, not replacements:
  - `localhost/tapestry/build:1.95-ci-wasm-tools`: adds `bc`, `binaryen` (wasm-opt) and `zip` (size gates,
    benchmarks, the wasm bundle).
  - `localhost/tapestry/build:1.95-ci-wasm-fuzz`: adds the pinned nightly toolchain, `rust-src` and
    `cargo-fuzz` (the nightly fuzz job).
- Build the additive images once, as the CI user, from a checkout:

  ```sh
  ci/containers/build.sh tools
  ci/containers/build.sh fuzz
  ci/containers/build.sh --check-pins     # wasm-bindgen pin versus Cargo.lock
  ```

- `build.sh` skips a tag that already exists unless `FORCE=1`. Bump pins in the Containerfile `ARG` lines, not
  in the workflows.

## 11. Branch protection and required checks

As of 2026-12-16 `master` has no branch protection and no ruleset, so no check is required: a red run blocks
nothing. This is the first reason a broken commit could reach the RC unnoticed (see
`docs/plans/lanes-2026-12-13/ci-progress.md`, Owner question 8). Recommended, your decision:

- Protect the release branches (`master`, and the `w*/rc-*` / `release/**` patterns through a ruleset).
- Require one status check: **PR gates summary** (the `gates-summary` job in `pr-gates.yml`). It fails when any
  needed job failed, was cancelled, or was skipped by something other than the fork guard, so a silently
  skipped gate cannot pass. Requiring the individual jobs instead breaks every time a job is renamed.

## 12. Which jobs stay on GitHub-hosted runners

Stay hosted, deliberately:

| Job | Workflow | Reason |
|---|---|---|
| `test-cross-os` | `pr-gates.yml` | macOS and Windows matrix; the host is Linux. |
| `browser-wasm-tests` | `pr-gates.yml` | Installs headless Chrome and chromedriver, runs a Docker nginx smoke. |
| `smoke-test` | `pr-gates.yml` | Builds and runs a Docker image; the host has podman, not a Docker daemon. |
| `vscode-panel-build` | `pr-gates.yml` | Electron under xvfb (apt packages, a display). |
| `fork-pr-lint`, `gates-summary` | `pr-gates.yml` | Must run for fork pull requests and when the self-hosted jobs do not. |
| `build-browser-wasm-release` | `wasm-browser.yml` | Tag-only: write permissions, attestations, release upload. |
| `publish-assets` | `docs-assets.yml` | Holds a write token and publishes to the CDN release. |
| `publish` | `site-facts.yml` | Holds a write token and uploads a release asset. |
| `release.yml`, `release-docker.yml`, `release-kb.yml`, `release-sbom.yml`, `release-wasi.yml`, `release-gate.yml`, `publish-crates.yml` | release workflows | Publish, sign and registry jobs; untouched on purpose. They hold credentials and some need Docker or other OS runners. Moving them is a separate decision. |
