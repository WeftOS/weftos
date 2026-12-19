# Lane land-rvf: integrate the three held RVF lanes onto 0.8.6

Branch `lane/086-rvf`, cut from `target-0.8.6` (`f13c8b221`). Board cards `cae2e992`, `955a7580`, `8e1dbd05`. Nothing pushed.

## What was merged

Three `--no-ff` merges, in this order, all clean (no textual conflicts):

| Order | Lane branch | Content |
|-------|-------------|---------|
| 1 | `lane/rvf-upstream-u1-u5` | docs only: U1-U5 live status, U5a/b/c repro packet (own `[workspace]`, not part of the root build), retirement matrix, progress report |
| 2 | `lane/rvf-ecc-leaf` | opt-in ECC `CausalGraphSnap` dual-write and prefer-read (`ecc_segment.rs`, `persistence.rs`), checked 32-bit length arithmetic in LeWM `rvf_segment.rs`, doc, progress note |
| 3 | `lane/rvf-cow-compose` | `ComposedMemory` and embedder/metadata discipline in `clawft-cow-memory`, tests, ADR-128 Updated line, notes |

Nothing was left out. `tests/t6_compose_retrieval.rs` was not touched by the compose lane (its diff against its own base does not include it), so the base's already-fixed version is what is in the tree; there was nothing to re-apply. ADR-128 is edited by one lane only (the compose lane's Updated line); no textual conflict. One integration commit adds a 2026-12-19 Updated line to ADR-128 recording the merge and correcting the stale "T6 test is not in the tree" status.

## Verification (Mac, `CARGO_TARGET_DIR` on the external drive, `scripts/build.sh`)

| Command | Result |
|---------|--------|
| `build.sh clippy clawft-cow-memory` | exit 0, -D warnings |
| `build.sh clippy clawft-cow-memory --features t6-real-embedder` (`--all-targets`, so `t6_compose_retrieval.rs` compiles) | exit 0 |
| `build.sh clippy clawft-kernel weftos-worldmodel-impls` | exit 0 |
| `build.sh test clawft-cow-memory` | 81 passed, 0 failed, 1 skipped (the `acceptance` ignored case) |
| `build.sh test clawft-kernel --lib --filter ecc_segment` | 14 passed |
| `build.sh test clawft-kernel --lib --filter persistence` | 28 passed |
| `build.sh test clawft-kernel --test e2e_integration --filter persistence_roundtrip` | 1 passed |
| `build.sh test weftos-worldmodel-impls --filter rvf_segment` | 13 passed |
| `build.sh check` (whole workspace, incl. kernel feature sets and wasm32 ecc rejection) | exit 0 |

The T6 real-embedder test was compile-checked only; it was not run (needs the model files).

## Diff gate

`scripts/diff-gate.sh --base target-0.8.6 --head HEAD`: exit 1 before rows. Findings: `sensitive-crate` on `ecc_segment.rs` (171) and `persistence.rs` (130), `process` on `compose_determinism.rs` (2), `new-dep` on `docs/research/ruvector-u5-repro/Cargo.toml` (4). Nothing else.

Rows drafted, NOT applied: `/Volumes/ai-models/weftos-worktrees/lane-logs/086/rows-rvf-2026-12-19.toml` (4 rows, blob-pinned against the merged tree; the three source blobs equal the lane-branch blobs, so the earlier per-lane row files are equivalent). Verified in a simulation on throwaway commits (ledger entries plus rows appended, no file in the worktree touched): the only remaining finding is the owner-ledger change itself, which needs the owner flag. Rows go stale on any later edit of the four pinned files.

## Follow-ups (not done here, by instruction)

1. Retire the U2 derive fallback in `MemoryNode::child_of` (`crates/clawft-cow-memory/src/node.rs`, the `MembershipInvalid` arm) and its stale dense-id comment, rewrite `native_branch.rs:72`, update the ADR-128 U2 row prose. Needs a WeftOS source change in a lane allowed to make it; see `docs/plans/rvf-workaround-retirement-matrix.md` section 3.2.
2. Replace the in-tree Keccak in `crates/clawft-cow-memory/src/shake.rs` with the `sha3` crate: a dependency change, needs owner dependency approval. One-file swap.
3. U5 (depth-2 native branch loses grandparent vectors) is still present upstream; a tripwire test in `upstream_u1_u5_gates.rs` fails when it is fixed.
4. ECC dual-write has no production caller yet (`boot.rs` is owned by another lane). Open owner decision from the ecc lane: per-call enum versus a `PersistenceConfig` field.
5. Upstream actions from the u1-u5 report (issue for U5a-c, #1287 rebase, answers on #1289/#1290) need the owner's explicit go and text.

## Not verified

No ARM host, no WASM build of the touched crates, no 32-bit execution, no full-workspace test run (targeted only). Self-review notes: see the lead report.
