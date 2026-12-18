# RuVector RVF U1-U5: live upstream status and WeftOS pin impact

Date: 2026-12-17. Lane: `rvf-upstream-u1-u5`. Base: RC tip `1ca3d21bb`.

Upstream spec for the work itself: `docs/plans/ruvector-u1-u5-swarm-plan-2026-12-17.md`
(untracked in the main checkout when this note was written). WeftOS side:
`docs/plans/rvf-adoption-improvements-2026-12-17.md`, Lane 5. Retirement
matrix: `docs/plans/rvf-workaround-retirement-matrix.md`. U5 repro:
`docs/research/ruvector-u5-repro/`.

Nothing in this note was posted, pushed, commented or reacted to upstream. Every
upstream call was a read (`gh pr view`, `gh issue view`, `gh api` GET, `gh pr list`,
`gh search`, a sparse blobless clone, and public crates.io GETs).

## Evidence tags

- **[LIVE]** read from GitHub, crates.io or the published crate sources on 2026-12-17.
- **[MEASURED]** produced by running the U5 repro on the CI host (rust 1.95, rootless
  podman container, ext4).
- **[PLAN]** taken from the two plan files and not re-checked here.

## Summary

| ID | Upstream | Live state (2026-12-17) | Shipped in | What WeftOS can use today |
|---|---|---|---|---|
| U1 | PR #1287 (author aepod) | **OPEN, `CONFLICTING` / `DIRTY`**; last activity 2026-11-12; no review decision | not shipped | nothing: `main` still has the add-and-rotate fold `simple_shake256_256` |
| U2 | PR #1288 | **MERGED** 2026-11-05 (`e53c3104`) | `rvf-runtime` 0.5.2 onward (first release checked; 0.5.1 not inspected) | already in the WeftOS lock (0.5.5): sparse 64-bit ids through `branch()` work [MEASURED] |
| U3 | Issue #1289 | **OPEN**; stage 1 and provenance-only `RvfStore::merge()` merged via #1444 (2026-11-09, `220be50cc`) | `rvf-runtime` 0.5.4 onward | lineage records (segment `0x24`), `derivation_type()`, `lineage_records()`, `merge()` as provenance only; no merged read path |
| U4 | Issue #1290 | **OPEN**; single-store typed custom segments merged via #1444 | `rvf-runtime` 0.5.4 onward | `CustomSegmentType` `0xC0..=0xEF`, `append_segment`, `read_segment`, `list_segments` on one store; no branch inheritance, no tombstones, no batching, no latest-wins compaction |
| U5 | not filed | **No matching issue found** (two keyword searches, not exhaustive). Defects present in the published crate and on `main` | not applicable | repro in `docs/research/ruvector-u5-repro/` |

Everything upstream has merged for U2, U3 stage 1 and U4 stage 1 is already in the
WeftOS lock. There is no crates.io release left to bump to for those items; the
remaining work is upstream.

## Commands run

All from this worktree or a scratch directory. None writes to a GitHub repository.

```
gh pr view 1287 1288 -R ruvnet/RuVector --json state,mergeable,mergeStateStatus,mergedAt,mergeCommit,updatedAt,...
gh pr view 1287 -R ruvnet/RuVector --json commits,files,statusCheckRollup,comments,reviews
gh issue view 1289 1290 -R ruvnet/RuVector --json state,updatedAt,comments
gh pr view 1444 1449 1278 1284 1559 1509 1558 -R ruvnet/RuVector --json state,mergedAt,mergeCommit,files
gh pr list / gh issue list -R ruvnet/RuVector --state open --search 'rvf in:title'
gh search issues / gh search prs -R ruvnet/RuVector ...
gh api 'repos/ruvnet/RuVector/commits?path=crates/rvf...' and repos/ruvnet/RuVector/contents/crates/rvf/rvf-runtime/Cargo.toml
curl https://crates.io/api/v1/crates/{rvf-runtime,rvf-types,rvf-crypto,rvf-wire}
git clone --depth 1 --filter=blob:none --sparse https://github.com/ruvnet/RuVector.git ; git sparse-checkout set crates/rvf
```

`gh pr view 1289` and `1290` return "could not resolve to a PullRequest": both are
issues, not pull requests.

## crates.io versions [LIVE]

| Crate | Latest | Published | Previous |
|---|---|---|---|
| `rvf-runtime` | 0.5.6 | 2026-11-12 | 0.5.5 (2026-11-10), 0.5.4 (2026-11-09), 0.5.3 (2026-11-09), 0.5.2 (2026-11-06), 0.5.1 (2026-11-06), 0.5.0 (2026-10-28) |
| `rvf-types` | 0.3.1 | 2026-11-06 | 0.3.0 (2026-10-28) |
| `rvf-crypto` | 0.3.1 | 2026-11-06 | 0.3.0 (2026-10-28) |
| `rvf-wire` | 0.2.0 | 2026-10-28 | 0.1.2 (2026-10-27) |

No version is yanked. All four declare `rust-version` 1.87. Nothing has been published
since 2026-11-12, and no commit under `crates/rvf` on `main` is newer than 2026-11-12
(`main` HEAD at inspection time was `36563ffdc`, 2026-11-24, a binary-refresh commit
outside that path).

`rvf-runtime` 0.5.5 and 0.5.6 differ in one source file, `src/qr_seed.rs`
(`diff -rq` of the two crates.io source trees). The published 0.5.6 `src/` and `main`
differ only in three `progressive_stream` files, so `store.rs`, `cow.rs`,
`membership.rs` and `store/*.rs` on `main` are the 0.5.6 ones. That is why the U5
repro results for 0.5.5 and 0.5.6 match and why they describe `main` too.

## WeftOS pins at this tip [LIVE, read from this worktree]

Workspace manifest `Cargo.toml`, lines 340-343:

```
rvf-runtime = { version = "0.5", default-features = false, features = ["std"] }
rvf-types   = { version = "0.3", default-features = false, features = ["std"] }
rvf-crypto  = { version = "0.3", default-features = false, features = ["std", "ed25519"] }
rvf-wire    = { version = "0.2" }
```

`Cargo.lock`:

| Crate | Locked | Latest | Gap |
|---|---|---|---|
| `rvf-runtime` | 0.5.5 | 0.5.6 | one patch; `qr_seed.rs` only |
| `rvf-types` | 0.3.1 | 0.3.1 | none |
| `rvf-crypto` | 0.3.1 | 0.3.1 | none |
| `rvf-wire` | 0.2.0 | 0.2.0 | none |
| `rvf-index` | 0.2.4 | n/a | transitive |
| `rvf-quant` | 0.2.1 | n/a | transitive |

Other pins that do not follow the workspace line:

- `crates/vendor-tapestry-bots/bot-paging/Cargo.toml`: `rvf-runtime = "0.5"` (`std` only),
  `rvf-types = "=0.3.1"`.
- `crates/weftos-n6-leaf/Cargo.toml`: `rvf-types = "0.2"`, its own `[workspace]`, no_std leaf;
  not touched by any U item.
- `crates/weftos-n6-leaf-hostcheck/Cargo.toml`: `rvf-wire = "0.2"`, `rvf-types = "0.3"`.

Feature check: `cargo tree --locked --offline --workspace --all-features -e features -i rvf-runtime`
shows `rvf-runtime` built with the `std` feature only. **`rvf-runtime`'s `ed25519` feature
is off everywhere in the workspace.** `RvfStore::create_signed` and `open_signed` check
`cfg!(feature = "ed25519")` and fail closed with `InvalidSignature` without it. So no
WeftOS code can produce a signed `RvfStore` today, and U5b (unsigned branched children)
has no effect on WeftOS until that feature is turned on. The repro enables it only to
show the defect.

## Per-item detail

### U1: PR #1287, SHAKE-256 in place of the add-and-rotate fold

- State [LIVE]: open, `mergeable = CONFLICTING`, `mergeStateStatus = DIRTY`, no review
  decision, one commit (`16db9fd09`), seven files (`store.rs` +168/-37, `cow_compact.rs`,
  `membership.rs`, `hashing.rs`, `cow.rs`, `rvf-cli/src/cmd/filter.rs`, the COW
  security audit). The PR-head CI checks listed in `statusCheckRollup` are all SUCCESS.
- Maintainer comments [LIVE]: 2026-11-09 asks for a rebase and says the `CowMapHeader`
  `version = 2` (SHAKE-256) decision needs a maintainer sign-off because old readers will
  fail with `CowMapCorrupt`. 2026-11-12 says the branch conflicts with `main` in
  `store.rs` in six places because `main` split `derive` into `derive()` /
  `derive_child()`, added multi-parent lineage (#1289) and made
  `compute_own_manifest_hash` `pub(super)`; it calls the rework "a real redesign of the
  on-disk hash versioning, not a mechanical merge".
- Still on `main` [LIVE, sparse clone at `36563ffdc`]: `simple_shake256_256` is defined at
  `rvf-runtime/src/store.rs:4746` with the comment "a simple non-cryptographic hash"
  (an add-and-rotate loop over 32 bytes). `grep` finds it on 11 lines of `store.rs`
  (definition included), 3 of `cow.rs`, 3 of `cow_compact.rs` and 1 of `membership.rs`
  (line counts, including imports and comments).
- Newly relevant, not in the plan [LIVE]: open PR #1559 (2026-12-04, "bounded slab
  pre-allocation on RVF open", `MERGEABLE`) edits `rvf-runtime/src/store.rs` and adds a
  test. It will conflict textually or semantically with the #1287 rebase if it lands first.
- Silence: no activity on #1287 since 2026-11-12, 35 days. The next move is the author's
  rebase plus the maintainer's decision on `CowMapHeader` v2.

### U2: PR #1288, membership filter sized by member count

- State [LIVE]: MERGED 2026-11-05T22:50Z, merge commit `e53c3104`.
- First release containing `src/sparse_ids.rs` that was inspected: `rvf-runtime` 0.5.2
  (published 2026-11-06). 0.5.1 was published a few hours after the merge and was not
  inspected. The plan's "0.5.4-0.5.6" understates availability.
- Measured against the pinned crate [MEASURED]: a parent holding ids `1<<40`,
  `(1<<50)+7` and `u64::MAX-42` branches without error, the child's membership filter
  contains all three, all three are found by a nearest-neighbour query, and they are
  still found after reopening the child read-only (repro test
  `u2_sparse_ids_branch_ok_control`).
- Consequence for WeftOS: the `MembershipInvalid` fallback in
  `clawft-cow-memory/src/node.rs` (`child_of`) is no longer reached for sparse ids on
  the locked 0.5.5. See the matrix.

### U3: Issue #1289, multi-parent derivation

- State [LIVE]: issue OPEN, last update 2026-11-09. #1444 merged 2026-11-09T20:45Z
  (`220be50cc`); maintainer's release comment says `rvf-runtime` 0.5.4 ships it.
- Landed [LIVE, comments and 0.5.5 source]: a lineage record per derived file as raw
  segment type `0x24` (not a `SegmentType` variant), `derivation_type()`,
  `lineage_records()`, `RvfStore::merge(&[&a, &b, ...], path, opts)` which records
  several parents in order and `FileIdentity` naming `parents[0]`, no read-through to
  the parents ("The child starts empty ... It does not read through to its parents
  yet"). `src/store/lineage.rs` exists in 0.5.5; it is absent from 0.5.3.
- Not landed: the id-addressed merged read and query path, a per-parent visibility
  segment, parent verification on open, and stage 2 (making `derive(Clone|Snapshot|Filter)`
  behave). The maintainer wrote that these "need your agreement first".
- Hosted edge registry note [LIVE, #1289 comment]: the validator change accepting `0x24`
  (#1449) is merged but its gateway redeploy was waiting on an operator login on
  2026-11-09. Not rechecked; irrelevant to local WeftOS use.

### U4: Issue #1290, typed custom segments

- State [LIVE]: issue OPEN, last update 2026-11-09. Same release (`rvf-runtime` 0.5.4).
- Landed [LIVE]: `CustomSegmentType::new(0xC0..=0xEF)`, `append_segment`, `read_segment`,
  `list_segments`; key at most 255 bytes, value at most 16 MiB; witnessed and covered by
  the signed root page. `src/store/custom_segments.rs` exists in 0.5.5, absent in 0.5.3.
  `0xF0..=0xFF` stay reserved and `0xFE` is `STREAM_SEG_TYPE_ROOT_PAGE`. The maintainer
  advises putting a vendor tag in the key prefix rather than widening the type.
- Not landed, awaiting the author's agreement per the 2026-11-09 comment: Q5 branch
  inheritance with `remove_segment` tombstones; Q3 batching; Q2 latest-wins compaction
  and `dir_growth` pruning (today every `append_segment` adds a directory entry for good).
- Consequence for WeftOS payload ranges: the ECC (`0x50-0x5F`) and LeWM (`0x60-0x62`)
  byte blocks cannot be used as `RvfStore` custom types; they sit outside `0xC0..=0xEF`.
  Neither module writes through `RvfStore` today (see the matrix), so this is a design
  decision rather than a pending migration.

### U5: three gaps in `branch()` / `derive()`, unfiled

All three reproduce against `rvf-runtime` 0.5.5 and 0.5.6, with source reading showing
`main` is the same code. Reproduction: `docs/research/ruvector-u5-repro/`. Results below
are [MEASURED] on the CI host.

**U5a, depth-2 `branch()` drops inherited records.** `branch()` builds the child's
membership filter from `self.vectors.ids()`, the parent's own slab, so a COW parent's
inherited ids are missing.

| Observation (chain base 8 ids, child1 +4 ids, child2 = child1.branch()) | Expected | Observed |
|---|---|---|
| child1 filter members | 12 | 8 (reads base and itself correctly: recall 12/12) |
| child2 filter members | 12 | **4** |
| base ids in child2 filter | 8 | **0** |
| child2 self-recall, default query | 12 | **4** |
| child2 self-recall, `force_exact` | 12 | **4** |
| reopen child2 read-only | opens | **`Err(Code(InvalidMetadata))`** |

The in-memory child2 looks fine until it is queried for a base id; after close the file
does not reopen because its metadata names ids its filter hides. WeftOS records this as
U5 in `docs/research/adr128-t2-tree-metadata-2026-10-30.md`.

**U5b, branched child of a signed parent is unsigned.** `derive_child` sets
`security: SecurityState::permissive()` unconditionally.

| Observation | Expected | Observed |
|---|---|---|
| parent under `Strict` with its signer trusted | opens | opens |
| parent ends in a signed root page | yes | yes |
| child ends in a signed root page | yes | **no** |
| child under `Strict` | opens | **`Security(UnsignedManifest { manifest_offset: 2112 })`** |

**U5c, first commit on a branched child writes the whole metadata map.** `derive_child`
clones `self.metadata` and starts `metadata_chain` empty, so the child's first commit is
a full snapshot. 90,000 records with three metadata fields each, seven runs (one in
the first CI job, three in the second, three in the final job on the committed repro):

| Quantity | Observed |
|---|---|
| root file after build and freeze | 12,585,216 B |
| child file straight after `branch()` | 18,944 B |
| child file growth, first 10-record commit | **5,779,968 B** (same in all runs) |
| child file growth, second 10-record commit | 20,096 B |
| control: same edit on a non-branched root with the same 90,000 records | 2,816 B |
| `branch()` time | 6.7 to 9.2 ms |
| first / second commit time on the child | 96 to 121 ms / 75 to 136 ms |
| control commit time | 98 to 161 ms, plus one 5.2 s outlier (host under load) |

The write amplification is reproduced. **The plan's timing claim is not:** it says the
first commit costs about 380-450 ms and the plan's Lane R3 target is "below 10 ms". Here
the first commit costs about the same as every later commit and as the control (roughly
75 to 160 ms for every commit; why was not investigated). Treat the
~400 ms figure as unreproduced on this host; do not quote it in an upstream filing without
a measurement on the machine that produced it. The byte figure is the defensible one.
How commit time scales with record count was not measured.

## Plan versus live: differences found

| Plan statement | Finding |
|---|---|
| WeftOS pins at `Cargo.toml:315-321` | lines 340-343 at this tip |
| WeftOS should bump "from `0.5.0` to `>= 0.5.6`" for U2 | the lock is already 0.5.5; U2, U3 stage 1 and U4 stage 1 are in it |
| U2 "shipped in 0.5.4-0.5.6" | `sparse_ids.rs` is present from 0.5.2 (0.5.1 not inspected) |
| `#1444` "pending CI and merge" (in the issue comments) | merged 2026-11-09 |
| (not mentioned) | open PR #1559 touches `rvf-runtime/src/store.rs` and may collide with the #1287 rebase |
| (not mentioned) | `rvf-runtime` is built without `ed25519` in WeftOS, so signed stores are unavailable |
| First commit ~380-450 ms | not reproduced; bytes reproduced (5.78 MB vs 20 KB) |
| `CompactionBlockedUntilU1` guard exists in `clawft-cow-memory` | not at this tip: no such symbol and no `compact()` call in the crate. The "no compact on tree layers" rule is written in ADR-128 only. The guard belongs to Lane 1 (`rvf-cow-compose`), unmerged |
| `crates/clawft-cow-memory/tests/upstream_u1_u5_gates.rs` exists | not at this tip; also Lane 1 work |

## Impact on the current pins

1. `cargo update -p rvf-runtime` to 0.5.6 is possible inside the existing `"0.5"` pin and
   changes only `qr_seed.rs`. It buys no U-series capability.
2. A U1 release will change the on-disk COW header (`CowMapHeader.version` 2) if the
   maintainer accepts the PR's design. Old readers then refuse new COW files with
   `CowMapCorrupt`. For WeftOS that means a node running a newer daemon would write
   lineage files that an older daemon or CLI cannot open; existing v1 files stay readable.
   If upstream chooses a minor bump (0.6.0), the workspace `"0.5"` pin excludes it and the
   bump is a workspace `Cargo.toml` edit, which goes through the diff gate.
3. U5a, U5b and U5c need upstream releases (0.5.7 or 0.6.0, per the plan; unannounced).
   Until then the WeftOS workaround for U5a stays: depth-one native COW plus the chain walk.
4. No WeftOS code needs to change today because of anything verified here.

## Verified live versus read from the plan

Verified live: states and dates of #1287, #1288, #1289, #1290, #1444, #1449, #1559;
maintainer comments on #1287, #1289, #1290; crates.io versions and dates for all four
crates; `main` HEAD and the absence of newer rvf commits; presence of `simple_shake256_256`
and `SecurityState::permissive()` on `main`; the WeftOS pins, lock and feature set; the
U5a, U5b and U5c behaviour against 0.5.5 and 0.5.6.

Read from the plan and not re-verified: the D1-D6 design choices; the per-lane engineering
specs; the claim that `CowMapHeader` v2 is the maintainer-preferred shape (the maintainer
said only that it needs a sign-off); the expected release numbers (0.5.7 or 0.6.0); the
depth-5, 5-parent-merge and 1,000-overwrite scenarios (not run here).

## Recommendations (none taken)

For the owner to decide whether to act upstream. No upstream action was performed.

1. File the U5 issue with the repro results (three defects, one table each) once the
   owner approves the text; correct the timing claim first.
2. Rebase #1287 only after deciding the `CowMapHeader` v2 question and after #1559's fate
   is known.
3. Answer the 2026-11-09 maintainer questions on #1289 and #1290; both are blocked on the
   author's agreement.
