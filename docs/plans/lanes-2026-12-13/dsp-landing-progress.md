# weftos-dsp landing (lane weft-dsp), 2026-12-14

Branch `lane/weft-dsp`, from RC tip 84012e793. Source: `feat/weftos-dsp`, 7 commits.
Nothing pushed.

## Method

Cherry-picked with `-x` in order, not merged. `feat/weftos-dsp` forked from 50c1dce3 (Nov 2026),
far behind the RC, so a merge would pull in the branch's stale merge base; the 7 commits are
self-contained. None of the 7 carries a Co-Authored-By trailer (0 of 7).

Picked: 41d279b0e, c3aec2dce, f74e26d63, 56c6c7db2, 514ceb071, 8586c8764, 9e85305d4.
Net diff equals the source branch: 16 files, +2748 / -12.

## Conflicts (one commit, 56c6c7db2 "move Goertzel into weftos-dsp")

- `Cargo.toml` workspace members: RC added `crates/weftos-dash-reporter` at the same spot. Kept both.
- `Cargo.lock`: the `clawft-substrate` dependency list had `weftos-substrate-envelope` (RC) and
  `weftos-dsp` (branch). Kept both in sorted order (`weftos-dsp` first). The `weftos-dsp` package
  entry itself merged cleanly. `cargo metadata --locked --offline` passes.

## What the range touches

- New crate `crates/weftos-dsp` (`no_std`, `forbid(unsafe_code)`, no dependencies, `publish = true`).
- `clawft-substrate`: new dep on `weftos-dsp` (path, `std`), `goertzel` kept as a compat re-export,
  new `mic_spectral.rs`, `mic.rs` gains opt-in `with_spectral`.
- `eml-core`: new example `goertzel_eml_bench` (no Cargo.toml change).

## Commands and results

All with CARGO_TARGET_DIR=/Volumes/ai-models/weftos-worktrees/lane-weft-dsp-target, CARGO_BUILD_JOBS=2,
`--locked`, WEFTOS_RUNTIME_DIR pinned under lane-logs/dsp/rt. Logs in lane-logs/dsp/.

| Command | Result |
|---|---|
| `cargo test --locked -p weftos-dsp` | 24 unit + 4 doc tests pass |
| `cargo check --locked -p weftos-dsp --no-default-features` | ok |
| `cargo check --locked -p weftos-dsp --no-default-features --target wasm32-unknown-unknown` | ok |
| `cargo test --locked -p clawft-substrate` | 224 unit (incl. 9 `mic_spectral`) + 8 + 23 + 4 integration pass |
| `cargo check --locked -p eml-core --example goertzel_eml_bench` | ok |
| `cargo clippy --locked -p weftos-dsp --all-targets -- -D warnings` | clean |
| `cargo clippy --locked -p clawft-substrate --all-targets -- -D warnings` | clean |
| `cargo clippy --locked -p eml-core --example goertzel_eml_bench -- -D warnings` | clean |

Not run: the `goertzel_eml_bench` example itself (compile-checked only), cargo fmt check,
`cargo doc`, any test outside these three crates, `scripts/build.sh gate`, CI container builds.
No other workspace crate depends on `weftos-dsp` or on `clawft_substrate::goertzel`; downstream
crates that use substrate were not rebuilt.

## Diff gate (`--base 84012e793 --head HEAD`)

2 FAIL, both rule `new-dep`; 0 unsafe, net, process, ffi, build.rs, ci-workflow findings.
Rows draft: `dsp-gate-rows-draft.toml` (blob-scoped, 2 rows, verified with `--ledger-hash`).

- `Cargo.toml`: new workspace member `crates/weftos-dsp` and path-only workspace dependency.
- `crates/clawft-substrate/Cargo.toml`: dependency on `weftos-dsp`.

No external crate is added by either row.

## Decisions needed (owner)

1. Approve the two `new-dep` rows (the draft was written for the head at the time of drafting;
   it goes stale if any later commit changes those two files).
2. `weftos-dsp` is `publish = true`. `scripts/publish-crates.sh` publishes every publish=true
   workspace crate on a stable tag, so this makes `weftos-dsp` a new crates.io name. Because
   `clawft-substrate` depends on it, it must publish first. Confirm the name and that it should
   publish, or set `publish = false` before the RC.
3. Review note (consider, not blocking): `MicrophoneAdapter::with_spectral(bool)` is a public bool
   parameter (rust-best-practices: no bool parameters). It matches the adapter's builder style
   and the existing `dual_emit_legacy` flag, so it was left as is.
