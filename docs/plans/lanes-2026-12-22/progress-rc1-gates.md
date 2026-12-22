# 0.8.6-rc.1: CI runners, first PR Gates run, and what blocks the tag

Date: 2026-12-22. Branch `target-0.8.6`. Companion to `docs/plans/lanes-2026-12-21/rc1-tag-runbook.md`.

## State

| Item | State | Evidence |
|---|---|---|
| `origin/target-0.8.6` | `d73ae5897` (changelog commit on top of the rc.1 bump) | pushed 2026-12-22 on the owner's go |
| Tag `v0.8.6-rc.1` | **not created, not pushed** | the owner's go is conditional on green PR Gates (runbook section 3.1) |
| Self-hosted runners | six repo-level runners, `weftos-ci-weftos-1` to `-6`, label `weftos-ci`, all online | `gh api repos/WeftOS/weftos/actions/runners` |
| Fork-PR approval policy | `all_external_contributors` (was `first_time_contributors`) | set by the owner's decision, read back through the API |
| Changelog | dated `## [0.8.6-rc.1] - 2026-12-21` section; `releases.mdx` regenerated | commit `d73ae5897`; `dist plan` reports a prerelease |
| Diff gate on the pushed tip | 0 failed, 0 findings | `scripts/diff-gate.sh --base origin/target-0.8.6` |

## What happened on the first runs

1. **Runners were never registered before today.** No PR Gates run on `target-0.8.5`, `master` or `target-0.8.6` has
   been green in recent history; they queued on the missing runners and were cancelled. So the failures below are
   first-time findings, not regressions measured against a green baseline.
2. **The post-job hook killed its siblings (fixed on the host, repo fix committed).**
   `scripts/ci/job-completed-hook.sh` removed containers matching `weftos-ci-<kind>-<run id>-`. All jobs of one run
   share that prefix, so the first job to finish removed every other job's container and their steps died with
   `run-in-container: exit 143` seconds after starting. 23 of 30 jobs failed this way on the first run.
   The hook now also matches the run attempt and the job key (`weftos-ci-<kind>-<run id>-<attempt>-<job key>-<pid>`),
   and does nothing when `GITHUB_JOB` is empty. Installed on the CI host; the repo copy is commit `cd03bdfbe`
   (local, not pushed). After the fix, a re-run of the failed jobs passed 24 of 31.
   Open check: that the runner exposes `GITHUB_JOB` to the hook. If it does not, container cleanup is skipped and
   the `--rm` on `podman run` still removes finished containers.

## The six remaining failures (run 51068562156, attempt 2)

| Job | Cause | Fix | Owner decision |
|---|---|---|---|
| Binary size check | `weft` release binary 22.13 MB, budget 21 MB. The budget was set at 19.45 MB as a ratchet. About +2.7 MB since, most likely from the aws-lc-rs TLS provider (PQ key exchange), ML-DSA and the mesh-bot host. Attribution not measured. | raise the budget with evidence, or shrink | yes, a ratchet raise |
| VSCode panel build | panel wasm raw 4586 KB over 4500 KB, gzip 1611 KB over 1600 KB (budget in `scripts/bench/check-bundle-size.sh` and `docs/architecture/wasm-bundle-size.md`) | raise the budget, both files | yes |
| CLI reference drift | `docs/` CLI reference lacks the `weaver bot` section added with the mesh-bot host | regenerate with `scripts/gen-cli-reference.sh` from a debug build | no |
| npm audit | two high advisories: `parse5` (GHSA-wp8c-jm64-5g84) through `hast-util-raw` | `npm audit fix` in the affected lockfile | no |
| Windows tests | `clawft-platform process::tests::test_run_with_working_dir` runs `pwd` in `/tmp`; Windows returns "The directory name is invalid" | `#[cfg(unix)]` on the test | no |
| Browser WASM regression suite | the workflow step runs `scripts/build.sh browser-docker-smoke`, a command `build.sh` does not have | add the command (runs `scripts/ci/browser-harness-docker-smoke.sh`) or point the step at the script | no |

## Fixes prepared (local commits above `d73ae5897`)

| Failure | Commit | Note |
|---|---|---|
| post-job hook | `cd03bdfbe` | job-scoped container match |
| Windows test | `ff1e78036` | `#[cfg(unix)]` |
| browser docker smoke | `6c3ec05d8` | new `build.sh browser-docker-smoke` command |
| npm audit | `df64d2d93` | `docs/src` lockfile: parse5 8.1.1, hast-util-raw 9.2.2, entities 9.0.0 (node >=20.19; docs build uses 20 and 22) |
| panel wasm budget | `fb76a0780` | 4500/1600 KB to 4800/1700 KB; measured 4586/1611 KB |
| CLI reference | `2d3b8ee09` | regenerated from debug binaries built from `d73ae5897`; additions only (`weaver bot`, `weaver identity`) |
| binary budget | `c7c06f1ab` | 21 MB to 25 MB, set by the owner; measured 22.13 MB; `cargo bloat --crates`: `aws_lc_sys` 1.3 MiB (7.4% of .text), about half the growth |

## Next steps, in order

1. Fix the four mechanical items and prepare the two budget raises with their evidence, in local commits.
2. Owner go for one push of those commits to `target-0.8.6`.
3. Wait for PR Gates green on the new tip.
4. Owner go (already given for the tag, conditional on green): create `v0.8.6-rc.1` on the green tip and push the tag.
5. Owner approves the signing job in the `weftos-cogs` environment; install by tag on one node; PQ cutover dry run, one
   node at a time, node daemon stopped.

## Side finding: Lean proofs

WeftOS has no Lean proofs. The only Lean project on the machine is the upstream ruvector `formal/lean`: core Lean
only (the manifest lists no packages, so no Mathlib), one file (`Gated.lean`, routing and gating bounds), nothing
about post-quantum signatures. Recommended shape if we start: a protocol layer in core Lean (cutover rule,
downgrade refusal, dual-signature acceptance, capability attenuation, governance rule order), then a separate
Mathlib project for the ML-DSA arithmetic spec only. Neither proves the Rust `ml-dsa` crate; that needs a bridge
(Aeneas or hax) or a verified backend. Parked until 0.8.6 is out.
