# Lane chain-wasm-pq: progress (2026-12-17)

Board 8b757fb6 (claimed by the lead): "PQ: wasm project-kernel chain load accepts legacy/classical checkpoints (verdict.is_valid())". Branch `lane/chain-wasm-pq`, base `1ca3d21bb`. Nothing pushed, tagged or merged.

## What was wrong

- `crates/clawft-wasm/src/project_kernel/storage.rs` gated a restored chain on `verdict.is_valid()`. Past the ML-DSA-65 cutover, a whole-file legacy (Ed25519-only) rewrite from before the cutover was refused only by the record check inside `load_from_rvf`, on its own second read of the file. The ticket's "the wasm side keeps no cutover record" was stale: since `653a6f73d` the guest writes the kernel-style record beside the chain (`chain.pq-cutover`). The gap was that the guest's own gate did not use it.
- Found on the way: the guest no longer compiled at the base (native and `wasm32-wasip1`). `chain.rs` names `crate::chain_wal` and `crate::chain_replica` since the write-ahead log and signed replication landed, and the guest includes `chain.rs` by path without them. So `scripts/build.sh test-wasm-project` was red at the base.

## Outcome

| Item | Result |
|---|---|
| Gate on the exact bytes read: past the cutover (event in the file, the record beside the chain, or the guest record) require `Verdict::Valid(PqStatus::Verified)` under the project's pinned ML-DSA-65 key, and the recorded cutover in the file | done, `d44f1e0fa` |
| Cutover record outside the chain directory: `/project/state/chain.pq-cutover`, written on save (mirrors the record beside the chain), never overwritten with a different cutover | done, `d44f1e0fa` |
| Missing chain file after the cutover refused (no empty restart); corrupt record fails closed | done, `d44f1e0fa` |
| Pre-cutover legacy projects still load, and cut over on their first save | done, test `genuine_pre_cutover_legacy_chain_loads_and_cuts_over_on_save` |
| Guest compiles again (include `chain_wal.rs`, `chain_replica.rs` by path; neither runs in the guest) | done, `95231263b` |
| Fixture asserts both records exist and agree after restart | done, `864dea015` |
| ADR-129 Updated line + note | done, `ff35587e5` |
| Test fix: forged-ML-DSA case used a second `save_v2` in the same project (a new cutover event, refused by the guest record when the saves straddle a second; seen once on CI). New test for a moved guest record on save | done, `5155c6368` |

`verify_pq_required_allow_v2` is a `DualSignature` (event signature) API; a checkpoint file has no `DualSignature`. The checkpoint equivalent is `chain_pq::verify_checkpoint` returning `Valid(Verified)`, whose v2 suite tag sits inside the Ed25519-signed checkpoint, so that is what the gate requires.

TOCTOU: the PQ gate runs on the one buffer read. `load_from_rvf` still reads the file a second time to parse it (no bytes-based loader in the kernel API), and `verify_restored` binds the parsed chain to the authenticated checkpoint (chain id, sequence, last hash, event count, per-event ids, hash-chain integrity), so a swap between the reads is refused.

## Commands (all on weftos-ci, lane `chain-wasm`)

| Job | Command | Result |
|---|---|---|
| c1 | `cargo check -p clawft-wasm --no-default-features --features project-kernel --bin weftos-project-guest` (native, wasip1) at `d44f1e0fa` | FAIL, 6 errors: `crate::chain_wal` / `crate::chain_replica` not found (pre-existing at base) |
| c2 | same checks at `c0b2a307b` (main.rs include fix) + guest tests | native check 0, wasip1 check 0, guest tests 28 passed 0 failed |
| b1 | `bite.sh`: four mutations of storage.rs, storage tests each | see below; tree restored |
| fx1 | `scripts/build.sh test-wasm-project` at `95231263b` (release guest + runner, weave launch test, Python lifecycle fixture incl. the new record assertion) | `PASS: certified persistent guest lifecycle`, RC 0 (36 min) |
| f2 | at `5155c6368`: `cargo clippy --all-targets -p clawft-wasm -- -D warnings`; guest clippy native, wasip1 and `--tests` with `-D warnings`; guest tests three times | all clippy RC 0; tests 29 passed 0 failed, three runs |

Guest test runs need a test-only, uncommitted edit on the CI copy: `chain.rs`'s `#[cfg(test)] mod tests` gated as `#[cfg(all(test, feature = "exochain"))]` (the `chain_pq.rs` pattern), because those kernel tests use `tempfile`, which `clawft-wasm` does not depend on. See "Not verified".

Jobs t1, t1b and f1 died on the known host fault (`overlay ... input/output error`, `hv_storvsc` SCSI errors in dmesg); relaunched after `sync`.

## Bite proof (job b1)

| Mutation | Tests that failed |
|---|---|
| B1: old gate (legacy accepted whenever Ed25519 verifies, records ignored) | `rewritten_pre_cutover_chain_is_refused_while_a_record_exists`, `corrupt_guest_record_fails_closed` |
| B2: gate removed | `legacy_checkpoint_after_cutover_is_refused`, `stripped_pq_half_is_refused`, `forged_ml_dsa_is_refused`, `tampered_checkpoint_payload_is_refused`, `rewritten_...`, `corrupt_...` |
| B3: missing-chain check removed | `missing_chain_after_cutover_is_refused` (and the then-flaky `forged_ml_dsa_is_refused`, fixed in `5155c6368`) |
| B4: guest record ignored by the gate | `rewritten_...` (its guest-record-only case), `corrupt_...` |

The legacy-after-cutover, stripped, forged and tampered cases bite only when the whole gate goes (B2): the kernel's `verify_checkpoint` already rejected them under the old `is_valid()` gate. The rewritten-history case is the one the old code let through on the guest's own gate.

## Owner approvals needed

None. `scripts/diff-gate.sh --json --base 1ca3d21bb --head HEAD`: exit 0, 0 findings. Rows file (empty, header only): `<lane-logs>/overnight/rc2/rows-chain-wasm-pq-2026-12-17.toml`.

## Dead ends

- `tempfile::TempDir` in tests, as briefed: `clawft-wasm` has no `tempfile` dependency and adding one is a new dependency. Tests use a small drop-guarded scratch dir under the system temp dir instead.

## Not verified

- The guest's test target does not compile from the committed tree: kernel `chain.rs` tests (path-included) need `tempfile`. It did not compile at the base either. Fix options, both outside this lane: gate `chain.rs`'s `mod tests` on `all(test, feature = "exochain")` like `chain_pq.rs` (a kernel edit; the sister lane chain-boot-verify is editing `chain.rs`), or add `tempfile` as a `clawft-wasm` dev-dependency (owner approval). Until then `cargo test --bin weftos-project-guest` fails to compile, and nothing in the gate runs these tests.
- Tests ran on Linux (weftos-ci) only, not on the Mac, and the storage tests run natively, not inside wasm32-wasip1. The wasm path is covered by the fixture (sign on save, verify on restart, both records), not by the negative cases.
- An attacker who can write the whole `/project` preopen can delete both records and the ML-DSA key; that stays out of scope, as ADR-129 says.

chain-wasm-pq: DONE
