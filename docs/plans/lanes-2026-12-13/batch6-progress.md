# batch6 progress: kernel feature implication, leaf floor reset, public-range scrub

Lane `lane/weft-batch6`, created from `w2/rc-integration` tip `90f20dc8d` (gate base for this lane).
Nothing is pushed. Proposed gate rows: `docs/plans/lanes-2026-12-13/batch6-gate-rows-draft.toml` (NOT applied).
Heavy builds and tests ran on the CI host (podman, per-lane job dir, `--locked`); the Mac ran only `cargo metadata`/`fmt` and one-crate checks.

## Item 1: `mesh` and `exochain` imply `native` (done)

- `crates/clawft-kernel/Cargo.toml`: `exochain = ["native", ...]` and `mesh = ["native", ...]`, with a comment. Both features need tokio, a2a, substrate_service and project_identity, which only exist under `native`. Without it, `--no-default-features --features mesh` gave 108 compile-error lines and `exochain` 3 (this lane re-measured both by removing `"native"` again: see revert-once below). The owner approved this change in the brief; the gate raised no finding for a features-only Cargo.toml edit, so no row.
- Forwarding crates checked: `clawft-weave` (enables kernel `native` always), `clawft-graphify` `kernel-bridge` (already native + exochain), `clawft-cli` and others already list `native`. `weftos` forwards `mesh`/`exochain` to the kernel; its binary needs its own `native` (clap, tokio; 41 errors, pre-existing and independent of the kernel), so only its library is checked in the matrix.
- `scripts/build.sh check-kernel-features` now runs, each with `cargo check --locked`: kernel `--no-default-features`; kernel `--no-default-features --features X` for X in `native`, `mesh`, `exochain`, `native,mesh`, `native,exochain`, `mesh,exochain`; kernel default; `clawft-cli`; `weftos --lib --no-default-features --features mesh` and `exochain`; and the wasm32 kernel `--no-default-features` check when the target is installed. Help text updated.
- `docs/weftos/FEATURE_GATES.md`: rows and dependency graph say the two features imply `native`; one paragraph explains the matrix.
- Side fix, `crates/clawft-kernel/src/boot.rs`: `let _ = peer_eval_rate;` under `cfg(not(feature = "exochain"))` removes an unused-variable warning that the non-exochain builds showed (found by the Mac `--no-default-features` check).
- Proof (CI job `final`, lane commit `55ca6e6bc`, the code is unchanged since): `scripts/build.sh check-kernel-features` exit 0 (4m9s), covering every set above and the wasm32 build. `build.sh` hides all but the last 5 lines of each command, so warnings are not in that log; a non-zero exit aborts the script.
- Revert-once (CI job `revert`): with `"native"` removed from the `mesh` and `exochain` features, `cargo check --locked -p clawft-kernel --no-default-features --features mesh` printed 108 `^error` lines and `--features exochain` 3. Restored afterwards.
- `python3 scripts/gen-config-reference.py --check` printed "config reference up to date" (no config section touched by this lane).

## Item 2: leaf floor reset, decision and implementation (done)

Full comparison and decision: `docs/plans/lanes-2026-12-13/leaf-floor-reset-comparison.md`. Summary:

- Decision: keep the RC's `leaf.reset_floor` (connected-leaf refusal, `--confirm`, chain durable before the floor is removed, `reset_failed` event, envelope-seq reset). The held WO-132 `leaf.floor.reset` (12c9b03ef, 27a0c8563, f5badbb80) is superseded; three ideas were taken from it:
  1. a reset needs an enrolled certificate issued strictly later than the one that committed the floor (`LeafError::CertNotNewer`, RPC kind `leaf_cert_not_newer`; floor records `cert_issued_at`; legacy floors without it fall back to the digest rule so a reflashed leaf is not stranded);
  2. the audit source is reserved: `leaf.admin` added to `chain::KERNEL_SOURCES`, so `chain.append` (Write capability) cannot forge reset records (the RC used the unreserved source `leaf`);
  3. the Noise-route tests, ported and adapted (`mesh_noise_leaf_reset_tests.rs`).
- Defects found in the RC and fixed here: a rollback downgrade (enrol an older certificate, reset, replay all frames recorded under it) and forgeable audit records.
- Tests: kernel `floor_tests`, `noise_leaf_reset_tests`, `leaf_substrate_tests`, `kernel_sources_are_reserved...`, `mesh_leaf::`: 38 passed, 0 failed (CI `final`, `cargo test --locked -p clawft-kernel --lib -- ...`). `project_cert_rpc` integration: 3 passed. Weave lib `leaf_floor_rpc scope_gate leaf_reset_floor`: 50 passed, 1 failed; the failure is `scope_gate::tests::population_every_ext_route_is_classified` ("ext route mesh.bot.call is not classified in scope_gate"). That route comes from `38107be01` (U1 S1) which is already in the RC; this lane touches neither `scope_gate` nor `rpc_ext`. It is NOT fixed here because it is a security classification of a route another lane owns; it needs a decision (read-only allow, user-level or project-only) and a row in `scope_gate.rs`. All 8 `leaf_floor_rpc` tests, including the two added here, passed in that run.
- Revert-once (CI job `revert`, both fixes removed together: the `CertNotNewer` arm in `check_reset` and `"leaf.admin"` in `KERNEL_SOURCES`): kernel run `floor_tests kernel_sources_are_reserved noise_leaf_reset_tests`: 3 failed, 10 passed. The failing tests are `a_certificate_issued_at_the_same_second_is_not_newer`, `an_older_certificate_cannot_be_re_enrolled_and_then_reset_to_replay_its_frames` and `kernel_sources_are_reserved_against_callers_but_replicate`. Weave `leaf_floor_rpc` in the same reverted state: 2 failed, 10 passed (`a_registry_rolled_back_to_an_older_certificate_cannot_be_reset`, `the_reset_audit_source_is_reserved_against_callers`). `project_cert_rpc`: 1 failed, 2 passed (`owner_flow_on_the_user_daemon`, which loops over the reserved chain sources). The files were restored from backup after the run.

### Self-review (rust-review structure; the rust-review skill was loaded, tools: tests on CI, no clippy pedantic run)

Library code (kernel) and application code (weave RPC). Edition and MSRV unchanged.

**Must fix**: none found.

**Should fix**
1. Legacy floors keep the old rule (`crates/clawft-kernel/src/mesh_leaf.rs:276`, `check_reset`). A floor written before this change has a certificate digest but no `cert_issued_at`, so the rollback is open for that leaf until it commits one more frame. Rule: fail closed on security checks (Rust API Guidelines C-VALIDATE spirit). It is a deliberate choice (a reflashed leaf must not be stranded) and is documented in the type docs and the ADR line; the owner may prefer the stricter variant, listed under decisions.
2. Old chain events keep source `leaf` (`crates/clawft-weave/src/leaf_floor_rpc.rs:48`). Anything that filters history on source `leaf` will not see new events, and old events could have been forged. Fix, if wanted: a one-off note on the chain, or a reader that accepts both.

**Consider**
3. `check_reset` match uses a guard on a `Some(_)` arm (`mesh_leaf.rs:276`); a two-step `if let` would read better. Left as is for a minimal diff (clippy `match_same_arms` is not triggered).
4. Long doc-comment lines in `leaf_floor_rpc.rs:12-37` (rustfmt does not wrap comments). Cosmetic.

**What's already good**: the refusal is decided before anything is written, so a refusal leaves no chain event; the reset record is durable before the floor is removed; `cert_issued_at` is `#[serde(default, skip_serializing_if)]`, so floors stay readable by older daemons; every new behaviour has a test that fails when the fix is removed.

## Item 3: scrub the public range (done)

Range checked: `origin/target-0.8.5..w2/rc-integration` (274 commits).

- Findings: client names appeared only in four docs: `docs/grok-build-fork/pdr-mesh-bots.md`, `docs/grok-build-fork/research/12-weftos-substrate-for-mesh-bots.md`, `.../13-grok-bot-usage-today.md` and `.../14-<client>-orchestration.md` (the name was in the file name). Commit messages, other files and `origin/target-0.8.5` itself were clean. No tailnet `100.x` addresses were found. A private repo name, a relay URL and a workstation host name inside those four files were scrubbed as well.
- (a) Lane branch commit `dab21d5f4`: the four files scrubbed, file 14 renamed to `14-client-hq-orchestration.md`, links fixed.
- (b) New branch `w2/rc-public` = **537ecff52c7787dcb3fc0a028eeb6072a62176e7**: the same 274 commits rewritten, base `origin/target-0.8.5` unchanged and an ancestor. `w2/rc-integration` (`90f20dc8d93128dd0e71ec7b56b2ffcb5177c817`) and the lane branch were not rewritten.
- Verification:
  - `git diff --stat w2/rc-integration w2/rc-public`: only the four docs (49 insertions, 49 deletions); the same diff restricted to everything outside `docs/grok-build-fork` is empty.
  - `git log -p origin/target-0.8.5..w2/rc-public | grep -ciE '<the three client name patterns>'` = 0 (also 0 for the other client name forms, for commit messages and for file names).
  - Gate on both heads with `--base origin/target-0.8.5`: both exit 1 with 10982 failed, 1 approved, 10983 findings, and the findings lists are identical (only the head sha differs). So the scrub changes no gate result; the gate-sensitive blobs are identical on `w2/rc-integration` and `w2/rc-public`.
- Not scrubbed, reported only: the host name `aepod-xpc` (already in 27 files on `origin/target-0.8.5`), `photo-gallery`, and 27 absolute workstation or drive paths in other docs and tools (for example `docs/research/*`, `tools/seed-drive-d1/scripts/*.py`, `docs/plans/lanes-2026-12-13/c14-landing-progress.md`). These are not client names; the owner decides whether they matter for a public push.
- Rebuilding `w2/rc-public` after the lane merges into `w2/rc-integration`: the rewrite must be redone from the new tip, because the rewritten branch is a copy. Procedure (the scrub script holds the client names, so it is kept outside the repo, in the lane log directory; ask for it from the lane log directory rather than committing it):
  1. clone the repo with `git clone --no-checkout <repo> <scratch>`, fetch `w2/rc-integration` and `origin/target-0.8.5`, `git checkout --detach origin/target-0.8.5`;
  2. `git branch w2/rc-public <rc-tip>` then `git filter-branch -f --index-filter 'python3 <scrub.py> index' -- origin/target-0.8.5..w2/rc-public` (about 85 s for 274 commits);
  3. fetch the result into the main repo as `w2/rc-public` and rerun the three checks above.
  Once `dab21d5f4` is in the RC the lane's own scrub commit already makes those files neutral, and the filter then only needs to rewrite the earlier commits that still carry the names.

## Decisions needed from the owner

1. Confirm keeping `leaf.reset_floor` over the held `leaf.floor.reset` (trust-boundary decision; see the comparison doc).
2. Approve the six rows in `batch6-gate-rows-draft.toml` (boot.rs, chain.rs, mesh_leaf.rs, mesh_serve.rs, leaf_reset_floor.rs, leaf_floor_rpc.rs). If this lane merges with batch4, `boot.rs` needs both rows re-derived for the merged blob.
3. `KERNEL_SOURCES` renames the audit source from `leaf` to `leaf.admin`: confirm the name.
4. Should bearer tokens be refused for the reset, as for `project.anchor.reset`? Not done; a token alone cannot lower a floor because the new certificate must already be enrolled on disk.
5. Take `weaver leaf reissue` (no leaf seed) and a required `reason` from the held stack as follow-up work?
6. Classify `mesh.bot.call` in `scope_gate` (pre-existing failing test in the RC, see Item 2).
7. Whether to scrub the remaining host names and absolute paths listed in Item 3 before the public push.

## Not verified

- Item 2: the weave and kernel tests ran on one CI pass at `55ca6e6bc`; the later commits changed docs only. The full kernel and weave suites were not run (targeted tests only, by owner rule).
- Item 1: wasm32 check only for the kernel `--no-default-features` set; no browser or WASI build of the other crates.
- `weftos` binary with `mesh`/`exochain` without its own `native` does not build (pre-existing); not changed.
- The gate was run with `--base 90f20dc8d`; the owner's rows have not been appended, so the lane head still fails the gate until they are.
- No clippy pedantic run on the diff.
