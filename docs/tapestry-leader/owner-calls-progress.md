# WeftOS-side owner calls (2026-12-11 decisions), progress

Branch `w2/owner-calls`, cut from 488d93a2a (origin/target-0.8.5). Source: owner decisions 2026-12-11,
section 6 of `owner-queue-2026-12-11.md` (Tapestry repo copy). Board cards: `0fb8fe23` (item 1),
`1997962b` (item 2). Nothing pushed, no tags.

## 1. Stable `{code, message}` refusal payload for `store.view.*` and `store.drive.*` (255e53cd1)

What changed:
- New `crates/clawft-weave/src/store_error.rs`: closed `ErrorCode` (20 codes, strings exactly as in the
  Tapestry "Weaver codes" table, copied into `store_error_tests.rs` as a fixed list) and `Fail { code, msg }`.
  `From<&ViewError>` has no wildcard arm, so a new variant does not compile until it has a code.
- `store_view.rs` and `store_drive.rs` return `Fail` from every refusal path; `handle()` answers with
  `error_kind = <code>`, `data = {"code", "message"}` and the legacy `error` text unchanged.
  `run_with` (used by `store_caller`) still returns the message string.
- The weaver CLI (`commands/store_cmd.rs`) prints the `{"code","message"}` object as one stderr line after
  the existing `error_kind:` line (strictly validated: exactly those two keys, well-formed code).
- Windows stub in `daemon.rs` answers `unsupported` with the same shape.
- Docs: `docs/architecture/store-scoped-view.md` section 6.3 has the code table.

Mapping notes: `missing --x` is `missing_flag`; malformed params, unknown param or verb, bad `--keep`, close
without exactly one of `--publish`/`--discard` are `invalid_params`; a spec that fails to parse or names
another bucket is `spec`; a directory that is not a drive, and any other `DriveError`, is `drive`;
`DriveError::ReadOnly` and `ViewError::ReadOnly` are `read_only`.

Tests (weftos-ci, `scripts/build.sh test clawft-weave --filter <f>`, TMPDIR under the job HOME):
store_view 21 passed, store_drive 10, store_error 5, store_cmd 8; store_caller 30; user_daemon 19.
`cargo clippy -p clawft-weave --all-targets -- -D warnings` clean.

## 2. R8: `chain.append` outside a project, session-journal kinds only (5f5cf9b9e)

Finding: `chain.append` was already in `USER_LEVEL_ALLOW` (06bf25a85, 2026-11-10), so an Admin caller on the
user daemon could append any record kind outside a project. The decision narrows that to the journal.

What changed: `scope_gate::decide_with_params` (a wrapper around the unchanged `decide`) reads the record
kind for `chain.append` only, under `read_only`, outside a project. `tapestry.turn` and `tapestry.session`
(the two kinds `weft-journal` writes) pass; an empty kind passes to the handler, which refuses it and writes
nothing (the journal's probe); everything else is `project_required` with a journal-specific message.
Inside a project, under `allow_all`, and for other methods nothing changes. New `scope_gate_journal.rs`
(kinds, message, check). ADR-103 A17 amended. "Signed by the user key": the event is signed by the user
daemon's own chain key like every event on that chain; no new signing path.

Tests: `scope_gate_journal_tests.rs` (8, including a wire test on a user-profile kernel that appends a
`tapestry.turn` and checks the chain grew by one, that the empty-kind probe is refused by the handler and an
`agent.note` is `project_required` with nothing written). scope_gate filter total 38 passed on weftos-ci.

## Gate (`scripts/diff-gate.sh --worktree --base 488d93a2a`)

364 findings, all rule `sensitive-crate`, all in clawft-weave: store_error.rs (196), scope_gate_journal.rs
(28), scope_gate.rs (27), store_drive.rs (52), store_view.rs (42), store_cmd.rs (12), daemon.rs (5), lib.rs (2).
No new net, unsafe, process, ffi, build.rs, dependency or CI-file finding. Whole-file blob rows are the
lead's to draft; the files are store_error.rs, scope_gate_journal.rs (new) and the six edited ones above.
Test files were not flagged.

## OPEN CHOICES

1. Which kinds count as "the session-journal record kind". Options: (a) `tapestry.session` only; (b) both
   `tapestry.turn` and `tapestry.session`. Pick: (b). `weft-journal` appends one `tapestry.turn` per turn and
   one `tapestry.session` at close, so (a) would keep per-turn journaling off.
2. Empty kind passes the gate. Options: (a) pass it (handler refuses, nothing written); (b) refuse it.
   Pick: (a), because Tapestry's attach probe sends an empty kind to learn whether the daemon allows the
   journal, and (b) would make every session show "journal off". Cost: the gate relies on the handler's
   non-empty check (covered by the wire test). Tapestry can switch its probe later and (b) becomes possible.
3. `missing --x` is `missing_flag`, so `store.view.status` without `--root` changed from `invalid_params`
   (the earlier unreleased kind) to `missing_flag`. Options: keep `invalid_params`; use `missing_flag`.
   Pick: `missing_flag`, as the Tapestry table has both and the message prefix fallback already maps
   "missing --" to MissingFlag.
4. Source label not limited. The gate limits the record kind only (owner wording), not `source`.
   Options: also require `source == "tapestry"`. Pick: no, until asked; the handler already refuses reserved sources.
5. Tapestry reported `project_required` for `chain.append` outside a project. With this tip the append already
   passed for an Admin caller, so a still-refusing daemon is older than 06bf25a85 or the caller is not Admin.
   Worth checking before the Tapestry "journal off" notice is removed.
6. weftos-ci host fault. Container starts failed with "overlayfs: Cannot mount volatile when upperdir has an
   unseen error" after hv_storvsc write errors; `sync -f /home/aepod/.local/share/containers/storage` (which
   returned EIO once) and then `sync -f /` cleared it. Other lanes may hit it. The first job also saw fsync EIO
   under /tmp in the container; TMPDIR under the job HOME avoided it.

WEFTOS-CALLS: DONE
