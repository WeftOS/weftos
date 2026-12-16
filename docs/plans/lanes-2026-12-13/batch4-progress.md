# Lane weft-batch4: progress

Branch `lane/weft-batch4`, from the RC tip e5212f387 (`w2/rc-integration`). Nothing pushed.
Proposed diff-gate rows: `docs/plans/lanes-2026-12-13/batch4-gate-rows-draft.toml` (10 rows,
blob-scoped, not applied).

## Part 1: loose ends in our own code

| Item | Outcome |
|------|---------|
| a. `crate::node_pq` used ungated in `boot.rs` | Reproduced, fixed, guarded. |
| b. clippy `-D warnings --all-targets` on weave, kernel, store | Run. One real finding (11 errors, all macOS dead code in kernel tests), fixed. |
| c. `config-sections.md` vs `gen-config-reference.py --check` | Generator keeps hand-written blocks; page regenerated; `--check` passes. |
| d. `cargo metadata --locked`, `cargo check --locked` | Pass (see table). |

### a. node_pq gating

Reproduced on the RC before the fix:

- `cargo check --locked -p clawft-kernel --no-default-features` fails with E0433 at
  `boot.rs:136` and `boot.rs:262` (two uses of `crate::node_pq::MlDsa65SigningKey` in
  `NodeBinding::Key` and `Kernel::boot_with_node_keys`).
- `cargo check --locked -p clawft-cli` fails with the same two errors. A workspace check, or
  any invocation that includes `clawft-weave`, passes because `clawft-weave` turns `native` on.

Why the fix is a gate and not an unconditional module: `node_pq` builds on
`clawft_substrate::signed`, which is `#[cfg(not(target_arch = "wasm32"))]` (the envelope
crate's ML-DSA dependency does not build for wasm32). So the module stays native-only.

Fix (`crates/clawft-kernel/src/boot.rs`): a private alias `NodeMlKey` is the `Arc`'d signing
key with `native` and `std::convert::Infallible` without it, so `NodeBinding::Key` and
`boot_bound` keep one shape and a non-native boot can only carry `None`.
`boot_with_node_keys` is `#[cfg(feature = "native")]` (its only caller is
`clawft-weave/src/daemon.rs`, which always has native). Public API with `native` is unchanged.

Guard: `scripts/build.sh check-kernel-features` (new, also run from `check` beside
`check-launcher`): `cargo check -p clawft-kernel --no-default-features`, the same with
`--features native`, and `cargo check -p clawft-cli`, per package. Gate check 15 already
covers wasm32 `--no-default-features`; with the same two errors it would have failed on the RC
(not run on the RC). A workflow that wants the same guard would need one step in
`.github/workflows/pr-gates.yml` running `scripts/build.sh check-kernel-features` (or the
three cargo lines). I did not touch any workflow for it.

Feature matrix (all `--locked`, after the fix):

| Command | Result |
|---------|--------|
| `cargo check -p clawft-kernel --no-default-features` | ok |
| `... --no-default-features --features native` | ok |
| `... --no-default-features --features native,mesh` (`check-mesh-only`) | ok |
| `... --no-default-features --features workload-runtime --example cog_adapter_run` (`check-launcher`) | ok |
| `... --target wasm32-unknown-unknown --no-default-features` (gate check 15) | ok |
| `cargo check -p clawft-kernel` (defaults) | ok |
| `cargo check -p clawft-cli` | ok |
| `... --no-default-features --features mesh` (no native) | FAILS, 108 errors, pre-existing |
| `... --no-default-features --features exochain` (no native) | FAILS, 2 errors, pre-existing |

The last two are not documented combinations (`mesh` and `exochain` need `native` for
`a2a`, `substrate_service`, `project_identity`, tokio and others) and fail on missing
modules unrelated to node_pq. Left alone; a decision is listed below.

### b. clippy

`scripts/build.sh clippy clawft-weave clawft-kernel weftos-store` (default features, `--all-targets`,
`-D warnings`, `--no-deps`): clean for weave and store. For kernel it reported 11 errors in the
test build on macOS: dead code and an unused import in `workload_runtime/cgroup_tests.rs`,
`supervise_memory_tests.rs` and the test seams in `cgroup.rs` and `supervise.rs`, all used only by
`#[cfg(target_os = "linux")]` tests. Fixed by giving each helper and the import the same cfg as its
only callers (no suppression; a Linux build is unchanged, and a macOS compile proves no
non-Linux test still uses them). After the fix the same command exits 0 with 0 warnings.
`cargo clippy --locked -p clawft-kernel --all-targets --all-features -- -D warnings`
(gate check 14, with the rescued bc1875b fixes): exit 0.

### c. config reference generator

Cause of the drift: the page had hand-written prose under `[resources]` (two paragraphs, the
RLIMIT_DATA and cgroup v2 notes), a long hand-written `ram_mb` row, and a `noise` row that
carries a second doc paragraph. The generator rewrote all three from the struct docs, and the
line numbers moved.

Change (`scripts/gen-config-reference.py`): text between
`<!-- hand-written:begin <Struct> -->` and `<!-- hand-written:end <Struct> -->` is read from the
current page and written back after that struct's table. A block whose struct is no longer a
section stops the run with an error. The two paragraphs are wrapped in markers for `RawResources`.
The long `ram_mb` and full `noise` rows moved into `OVERRIDES` (the generator only takes the first
doc paragraph). Regenerated page: line numbers moved, one new row (`noise_pq`). The RLIMIT text is
byte-identical. `python3 scripts/gen-config-reference.py --check`: "config reference up to date"
(also after a second regeneration, so the markers round-trip).

## Part 2: rescues

All checked with `git cherry -v w2/rc-integration <branch>` first.

| Branch | Action |
|--------|--------|
| `w2/wo132-stack` | SKIPPED. The three `build.sh` commits (27739f61, f37ace75, f2497edf) show as `-` in `git cherry`: already in the RC by patch-id. The other three commits (leaf reset, WO-132) were not asked for. |
| `w2/kernel-allfeat-clippy` | Picked bc1875b37 (clean). Its `build.sh` hunk merged with mine without conflict. |
| `w2/at-chain-test` | Picked all 5 (ccd9d2bb1, ec14207db, 4bee0a82c, 310d29509, 786cc26b5), clean. |
| `w2/master-docker-guard` | Picked fbdcbc109 only (350eb193c skipped, already in the RC). CI file: gate row. |
| `w2/codeowners-draft` | Picked e9ee8cad4 (clean). Names the owner login, inert until a ruleset requires code-owner review. |
| `refresh/au-audits` | SKIPPED. `clawft-ui/package-lock.json` already has seroval 1.8.0 on the RC; `npm ls --package-lock-only seroval` shows 1.8.0 deduped. Nothing to run. |
| `feat/tapestry-protected-dirs` | Picked 6eeb6cebb (clean). |

No conflicts, so nothing to document per conflict. None of these is marked ASK_OWNER in the owner
queue (all RESCUE). `git cherry-pick -x` was used; trailers of the 9 picked commits are the
originals (8 `claude-flow <ruv@ruv.net>`, 1 `Claude Opus 5.5`). My own commits carry none.

## Commits on the lane (after e5212f387)

My own (no Co-Authored-By): config reference generator, node_pq gating plus
`check-kernel-features`, macOS clippy test helpers, this progress note and the rows draft.
Picks: 9 (listed above).

## Tests (targeted, `--locked`, `CARGO_BUILD_JOBS=2`)

| Command | Result |
|---------|--------|
| `cargo test -p clawft-weave --lib -- project_supervisor::wasmtime` | 11 passed (incl. `leaf_lineage_follows_launching_depth` and the rescued depth tests) |
| `cargo test -p weftos-store --lib` | 313 passed (incl. `editor_and_agent_config_trees_stay_out_of_the_view_and_out_of_publish`) |
| `cargo test -p weftos-store --test s2_worktree_handoff` | 13 passed |
| `cargo test -p clawft-kernel --lib -- workload_runtime::cgroup workload_runtime::supervise` | 25 passed |
| `cargo test -p clawft-kernel --lib -- boot::tests` | 76 passed |
| `cargo metadata --locked` | ok |
| `cargo check --locked -p clawft-kernel -p clawft-weave -p weftos-store -p clawft-cli` | ok |

## Diff gate

`bash scripts/diff-gate.sh --json --base e5212f387 --head HEAD` at f3ec591ad: exit 1, 120 findings
FAIL, 0 approved. By rule: `sensitive-crate` 119 findings on 9 files, `ci-workflow` 1 (release-docker.yml).
No unsafe, net, process, new-dep, build-script or approvals-change findings. 10 unique (rule, path)
pairs, 10 proposed rows, all blob-scoped; every blob equals HEAD's blob and every FAIL pair has a row
(checked by script). The rows file parses with `--ledger-hash`. The later commits add only docs and the
rows file, which do not change those blobs.

## Self-review of the diff (rust-review structure)

- Must fix: none found.
- Should fix: none. The alias `NodeMlKey = Infallible` is a small trick; it keeps one `NodeBinding`
  shape across features and is documented at the definition.
- Consider: the no-`native` `mesh` and `exochain` builds are broken for reasons beyond this change.
- Good: no lint suppression added; the clippy fix puts the cfg where the users are; `--locked`
  everywhere; Cargo.toml and Cargo.lock untouched.

## Decisions needed (owner)

1. `--features mesh` or `--features exochain` without `native` do not compile (108 and 2 errors).
   Either declare them as implying `native` in `Cargo.toml` (gate-sensitive, so not done here) or
   document that they are unsupported.
2. Add `scripts/build.sh check-kernel-features` to a workflow job (CI file, gate row). Gate check 15
   and the wasm job `wasm-kernel-no-mesh` should already have gone red on the RC for the node_pq
   error; the owner may want to look at why that did not block.
3. Apply the 10 rows in `batch4-gate-rows-draft.toml` (owner only).

## Not verified

- `scripts/test-wasm-project.py` (the rescued depth-2 chain) needs a built runner and a
  wasm32-wasip1 guest; not run. The Rust tests for the same lineage code pass.
- Linux behaviour of the cgroup test gating (checked by compiling on macOS only, where the gated
  helpers are absent and nothing else needs them).
- The wasm32 `--no-default-features` result before the fix (inferred from identical errors, not run).
- Windows and the docker workflow change (CI only).
