# Lane weft-batch5: rescue tranche 2 into the RC

Branch `lane/weft-batch5`, base `e5212f387` (`w2/rc-integration`). Nothing pushed, tagged or published. Code tip before this note: `42eb34a6e`.
22 commits: 19 cherry-picks with `-x` (each keeps its original `Co-Authored-By`, so 19 carry one) and 3 commits of the lane's own (no trailer).
Each item is its own run of commits, in the order below, so the owner can drop one. Items 2 and 3 needed the root `Cargo.toml` members list merged (union with the previous item's crate).

`config/diff-gate-approvals.toml` and the owner ledger were not touched. The approvals hunks of `fba863f07` (router-leaf), `8c8a9d6a7` (venq) and `d4a49a589` (wire crate row) were left out; the rows are proposed in `batch5-gate-rows-draft.toml`.

## Per item

### 1. `w2/router-leaf`: landed (6 commits)
Picked `fba863f07`, `b12442da2`, `4ba430ddc`, `f9d514891`, `a736bb959` (the approvals hunk of the first dropped; `Cargo.toml` and `scripts/build.sh` clean). Own commit `f2241098d`: the picked `strict_signature.rs` had two tests that built their journal in one pid-named directory and deleted it, so they raced in the same process (ENOENT, found by running the tests); each call now gets its own directory.
New crate `weftos-router-leaf`: `publish = false`, has tests (5 lib, 1 bin, 4 `fake_parent`, 2 `strict_signature`).
Not run: `scripts/build.sh router-leaf` (needs zig and cargo-zigbuild; adds a `release-router` profile to the root `Cargo.toml` and a build.sh command).

### 2. `w2/venq-xensiv-cog` (`w2/venq-node` is the same commit): landed (1 commit, `8c8a9d6a7`)
`Cargo.toml` members conflicted with item 1: union. New crate `weftos-venq-xensiv`: `publish = false`, 65 tests. No new external dependency (workspace deps only).

### 3. `feat/weave-wire-crate` / `w2/hub-landing-prep`: landed through `w2/hub-landing-prep` (1 commit, `7ed35dbb5`)
Both branches carry the same two commits; `d4a49a589` is only the approvals row and was not taken. `feat/weave-wire-crate` is marked ASK_OWNER in the owner queue (decision 4: does the wire crate ship in this RC?) while `w2/hub-landing-prep` is RESCUE and the brief names both, so the commit was taken via the RESCUE branch. **Drop this one commit to answer no.** Fixes made while landing: `Cargo.toml` members union (with `weftos-fsutil`); `Cargo.lock` carried `weftos-weave-wire 0.8.4`, which fails `cargo metadata --locked` against the RC's `0.8.5-rc.2` workspace version, so the lock entry was corrected in the same commit.
New crate `weftos-weave-wire`: **`publish = true`** (owner decision), has tests (3 unit, 8 golden); `clawft-weave` gets it as a dev-dependency only (new-dep finding).

### 4. `w2/gov-user-scoped` + `w2/wo132-stack-a19`: landed 3 commits, held 3
Picked `47db89d5d`, `abe6a5188`, `bce77a1d2` (user daemon reads `<runtime root>/user-overlay.toml`; tighten-only, `limits` refused, a bad file refuses the boot naming the key). `boot.rs` merged without a conflict; the only conflict was the ADR-103 header and A18 line (the RC has newer text): kept the RC text and added the N21 entry and paragraph.
Already in the RC (patch id): `721d8c324` (principal-scoped e2e test), and the three `build.sh` commits of `w2/wo132-stack-a19` (`27739f611`, `f37ace756`, `f2497edf5`).
**Held (design call, queue decision 9): `12c9b03ef` (WO-132 `weaver leaf reset-floor` / `leaf.floor.reset`), `27a0c8563` (Noise CAP_LEAF pin tests, depends on it), `f5badbb80` (rpc.md for it).** The RC already has a different design for the same job (`8e68e2535`, `9546b74c5`, card e821c460: `leaf.reset_floor`, re-issued cert plus `--confirm`); both would add a leaf-floor reset RPC and CLI verb. Not attempted.

### 5. `w2/wo067-daemon` + `w2/wo069-browse-wire`: landed 8 commits, skipped 2 as already in the RC
Picked from the shared WO-067 run: `ba15b1d4d`, `b1f10ce58`, `8dbe1d2e7`, `874f5d5fe` (the `w2/wo067-daemon` branch is a subset of `w2/wo069-browse-wire`, so it was taken once). Then `ee2b77c1f`, `23a654280`, `e3c6563f4`. Own commit `e900dc5ee`.
- `8dbe1d2e7`: `weftos-store/src/fs.rs` conflict was both sides appending tests; kept both.
- `ee2b77c1f`: `store_worktree.rs` conflict because the RC moved the trust helpers into `store_worktree_views.rs`; kept the RC layout and applied the commit's visibility and generic change there (`trusted_entries`, `trust_json` are `pub(crate)` over any `ObjectBackend`, re-exported from `store_worktree`).
- **Skipped `1aa5f2f5e` (lane B) and `95f9a1933` (lane E):** `git cherry` showed them as missing, but the RC already has the same work under other hashes (`44721bfd2` "lane B", `4b9c34714` merged by `a5f4a2889` "lane E"); applying them conflicted in six files that the RC evolved (`follower_browse.rs`, `s2_browse.rs`, `lib.rs` and more). Lanes A, C, D, F, G are `-` in `git cherry`.
- **Gap fixed in `e900dc5ee`:** with the RC's schema 2 layout (file bytes in the pool `.wt/obj/sha256/..g<gen>`, ADR-126 `sha256-fan2-gen`), three of the rescued adapter's tests failed ("outside the shared tree"). The adapter's read allow-list now also accepts a non-listing read of a pool key as the same principal's governed read; the library asks only for manifest-listed entries and never lists the pool (the "object in the bucket but not in the manifest is not served" test still passes). This widens what the browse adapter may read. **Owner security look needed (queue decision 10).**

### 6. `refresh/i2-chain-durable-ack`: landed (2 picks, 1 own test commit), with a merge fix for a real gap
Picked `817dc009e` (write-ahead log, group-commit fsync, `chain.append` replies after fdatasync) and `94dae5f06`. Conflicts: `boot.rs` (two flags for "restored from RVF": kept the RC's `rvf_restored_from`) and `chain.rs` (the RC now encodes the checkpoint under the chain lock and writes it after releasing it, through `RvfSnapshot`, `write_file_atomic` and a save gate).
**Gap found and fixed.** The rescued log reset (truncate the log once the checkpoint is written) assumed nothing is appended between encoding and writing the checkpoint. In the RC they can, so the reset would drop acknowledged events and the next boot refuses with "chain log starts at sequence 9 but the checkpoint ends at 5: events are missing". Fix inside the merge commit: `ChainWal::reset_after_checkpoint(head)` waits for an in-flight flusher batch, then empties the log only when nothing follows `head`; otherwise it rewrites the log with the later records (temp file, fsync, rename, dir fsync) and drops only queued records at or below `head`. The flusher takes its file handle per batch. The log's own `write_file_durably` was dropped in favour of the RC's `write_file_atomic`. Two new tests (`42eb34a6e`) append inside the checkpoint-write window, one waiting for the ack and one not; both fail with the naive reset (verified) and pass now.

Owner requirement (writes may queue, each confirmed on disk by a watermark, ordered, a restart loses nothing confirmed) against the tests:
- queued then confirmed by `wait_durable` / `durable_sequence` watermark: `acknowledged_appends_survive_a_crash_with_no_checkpoint`, `many_concurrent_appends_share_syncs_and_every_ack_is_durable`
- ordered: `scan` rejects sequence jumps; `a_forged_event_with_a_valid_checksum_fails_the_hash_link`
- restart loses nothing confirmed: `checkpoint_resets_the_log_and_recovery_stacks_the_log_on_the_checkpoint`, `a_crash_between_the_checkpoint_rename_and_the_log_reset_is_harmless`, the two new tests, `restart_from_a_checkpoint_with_an_empty_log_attaches_and_is_durable`, and the real-process `chain_durable_kill_e2e` (SIGKILL after 40 acked appends, and a double SIGTERM)
- a failed fsync is never reported as success: `a_failed_sync_poisons_the_log_and_no_later_ack_succeeds`; the RPC then answers `not_durable`.

## Tests (all `--locked`, `CARGO_BUILD_JOBS=2`, one cargo at a time, never the full workspace)

| Item | Command | Result |
|---|---|---|
| 1 | `cargo test -p weftos-router-leaf` | 12 pass |
| 2 | `cargo test -p weftos-venq-xensiv` | 65 pass |
| 1+2 | `cargo clippy -p weftos-router-leaf -p weftos-venq-xensiv --all-targets -D warnings` | clean |
| 3 | `cargo test -p weftos-weave-wire`; `-p clawft-weave --test wire_fixtures` | 11 pass; 9 pass; clippy clean |
| 4 | `-p clawft-kernel --lib -- governance_user_overlay governance_overlay` | 30 pass |
| 4 | `-p clawft-weave --test governance_user_scoped --test governance_user_scoped_boot` | 2 pass |
| 5 | `-p clawft-weave --lib -- store_browse store_worktree`; `-p weftos-store --lib -- fs::tests` | 116 pass, 1 ignored; 25 pass; `clippy -p clawft-weave -p weftos-store --all-targets` clean |
| 6 | `-p clawft-kernel --lib -- chain_wal chain::`; `--test chain_save_race --test chain_migrate`; `-p clawft-weave --test chain_durable_kill_e2e` | 107 pass; 22 pass; 2 pass |
| 4+6 | `cargo clippy -p clawft-kernel --all-targets -D warnings` | **fails on 10 errors, none in a file this lane touched** (all in `workload_runtime/{cgroup,supervise,..}` dead code and an unused import on a non-Linux host); `-p clawft-weave` clean |

`cargo metadata --locked` passes at the tip.

## Gate (`scripts/diff-gate.sh --json --base e5212f387 --head 42eb34a6e`, exit 1)

1,993 findings fail, 0 approved, in 33 distinct (rule, path) pairs: `sensitive-crate` 1,961 findings over 20 files (clawft-weave 11, clawft-kernel 5, weftos-store 4); `net` 21 findings over 8 files; `process` 9 over 3; `new-dep` 2 over 2. JSON at `lane-logs/batch5/gate.json`; stderr only warns about three older unscoped approval rows already on the RC.
Rows are in `batch5-gate-rows-draft.toml`: 33 rows, every blob equals the blob at the tip, every FAIL pair has a row, `--ledger-hash` parses it (33 lines), and each narrowed pattern was checked against every finding it covers. Rows that need a real owner decision first: the `new-dep` row for the wire crate (decision 4), the two venq unix-socket `net` rows, the `governance_user_scoped.rs` unix-socket row, and the `chain_durable_kill_e2e.rs` process row (external `kill`).

## Owner decisions needed
1. Does `weftos-weave-wire` (`publish = true`) ship in this RC? (drop commit `3448de6c1` to say no; then drop the wire-crate `new-dep` row)
2. WO-132 `leaf.floor.reset` versus the RC's `leaf.reset_floor` (queue decision 9): hold or replace.
3. The browse adapter now reads schema 2 pool keys; owner security review (queue decision 10).
4. Rows above, including process-spawn rows for the e2e test. The double-SIGTERM test uses the external `kill`; replacing it with `Child::kill` (SIGKILL) would drop that case, so it was not changed (queue decision 12).
5. `cargo clippy -D warnings` for `clawft-kernel` is red on this Mac before and after this lane; `weft-batch4` owns the clippy loose ends.

## Review of the diff (rust-review structure; skills loaded)
Library and application mix; the lane's own code is the merge fixes (log reset, adapter allow-list, test directory).

**Must fix:** none found.

**Should fix**
- `crates/clawft-kernel/src/chain_wal.rs:96,334,364,435`: lock poisoning is recovered with `unwrap_or_else(|p| p.into_inner())` (Rust best practices, "lock poisoning is fatal"). Kept as in the rescued code; a panic inside the flusher is hidden rather than surfaced. Fix: `.expect("chain log lock poisoned")`.
- `crates/clawft-kernel/src/chain_wal.rs:393` (`rewrite_after`): the compaction reads and rewrites the log while holding the state lock, so appends block for its duration (milliseconds; only when events arrived during a checkpoint write). Acceptable; flagged.

**Consider**
- `chain_wal.rs:55,101`: `WalWaitError` and `ChainWal` are `pub` without `#[non_exhaustive]` / docs on every method (API Guidelines C-STABLE); fine if `clawft-kernel` treats them as internal.
- `crates/clawft-weave/src/store_browse_wt.rs:96`: the allow-list is a long boolean; a small `fn readable_key(key)` would read better.
- `weftos-weave-wire/Cargo.toml:8`: `publish = true`; owner call.

**What is already good**
- WAL: records carry length, sequence and checksum; torn tails are truncated, bad data followed by good data is refused; a failed sync poisons the log.
- The adapter keeps its read-only trait with explicit refusals; the fail-closed user overlay never loosens.
- `chain.append` no longer holds the kernel read lock across the wait (`daemon.rs`, `spawn_blocking`).

## Not verified
- `scripts/build.sh gate` as a whole and the other build.sh checks (rpc reference, docs); `cargo fmt`.
- The `weftos-router-leaf` cross build (zig) and the router-side behaviour; the venq cog against a real arduino-router.
- Live RustFS browse of a schema 2 tree (only the in-process tests ran); remote dashboard actions end to end.
- The WAL on Windows or wasm (the dir fsync is unix only); behaviour under a full disk.
- Browse behaviour with `WEFTOS_WT_REGISTRY_STORE=1` (refused by design).
- The CI diff gate with the proposed rows applied (the approvals file was not touched, so CI will fail on this branch until the owner adds them).
