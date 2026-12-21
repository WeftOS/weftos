# Lane 086-cutfix progress: fixes to the PQ cutover verb (2026-12-21)

Branch `lane/086-cutfix`, cut from `origin/target-0.8.6` (6ccbccc7e). Local commits only; nothing pushed. Fixes the
findings of the isolated-mesh test of `weaver identity cutover` (lane 086-cutover-test, `progress-cutover-testmesh.md`,
Findings 1 to 5). Cutover semantics, the record format and the verifier are unchanged. Every test runs on temp dirs
(`TMPDIR` and `WEFTOS_RUNTIME_DIR` under the lane's scratch dir); no real home, runtime dir or identity was touched.

## What changed

| Finding | Change | Where |
|---|---|---|
| 3 (safety) | `identity cutover node --yes` now refuses while the node daemon runs, with a plain message that says to run `weaver kernel stop` first. It uses the daemon's own single-instance lock (`<runtime>/kernel.lock`, the same one `weaver kernel stop` falls back to), probed without taking it away from its owner and without writing the lock file. A probe that fails (unreadable lock) also refuses (fails closed). The dry run still runs and prints a `WARNING` that `--yes` will refuse while the daemon is up. An identity that already cut over still answers "already cut over" with the daemon running (nothing to change, so nothing to refuse). | `node_key_cutover.rs` (`refuse_if_node_running`, `running_daemon_warning`), `commands/identity_cmd.rs` (`node_report`), `instance_lock.rs` (`probe`, `KernelLock`; `holder` now sits on top of it, same results) |
| 2 (cosmetic) | The user verb's "daemon running" refusal no longer prints `InUse("...")`. The running daemon is refused first by `ChainLock::probe` (plain text, holder pid); a lock lost to a daemon after that probe is re-described by the same probe rather than by the enum's debug form, and without its `--new-chain` advice (meant for starting a kernel). | `user_key_cutover.rs` (`lock_refusal`), `user_key_rotate.rs` |
| 4 (consider) | The node dry run in the crash-resume state (event already in the export, key swap pending) describes what a confirmed run does: it only finishes the swap, appends no second event and generates no new key. New plan field `NodeCutoverPlan::resume`. | `node_key_cutover.rs`, `commands/identity_cmd.rs` |
| 1 (accuracy) | A second `identity cutover user --yes` (and a `--yes` that ends in a downgrade or a different-ML-DSA-key refusal) no longer takes the chain lock. What the files already settle is answered before the lock is taken (`settled_before_lock`), after a non-mutating probe for a running daemon. Result: such a run changes nothing at all, including the pid in `chain/chain.lock`. The check that used to run after the lock now shares one function (`already_cut_over`) with the early one. | `user_key_cutover.rs`, `user_key_rotate.rs` |
| 5 (runbook) | Pre-flight warning (not an error) when `identity.journal.jsonl` is missing in the target home's manifests dir (`~/.weftos/projects/`), on a dry run and on `--yes` for an identity that is not already cut over. Printed to stderr before the result. | `user_key_cutover.rs` (`journal_warning`), `commands/identity_cmd.rs` (`user_report`) |

`identity_cmd.rs` now builds a small `Report { warnings, text }` for each verb (warnings to stderr, text to stdout), which
is what the new tests assert on.

## Residual, stated plainly

- Node verb: the daemon check is a probe followed by the writes, not a lock held across them. A daemon started in the
  few milliseconds between the probe and the key swap is not caught. (The user verb holds the chain lock across the
  swap; taking the node's `kernel.lock` for the whole run would rewrite its pid on a no-op second run, which is what
  Finding 1 removes for the user side, so it was not done.) Do not start the node daemon while the verb runs.
- The refusal covers the node runtime root the verb resolves (`WEFTOS_RUNTIME_DIR` or the default). A daemon running
  from another runtime root holds a different lock and is not seen.
- On a non-Unix host `instance_lock::probe` falls back to taking and dropping the lock, which also creates the runtime
  dir; that branch was not compiled or run here (macOS host).
- Finding 5 is a warning: it cannot tell a home that never had a journal from one that lost it, so it says so.

## Runbook delta (for `progress-cutover-testmesh.md`, "Before any cutover")

- Step 4 now reads: stop the daemon of the identity being cut over; both verbs refuse a running daemon (user: chain lock;
  node: `kernel.lock`), with a readable message. The dry run of the node verb warns when the daemon is up.
- Step 3 (journal file present) is now also a warning printed by the dry run and by `--yes`.
- A second `--yes` on the user identity is a true no-op (hash of the whole tree, `chain/chain.lock` included).

## Verified (commands actually run; logs in lane-logs/086/cutfix/)

All through `scripts/build.sh` with `CARGO_TARGET_DIR=.../target-086-cutfix`.

- Failing first (user side): the five new user tests were run against stubs of the new helpers and the old behaviour:
  5 failed, the 8 existing ones passed (`t1-red.log`). The node and report tests were written together with their code;
  they were shown to bite by the mutation run below.
- `test clawft-weave --lib --filter cutover`: 26 passed (19 before + 7 added, of which 5 user and 2 node-report tests whose names contain "cutover").
- `--filter identity_cmd`: 8 passed (the 7 new report tests plus the flag test).
- `--filter rotat`: 38 passed. `--filter user_key`: 37 passed (32 before; +5 new user tests). `--filter migrate`: 13 passed.
- Also `--filter instance_lock`: 6 passed (the refactored `holder`; existing test unchanged), `--filter kernel_cmd`: 5 passed.
- `test clawft-kernel --lib --filter cutover`: 19 passed. `--filter key_rotation`: 27 passed.
- `scripts/build.sh clippy clawft-weave clawft-kernel`: rc=0 (warnings are errors).
- `scripts/build.sh check` (workspace, feature sets, wasm assertions): rc=0.
- Mutation check (temporary, reverted from copies; `t4-mut-a.log`, `t4-mut-b.log`): removed together the node daemon
  refusal, the dry-run warning, the early already-cut-over check, the `resume` flag and the journal warning. Failed as
  expected: `a_confirmed_node_cutover_is_refused_while_the_node_daemon_runs`, `a_lock_that_cannot_be_probed_refuses_a_confirmed_run`,
  `a_node_dry_run_warns_that_yes_will_refuse_while_the_daemon_runs`, `the_dry_run_of_an_interrupted_node_cutover_says_it_only_finishes_the_swap`,
  `a_second_confirmed_run_changes_nothing_not_even_the_chain_lock`, `refusals_that_follow_from_the_files_do_not_take_the_chain_lock`,
  `a_missing_identity_journal_is_a_warning_not_a_refusal` and the report-level journal test. The `lock_refusal` mapping was
  shown red against the old `format!("{e:?}")` stub.
- Self rust-review (rust-review skill). Must fix: none. Should fix, left: `KernelLock` and `NodeCutoverError` are public
  but not `#[non_exhaustive]` (crate-internal use only). `NodeCutoverError::DaemonUnknown(String)` flattens the io cause
  (same as the existing `Key(String)`). Consider: `use` ordering in `node_key_cutover.rs` was already unsorted. No `unwrap`
  outside tests, no `bool` parameters added (`Confirm` enum), public items documented, `# Errors` on the new fallible pub fn.

## Not verified

- No run of the real `weaver` binary against a real daemon; the daemon is stood in for by the same lock it takes
  (`InstanceLock`, `ChainLock`). The `Held` branch of `probe` with a lock whose file names no pid was not exercised.
- Windows and the non-Unix probe (see above).
