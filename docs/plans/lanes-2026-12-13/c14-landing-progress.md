# C14/C5/C3/C2 landing progress (lane weft-c14)

Branch `feat/c14-c21` into the RC, locally. Lane branch `lane/weft-c14`, from RC tip `fb25f2194`.
Date 2026-12-14. Nothing pushed, tagged or published.

## Inventory

- 23 commits on `feat/c14-c21` since the fork point `50c1dce3f` (November). `git cherry -v HEAD feat/c14-c21`
  marked all 23 as `+`: none were in the RC under another SHA, so none were skipped. (c21 fusion guard and
  weftos-dsp are already in the RC from other lanes and are not part of this branch's 23.)
- Diff against the fork point: 207 files, +23,997 / -11. 200 added, 7 modified.
- New crates (both `publish = false`, both `#![forbid(unsafe_code)]`, std-only, no clock, no I/O):
  - `weftos-sensor-health` (C5): vote validation, independence grouping, M-of-N policy, lane state machine,
    fan-out, restore, evidence records. Features: `serde` (default, optional dep). Deps: serde (optional),
    thiserror; dev: serde_json, rand.
  - `weftos-compensator` (C3/C2): leave-one-out innovation gate, E0/E0b fault-injection fixtures, metrics,
    beam-weight ramp. Dep: `weftos-sensor-health`.
- Modified: `weftos-worldmodel-dataset` (new `src/contracts/` typed validation for `pose` pitch/roll/sigma,
  `compensated_vector`, `sensor_health`; `evidence.rs` and `lib.rs` hooks), `contracts/sensors/README.md`,
  `contracts/sensors/vectors/manifest.json` (vectors_version 1 to 2, 77 new evidence vector files),
  ADR-111 (Amendment 1, section 1.6), `Cargo.toml`, `Cargo.lock`.
- New doc: `docs/architecture/sensor-health-tracker.md`.
- Cargo.toml: two workspace members and one path-only workspace dependency row (`weftos-sensor-health`).
  Cargo.lock gains only the two package stanzas; `rand 0.8.8`, `serde`, `serde_json`, `thiserror 2.0.21` were
  already in the lock. No external crate added.
- build.rs: none. proc-macro: none. unsafe, net, process, ffi, include: none (grep of every added `.rs`
  file; the gate agrees).
- ADR-302 is not in this repo's `docs/adr/`; the branch only cites it from code and the tracker doc.

## Landing

- `git cherry-pick -x` for all 23, in order. 25 commits on the lane in total (23 picks, one lane fix below, one docs commit with this note and the rows draft).
- One conflict, `Cargo.toml`, at `02fc6031c` (crate skeleton; weftos-sensor-health workspace dependency row). Both
  sides appended a row at the same spot of `[workspace.dependencies]`: the RC added `weftos-fusion-guard`, this
  branch added `weftos-sensor-health` with its comment. Resolved by keeping both. The new workspace members
  (top of `members`) merged cleanly.
- No ADR conflict. The RC's ADR-111 had no change since the fork point, so Amendment 1's Status and Updated lines
  applied as written (Status keeps "Accepted (owner decision, 2026-10-07)" and adds the Amendment 1 sentence).
  The amendment says "RuView lane sign-off pending": that is the branch's text, not checked here.
- Cherry-picks keep the original messages. 8 of the 23 picked commits carry the original `Co-Authored-By`
  trailer: af516cf61 1ca067c88 a6d348930 0c32f7b63 92af4e81e ed8accd6d 9cc50e518 aafa7f6c4. The lane's own commits
  (the fix below and the docs commit) carry none.
- `cargo metadata --locked` passes.

## One lane fix

`689217a8a test(sensor-health): gate the six serde-using test files on the serde feature`. Six integration tests
(`adr302_s6_54`, `reading_tags`, `registration`, `restore`, `restore_lanes`, `vote_tags`) use the serde impls
but had no `#![cfg(feature = "serde")]`, so `cargo test --no-default-features` and
`clippy --no-default-features --all-targets` did not compile. Added the gate the other serde tests already
carry. Test-only; no source change.

## Commands and results

Env for every cargo run: `CARGO_TARGET_DIR=/Volumes/ai-models/weftos-worktrees/lane-weft-c14-target`,
`CARGO_BUILD_JOBS=2`, `WEFTOS_RUNTIME_DIR=/Volumes/ai-models/weftos-worktrees/lane-logs/c14/rt`. Logs are in
`/Volumes/ai-models/weftos-worktrees/lane-logs/c14/`.

| Check | Command | Result |
|-------|---------|--------|
| Tests, 3 crates | `scripts/build.sh test weftos-sensor-health weftos-compensator weftos-worldmodel-dataset` (nextest) | 487 run, 487 passed, 1 skipped. By crate: sensor-health 297, compensator 133, worldmodel-dataset 57. Doctests: 0 in all three. The skip is `properties.rs` (10^7 ticks, `#[ignore]`, a CI lane with `--run-ignored`) |
| Clippy | `scripts/build.sh clippy weftos-sensor-health weftos-compensator weftos-worldmodel-dataset` (`--all-targets --no-deps -D warnings`) | clean |
| Format | `cargo fmt --check -p` the three | clean |
| No serde | `cargo clippy --locked -p weftos-sensor-health --no-default-features --all-targets --no-deps -- -D warnings`; `cargo nextest run --locked -p weftos-sensor-health --no-default-features` | clean; 222 passed, 1 skipped (after the lane fix) |
| Default features, after the fix | `cargo nextest run --locked -p weftos-sensor-health` | 297 passed, 1 skipped |
| Cross-check | `cargo check --locked -p weftos-compensator -p weftos-sensor-health -p weftos-worldmodel-dataset` | clean |

Dependents (from `cargo metadata`, reverse closure over workspace members): `weftos-sensor-health` is used only
by `weftos-compensator`; `weftos-compensator` and `weftos-worldmodel-dataset` have no workspace dependents. So
`clawft-weave` is not affected through the dependency graph. It does `include_str!` one evidence vector
(`contracts/sensors/vectors/evidence/valid/shell_measure.jsonl`); that file is unchanged. I did not build
clawft-weave.

## Review (rust-review, own read of the diff; 7.6k lines of source, tests not read line by line)

Library crates (publish = false, but used as libraries). Clippy and tests were run.

Must fix: none.

Should fix: none open. One found and fixed (the test gating above).

Consider:
- `crates/weftos-compensator/src/model.rs:63` `#[allow(clippy::struct_excessive_bools)]` has no reason. Rule: use
  `#[expect(..., reason = "...")]` (rust-best-practices, lints). `ReadingFlags` is a flag bag by design, so a
  reason string is enough. Left as authored.
- `crates/weftos-compensator/src/fixture/prng.rs:59` `next_u64() % span` has modulo bias. Fixture code only, so
  harmless for seeded tests; note it if the PRNG is ever reused for anything that matters.
- Files are all under 500 lines (largest: `lane.rs` 498).

What is already good: every public type has docs and `#[must_use]` where it counts; errors are typed with
`thiserror`; public enums are `#[non_exhaustive]`; no `unwrap`/`expect` on non-test paths; no `unsafe`, with
`forbid(unsafe_code)`; time enters as plain milliseconds, which keeps the crates pure and testable; the
fail-closed behaviors (restore, fan-out re-grouping) each have a test.

## Diff gate

`bash scripts/diff-gate.sh --json --base fb25f2194 --head HEAD` at `689217a8a`: exit 1, `failed: 2, approved: 0`.
JSON in `lane-logs/c14/gate.json`. By rule:

| Rule | Count | Where |
|------|-------|-------|
| new-dep | 2 | `Cargo.toml:466` new `[workspace.dependencies]` entry `weftos-sensor-health` (path-only); `crates/weftos-compensator/Cargo.toml:12` new dependency on it |
| unsafe, build-script, proc-macro, net, process, ffi, include, ci-workflow, cargo-unparsed | 0 | none |

The gate prints three warnings about unscoped rows already in `config/diff-gate-approvals.toml` (lines 56, 70,
164). They are not from this lane.

Proposed rows: `docs/plans/lanes-2026-12-13/c14-gate-rows-draft.toml` (2 rows, blob-scoped, `pattern = "*"`).
`--ledger-hash` parses it (exit 0); both blobs equal the tip blobs
(`Cargo.toml` 6b1286f7c8a9b45d4a18c91f096c49b802fdefb9, `crates/weftos-compensator/Cargo.toml`
f5598aad67d7f7d49b73c8d4be87a94261d6ec27). Docs-only commits after the draft do not touch those files. A later
change to `Cargo.toml` on the RC (any lane) makes the `Cargo.toml` blob stale; redo that row at merge time.

## Decisions needed from the owner

1. New crates in the RC: `weftos-sensor-health` and `weftos-compensator` as workspace members. Both are
   `publish = false`, so nothing goes to crates.io. Confirm they should stay unpublished.
2. The two `new-dep` rows above (path-only, no external crate). The `Cargo.toml` comment on the branch says
   "owner-approved row, 2026-11-22 1:59 PM ET" citing a scratch note. No such row exists in
   `config/diff-gate-approvals.toml` and I did not look for the scratch note. The 2026-12-14 decision (sensor
   crates into the RC) covers the intent; the rows still need appending by the owner.
3. ADR-111 Amendment 1 says RuView lane sign-off is pending. The vectors moved to `vectors_version 2`, which
   RuView consumes. Decide whether the RC ships before that sign-off.

## Not verified

- No build or test of `clawft-weave` or any other crate outside the three above (none depend on them).
- No full-workspace run (rule: targeted tests only), no container build, no CI run, no wasm build.
- The ignored 10^7-tick property test was not run.
- Doctests: none exist, so nothing ran.
- The statement in the branch's `Cargo.toml` comment about an earlier owner decision was not checked against the
  scratch note it cites.
- The review of tests and fixtures was by sampling and by the passing suites, not line by line.
