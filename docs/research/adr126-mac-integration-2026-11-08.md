# ADR-126 Mac integration branch: composition, conflicts, evidence (2026-11-08)

Branch `wt/adr126-mac-integration`. Not pushed, not landed. It holds every Mac store branch with the
conflicts already resolved, so aepod lands one branch instead of merging eight one by one.
Timings below are noisy: the Mac load average was 6 to 12 and the build tree is on an external disk.

## Composition

Base: `wt/adr126-e1-view-verbs` at 068ea6723. That branch already contains these tips by ancestry:

| Branch | Tip |
|---|---|
| `wt/adr126-s2-mac` | 220952fe9 |
| `wt/adr126-s3-drive` | a757fe2cc |
| `wt/adr126-s3-harden` | 4082527e8 |
| `wt/adr126-s3-harden2` | b018f71db |
| `wt/adr126-s3-tombstone-gc` | 565e0c8fc |
| `wt/adr126-e1-scoped-view` | 4455d1cdc |
| `wt/adr126-e1-view-verbs` | 068ea6723 |

Merged on top, in this order, each with a merge commit:

| Branch | Tip | Merge commit |
|---|---|---|
| `wt/adr126-s2-meta` | 8f4652c16 | 72f715126 (clean) |
| `wt/adr126-s2-hooks` | af688ca60 | 6226544ce (one conflict) |
| `wt/adr126-s1-names` | fafd0fa13 | 5cb177479 (clean) |

Then three fix commits: the handoff note made identical to the `target-0.8.5` copy, the ADR-126 header
update, and one test fix for merge fallout. The branch is 87 commits ahead of `target-0.8.5`.

## Conflicts and how they were resolved

1. `scripts/tests/worktree-store.test.sh` (hooks merge). Both sides appended tests at the same spot.
   Kept all of them. Two assertions then needed adapting, because the two sides disagree on
   behaviour that each was tested against alone:
   - The older `new` test expected the slug `wt-rooms`. Slugs are injective now (`/` encodes as `--`),
     so it expects `wt--rooms`.
   - The hooks `new` test stubbed `wt.sh list` to find the lane. The base already finds the lane from
     the path `wt.sh new` prints (the real output shape), so the stub now prints the path.
   Result: 63 assertions, all pass.
2. `docs/adr/adr-126-mesh-object-store.md`. Git merged hooks and names amendments without a conflict.
3. `crates/clawft-weave/src/store_rpc_tests.rs` (semantic, not textual). The names amendment changes
   the node bucket from `n-<id>` to `node-<id>`, so the daemon test's exposure id became
   `store.node-pg-1`. Git did not show this. The test failed on the merged tip and is fixed.
4. `docs/research/adr126-e1-scoped-view-handoff-weftos-pg-2026-11-08.md` is now byte-identical to the
   `target-0.8.5` copy. The copy's note that the spec link resolves only on the original branch no
   longer applies here, because `docs/architecture/store-scoped-view.md` is on this branch and the
   relative link resolves.

`git merge-tree --write-tree --name-only target-0.8.5 wt/adr126-mac-integration` reports no
conflicts. Before step 4 the only conflict was the add/add on the handoff note.

## In-memory tests, clippy, gate

| Check | Result |
|---|---|
| `scripts/build.sh test weftos-store --features rustfs` | 189 passed, 22 skipped (the ignored live tests), 3 s run |
| `scripts/build.sh test clawft-weave --filter store` | 76 passed, 1492 skipped (first run: 55 passed, 1 failed, run cancelled; the `n-` to `node-` fix above) |
| `scripts/tests/worktree-store.test.sh` | passed=63 failed=0 |
| `scripts/build.sh clippy weftos-store clawft-weave --features rustfs` (warnings as errors, all targets) | clean |
| `scripts/diff-gate.sh --worktree --base 068ea6723` | OK, 20 files, 0 failed, 0 approved, no approvals entry added |

## Live tests on the merged tip

Throwaway RustFS 1.0.4, loopback only, one random key pair in a 0600 env file, console not enabled
(nothing on port 9001), data under the internal-disk scratch directory. Wall times are per test as
reported by nextest while 22 tests ran in parallel, labelled noisy, load 6 to 7.

`weftos-store`, `--features rustfs --ignored`: 22 run, 22 passed, 0 failed, 0 skipped, 142.7 s total.

| Test | Result | Wall |
|---|---|---|
| s2_real_rustfs_drills: empty or wrong project bucket is an error, not mass gone | pass | 14.4 s |
| s2_done_when: two machines share a worktree on a real RustFS | pass | 14.6 s |
| s2_real_rustfs_drills: corrupt and unknown-schema registry entries are reported | pass | 14.7 s |
| drive live_tests: if-match is honoured or not | pass | 15.0 s |
| drive live_hardening: race, sync-up first | pass | 15.1 s |
| drive live_hardening: race, quiet period | pass | 15.1 s |
| drive live_hardening: race, sync-down first | pass | 15.2 s |
| rustfs tests: a key is scoped, then disabled, then refused | pass | 15.4 s |
| rustfs tests: service done-when | pass | 15.4 s |
| rustfs tests: object and bucket operations | pass | 15.5 s |
| drive live_hardening: pull that lost its index save | pass | 16.1 s |
| s2_real_rustfs_drills: two follow runs sharing a state file | pass | 1.9 s |
| drive live_hardening: tombstone collection cycle | pass | 17.5 s |
| s2_real_rustfs_drills: interrupted sync-docs then a deleted doc converges | pass | 3.3 s |
| drive live_hardening: dying watch loop | pass | 17.8 s |
| drive live_hardening: tombstone cycle | pass | 17.9 s |
| drive live_hardening: dying watch loop after a create | pass | 18.0 s |
| s2_real_rustfs_drills: overlaps with different bases over-reports | pass | 4.8 s |
| s2_real_rustfs_drills: leftovers report each kind, stale claim taken over | pass | 6.0 s |
| drive view live_tests: open, refresh, publish, close | pass | 75.7 s |
| drive live_tests: full drive cycle (500 files) | pass | 106.7 s |
| rustfs tests: listing pages past a thousand keys | pass | 142.7 s |

`clawft-weave`, `--ignored --filter live_`: the two store live tests passed.

| Test | Result | Wall |
|---|---|---|
| store_rt: live RustFS backs the daemon service | pass | 0.6 s |
| store_view: live view verbs open, edit, refresh, publish, status, close | pass | 6.2 s |
| conv_postmortem: live postmortem distills durable fact | fail, not a store test | 0.03 s |

The postmortem test needs a live LLM, has nothing to do with the store, and was only caught by the
`live_` name filter. It was not investigated. Excluding it, every ignored store live test in both
crates passed.

## Not run

- Two real machines. The two-machine tests share one RustFS from one Mac.
- Windows (including the fetch path and the union mount on Windows).
- A live daemon under the install stop, and the real `weaver store view` binary. The verbs are tested
  through the daemon handlers with a throwaway RustFS, not through an installed `weaver`.
- PG, and any RustFS other than the throwaway one. No credentials for PG are on the Mac.
- The full workspace suite, by the standing rule.
- The `conv_postmortem` live test (LLM needed, unrelated).

## Landing note for aepod

This branch replaces merging the eight Mac branches one by one. The order stays S1 first: the names
amendment (`node-<id>` buckets, pinned creator per service) sits on top of the S1 layer, so land the
branch as a whole. Two points to check on arrival:

- The names amendment is pending owner confirmation. If the owner rejects it, revert the
  `wt/adr126-s1-names` merge (5cb177479) and the `store.node-pg-1` test edit together.
- Re-run `git merge-tree --write-tree target-0.8.5 <tip>` at landing. It was conflict-free here, but
  `target-0.8.5` moves.

S1 findings F2, F9 and F15 to F18 are still open and are not fixed by this branch.
