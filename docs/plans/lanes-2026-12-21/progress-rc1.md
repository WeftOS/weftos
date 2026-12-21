# Lane 086-rc1-bump progress report, 2026-12-21

Branch `lane/086-rc1-bump`, cut from `origin/target-0.8.6` (`6ccbccc7e`). Local commits only; nothing was
pushed, tagged, signed or published. The tag steps are in `rc1-tag-runbook.md` (same directory).

## What is done

1. Bump commit `fe161a1fa`, `chore(release): bump to 0.8.6-rc.1`: 16 files, 172 insertions and 172 deletions.
2. Runbook `docs/plans/lanes-2026-12-21/rc1-tag-runbook.md`.
3. The bump is produced by a script kept with the lane logs (`086/rc1/bump.sh`, outside the repository
   because it is a one-shot helper). It takes an explicit file list, is idempotent, regenerates lockfiles
   offline and refuses if a third-party lock entry moves.

### Finding: the version is not `0.8.5-rc.2`

The base carries `0.8.5`, the stable version. `[workspace.package] version` is at `Cargo.toml:230`; lines
445 to 497 are literal `[workspace.dependencies]` pins at `0.8.5`. The string `0.8.5-rc.2` survives only in
dated docs and in a `tree` label in `scripts/bench/baseline.json`. The tag `v0.8.5` exists locally on
`c56b4637a`; `v0.8.5-rc.1` is the only 0.8.5 rc tag (the `rc.2` version was a working version, never tagged).

### What the bump touches (mirrors `223e8eacc` "release: 0.8.5" and `14df60b07` "rc.1 to rc.2")

| Area | Detail |
|---|---|
| `Cargo.toml` | `[workspace.package] version` plus 44 literal workspace pins (45 occurrences of the new version) |
| Member manifests | `clawft-edge-pad`, `clawft-kernel` (2 pins), `clawft-wasm`, `exo-dag`, `weftos-store`, `weftos-substrate-envelope` (own version and one pin), `tools/weftos-seed-store` |
| `agents/catalog.json` | 31 `version` fields |
| `docs/src/public/facts.json` | `version` and `latest_release` |
| Docs quoting the workspace version | `adr-001` (version line), `adr-131` (the `weftos-pq-sign` pin) |
| Lockfiles | `Cargo.lock` (76 entries), `crates/clawft-core/fuzz/Cargo.lock` (5), `tools/seed-drive-d1/Cargo.lock` (1), `tools/weftos-seed-store/Cargo.lock` (1) |

Left alone on purpose: `CHANGELOG.md` and the generated `releases.mdx`; the stable `docker pull` example in
`docs/deployment/release.md`; `since = "0.8.5"` attributes in `node_registry.rs` and `wav.rs`; the
`governance_version` string in a `mesh_noise.rs` test; the `v0.8.5` fixtures in `update_test_support.rs`,
`update_tests_signature.rs` and `tests/scripts/test_docker_tags.sh`; crate README install snippets. Own
versions of `eml-core` (0.1.1), `weftos-leaf-types` (0.1.2), `clawft-treecalc` (0.1.0) are not in lockstep and
were not touched. `crates/clawft-edge-pad/Cargo.lock` is a stale lockfile at 0.6.20 on the base; no earlier
bump touched it, so this one does not either.

### CHANGELOG handling (differs from the lane brief's assumption)

The brief asked to follow how the 0.8.5-rc.* cuts handled `[Unreleased]`. The record is mixed: the
`v0.8.5-rc.1` cut commit (`bac799ca6`) and the 0.8.4-rc.N cuts added a dated rc section; the `rc.1` to `rc.2`
bump (`14df60b07`, "CHANGELOG [Unreleased] heading untouched") did not. This commit follows the second
and does not move `[Unreleased]`, as the brief said. Evidence that it still works: `dist plan
--tag=v0.8.6-rc.1` reports `announcement_is_prerelease: true` and builds the release body from the
`[Unreleased]` section. That section currently holds one entry (the vendor-name pass), so the rc release
notes will be short. Owner choice, listed below.

## How it was verified (commands actually run)

| Check | Command | Result |
|---|---|---|
| Idempotence | ran `bump.sh` twice, `git diff \| shasum` before and after | identical |
| Lockfile scope | `bump.sh` guard, then `git diff -U0` on each lockfile | 76 + 5 + 1 + 1 changed lines, each a `version = "0.8.5"` to `"0.8.6-rc.1"` swap; 0 third-party; the remaining `0.8.5` entries in the lockfiles are `crossbeam` and `tinystr` |
| Locked offline resolve | `cargo metadata --locked --offline --format-version 1` | exit 0 |
| Workspace compile | `scripts/build.sh check` (workspace check, then the extra stages the script runs, ending with the wasm32 ecc-rejection assertion) | exit 0; no `warning` or `error` lines in the log; 6 stages timed, 1s to 10m 13s |
| Clippy | `scripts/build.sh clippy -p clawft-types` (script passes `-D warnings`) | exit 0 |
| Facts | `node scripts/gen-facts.mjs --offline --check` (via `bump.sh --check`) | ok (Cogs numbers not verified: offline) |
| Agent catalog | `node scripts/agents-catalog.mjs --check` | up to date (29 agents, 1 team) |
| cargo-dist plan | `dist plan --tag=v0.8.6-rc.1 --output-format=json` (cargo-dist 0.31.0, `CARGO_NET_OFFLINE=true`) | exit 0; prerelease true; 4 apps; 7 build legs; 71 artifacts; working tree stayed clean |
| Tag patterns | read `release.yml:71` (`v[0-9]+.[0-9]+.[0-9]+*`), `sign-release.sh:29` (same set), `publish-crates.yml:19` (`!contains(github.ref, '-')`) | accept the rc tag; crates publish skipped |
| Diff gate | `DIFF_GATE_BASE=origin/target-0.8.6 scripts/diff-gate.sh --json --base origin/target-0.8.6 --head HEAD` | `failed: 0`, `approved: 0`, `findings: []` |
| Vendor-name check | `scripts/vendor-marks-check.sh` | exit 1, one FAIL, not from this lane: `docs/plans/lanes-2026-12-21/progress-botfix.md` (2 hits, line 6, a vendor name). It is on the base (`7f93a1820`). It will fail gate check 19 and any CI that runs it until that file is fixed or allowlisted by its owner. |

`scripts/diff-gate.sh` also printed three warnings about older unscoped approval rows (approvals lines 56, 70
and 164). They are on the base and unrelated to the bump.

## Not verified

- `scripts/build.sh gate`: not run. It includes the full workspace test run (check 1), which the owner rule
  forbids on this Mac; it also has the container build and Windows clippy checks. The lead or CI owns it.
- `scripts/build.sh release-dry-run`: not run. It is a full `dist`-profile LTO build of four apps for the host
  triple, not a quick or offline check.
- No cross builds (Windows msvc, aarch64-apple-darwin, Linux musl, browser WASM, WASI). The 0.8.5-rc.1 attempt
  failed on three of those; nothing here shows they pass on this tip.
- No test was run. No Rust source file changed (manifests, lockfiles, JSON and Markdown only), so
  `rust-review` was not applicable.
- Runner registration, `WEAVELOGIC_RELEASE_KEY`, the `weftos-cogs` reviewer, and whether PR Gates are green
  are owner facts and were not checked.
- Installer asset names for the tag come from `release.md`, not from a real release.

## Rows drafted

None. The diff gate reported no findings, so no approval rows or ledger entries are needed and
`rows-rc1.toml` and `ledger-rc1.toml` were not created. If other lanes add rows before the tag, they need
their own blob-scoped rows against the final tip.

## Open decisions for the owner

1. Release notes: accept the one-entry `[Unreleased]` fallback, or add a dated `## [0.8.6-rc.1]` section
   (and regenerate `releases.mdx`) before tagging, as the 0.8.5-rc.1 cut did.
2. How the fleet runs the rc. `weaver update` reads only GitHub's `latest` release, which excludes
   prereleases, so it will not offer `v0.8.6-rc.1`. Options (installer, container, or clearing the
   prerelease flag) and their effects are in section 7 of the runbook.
3. Fix or allowlist the vendor-name hit in `progress-botfix.md` (it blocks gate check 19).
4. Which tip gets the tag: this bump is mechanical, so if more lanes land on `target-0.8.6` first, re-run
   the script on the final tip (runbook step 1) rather than tagging this commit.
