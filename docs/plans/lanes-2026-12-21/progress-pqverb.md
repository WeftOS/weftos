# Lane 086-pqverb progress: PQ cutover operator verb (2026-12-21)

> Update 2026-12-21: the follow-up lane `086-cutfix` ([progress-cutfix.md](progress-cutfix.md)) changed two statements below: the node
> verb now refuses a running node daemon, and a second user `--yes` run now changes nothing at all (including `chain/chain.lock`).

Branch `lane/086-pqverb`, cut from `origin/target-0.8.6` (5f412b596). Local commits only; nothing pushed.
Card 2b9a029e (follow-up to 04379bb9, audit F6). Base commit 51522db28 added the cutover rule; this lane adds
the verb that performs it. No real identity was cut over: every test runs against temp dirs under the lane's
runtime dir (`TMPDIR` and `WEFTOS_RUNTIME_DIR` set there), never `~/.weftos`.

## What was added

- `weaver identity cutover user|node [--dry-run] [--yes] [--grace-period-secs N (node)]`
  (`crates/clawft-weave/src/commands/identity_cmd.rs`).
  - No flag = dry run. `--dry-run` is accepted and conflicts with `--yes` (clap). A real run needs `--yes`.
  - The dry run prints what a confirmed run would sign (old Ed25519, new Ed25519, ML-DSA-65 possession), the
    record sequence and time, the files it would write, stage, move or re-sign, and the ML-DSA-65 key fingerprint
    (first 8 bytes of SHA-256 of the public key). Key files are read by path; no key material is printed.
- User key: `rotate_user_key_with(.., Handover::PqCutover, ..)` in `user_key_rotate.rs` reuses the existing offline
  rotation (chain lock, chain re-sign, crash-safe steps) and signs a version-2 record with `RotationRecord::sign_pq`.
  `user_key_cutover.rs` holds the public API (`Confirm`, `CutoverPlan`, `cutover_user_key`).
- Node key: `node_key_cutover.rs`. Appends an `identity.key_rotation` event with a `PqHandover` to the local chain
  export (`<chain dir>/local.jsonl`, existing events kept), after checking it with a `KeyRotationVerifier`.
  The export is also what records the cutover, so it is what a second run reads.
- Refusals: no ML-DSA-65 key (`NoPqKey`; the verb never generates one, and refuses before taking the chain lock);
  history/export binds a different ML-DSA-65 key than the one held (`PqKeyMismatch`); a running user daemon;
  a half-finished rotation of the other kind.
- Idempotent: a second run (dry or `--yes`) reports "already cut over" and writes nothing.
- Verifier: `UserKeyHistory::check_held_mldsa65` + `RotationError::PqKeyMismatch` (kernel). Failing test first.
- After a cutover, `weaver migrate user-key --rotate` is refused as `Downgrade` before it stages anything
  (it used to stage `user.key.next` and then fail at `log.append`), and `weaver kernel rotate-key` refuses via
  `refuse_if_cut_over(export)`.
- One thing found on the way: with no `chain.rvf` the existing rotation never copied an ML-DSA-65 key that lives only
  beside `chain.key` to `user.mldsa65`, so the daemon would have generated a different key after the swap. The cutover
  now copies it (`carry_held_key`) whether or not there is a chain file; test `a_chain_key_identity_cuts_over_...`.
- ADR-103 A13: Updated line (2026-12-21) and the "Not yet done" text.

## Verified (commands actually run, counts from the logs in lane-logs/086/pqverb/)

- `scripts/build.sh test clawft-kernel --lib --filter key_rotation`: 27 passed (26 before; +1 new
  `the_history_refuses_an_ml_dsa_key_other_than_the_one_held`, which failed to compile before the method existed).
- `scripts/build.sh test clawft-kernel --lib --filter cutover`: 19 passed.
- `scripts/build.sh test clawft-weave --lib --filter cutover`: 19 passed (8 user, 7 node, 1 CLI flags, plus 3
  existing tests that match the name: 2 `user_key_rotate::chain_tests`, 1 `update_signature`). Final run on the committed tree.
- `scripts/build.sh test clawft-weave --lib --filter rotat`: 38 passed; `--filter user_key`: 32 passed
  (existing rotation tests, including the crash-window and chain re-sign ones, still pass); `--filter migrate`: 13 passed
  (run before the last small refactor, not repeated after it).
- `scripts/build.sh clippy clawft-weave clawft-kernel` (-D warnings): rc=0, final tree.
- `scripts/build.sh check` (workspace, feature sets, wasm assertions): rc=0, final tree.
- `python3 scripts/gen-rpc-reference.py --check`: up to date (no RPC added).
- The required tests: dry-run-touches-nothing (user and node: whole-tree snapshot of bytes and modes before and after),
  refuses-without-pq-key (dry and `--yes`, nothing created, no key generated), idempotent (snapshot unchanged, one record),
  happy path (the existing `RotationRecord::verify` / `UserKeyHistory` / `KeyRotationVerifier::apply_rotation` accept it,
  then an Ed25519-only rotation is `Downgrade` at the verb, the log and the history, and for the node at a verifier and the guard).
- Mutation check (temporary, reverted): confirm check forced to "yes", the already-cut-over arm, the classical
  downgrade guard, `check_held_mldsa65`, the node mismatch check and `refuse_if_cut_over` disabled together:
  6 of 19 tests failed (user dry-run, user idempotent, user mismatch, user happy-path downgrade, node happy-path downgrade,
  node mismatch). Not mutated: the `NoPqKey` refusal, the node idempotent arm and node dry run.
- Test-first honesty: only the `check_held_mldsa65` test was written and seen failing before its code. For the weave
  verbs the code and tests were written together and the tests were then shown to bite by the mutation run above.
- Self rust-review (rust-review skill categories). Must fix: none found. Should fix, left:
  `NodeCutoverError::Key(String)` flattens io/pq-key sources (no `source()`); `identity_cmd` text uses plain `format!`
  with embedded `\n` instead of a small writer. Consider: `user_key_rotate.rs` is now 463 lines (limit 500 for new files).
  Doc comments on the public items, `# Errors` on `cutover_*`, no `unwrap` outside tests, no `bool` params (`Confirm` enum).
  `nextest` reported a few "leaky" tests in the kernel and weave filters; the same tests in untouched code (dashboard_report,
  migrate_cmd) leak too, so it is not specific to this change.

## Not verified / not done

- No end-to-end run of the real binary (`weaver identity cutover ...`) against a real daemon; only the library functions
  and the clap parsing are tested. The user path was not run with a real `chain.rvf` plus ML-DSA-65 footer re-sign for the
  cutover specifically (the existing chain tests cover the re-sign for the classical rotation; the cutover uses the same code).
- Node verb: the daemon is not checked for running (same as the existing `rotate-key`), and a peer-side rollout (older
  verifiers reject the event) is not tested beyond the in-process verifier.
- `weaver kernel rotate-key` guard fails closed on an unreadable export (it used to overwrite it); that changes its behaviour
  in that one case.
- Post-cutover rotations (dual-signed, old ML-DSA-65 key signs) have no verb; `weaver migrate user-key --rotate` refuses.
- The diff-gate rows were not applied, so a clean gate run with them is not shown.
- Other follow-ups from the pq lane report, untouched: certificates and anchor records still Ed25519-only (F7);
  the concurrent-rotation race in `KeyRotationVerifier::apply_rotation` (pinned-key read and write take the lock separately);
  `KeyRotationPayload.pq` is a public field; the `accepts_dual` two-lookup subtlety.

## Diff gate

`DIFF_GATE_BASE=origin/target-0.8.6 scripts/diff-gate.sh --json --base origin/target-0.8.6 --head HEAD` on the code commit:
exit 1, 729 FAIL lines, all rule `sensitive-crate` (per-line), in 11 files: `clawft-kernel/src/user_key_rotation.rs`,
`user_key_rotation_pq.rs`; `clawft-weave/src/commands/{identity_cmd,kernel_cmd,migrate_cmd,mod}.rs`, `lib.rs`, `main.rs`,
`node_key_cutover.rs`, `user_key_cutover.rs`, `user_key_rotate.rs`. No new-dep, unsafe, build-script, net/process/FFI or CI
finding; the `*_tests.rs` files were not flagged.

Rows drafted (blob-scoped on the code commit, after the last code edit): `/Volumes/ai-models/weftos-worktrees/lane-logs/086/pqverb/rows-pqverb.toml`
(11 rows) and `ledger-pqverb.toml` (11 sha256 entries from `--ledger-hash`; decision id and date left for the owner).
Nothing was written under `config/`.

## Open owner decisions

1. Approve the 11 sensitive-crate rows and ledger entries above.
2. When to run `weaver identity cutover` on a real identity: verifiers older than 51522db28 reject the v2 record and PQ node
   rotation, so only once every peer runs this release. Also: the node and user cutovers are separate; running one does
   not cut over the other.
3. Whether the next card is the dual-signed post-cutover rotation verb, and F7 (certificates and anchors).
