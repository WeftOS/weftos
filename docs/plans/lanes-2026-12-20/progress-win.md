# Lane 086-win progress (2026-12-20)

Branch `lane/086-win` (from `lane/086-final`). Cards: 462aabdf (clawft-weave tests on Windows msvc),
f5da37cb (clawft-wasm `--all-targets` clippy, chain.rs tests via `#[path]`).

## Findings

Both cards were filed against code that has since been fixed on the 0.8.5 lineage:

- Card 1: `6255b64f1` / `155d7fa0b` (cfg-gate unix-only code and tests) already put the weave unix-only
  tests behind `cfg(unix)` (for example `lib.rs` `#[cfg(all(test, unix))]`). A real Windows msvc type-check
  of `clawft-weave --tests` on this base reports 0 errors. One Windows-only warning remained, which would fail
  `-D warnings`: `parse_uri` in `native_bot_rpc.rs` is only called from the `cfg(all(feature = "placement", unix))`
  `run_local`, so it was dead code on Windows. It now carries the same cfg.
- Card 2: `d9b052824` already gates the chain.rs `mod tests` on `cfg(all(test, feature = "exochain"))`. The wasm
  project guest includes chain.rs by `#[path]` and never enables `exochain`, so the tempfile-using tests are not
  compiled there. The kernel default features include `exochain`, so the kernel keeps running them. What was
  missing was the lane in the gate: `cmd_clippy_gate` now also runs
  `cargo clippy --all-targets -p clawft-wasm --features project-kernel -- -D warnings`.

## Changes

- `crates/clawft-weave/src/native_bot_rpc.rs`: `#[cfg(all(feature = "placement", unix))]` on `parse_uri`.
- `scripts/build.sh`: the wasm project-kernel clippy lane in `cmd_clippy_gate`.

Linux/macOS behaviour is unchanged: on unix with `placement` the cfg is true, so the item is compiled as before.

## Verification (what was actually run)

Windows, real compiler front end, no linker needed: `cargo xwin` (cached MSVC CRT/SDK sysroot, clang-cl) with
the installed `x86_64-pc-windows-msvc` target. The plain `cargo check --target x86_64-pc-windows-msvc` fails in
C build scripts (ring, blake3) because there is no MSVC C toolchain on this Mac; `cargo xwin` supplies it.

1. `cargo xwin check --target x86_64-pc-windows-msvc --tests -p clawft-weave` before the fix: finished, 0 errors,
   1 warning (`parse_uri` never used).
2. `cargo xwin clippy --target x86_64-pc-windows-msvc --all-targets -p clawft-weave --no-deps -- -D warnings`
   after the fix: finished, 0 errors, 0 warnings.
3. `scripts/build.sh clippy -p clawft-wasm --features project-kernel` (all targets, `-D warnings`): finished clean.
4. macOS: `scripts/build.sh clippy -p clawft-weave` RC 0; `scripts/build.sh test -p clawft-weave --filter native_bot`
   7 run, 7 passed (the module the edit touches); `scripts/build.sh check` RC 0 (workspace plus per-package feature sets).
5. `scripts/diff-gate.sh --worktree --base lane/086-final`: 3 files changed, 1 flagged (sensitive-crate on
   `native_bot_rpc.rs`), 0 approved; a blob row is drafted for the owner.

Not verified: the Windows tests were type-checked and linted, never linked or run (no Windows linker here, and no
deploy to the Windows host was done, so runtime-only failures such as path separators or file locking in the
weave tests on Windows are unproven). Only default features were checked for weave on msvc. weftos-ci was not run.

## Review (rust-review)

Scope: a two-line diff in application code (a private fn attribute and a shell gate line). Must fix: none.
Should fix: none. Consider: `native_bot_rpc.rs` repeats `cfg(all(feature = "placement", unix))` on six items; a
single private submodule gated once would remove the repetition (not done, out of scope). Good: the cfg exactly
mirrors the sole caller, so dead-code is fixed without `#[allow]`; Linux/macOS code is byte-identical.

## Rows

One row drafted (blob-scoped sensitive-crate for `crates/clawft-weave/src/native_bot_rpc.rs`) in
`lane-logs/086/rows-win-2026-12-20.toml`. Re-pin if the file changes again. No new dependency, unsafe, build.rs,
FFI or CI file.

## Open decisions for the owner

- Whether to add a `cargo xwin` msvc lane to `scripts/build.sh clippy-windows` (it currently cross-lints
  `x86_64-pc-windows-gnu`, which needs mingw); it would have caught the `parse_uri` regression on a Mac.
- Whether to add the wasm project-kernel clippy command to the CI workflow too (CI file, owner approval).
