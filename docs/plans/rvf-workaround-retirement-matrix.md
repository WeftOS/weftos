# RVF workaround retirement matrix (upstream U1-U5)

Date: 2026-12-17. Lane: `rvf-upstream-u1-u5`. Branch base: RC tip `1ca3d21bb`.

Scope: documentation only. This maps each upstream RuVector item (U1-U5) to the
release that has to exist before WeftOS can retire the matching workaround, the
files and symbols that go away or shrink, and the gate test that must pass
first. Nothing here changes WeftOS source, and nothing here is an upstream
action.

Sources: the live upstream status in
`docs/research/ruvector-u1-u5-status-2026-12.md` (verified 2026-12-17), the
standalone repro in `docs/research/ruvector-u5-repro/`, and the adoption plan
`docs/plans/rvf-adoption-improvements-2026-12-17.md`. Every file and line
below was checked against this tree (`1ca3d21bb`). Line numbers drift, so
re-check them before editing.

## 1. Reading this matrix

- "Required release" is a crates.io release of `rvf-runtime` (and its sibling
  crates where noted). Today's lock is `rvf-runtime 0.5.5`; the latest
  published is `0.5.6`, which differs from 0.5.5 only in `qr_seed.rs` and fixes
  none of U1-U5. No release number above 0.5.6 exists, so "0.5.7 or 0.6.0" below
  is a placeholder for "the first release that contains the fix", not a
  prediction.
- "Gate" is the test that must pass on the new release before the workaround
  is deleted. The plan names a file
  `crates/clawft-cow-memory/tests/upstream_u1_u5_gates.rs` and a symbol
  `CompactionBlockedUntilU1`. Neither exists at this tip (they belong to the
  Lane 1 work, `rvf-cow-compose`, which has not landed). Until it does, each
  gate below is a spec, and the repro canary tests are the executable
  precursor.
- The repro tests (`u5a_...`, `u5b_...`, `u5c_...`) pass while the defect
  exists and fail when upstream fixes it. When a fixed release appears, invert
  them into the gates (assert the correct behaviour instead of the defect).
- Two workarounds need more than the named upstream item. They are marked
  "also needs".

## 2. Summary

| Item | Upstream state (2026-12-17) | Required release | WeftOS action possible today | Retirement blocked on |
|---|---|---|---|---|
| U1 SHAKE-256 | PR #1287 open, conflicting, last touched 2026-11-12 | first release containing #1287 (CowMapHeader v2) | none | upstream merge and release |
| U2 sparse membership | PR #1288 merged 2026-11-05 | in lock already (0.5.5, `sparse_ids.rs` present from 0.5.2) | yes, see 3.2 | nothing upstream; needs a WeftOS source change outside this lane |
| U3 multi-parent | issue #1289 open; Stage 1 and `merge()` merged via #1444 | Stage 3 (merged-read path) not released | none | upstream Stage 3 |
| U4 custom segments | issue #1290 open; single-store custom segments merged via #1444 | in lock (0.5.5) for the basic API; Q5, Q3, Q2 not released | partial, design decision | upstream Q5 (branch inheritance and tombstones) for the full retirement |
| U5a depth-2 branch | not filed upstream; reproduced here | first release fixing it | none | upstream fix plus bounded COW read (see 3.5) |
| U5b unsigned child | not filed upstream; reproduced here | first release fixing it | none | upstream fix; WeftOS also has `ed25519` off |
| U5c first-commit cost | not filed upstream; reproduced here (bytes, not the claimed time) | first release fixing it | none | upstream fix |

## 3. Per-item mapping

### 3.1 U1: real SHAKE-256 and a compaction byte compare (#1287)

What upstream changes: `simple_shake256_256` (an add-and-rotate fold, not a
cryptographic hash; `rvf-runtime/src/store.rs`, used from `store.rs`,
`cow.rs`, `cow_compact.rs` and `membership.rs`) is replaced by the real
`rvf_crypto` SHAKE-256, `CowMapHeader.version` moves from 1 to 2, and
compaction compares bytes before it drops a cluster.

Required release: the first release that contains #1287. It needs maintainer
sign-off on the v2 header, and the PR has six conflicts in `store.rs`. Open PR
#1559 (bounded slab pre-allocation on open) also touches `store.rs` and may
collide with the rebase.

WeftOS workarounds that depend on it (verified at this tip):

| Workaround | Where | Action on U1 |
|---|---|---|
| "No compact on tree layers" rule | `docs/adr/adr-128-rvf-layered-trees.md` line 120 (U1 row), line 169 (B1); `docs/research/adr128-t2-tree-metadata-2026-10-30.md` U5 section | Drop the rule for layers that are COW-derived. Keep it until the gate passes. |
| Compaction guard symbol `CompactionBlockedUntilU1` named in the plan | not present in this tree | Nothing to delete today. If Lane 1 adds it, it is the thing to remove here. |
| `parent_hash` reset on compact | `crates/clawft-cow-memory/src/types.rs` line 87 (doc: "`compact()` resets it by design (file rewritten)") | Re-derive: after U1, a compact of a COW child must keep a verifiable parent link. Re-check the doc comment and the `parent_hash` handling. |
| Lineage and fold description | `docs/adr/adr-128-rvf-layered-trees.md` line 44 | Update prose; the "fold" is the weak hash. |

Impact on format compatibility: CowMapHeader v2 means a WeftOS build on the
new release writes files an older runtime cannot read as COW maps. The
workspace pin is `rvf-runtime = "0.5"` (workspace `Cargo.toml` lines
340-343). If the fix ships as 0.6.0 the `"0.5"` requirement has to change
(a `Cargo.toml` edit, which goes through the diff gate). Also
`crates/vendor-tapestry-bots/bot-paging` pins `rvf-runtime "0.5"`.

Gate (must pass before retirement):
1. On the new release, build a COW child, commit, `compact()`, reopen: the
   child still reads all parent and own records, and the file validates under
   `Strict` security.
2. A file written by the new release with header v2 is read back by the new
   release; a v1 file from the 0.5.5 lock still opens (read-compat, if upstream
   keeps it, which #1287 states).
3. Compaction refuses to drop a cluster whose bytes differ (the byte-compare
   claim). Test with two clusters that collide under the old fold, if one can
   be built; otherwise record "collision case not constructed" as not verified.

### 3.2 U2: sparse membership filter (#1288)

Status: shipped. `rvf-runtime 0.5.5` (the lock) has `sparse_ids.rs`; the
repro control `u2_sparse_ids_branch_ok_control` passes on 0.5.5 and 0.5.6
(sparse ids `1<<40`, `(1<<50)+7`, `u64::MAX-42` branch fine, filter holds all
three, recall 3 of 3, reopen recall 3 of 3).

Required release: none beyond the lock. This is the one item that can be
retired now.

WeftOS workarounds:

| Workaround | Where | Action |
|---|---|---|
| `MembershipInvalid` fallback from `branch` to `derive` for sparse ids | `crates/clawft-cow-memory/src/node.rs` lines 196-207 (match arm at 202-205; comment 197-201 ends "Dense ordinals are an ADR-128 T2 concern") | Delete the `Err(MembershipInvalid)` arm; keep plain `branch_from`. |
| Test of that fallback | `crates/clawft-cow-memory/tests/native_branch.rs` line 72, `sparse_vector_ids_fall_back_to_derive_and_still_query` | Rewrite to assert that sparse ids now branch natively (child `is_cow_child()` and the filter holds the ids), and rename. It likely no longer exercises the fallback at all. |
| Doc text claiming dense-only filters | `node.rs` line 160 doc ("fail closed with `MembershipInvalid`"); ADR-128 line 121 (U2 row, "dense ordinal" fallback) | Update prose. |
| `clawft-versions` digest-derived u64 ids | `crates/clawft-versions/src/mirror.rs` lines 36-45 | No code change needed; this is the consumer U2 enables. The header comment at lines 6-12 ("derivations not branched") needs review once branching is used there. |

Caveat: this retirement is a WeftOS source change in `clawft-cow-memory`, which
this lane does not make. It is recommended, not done. Retiring the fallback
alone does not remove the depth-1 cap (3.5): `child_of` still alternates.

Gate: the existing U2 control plus a WeftOS-level test that `child_of` on a
parent holding digest-derived ids returns a COW child (not a derive) and a
query through it returns the inherited records (recall check, not just "no
error").

### 3.3 U3: multi-parent derivation and native merge (#1289)

Upstream state: Stage 1 (`DerivationType::Merge` plumbed through `derive()`) and
`RvfStore::merge()` (provenance only) merged via #1444. Stage 3, the
merged-read path, is not done. `merge()` records lineage; it does not make a
child read from two parents.

Required release: the release that contains Stage 3. Not published.

WeftOS workarounds that wait on it:

| Workaround | Where | Action on U3 Stage 3 |
|---|---|---|
| Chain walk (query each ancestor, merge by priority, hide tombstoned ids) | `crates/clawft-cow-memory/src/chain_walk.rs` (header lines 1-14; `hidden_by_parent` line 61; `query_single_parent` line 67; `query_chain` line 92) | Becomes redundant for composed/merged sources once the runtime reads merged parents. Keep for depth-1 until 3.5 lands. |
| Walk selection and priority order | `crates/clawft-cow-memory/src/branchable_memory.rs` `query` lines 282-307, `chain_priority_order` line 310 | Simplify to one native query. |
| Chain-walk note in crate docs | `crates/clawft-cow-memory/src/lib.rs` lines 26-29 | Rewrite. |
| Acceptance test that exercises many branches off one base through the walk | `crates/clawft-cow-memory/tests/acceptance.rs` (`acceptance_1000_branches`, `#[ignore]`d) | Re-run un-ignored as part of the gate. |
| Lane 1 `compose.rs` / `ComposedMemory` with a deterministic `view_name()` | does not exist at this tip (Lane 1 unmerged) | Decide native merge versus deterministic view name when Lane 1 lands. Not a deletion today. |

Gate: a child created with two parents returns the union of both parents'
records (with a defined winner for a duplicated id), after reopen, with the
chain-walk code path disabled. Recall at depth 1, 2 and 5 parents; the plan's
"5-parent merge" scenario was not run in this lane (see the status doc).

### 3.4 U4: custom segments in a single store (#1290)

Upstream state: single-store custom segments (type range `0xC0..=0xEF`, with
`0xF0..=0xFF` reserved and `0xFE` taken by `STREAM_SEG_TYPE_ROOT_PAGE`) merged
via #1444 and present in 0.5.5 (`store/custom_segments.rs` is in 0.5.5, not in
0.5.3). Still outstanding upstream: Q5 (segments and tombstones inherited by a
branch), Q3 (batching), Q2 (latest-wins compaction and `dir_growth` pruning).

What it would retire in WeftOS, with a correction to the plan's framing: the
ECC segments `0x50-0x56` (`crates/clawft-kernel/src/ecc_segment.rs`) and the
LeWM segments `0x60-0x62`
(`crates/weftos-worldmodel-impls/src/training/rvf_segment.rs`) use WeftOS-own
byte framing (`[type:u8][codec:u8]...`). They are not `RvfStore` segments
today. So there is no "workaround" to delete; moving to upstream custom
segments is a migration and a design decision:

- Type bytes `0x50-0x56` and `0x60-0x62` are outside the custom range
  `0xC0..=0xEF`, so they would have to be remapped (the plan suggests
  `weftos.ecc/*` and `weftos.lewm/*` key prefixes). The design doc is
  `docs/weftos/ecc-rvf-segment-types.md`.
- Existing files in the old framing would need a reader for the old layout.

The workaround that U4 Q5 would retire is the crate-level tombstone layer in
`clawft-cow-memory`:

| Workaround | Where | Action once Q5 ships |
|---|---|---|
| Tombstones kept at crate level; `delete` never calls `RvfStore::delete` | `crates/clawft-cow-memory/src/branchable_memory.rs` doc around lines 252-257; `hidden_by_parent` in `chain_walk.rs` line 61 | Move tombstones into the store, delete the shadow set. |
| Sticky delete bitmap caveat on promote | `crates/clawft-cow-memory/src/ops.rs` doc around lines 182-198 (`promote` does call `RvfStore::delete` on the base) | Re-evaluate. |
| `tests/tombstone.rs` | `crates/clawft-cow-memory/tests/tombstone.rs` | Keep as the regression gate. |

Gate: custom-segment write on a root store survives `commit`, reopen and
`compact()` on the new release (latest wins); a branch child reads the
parent's custom segments; a tombstone set on a child hides the parent's
record without a crate-level shadow. The first part passes on 0.5.5 today and
is cheap to add; the rest cannot be tested until Q5 and Q2 ship.

### 3.5 U5a: depth-2 `branch()` drops inherited records

Reproduced in `docs/research/ruvector-u5-repro/` (rvf-runtime 0.5.5, and
0.5.6): a depth-1 branch keeps recall (12 of 12, filter holds 8 members), but a
branch of a branch has a filter with 4 members, 0 base ids in the filter,
recall 4 of 12 (ANN and `force_exact`), and the child fails to reopen with
`Err(Code(InvalidMetadata))`.

Required release: the first release fixing it. Not filed upstream; not
released.

WeftOS workaround: the depth-1 cap.

| Workaround | Where | Action |
|---|---|---|
| Alternate native `branch()` and plain `derive()` to bound COW depth at 1 | `crates/clawft-cow-memory/src/node.rs` `child_of`, lines 185-208 (doc comment 174-184), with `branch_from` 163-172 and `derive_from` 98-107 | Replace with always-`branch`. |
| `ensure_frozen` of a COW parent before deriving | inside `child_of` (the `is_cow_child()` arm) | Remove with the alternation. |
| Chain walk as the read-through for derived (non-COW) children | `chain_walk.rs`, `branchable_memory.rs` `query` | Can shrink to nothing once every child is native. |
| `owns` check | `node.rs` line 223 | Re-check. |
| Call sites of `child_of` | `crates/clawft-cow-memory/src/ops.rs` lines 55, 111, 158, 272, 382 (`derive_from` also at 371) | Update with the signature. |
| Crate docs and the T2 note | `lib.rs` 26-29 and 47-51; `docs/research/adr128-t2-tree-metadata-2026-10-30.md` lines ~79-83 | Update. |

Also needs: U5a alone is not enough. The cap exists for two reasons: the
dropped-records defect, and the stack depth. The comment at `node.rs`
174-184 records that opening or querying a COW child recurses through every
COW ancestor (`open_readonly_with_ancestry`, and the parent arm of `query`),
and that a per-turn checkpoint lineage "overflowed the stack at ~80
checkpoints". This lane did not reproduce that overflow (it was read from the
code comment, not measured). If upstream fixes depth-2 but the read-through
stays recursive, removing the cap would bring back the stack overflow. The
swarm plan tracks this as D4 (non-recursive or bounded COW chain read).

Gate:
1. Invert the repro test `u5a_depth2_branch_drops_inherited_records` to assert
   full recall at depth 2, 3 and 5 (the repro only covers depths 1 and 2; 3
   and 5 are not run), plus clean reopen.
2. A deep, natively branched chain of at least about 200 checkpoints opens and
   queries without a stack overflow (run on a thread with the default test
   stack, not an enlarged one).
3. The existing `acceptance_1000_branches`, `pause_resume.rs`, `fork.rs` and
   `t6_compose_retrieval.rs` pass with the cap removed.

### 3.6 U5b: unsigned branched child of a signed parent

Reproduced: the parent opens `Strict` with a signed root page; the branched
child has no signed root page and its `Strict` open fails with
`Security(UnsignedManifest { manifest_offset: 2112 })`. Upstream still builds
the child with `SecurityState::permissive()` (store.rs, present on main).

Required release: the first release that signs (or inherits the signing
policy for) a branched child. Not filed, not released.

WeftOS status: `rvf-runtime` is built with feature `std` only across the whole
workspace (`cargo tree --locked --offline --workspace --all-features -e
features -i rvf-runtime`), so `ed25519` is off and `create_signed` fails
closed. U5b has no effect today. It becomes relevant only when WeftOS turns on
`ed25519` for signed COW trees (a `Cargo.toml` feature edit, diff-gate
reviewed). There is no existing workaround to delete; the "workaround" is
simply not shipping signed COW trees.

Gate: invert `u5b_branched_child_of_signed_parent_is_unsigned` to assert the
child opens `Strict` and carries a verifiable signature chain to the parent.

### 3.7 U5c: first commit on a branched child writes a full metadata snapshot

Reproduced for bytes: with 90,000 records in the base, the first 10-record
commit on the child grew the file by 5,779,968 B, the second commit by 20,096
B, and a root-store control commit by 2,816 B. The plan's claimed
first-commit time of about 380-450 ms was not reproduced: commits took about
75-160 ms across the board, with one 5.2 s outlier that was not investigated.
How commit cost scales with record count was not measured.

Required release: the first release that writes only the delta on the first
commit. Not filed, not released.

WeftOS workarounds: none in code. It is a cost the metadata chain pays on the
first checkpoint of each branched child. Relevant consumers are the
checkpoint lineage in `clawft-cow-memory` and the `clawft-versions` mirror
(`mirror.rs` lines 56-67 open or create a `BranchableMemory`). If upstream
fixes it, the only change is the removal of any sizing or throttling a lane
adds on the strength of the cost. Do not add that throttling on the plan's
timing claim; the bytes finding stands, the time claim does not.

Gate: invert `u5c_first_commit_on_branched_child_writes_full_metadata_snapshot`
to assert first-commit growth is within a small multiple of the second
commit's.

## 4. Order of retirement

1. Now, no upstream wait: U2 fallback removal and the `native_branch.rs:72`
   test rewrite (3.2). Needs a WeftOS source change in a lane that is allowed
   to make it.
2. Add the cheap U4 first-part gate on 0.5.5 (custom segment survives
   commit, reopen, compact) so the claim is tested before anyone migrates ECC
   or LeWM framing. Design decision on remapping stays with the owner.
3. After an upstream release fixes U5a and the read-through recursion: remove
   the depth-1 cap and shrink the chain walk (3.5), then U3 Stage 3 (3.3).
4. After U1 ships: lift the compaction rule on COW layers (3.1). Plan the
   `"0.5"` pin check if the release is 0.6.0.
5. U5b and U5c: nothing to delete; re-run the inverted repro tests on each
   new release.

## 5. What this matrix does not establish

- No future release number. "0.5.7" and "0.6.0" are not published and not
  promised.
- The ~80-checkpoint stack overflow was not reproduced here.
- Depth 3 and 5 branch recall, the 5-parent merge and the 1000-overwrite
  scenario were not run.
- The `CompactionBlockedUntilU1` symbol and the gates file are Lane 1
  artefacts that do not exist at this tip.
- All upstream actions (a U5 issue with the corrected timing claim, a rebase
  and decision on #1287, answers on #1289 and #1290) are recommendations only.
  None was taken.
