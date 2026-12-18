# Lane rvf-ecc-leaf: T4.4 ECC segment persistence and LeWM 32-bit audit

Branch `lane/rvf-ecc-leaf`, from RC tip `1ca3d21bb`. Board card `955a7580`, ticket `5f562c3e` (BR follow-up FU-9). Nothing pushed.

## Outcome

| Item | Result | Commit |
|------|--------|--------|
| 1. `rvf_segment.rs` 32-bit audit | Audited. The reported `SEGMENT_HEADER_LEN + weight_len` overflow in `model_segment_from_wire` was already gone on the RC tip (`split_first_chunk` plus `get(..)`). Three remaining 32-bit hazards fixed: unchecked `SEGMENT_HEADER_LEN + weights.len()` capacity in the encoder, `Vec::with_capacity` panic path, and the `as u64` header-length comparison in `is_safetensors_blob`. New helpers `checked_wire_len`, `declared_weight_len`, `safetensors_header_fits`; encoder reserves with `try_reserve_exact`. 6 new boundary tests. | `33ff639ac` |
| 2. ECC segment dual-write and prefer-read | `save_causal_graph_rvf` / `load_causal_graph_rvf` did not exist; added to `ecc_segment.rs` (checksummed envelope, staged write and rename). `persistence.rs` gets `CausalGraphWrite`, `save_causal_graph_with`, `save_all_with`, and a prefer-read `load_causal_graph`. Doc advanced from Step 1 to Step 2 with an honest status. | `32404f02a` |

Opt-in convention: `persistence.rs` had none, and `PersistenceConfig` is a public struct built with a struct literal in `tests/e2e_integration.rs`, so a new field would break callers. The opt-in is therefore a per-call enum (`CausalGraphWrite::JsonAndEccSegment`); `save_causal_graph` and `save_all` still write JSON only.

Quirks preserved and flagged: `model_segment_from_wire` still accepts trailing bytes after the declared weights; `CausalGraph::save_to_file` is still a non-atomic `File::create` (a crash mid-write truncates the JSON; with dual-write the older segment now recovers it). Neither was changed.

Not wired: nothing outside `persistence.rs` calls `save_all` / `load_all` at this commit, so dual-write has no production caller yet. Boot and shutdown wiring is `boot.rs`, owned by another lane.

## Commands and results

CI host runs, lane `rvf-ecc`, image `1.95-ci-wasm`, `WEFTOS_RUNTIME_DIR=/home/ci/rt`:

| Job | Command | Result |
|-----|---------|--------|
| `tests` | first launch | exit 126, overlay `input/output error` (known host fault) |
| `tests2` | relaunch after `sync -f /` | exit 126, same overlay error |
| `tests3` | after a ~2 min wait | exit 0 |
| `tests3` | `cargo test --locked -p weftos-worldmodel-impls rvf_segment` | 13 passed, 0 failed |
| `tests3` | `cargo test --locked -p clawft-kernel --lib ecc_segment` | 14 passed, 0 failed |
| `tests3` | `cargo test --locked -p clawft-kernel --lib persistence` | 28 passed, 0 failed (includes `eml_persistence` tests matched by the filter) |
| `tests3` | `cargo test --locked -p clawft-kernel --test e2e_integration persistence_roundtrip` | 1 passed |
| `clippy` | `cargo clippy --locked -p weftos-worldmodel-impls -p clawft-kernel --all-targets -- -D warnings` | exit 0, no warnings |
| `clippy` | `cargo clippy --locked -p weftos-worldmodel-impls --no-default-features --all-targets -- -D warnings` | exit 0 |

Mac, `CARGO_BUILD_JOBS=2`: `cargo test --locked -p weftos-worldmodel-impls rvf_segment` 13 passed (twice).

Mutation check (Mac): replacing `checked_add` with `wrapping_add` in `checked_wire_len` makes `checked_wire_len_rejects_usize_overflow_and_accepts_the_boundary` fail (`weight_len 18446744073709551593`); reverted. Replacing `usize::try_from(n)` with `n as usize` in `safetensors_header_fits` is not observable on a 64-bit host (the cast only truncates on 32-bit), so no test can bite it here.

`rustfmt --edition 2024 --check` on the three touched files: only hunks that predate this lane remain (imports and two line wraps in `rvf_segment.rs`, one in `ecc_segment.rs`); a repo-wide rustfmt pass is deferred by decision.

Diff gate (`scripts/diff-gate.sh --json --base 1ca3d21bb --head HEAD`): exit 1, 301 findings, all `sensitive-crate`, only two paths: `crates/clawft-kernel/src/ecc_segment.rs` (171) and `crates/clawft-kernel/src/persistence.rs` (130). No unsafe, dependency, build.rs, net, process or CI-file findings; `weftos-worldmodel-impls` is not a sensitive crate. With the proposed rows, `--ledger-hash` exits 0 and both blobs equal HEAD's.

## Self-review (rust-review)

Must fix: none. Should fix: none open.
Consider:
- `load_causal_graph` parses the stale segment before knowing whether the JSON is readable (`persistence.rs`, `load_causal_graph`). It is kept so a corrupt JSON can be rescued; the cost is one extra parse only in the stale case.
- The checksum is FNV-1a (corruption detection, not integrity against tampering); documented in the doc and the function comment. Rule: do not claim more than the code does.
- `EccSegmentError` is `#[non_exhaustive]`, so the two new variants (`Envelope`, `ChecksumMismatch`) are not a breaking change.
Already good: staged write plus rename with cleanup, every failure an `io::Error` or error value (no `unwrap` outside tests), tests use `tempfile::TempDir`, default save path unchanged.

## Owner approvals needed

Two `sensitive-crate` rows, `*` pattern, blob-scoped, NOT applied: `/Volumes/ai-models/weftos-worktrees/lane-logs/overnight/rc2/rows-rvf-ecc-leaf-2026-12-17.toml`. They go stale on any further edit of `ecc_segment.rs` or `persistence.rs`.

Decision for the owner: whether the opt-in should instead be a `PersistenceConfig` field (cleaner, but breaks struct-literal callers such as `e2e_integration.rs`).

## Dead ends

- A `PersistenceConfig` field for the opt-in: rejected, it breaks the public struct literal in `tests/e2e_integration.rs`.
- Binding the segment to a digest of the JSON file to detect staleness: rejected, it would also reject the segment in exactly the case it exists to rescue (corrupt JSON). Modification time is used instead.
- Reproducing the FU-9 panic as a failing-first test: not possible, the code on the RC tip no longer has that expression.

## Not verified

- No 32-bit execution. The `i686-unknown-linux-gnu` target is not installed on the CI host (installed: `wasm32-wasip1`, `wasm32-wasip2`, `x86_64-unknown-linux-gnu`) and no 32-bit `cargo check` was run. The boundary tests are written to hold on both widths but ran only on 64-bit.
- Modification-time freshness on coarse-timestamp filesystems and after clock changes is documented, not tested.
- Windows behaviour of the staged rename and of the directory-as-segment-path failure test was not run.
- The full workspace gate (`scripts/build.sh gate`) was not run; targeted tests only, per lane rules.

rvf-ecc-leaf: DONE
