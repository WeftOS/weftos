# Lane 086-botfix: progress

- **Task**: two mesh-bot hardening changes the owner approved on 2026-12-21, on the Phase A code
  already on the base. **Branch**: `lane/086-botfix`, cut from `origin/target-0.8.6` (5f412b596).
  Nothing pushed. Code commit: `ebd180c07`.
- **Design note**: [../../grok-build-fork/phase-a-design.md](../../grok-build-fork/phase-a-design.md),
  sections 5 and 10.

## Owner decisions and what each changed

| # | Decision | Change |
|---|---|---|
| 1 | Keep the shared `mesh.bot.` prefix | None. |
| 2 | Move `approvers.json` out of the runtime dir | New module `clawft-kernel/src/mesh_bot/approvers.rs`. File is `approvers.json` in `$WEFTOS_APPROVERS_DIR`, else `<home>/.weftos/approvers/` (beside `user.key`). Dir 0700, file 0600. A symlink, or a file or dir writable by group/others, is `Unusable` (fail closed). The old `<runtime>/approvers.json` is still read when the new file is absent, returned as `ApproversFile::Legacy`, and the daemon and bot host log a one-time warning naming both paths and the fix. It is never deleted. When both exist the new one wins, with a one-time warning that the old one is ignored. A corrupt new file is not rescued by an old one. `weaver bot owner-key <key> --install` creates dir and file with those modes and merges into an existing file. |
| 3 | Approvers set, chain off: refuse | `InteractiveDeferBroker`: under `RequireSigned` with no approval recorder, every `allow` returns a clear error before the signature or nonce is examined (waiter stays pending, nonce not burned). `deny`/`cancel` still work; `Open` policy is unchanged. The daemon logs an error instead of the old warning. |
| 4 | `agent` kind native-only; grants vs `bot-proto` two stores | None. |

Docs: design note section 5 text and a new section 10; GBF-002 Updated line. ADR-099's Updated line
describes only the `agent` kind and not approvers, so it is unchanged. `docs/reference` does not
mention approvers; `gen-rpc-reference.py --check` passes.

## Tests (failing first)

| Requirement | Test | Red evidence |
|---|---|---|
| chain-off refuses a signed allow; deny and Open unchanged | `defer_broker::approval_tests::a_signed_allow_is_refused_when_there_is_no_chain_to_record_it`, `deny_still_works_with_no_chain`, `open_policy_allows_without_a_chain_as_before` | Ran before the fix: the first failed (`accepted: true`), the other two passed (they pin unchanged behaviour). Log `botfix/t1-broker-red.log`. |
| read from the new location; new beats old; old not silently trusted; fail closed; perms | 9 tests in `mesh_bot/approvers_tests.rs` | The module and tests were written together, so there was no separate red run. Bite checks instead: with the fix removed the tests fail (below). |
| 0600 file / 0700 dir | `the_installed_file_is_0600_in_a_0700_dir_and_loads`, `installing_tightens_a_loose_dir_and_merges_with_existing_keys`, `bot_cmd::tests::owner_key_install_lands_in_a_private_dir_and_keeps_earlier_keys` | bite `loose-modes` |

Bite checks (one fix removed at a time, kernel `mesh_bot::approvers` filter, script
`botfix/bite.sh`, file restored and diffed after each):

| Mutation | Result |
|---|---|
| old-location file returned as plain `Set` (silent trust) | 1 of 9 failed |
| new location ignored | 6 of 9 failed |
| installed modes 0644 / 0755 | 2 of 9 failed |
| no permission/symlink check on the new file | 1 of 9 failed |

All tests use temp dirs; no test reads or writes the real home. The test run exported
`WEFTOS_APPROVERS_DIR` to a nonexistent path as a guard.

## Verification (this Mac, `scripts/build.sh`, target dir on the external drive)

| Command | Result |
|---|---|
| `scripts/build.sh check` | pass (rc 0, includes the wasm assertions the script runs). Ran before the last small edit (unique temp name in `install_approvers`); clippy below ran after it. |
| `scripts/build.sh clippy clawft-kernel clawft-service-agent clawft-weave` (`-D warnings`) | clean, rc 0, after the last edit. Caught one unused-import warning in `gate_tests.rs` on the first pass, fixed. |
| `test clawft-kernel --lib --filter mesh_bot` | 31 passed (23 before: one old approvers test moved, nine new) |
| `test clawft-kernel --lib --filter capability` | 69 passed (before the last edit; no capability code touched) |
| `test clawft-service-agent` (whole crate) | 257 passed, 2 skipped (before the last edit; that edit was in the kernel only). `--filter defer_broker`: 20 passed after the broker fix. |
| `test clawft-weave --lib --filter bot` | 36 passed (35 before plus the new `owner_key_install` test) |
| `test clawft-weave --lib --filter owner_key` | 2 passed |
| `test clawft-weave --lib --filter capability` | 24 passed (before the last edit; no capability code touched) |
| `python3 scripts/gen-rpc-reference.py --check` | up to date |
| `DIFF_GATE_BASE=origin/target-0.8.6 scripts/diff-gate.sh --json --base origin/target-0.8.6 --head HEAD` | exit 1: 308 FAIL lines, all rule `sensitive-crate`, on 5 files: `crates/clawft-kernel/src/mesh_bot/approvers.rs` (248), `crates/clawft-kernel/src/mesh_bot/mod.rs` (10), `crates/clawft-weave/src/commands/bot_cmd.rs` (28), `crates/clawft-weave/src/daemon.rs` (17), `crates/clawft-weave/src/native_bot_host.rs` (5). No unsafe, build.rs, net, process, ffi, CI or new-dependency finding. No Cargo.toml or Cargo.lock change. |

## Not verified

- No full workspace test run (owner rule). Only the filters above.
- No live daemon run. The daemon's `load_approvers` match arms and the chain-off error log in
  `daemon.rs` are not covered by a unit test (they sit inside daemon boot); the broker behaviour they
  rely on is. The bot host's handling of `ApproversFile::Legacy` is likewise only compile-checked.
- Windows: the permission checks and 0700/0600 modes are `cfg(unix)`; on other targets only the
  symlink/regular-file check applies. Not built for Windows here.
- Daemon-boot integration tests that run a real daemon do not set `WEFTOS_APPROVERS_DIR`; on a
  developer machine that has a real `~/.weftos/approvers/approvers.json` they would read it. I did not
  find or change any such test.

## Rust review (rust-review skill; library plus application mix, edition 2024)

**Must fix**: none. No `unsafe`; the only `expect` is the existing lock-poisoning pattern in
`defer_broker.rs` (`check_recordable`, same rule as the neighbouring code). Clippy clean.

**Should fix (done)**: `install_approvers` first used a pid-only temp name with `truncate`, so two
installs in one process would collide (rule: unique temp files, create_new). Now `create_new` with a random suffix, removed on failure.

**Consider**
- `approvers.rs` errors are `String` (`read_set`, `check_private`). Fine for application code
  (rust-best-practices section 5, application errors); a small enum would let callers tell "missing
  perms" from "corrupt".
- `check_private` reads metadata then `read_set` reads the file: a check/use gap. The directory is
  0700 so only the owner (or root) can race it; `O_NOFOLLOW` plus `fstat` on the opened file would
  close it fully.
- `install_approvers` does not fsync the directory after the rename.
- `ApproversFile` has a public-field variant (`Legacy { set, path }`) and is not `#[non_exhaustive]`;
  acceptable inside the workspace (the compiler forced both callers to handle it), worth marking if
  the crate ever publishes it.

**What is already good**: the legacy path cannot be taken silently (it is a distinct variant, so a
caller that ignores it does not compile), refusal paths fail closed and leave the waiter pending,
the install is a private temp file plus rename with modes set at creation, every behaviour change
has a test that was seen to fail without it, no real paths appear in tracked files.

## Rows drafted

- `/Volumes/ai-models/weftos-worktrees/lane-logs/086/botfix/rows-botfix.toml`: 5 `sensitive-crate`
  blob rows for the files above, pinned on code commit `ebd180c07`. Four of the files already have a
  row at base for an older blob; those no longer match and can be replaced. Drafted after the last
  code edit; this report only adds a doc.
- `/Volumes/ai-models/weftos-worktrees/lane-logs/086/botfix/ledger-botfix.toml`: the five ledger
  entries (`scripts/diff-gate.sh --ledger-hash`); `decision` is left for the owner to set.
- Nothing written under `config/`; no `DIFF_GATE_OWNER_APPROVED` or `DIFF_GATE_BOOTSTRAP`.

## Owner decisions still open

1. Whether to delete the old `<runtime>/approvers.json` fallback in a later release (it is read with
   a warning for now), and when.
2. One approval store or two (grants vs `bot-proto` standing approvals): unchanged, as decided.
3. Where a phone or watch holds its approver key (Phase B, from the design note).
