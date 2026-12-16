# CI on weftos-ci in containers: progress note (WeftOS)

Lane `ci-weftos-ci`, 2026-12-16. Branch `lane/ci-weftos-ci`, base the RC `w2/rc-integration` 90f20dc8d.
Companion note for Tapestry: `docs/tapestry/ci-progress.md` in the Tapestry repository.

Nothing was pushed, registered or published. The live CI image on the host was not replaced
(image id `f043655ea99d` before and after). Two additive image tags were built:
`localhost/tapestry/build:1.95-ci-wasm-tools` (id `dd32fede93a0`; adds `bc`, `binaryen`, `zip` and GNU `time`) and
`localhost/tapestry/build:1.95-ci-wasm-fuzz` (id `72faab419e11`; nightly-2026-12-10, rustc 1.102.0-nightly,
cargo-fuzz 0.13.1; `ci/containers/Containerfile.fuzz`).

## 1. What changed

| Area | Files |
|---|---|
| Image definition (derived from the live chain) | `ci/containers/Containerfile.{base,nextest,wasip1b,wasm,tools,fuzz}`, `ci/containers/build.sh`, `ci/containers/README.md` |
| Runner plumbing | `docs/deployment/weftos-ci-runner.md` (owner steps, section list in the file), `ci/systemd/weftos-ci-runner@.service`, `weftos-ci-prune.{service,timer}` |
| Wrapper and helpers | `scripts/ci/run-in-container.sh`, `run-in-container-selftest.sh`, `ensure-cargo-tool.sh`, `prune-ci-root.sh`, `job-completed-hook.sh`, `affected-crates.py`, `paths-changed.sh` |
| Workflows moved to `[self-hosted, weftos-ci]` | `pr-gates.yml`, `diff-gate.yml`, `wasm-build.yml`, `wasm-browser.yml`, `mcp-server-smoke.yml`, `benchmarks.yml`, `fuzz-nightly.yml`, `site-facts.yml`, `docs-assets.yml` |
| New workflow | `nightly.yml` (04:41 UTC: full test, clippy, check, cargo-audit; not requested, see decision D9) |
| Tooling | `ci/actionlint.yaml` (declares the `weftos-ci` label), `scripts/build.sh` gate check 15 (see section 3) |

Every self-hosted job carries `if: github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository`,
the default `permissions: contents: read`, and no secrets. Build and test steps go through
`scripts/ci/run-in-container.sh`. The container never receives a credential: names matching TOKEN, SECRET,
PASSWORD, PRIVATE, CREDENTIAL are refused with exit 2, and every self-hosted checkout sets
`persist-credentials: false` (the container mounts `.git/config`, where `actions/checkout` would otherwise leave
the job token). The diff gate never fetches after the checkout, so it does not need the stored token.

### What PR Gates now does that it did not

- `kernel-features` (new job): `scripts/build.sh check-kernel-features`, `check-mesh-only`, `check-launcher`. This is
  the job that would have caught the `node_pq` break (section 3).
- `gates-summary` (new job, hosted): the one check to require. It fails when any needed job failed, was
  cancelled or was silently skipped. A skipped job no longer reads as neutral.
- `fork-pr-lint` (new job, hosted): fork pull requests never reach the self-hosted runner; they get a hosted lint.
- `test` split into `test-linux` (self-hosted, targeted crates) and `test-cross-os` (hosted macOS and Windows).
- Push filters now include `'w*/rc-*'` and `'release/**'`, so a release candidate branch is gated.
- `wasm-kernel-no-mesh` takes `--locked`. The voice feature check is a hard gate.
- `fork-pr-lint` runs `cargo metadata --locked` only. It has no `cargo fmt --check`: the RC has 19304 rustfmt
  differences and the original workflow never ran fmt, so adding it would fail every fork pull request.
- `cargo-audit` is pinned to 0.22.2 (the original installed `^0.22`; `build.sh audit` passes `--no-yanked`, which 0.22.1 lacks).
- `cli-reference-drift` links `target` to the container target volume before building (the checks read `target/debug/{weaver,weft}`).

## 2. The wrapper runs scripts under `bash -eo pipefail`

The first version ran the container command under `bash -o pipefail -c` only. A GitHub `run:` step is `bash -e`,
so a multi-line script stopped at the first failing command; in the container a later passing command hid an
earlier failure. Re-running under the corrected wrapper turned two jobs from green to red
(`agents-gate`, `cli-reference-drift`, both real, section 5). Fix: `bash -eo pipefail -c`. The self-test has a case
for it (`errexit-first-fails`, `errexit-or-handled`).

## 3. Owner question 8: why `wasm-kernel-no-mesh` and gate check 15 were not red on the RC

Reproduced at e5212f387 (has the bug; fix is 03e965c17) in a throwaway worktree, in the CI container.

- `cargo check -p clawft-kernel --target wasm32-unknown-unknown --no-default-features` fails with
  `E0433: cannot find node_pq in crate` (2 errors), exit 101. The same check on the host triple also exits 101.
  So the job command and gate check 15 are correct: they fail on that commit.
- A workspace check does not see it: `cargo check --workspace` at the same commit exits **0** (Cargo feature
  unification turns `node_pq` on through another crate). `scripts/build.sh check-kernel-features` (taken from
  03e965c17, run against the old tree) exits **101** with the `node_pq` error.

Root cause: the job and the check were never executed against that code. Five causes stack up:

1. Every push run of PR Gates on `target-0.8.5` since about 2026-11-13 failed at `diff-gate`; all jobs with
   `needs: diff-gate` then show `skipped`, which looks neutral on the checks page.
2. The RC branch `w2/rc-integration` matched no push filter and was never pushed, so no run existed for it.
3. The repository has no branch protection or ruleset, so no check is required.
4. Gate check 15 (`check_kernel_wasm_no_mesh`) only runs when someone runs `scripts/build.sh gate` by hand, and it was a
   SKIP, not a FAIL, when the wasm32 target was missing locally.
5. The plain `check` job is a workspace check, which masks feature-gated breaks (above).

What was changed so it fails: the `kernel-features` job (runs the per-feature matrix, `--no-default-features`
included); `gates-summary` (skipped counts as failure); push filters for `w*/rc-*` and `release/**`;
`--locked` on `wasm-kernel-no-mesh`; and gate check 15 in `scripts/build.sh` now FAILS instead of skipping when
`CI=true` and the wasm32 target is missing. Setting branch protection with "PR gates summary" required is the
owner's step (decision D2).

## 4. Validation (nothing here touched GitHub)

Method: `actionlint` 1.7.7 in a container with `ci/actionlint.yaml`; PyYAML parse of every changed workflow; then
each rewritten job's `run:` steps rendered to a script exactly as written (`uses:` steps skipped) and executed
through the wrapper on the host, in the live image (or the `-tools` tag where the workflow names it).
Exit codes below are the wrapper's. Jobs share a per-job-key target volume, so repeat runs were warm.

### actionlint and YAML

All 10 changed WeftOS workflows parse. actionlint reports shellcheck notes only (info and style:
SC2016 for intentional single-quoted container scripts, SC2129, SC2086, SC2015); on the final tree (3218e411d) the
count of findings that are not shellcheck notes is 0: no syntax, expression, permission or runner-label error. Untouched release workflows add their own shellcheck notes (not in scope).
`cargo metadata --locked` and the fork-lint commands were checked on the Mac; `cargo fmt --all -- --check` exits 1
there (19304 differences, see section 1).

### Wrapper self-test

`scripts/ci/run-in-container-selftest.sh` on the host, before the `-e` change: 17 cases, all passed (exit
codes, hidden failure markers, tmpfs `/tmp` and `TMPDIR`, unix socket, overlay isolation, shared cargo home,
target volume, runtime dir, network on and off, secret refusal). The final run with the two `-e` cases added
(18 cases) printed `selftest: all passed`. Two same-second cases once shared a log file and the failure scan read
the earlier case's marker; the log name now includes the pid.

### Job runs

PASS means the wrapper exited 0 on the RC plus this lane's edits (5d6f881b5, then the small edits in 3218e411d, which changed only `with:` keys, the tools image and the wrapper log name).

| Job (workflow) | Result | Note |
|---|---|---|
| weftos-design | PASS | |
| wasm-kernel-no-mesh | PASS | fix 03e965c17 is in the RC |
| kernel-features | PASS | `check-kernel-features`, `check-mesh-only`, `check-launcher` |
| voice-feature-check | PASS | hard gate now |
| wasm-host-check | PASS | 145 tests in clawft-wasm-host |
| wasm-browser-check | PASS | |
| check | PASS | after the Containerfile pin fix (section 5) |
| docs-build | PASS | |
| ui-check | PASS | 22 lint warnings, 0 errors |
| cargo-audit | PASS | with 0.22.2 |
| mcp-server-smoke (smoke) | PASS | stateless and stateful smoke |
| test-linux | PASS | targeted crates; 928 tests passed, 1 skipped |
| experimental-attention | PASS | 17 tests |
| onnx-features | PASS | 74 tests |
| wasm-size | PASS | within budget |
| wasm-build | PASS | build, optimize, size gate, profile |
| wasm-browser (build-browser-wasm) | PASS | needs `GITHUB_REF_NAME`, set by the runner |
| browser-wasm-bundle-size | PASS | |
| docs-assets (build-assets) | PASS | built the knowledge base |
| graphify-vision-extract | PASS | |
| assess | PASS | |
| binary-size | PASS | |
| graphify-lang-all, graphify-full | PASS | |
| fuzz-nightly (`routing_config_parsing`, 30 s, fuzz image) | PASS | 1,503,067 runs in 34 s |
| clippy | FAIL (real) | section 5 |
| npm-audit | FAIL (real) | section 5 |
| site-facts (check) | FAIL (real) | section 5 |
| agents-gate | FAIL (real) | section 5 |
| cli-reference-drift | FAIL (real) | section 5 |
| benchmarks | FAIL (real) | the build and run step passes (it needed GNU `time` in the image); the regression check fails against a stale baseline, section 5 |

## 5. Real findings on the RC (the gates are right to be red)

None of these are wrapper or workflow bugs. They are in the RC tree, found by running the gates. Fixing them
is application work outside this lane.

| Gate | Finding | Fix |
|---|---|---|
| `clippy` (`build.sh clippy`) | `crates/vendor-tapestry-bots/{bot-hostd,bot-journal}` test code uses `tempfile::` but neither manifest declares it (E0433 in 17 places, `--all-targets`) | add `tempfile` as a dev-dependency (Cargo.toml: owner diff gate) |
| `npm-audit` | `clawft-ui` lockfile: 1 critical (vite, GHSA-p4f5-76q4-ffq7) and 8 moderate | bump vite and the moderate set |
| `site-facts` | `docs/src/public/facts.json` and the README facts block are stale (v0.8.4, 128 ADRs, 66 crates; tree is 0.8.5-rc.2, 132 ADRs, 90 crates) | `scripts/build.sh gen-facts --update-readme` |
| `agents-gate` | `agents/catalog.json` is stale | `node scripts/agents-catalog.mjs` |
| `cli-reference-drift` | `docs/reference/cli.md` lacks the `--json` option line under `weaver mesh peer`; `docs/reference/rpc.md` lacks the `mesh.bot.call` row | `scripts/build.sh gen-cli-reference` and `gen-rpc-reference` |
| `benchmarks` (regression check) | `scripts/bench/baseline.json` is from 2026-02-17 (binary_size_kb 4710); the tree now builds 19926 KB, so the 10 percent check fails for any build | re-record the baseline with `scripts/bench/save-results.sh` on a quiet host |
| `check` (found by the new job, fixed here) | `ci/containers/Containerfile.wasm` installed wasm-bindgen-cli through an `ARG`, which `scripts/check-wasm-bindgen-pin.sh` reads as unpinned | literal `0.2.130` in the `RUN` line (matches `Cargo.lock`) |

## 6. Stays on GitHub-hosted runners, and why

| Workflow / job | Why |
|---|---|
| `release.yml` (all jobs), `release-docker.yml`, `release-kb.yml`, `release-sbom.yml`, `release-wasi.yml`, `release-gate.yml`, `publish-crates.yml` | Release, sign, publish and Docker jobs use credentials, OIDC or other operating systems. Not touched: nothing here is certainly safe to move. |
| `pr-gates.yml` `test-cross-os` | macOS and Windows runners. |
| `pr-gates.yml` `browser-wasm-tests`, `smoke-test`, `vscode-panel-build` | Browser or VS Code toolchain, GitHub-hosted image (kept as they were). |
| `pr-gates.yml` `fork-pr-lint`, `gates-summary` | Must run for fork pull requests and must not depend on the self-hosted host. |
| `wasm-browser.yml` `build-browser-wasm-release` | Tag-only release build that publishes. |
| `site-facts.yml` `publish`, `docs-assets.yml` `publish-assets` | Hold a write token to publish; guarded to same-repository runs. |

## 7. Gate results, and what is not verified

### Diff gate (`scripts/diff-gate.sh`, run on the host, `cargo` and `gh` on PATH)

| Run | Exit | Result line |
|---|---|---|
| lane tip 3218e411d, `--base 90f20dc8d`, no rows | 1 | 31 files changed, 9 failed, 1 approved. FAIL `ci-workflow` on benchmarks, diff-gate, docs-assets, fuzz-nightly, mcp-server-smoke, nightly, site-facts, wasm-browser, wasm-build. `pr-gates.yml` is approved by the existing unscoped row. Nothing else is flagged (`ci/`, `scripts/ci/`, `scripts/build.sh` do not trip a rule). |
| scratch copy with the rows applied (scratch base = 90f20dc8d plus the rows; the lane commits cherry-picked on top, same blobs), `--base <scratch base>` | 0 | 31 files changed, 0 failed, 10 approved (JSON: `failed 0, approved 10, findings 10`). |
| `--ledger-hash docs/plans/lanes-2026-12-13/ci-gate-rows-draft.toml` | 0 | 9 rows parse and hash. |

The scratch copy lived in a throwaway worktree and a throwaway lane directory on the host; neither
`config/diff-gate-approvals.toml` nor the ledger was touched in this branch. In the scratch the rows were in the
base tip's approvals file, which is how the gate trusts a row; a real approval needs the rows in the owner's
approvals file and ledger.

### Not verified

- Nothing ran on GitHub. No workflow was dispatched, so job `if:` expressions, `needs:`, the matrix in
  `pr-gates.yml`, `concurrency`, `schedule` and `workflow_run` triggers are checked by actionlint and by reading
  only. The `fork-pr-lint` and `gates-summary` jobs were never executed; their commands ran locally.
- The fork-pull-request guard was not exercised with a real fork pull request.
- `nightly.yml` `full-test` (the full workspace suite) was not run, by the owner's targeted-tests rule. Its
  clippy, check and cargo-audit commands are the same as the PR jobs and passed.
- `site-facts` `publish`, `docs-assets` `publish-assets` and the `wasm-browser` release job were not run (hosted,
  need tokens). Release workflows are untouched.
- `benchmarks`: step 1 ran; the numbers on a shared host were not meaningful and the regression step fails on the stale baseline.
- `fuzz-nightly`: one target, 30 seconds. The workflow's own matrix and duration were not run.
- Runner registration, `config.sh`, the systemd unit install, the prune timer and the Windows-side WSL keep-alive
  were not performed or tested: registering needs the owner's token. The unit file and the doc are written from
  the host's facts but have not been started on a registered runner.
- Capacity under six simultaneous jobs from several lanes: the slot lock is taken once per case in the selftest, but a real
  six-way concurrent run, with lock contention against other lanes, was not.
- Only the jobs that run on Linux were run. `test-cross-os` (macOS, Windows) and the hosted jobs were not.
- The CI image on the host was never rebuilt from the Containerfiles in a clean environment (the brief forbids
  replacing the live image). `build.sh` was exercised for the `tools` and `fuzz` tags only; the base, nextest,
  wasip1b and wasm Containerfiles are derived from the live image's history and `--check-pins`, not rebuilt.

## 8. Owner decisions

- D1 Fork pull requests (public repo). The guard keeps fork code off the host, but the repository setting
  "Require approval for all outside collaborators" should also be on, and the runner group must not allow
  public repositories beyond this one. Section 3 of `docs/deployment/weftos-ci-runner.md`.
- D2 Branch protection: require the check "PR gates summary" (and nothing else). Today nothing is required.
- D3 Same-repository pull requests and Dependabot run on the host with the host's network. They are trusted by
  design; anyone who can push a branch can run code there.
- D4 The diff gate runs natively on the host (it builds `tools/diff-gate-tokens` from the trusted base) and needs
  `cargo` and `gh` on the runner's PATH. The unit file sets PATH to `~/.cargo/bin` first.
- D5 Image tags: `1.95-ci-wasm-tools` (`dd32fede93a0`) and `1.95-ci-wasm-fuzz` (`72faab419e11`) are built next to the live image and nothing points at them until you accept the workflows; the live `1.95-ci-wasm` is unchanged (`f043655ea99d`).
- D6 `benchmarks.yml` on a shared host is noisy against `scripts/bench/baseline.json`; the regression threshold is 10 percent.
- D7 New push filters `w*/rc-*` and `release/**` mean every RC push runs the whole PR Gates set.
- D8 Windows side of WSL keep-alive (`.wslconfig`, a scheduled task that starts the distro) is in the guide
  and was not exercised.
- D9 `nightly.yml` is an addition. Remove it if you do not want a nightly full-suite run; its commands are the
  PR Gates commands.
- D10 Gate rows: `docs/plans/lanes-2026-12-13/ci-gate-rows-draft.toml` (proposed, not applied).
- D11 The `test` job was renamed `test-linux` and `test-cross-os`; any required-check setting that names `test`
  must change (use the summary job).
- D12 The RC findings in section 5 turn the gates red on first run. Decide whether to fix them first or to start with
  `gates-summary` as required only once they are green.
