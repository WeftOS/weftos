# Lane chain-boot-verify: progress (2026-12-17)

Board ticket 0af61c72 "PQ: verify checkpoint signatures when the daemon loads `chain.rvf`" (post-quantum audit F9, `docs/research/pq-exposure-audit-2026-12.md`). Branch `lane/chain-boot-verify` from RC tip `1ca3d21bb`. Nothing pushed.

## What was already there

Commit 9935af449 (2026-12-13, already in the RC) added `ChainManager::verify_boot_checkpoint` and called it from boot. Judged against the ticket it was a partial fix:

| Acceptance point | 9935af449 | Gap |
|---|---|---|
| Verifies the bytes it parsed | No: `load_from_rvf` read the file, then `verify_boot_checkpoint` read it again | TOCTOU double read |
| Tampered event refused | Only when the event bytes broke a hash. Nothing tied the signed checkpoint to the loaded events, so events rewritten with their hash chain recomputed loaded under the node's real signatures | Real gap (proved: mutation m1 below) |
| Post-cutover requires `is_post_quantum()` | Yes, but only when both node keys loaded: the check sat inside the "ML-DSA key loaded" branch, so an unreadable ML-DSA or Ed25519 key skipped it | Fail-open on a missing key |
| Pre-cutover requires valid Ed25519 | No: a forged or foreign-signed legacy file booted with a warning | Gap against this brief |
| JSON fallback refused after cutover | Yes (record guard), kept | none |
| Boot-level test | None (unit tests of the helper only) | Added |

## Outcome

| Item | Result |
|---|---|
| `chain_boot_verify::restore_verified`: one read, load from those bytes (`ChainManager::load_from_rvf_bytes`), verify the same bytes with the node's keys | done |
| Pre-cutover: Ed25519 must verify; legacy or absent second footer accepted, logged `pq_legacy` | done |
| Post-cutover (record or `pq.cutover` event): only `Valid(Verified)`; refuse on classical-only, forged Ed25519, forged ML-DSA-65, stripped ML-DSA footer, spliced events, missing node key; no JSON fallback | done |
| Loader: the last checkpoint must match the events before it (event count, head hash, chain id) | done (`chain.rs` `check_checkpoint_matches_events`) |
| Boot loads the ML-DSA-65 key before the restore and reuses it for signing | done |
| `verify_boot_checkpoint` removed (boot was the only caller); its three tests replaced | done |
| ADR-129 Updated line and "Loading at boot" note | done |
| Approval rows drafted (not applied) | done |

Messages name the path and the verdict (`Rejected(Ed25519)` etc.), never key bytes. Tests generate throwaway keys in `tempfile` dirs; none touch `~/.weftos`, `~/.clawft` or a real runtime dir (CI jobs pin `WEFTOS_RUNTIME_DIR` to a lane-owned scratch dir).

## Tests

New, `crates/clawft-kernel/src/chain_boot_verify_tests.rs` (10):
legit post-cutover restores as PostQuantum; legit pre-cutover legacy restores flagged (Absent; LegacyPlaceholder; ML key unavailable); tampered event with junk footers (with and without record), tampered events spliced under the node's real signed checkpoint (post-cutover and legacy); flipped event byte with record; forged Ed25519 (post- and pre-cutover, no node Ed key); forged ML-DSA-65 (wrong node key, attacker-signed footer, ML key unavailable past cutover); stripped ML-DSA footer; rewritten pre-cutover chain while a record exists (plus corrupt record, garbage with record); unparseable pre-cutover file is `Unreadable`; the cutover rule over every verdict.

New boot-level test `boot::tests::boot_verifies_the_restored_chain_with_the_node_keys`: legit dual-signed file boots; tampered event + junk footers (record held), tampered events under the node's signed checkpoint, and a pre-cutover file signed by another key are refused, the JSON beside them is not used, the file is unchanged.

Changed: `boot_json_fallback_is_refused_only_after_the_pq_cutover` legacy part now signs with the node's key (it signed with a random key, which this change refuses on purpose).

### Each negative test bites

Mutations applied on the CI host one at a time, tests run, mutation reverted (patches in `<lane-logs>/chain-boot-bites/`):

| Mutation | Tests that failed |
|---|---|
| m1 no checkpoint-to-events binding | `a_tampered_event_with_junk_footers_is_refused` ("spliced past cutover ... got Ok(PostQuantum)"), `boot_verifies_the_restored_chain_with_the_node_keys` ("tampered event under the node's signed checkpoint: boot must refuse") |
| m2 pre-cutover Ed25519 not required | `a_forged_ed25519_signature_is_refused_before_and_after_the_cutover`, `past_the_cutover_only_...`, `boot_verifies_...` |
| m3 post-cutover PQ not required | `past_the_cutover_only_a_post_quantum_verdict_is_accepted` |
| m4 ML-DSA-65 rejection ignored | `a_forged_ml_dsa_signature_is_refused`, `past_the_cutover_only_...` |
| m5 cutover record ignored | `a_rewritten_pre_cutover_chain_is_refused_while_a_cutover_record_exists` |
| m6 no signature check at all (the F9 state) | junk footers, forged Ed25519, forged ML-DSA-65, legacy-flag test, boot test (5 failed, positives passed) |

Notes: the stripped-ML-DSA test did not fail under m4 because the loader's existing downgrade rule (ADR-129) refuses that file first; it guards that layer. In the boot test the junk-footer case is refused by the record mismatch before the signature check; the unit test covers it without a record. The first m6 run showed 11 failures including positives during host disk faults; the rerun (job `debug`) gave the 5 expected failures, and that is the result reported. The m1 boot-test bite was first missed because the spliced case was signed by another tempdir's node key (a test bug, fixed; job `final` shows the bite).

## Commands run (all on weftos-ci, lane `chain-boot`)

| Job | Command | Result |
|---|---|---|
| tests (3rd launch; 2 died on the host overlay/db fault) | `cargo test --locked -p clawft-kernel --lib -- chain boot`; `--test chain_migrate --test chain_p2_rule_hash --test chain_save_race` | lib 460 passed, 0 failed, 1 ignored; integ pass |
| clippy (WIP) | `cargo clippy --locked -p clawft-kernel --all-targets -- -D warnings` | 0 |
| bites | `run-bites.sh` (baseline + m1..m6) | baseline 13/13 passed; mutants as above |
| debug | m1 and m6 with panic output | as above |
| final (WIP amend before the clippy fix) | lib `-- chain boot`; integ `chain_migrate chain_p2_rule_hash chain_save_race chain_runtime_isolation`; m1 rerun | lib 461 passed, 0 failed, 1 ignored; integ 20+21+1+2 passed; m1 bites both |
| clippy2 | clippy on the WIP amend | FAIL: `type_complexity` in the new boot test; fixed with a type alias |
| clippy3 (code HEAD b8576b037) | `cargo clippy --locked -p clawft-kernel --all-targets -- -D warnings`; `cargo test --locked -p clawft-kernel --lib -- chain_boot_verify boot_verifies_the_restored_chain boot_json_fallback boot_refuses_an_unrestorable` | clippy 0; 13 passed, 0 failed |

Workspace clippy gate (`scripts/build.sh` `cmd_clippy_gate`) is `--workspace` with default features; only `-p clawft-kernel` (default features) was run. `rustfmt` was run on the two new files only; `boot.rs`, `chain.rs` and `chain_pq_downgrade_tests.rs` already differ from rustfmt in many unrelated places, so formatting them would rewrite unrelated code (the workspace pass is deferred).

## Owner approvals needed

`scripts/diff-gate.sh --json --base 1ca3d21bb --head HEAD`: exit 1; the distinct FAIL pairs are all `sensitive-crate` on `crates/clawft-kernel/src/{boot.rs, chain.rs, chain_boot_verify.rs, lib.rs}`. Proposed rows (NOT applied, blob-pinned): `<lane-logs>/overnight/rc2/rows-chain-boot-verify-2026-12-17.toml`.

## Owner decision needed

`weaver migrate user-key --rotate` (`crates/clawft-weave/src/user_key_rotate.rs`) replaces `user.key` and does not re-sign `chain.rvf`. The next boot verifies the file under the new key and refuses it. This was already true past the cutover with 9935af449 (every upgraded node is past it); this lane extends it to pre-cutover nodes. Read from the code, not exercised end to end. Options: (a) accept a checkpoint signed by a key the rotation log hands over to the current key (needs the manifest store at boot); (b) have the rotate verb re-sign the chain file offline; (c) keep the refusal and document "rotate, then move the chain aside". No code was written for this.

## Dead ends

- Putting the verifier in `chain_pq.rs` or as `pub(crate)` helpers in `chain.rs`: both files are compiled into the wasm project guest by `#[path]`, where unused crate-private items warn. The verifier is a kernel-only module instead.
- `rustfmt` on edited pre-existing files (see above).

## Not verified

- The wasm project guest (`cargo check -p clawft-wasm --no-default-features --features project-kernel --bin weftos-project-guest --target wasm32-wasip1`) does not compile at the RC tip either: `chain.rs` refers to `crate::chain_wal` and `crate::chain_replica`, which the guest does not declare (errors at RC lines 1746, 2070, 2071, untouched here). So `load_from_rvf_bytes` and the binding check were not compiled for wasm.
- Workspace-wide clippy and other crates' tests (`clawft-weave` boots kernels) were not run.
- The rotation refusal above was not reproduced end to end.
- No live daemon was booted on a real node.

chain-boot-verify: DONE
