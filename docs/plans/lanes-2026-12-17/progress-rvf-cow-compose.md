# Lane 1 progress: rvf-cow-compose (2026-12-17)

Branch `lane/rvf-cow-compose`, base `1ca3d21bb`. Plan:
`docs/plans/rvf-adoption-improvements-2026-12-17.md`, Lane 1. Board card
`8e1dbd05-41f3-4f61-b451-32859da30cdb` (the lead moves it). Nothing pushed,
tagged or merged. No `Cargo.toml` or `Cargo.lock` change, no new dependency,
no `unsafe` (new modules carry `#![forbid(unsafe_code)]`).

## Outcome

| Item | Outcome | Commit |
|---|---|---|
| T1.1 embedder_id + dimension stamp-and-enforce | done | e93f08685 |
| T1.2 durable per-vector text and tags (rvf per-record metadata) | done | 460933b4d |
| T1.3 `ComposedMemory` over sealed layers plus a writable tip, deterministic `view_name` | done | a35578a5c |
| Pre-existing `promote` tombstone bug (delete, promote, re-ingest, promote lost the id) | fixed | a9973eb1b |
| Pre-existing reopen bug (restored checkpoints had an empty edit log, so `promote` dropped them) | fixed | a9973eb1b |
| T1.4 gates: U1-U5 guards and tripwire, 3-process `view_name` determinism, reference-model property tests | done | 1748dd457 |
| Self review (rust-review): `LayerRole` non_exhaustive, `#[must_use]` getters, `Debug` for `ComposedMemory` | fixed | fd76e138d |
| ADR-128 Updated line and `docs/research/adr128-compose-lane-notes-2026-12-17.md` | done | a85b6f48f |
| Reworded one doc comment that the diff gate `unsafe` rule matched as prose | fixed | bddacb51b |
| Flatten a lineage into a sealed layer (exporter) | deferred (not in the Lane 1 list) | none |
| `compact()` | refused by design, returns `CompactionBlockedUntilU1` (needs upstream U1) | a35578a5c |
| Replace the in-crate SHAKE-256 with `sha3` | deferred, needs owner dependency approval | none |

## Commands and results

Mac (`CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR` outside the repo):

- `cargo test --locked -p clawft-cow-memory`: all pass.
- `cargo clippy --locked -p clawft-cow-memory --all-targets -- -D warnings`: clean.
- `rustfmt --edition 2024 --check` on every file I touched: clean.
- Property test, wider run (`CCM_PROP_CASES=800`, small id space): 800 of 800 passed, about 188 s.

weftos-ci, lane `rvf-cow`, container image `1.95-ci-wasm`:

- Job `tests` (at `a85b6f48f`): `cargo test --locked -p clawft-cow-memory`, exit 0.
- Job `lint` (at `bddacb51b`): `cargo clippy --locked -p clawft-cow-memory --all-targets -- -D warnings` RC 0;
  `rustfmt --edition 2024 --check` over the touched files RC 0;
  `cargo check --locked -p clawft-cow-memory --features t6-real-embedder --tests` RC 101, see "Not verified".
- Job `tests2` (at `bddacb51b`, final code): `cargo test --locked -p clawft-cow-memory`, exit 0, 0 failures:
  lib 12, acceptance 1 (1 ignored), compose_basic 16, compose_determinism 4
  (plus 4 child-process entry runs that no-op), durable_metadata 8, embedder_discipline 9,
  fork 3, native_branch 4, pause_resume 6, promote 5, rollback 3, tombstone 3,
  upstream_u1_u5_gates 7, t6_compose_retrieval 0 (feature off).
- `~/ci-jobs/rvf-cow` removed on the host after the last job.

## Mutation proofs (each weakened, seen to fail, restored)

- Digest check made a no-op: 2 compose_basic tests fail.
- Embedder verify skipped: `layers_from_another_embedder_or_dimension_are_refused` fails.
- Sort ignores the layer: 2 fail. Tip claims ignored: 3 fail. Sealed claims ignored: 1 fails.
- `ComposedMemory::compact` returns Ok: `compaction_is_refused_and_touches_nothing` fails.
- Widening: no-candidates branch always settled: crowd test fails. k-th branch always settled:
  `widening_finds_visible_near_vectors_behind_a_wall_of_hidden_ones` fails (the property test alone did not
  catch it, so that test was added).
- Tip directory path put into the view name: the 3-process test fails.
- Tip hash dropped from the view name: the negative control fails.
- `promote` not un-tombstoning base: the property test fails (case 59), now also a named regression test.
- Edit-log rebuild reverted: `promote_after_a_reopen_keeps_vectors_checkpointed_before_it` fails.
- T1.2: promote without metadata fails; dropping the text field instead of `DeleteField` fails
  `reingest_without_text_does_not_resurrect_the_older_text`.
- Not shown to bite: strict `<` to `<=` in the frontier check (the engine orders distance ties by id), and
  `Null` instead of `DeleteField` (an equivalent clear). Both stay as written.

## Findings worth the lead's attention

- U2 is already live in the locked rvf-runtime 0.5.5: native `branch()` accepts sparse ids. The derive
  fallback in `MemoryNode::child_of` is a retirement candidate and its dense-id comment is out of date.
  `upstream_u1_u5_gates.rs` guards this.
- U5 is still present: a depth-2 native branch loses grandparent vectors. A tripwire test fails when upstream
  fixes it.
- Real SHAKE-256 is not available from any dependency (rvf-runtime's helper is an XOR fold), so
  `src/shake.rs` carries a Keccak implementation checked against known answers. `sha3` would be a
  one-file swap.
- Store queries above 1,024 vectors use HNSW and are approximate; the composition is exact relative to each
  store's own `query`. Exactness costs O(tip) per query (the tip pool is made complete).
- Hashing a layer file and then opening it leaves a time-of-check window; a writer replacing the file between
  the two is not defended against.
- Left as they are: reopening a forked lineage resolves inherited file names against the fork's directory;
  unchecked working edits are not durable; checkpoint ids are reissued on reopen; the tip-to-layer-stack
  binding is not persisted; metadata field ids 3 and 4 are reserved and unused; chunk-manifest-root naming is
  left to Lane 4.

## Owner approvals needed

Two `process` rows for `crates/clawft-cow-memory/tests/compose_determinism.rs` (test-only; the test re-runs its
own binary through `current_exe`, fixed argv, no shell, to prove the name is the same across processes).
Proposed rows, NOT applied:
`/Volumes/ai-models/weftos-worktrees/lane-logs/overnight/rc2/rows-rvf-cow-compose-2026-12-17.toml`.
The same pattern was approved-in-draft for `t6_compose_retrieval.rs` in the rc2b rows file.

## Dead ends

- First U2 tripwire asserted that `branch()` rejects sparse ids. It does not in 0.5.5, so it became a guard.
- Field-wise metadata merge: omitting a field keeps the old value; absent text needs an explicit `DeleteField`.
- Snapshotting node files around a whole reopen failed because reopen creates files; snapshots now wrap only
  the `compact()` call.
- First widening test had tied tip vectors and could not tell the cutoff rule apart; replaced with distinct
  distances.

## Not verified

- `cargo check --features t6-real-embedder --tests` fails on CI with E0061 at
  `tests/t6_compose_retrieval.rs:161` (`ort::session::Session::builder()` takes an `&Environment` in the locked
  ort 2.0.0-rc.15). That file and call are untouched by this lane and the failure is the only error, but it
  means the feature-gated T6 test was not run and was not proven to compile against my changes beyond the
  library itself compiling.
- No run on an ARM host, no WASM build of the crate, no run of the wider workspace (targeted tests only).
- Query results above 1,024 vectors were not property-tested against a brute-force oracle (the engine switches
  to HNSW there).
- The diff-gate rows file has been checked with `--ledger-hash` on this branch only, not against the owner
  ledger.

rvf-cow-compose: DONE
