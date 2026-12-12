# Leader workload kind: progress

Date: 2026-12-11. Branch `w2/leader-workload-kind` (base `488d93a2a`, target-0.8.5). Not pushed.
Board ticket: `tapestry-leader-workload-kind` (158130e4-23fa-4cec-8207-2cdfb2176e81).
What it is and how to run it: `docs/tapestry-leader/leader-workload-kind.md`.

## Commits

| Hash | Subject |
|---|---|
| a5bac0b4c | feat(kernel): tapestry-leader workload kind and leader adapter (engine-shape option B) |
| d521c1a5a | feat(weave): tapestry-leaders.json wires the leader kind into the daemon |
| (this commit) | docs(tapestry-leader): leader kind progress |

## What was built

- Kind `tapestry-leader` (`workload_kind/leader.rs`): validated body (absolute binary, principal id
  `[a-z0-9][a-z0-9_-]*`, env passthrough allowlist, `grace_secs`, `startup_secs`), health interval 5 s,
  2 misses, never migrated, restart on unhealthy.
- Adapter `leader` (`workload_runtime/leader.rs`): spawned only through the existing `Supervised::spawn`
  (no new `Command::new`), fixed argv `agent leader --no-exit-on-disconnect` (never `--relay-on-demand`),
  cleared env, per-principal `home/` and `leader.sock` under a 0700 instance dir, `client.env` with
  `TAPESTRY_LEADER_SOCKET` and `TAPESTRY_LEADER_NO_SPAWN=1`. Start waits for the socket to accept and hold a
  connection, bounded by `startup_secs`. Stop is SIGTERM, wait the spec grace, SIGKILL, recorded group only.
  Binary must be on an operator allowlist; missing, non-file and non-executable binaries are refused with the path.
- Package-less place path (`workload_ctl/host_leader.rs`, `PlaceBody.leader`), owner permit `LEADER-OWNER-PERMIT`.
- Daemon wiring (`clawft-weave/src/workload_leader.rs`): `tapestry-leaders.json` is the switch. Restart uses the
  host's existing supervisor and backoff budget; graceful stop on daemon shutdown.
- No new RPC and no new CLI verb. Operators use the config file; a signed `workload.place` with a `leader` body
  works from this node's key.

## Tests (stub leader: a Python script, `workload_runtime/leader_stub.rs`)

Covered: start and health; crash then restart within the budget; budget exhausted then Failed and held;
socket stops answering then restarted; graceful stop inside the grace writes the journal entry; forced SIGKILL
after the grace with a bystander leader surviving; two principals with separate homes and sockets; invalid
principal, traversal, relative binary, extra args, passthrough of owned variables and a missing binary all
refused; a binary off the allowlist refused; governance refusal for a stranger; start that never answers rolled
back; shutdown stops all gracefully; the operator list placed at boot, not placed twice, one bad entry not
stopping the others.

## Gate results (CARGO_BUILD_JOBS=4, one cargo at a time, via `scripts/build.sh` unless noted)

Final run after formatting, logs under `/Volumes/ai-models/weftos-worktrees/leader-kind-logs/m-*.log`.

| Step | Result | Tail |
|---|---|---|
| `build.sh check clawft-kernel clawft-weave` | pass | `Finished dev profile ... in 1m 06s` |
| `build.sh test clawft-kernel --filter leader` | pass | `Summary 34 tests run: 34 passed, 4097 skipped` |
| `build.sh test clawft-kernel --filter workload_ctl` | pass | `Summary 221 tests run: 221 passed (1 leaky), 3910 skipped` |
| `build.sh test clawft-kernel --filter workload_kind` | pass | `Summary 36 tests run: 36 passed, 4095 skipped` |
| `build.sh test clawft-weave --filter leader` | pass | `Summary 6 tests run: 6 passed, 1894 skipped` |
| `build.sh test clawft-weave --filter workload_place` | pass | `Summary 21 tests run: 21 passed, 1879 skipped` |
| `build.sh test clawft-weave --filter workload_host_serve` | pass | `Summary 4 tests run: 4 passed, 1896 skipped` |
| clippy `-D warnings` on clawft-kernel and clawft-weave | **not green** | see below |
| rustfmt on the new files | pass (formatted with `rustfmt --edition 2024`) | |
| `scripts/diff-gate.sh --worktree` | **fails**, see below | |

Not run, and why: the full workspace suite (owner rule: targeted tests only); `scripts/build.sh gate`
(full phase gate, workspace wide); the repo-wide `cargo fmt --check` (the base is not rustfmt-clean, 145k
lines of diff in the two crates before this work, so only the new files were formatted).
`computer_place_e2e_tests` compiles but runs no test here (it needs the `computer-hub` feature), so the
`leader: None` change to it is compile-checked only.

### Clippy

`cargo clippy -p clawft-kernel -p clawft-weave --all-targets --no-deps --keep-going -- -D warnings`
(raw cargo with `--keep-going`; `build.sh clippy` stops at the first failing target) exits 101 with 12
errors, all dead-code or unused-import errors in files this branch does not touch: `workload_runtime/cgroup.rs`,
`cgroup_tests.rs`, `supervise.rs` (`cgroup_dir`, `spawns`, `last_dir`, `reset_spawns`, `set`),
`supervise_memory_tests.rs` (`python`, `spec_sh`, `spec_py`). They are Linux-only code seen from a macOS
test build. No clippy finding is in any file this branch adds or edits. Not fixed here to keep the diff to
this feature; they need a cfg fix by whoever owns that code.

### Diff gate (unavoidable findings)

`scripts/diff-gate.sh --worktree` against base 488d93a2a: 30 files, FAIL, 0 approved. No new dependency, no
build.rs, no CI file, no FFI, no unsafe, no new process-spawn site. I did not touch the approvals or ledger.

- `net`, `crates/clawft-kernel/src/workload_runtime/leader.rs:62` (`use tokio::net::UnixStream`): the health
  probe connects to the leader's own Unix socket. Needed by the design (health is "the socket accepts").
- `sensitive-crate`, every added or changed line in `clawft-kernel/src/workload_*` and the clawft-weave
  placement files (about 2400 line findings, the rule is per file): the files need an owner blob row.
  Files: `workload_runtime/leader.rs`, `leader_stub.rs`, `tests_leader.rs`, `workload_kind/leader.rs`,
  `leader_tests.rs`, `workload_ctl/host_leader.rs`, `tests_leader.rs`, `host_service.rs`, `mod.rs`,
  `plane_place.rs`, `workload_governance/policy.rs`, `workload_runtime/types.rs`, `cog_spec.rs`, `host.rs`,
  `clawft-weave/src/workload_leader.rs`, `daemon.rs`, `lib.rs`, `workload_host_serve.rs`,
  `workload_place_rpc.rs` and the tests. Only the owner can add those rows.

Avoided on purpose: an earlier draft had `std::process::Command` (a bystander `sleep` in a test), `libc::kill`
(unsafe, a pid probe in the test helper) and `ExitStatusExt`. The test now uses a second leader as the
bystander, a heartbeat file instead of a pid probe, and `Supervised`'s own evidence for exit codes.

## Self-review (rust-review rules, applied to the diff)

Found and fixed during the work:

- `check_abs_path` accepted `/opt/./t` because `Path::components` drops a middle `.`; it now checks the
  text segments (`workload_kind/leader.rs`).
- `LeaderRuntime::shutdown` did not record the exit, so a stopped leader reported `Loaded`
  (`workload_runtime/leader.rs`).
- Tests asked "is the pid alive" with a call a zombie still answers; replaced with a heartbeat.
- The first socket directory name was too long for macOS temp paths (100-byte socket limit); the instance root
  is now `<runtime dir>/leaders`.

Left, for the OPEN CHOICE list: `LeaderConfig.run_as` is both a public field and set by `with_run_as`
(harmless, consider making it private); the adapter is application-style code, not a published API.

## OPEN CHOICE

1. **Health depth.** Now: connect to the socket and keep it for 100 ms. Options: (a) keep; (b) an ACP
   `initialize` round trip; (c) run `tapestry leader info --json`. Recommendation: (a) now, (b) once the
   leader's wire protocol is confirmed in the Tapestry repo, because (b) catches a leader that accepts but is
   wedged. I did not read the wire protocol, so (a) is all I can claim.
2. **Opt-in and allowlist model.** Now: no `tapestry-leaders.json`, no adapter, no permit; `allowed_binaries`
   is the only list of programs. Alternative: a built-in permit for any absolute binary. Recommendation: keep
   the opt-in; without it any caller with `workload.place` scope picks what the daemon executes.
3. **Placement from a controller (plane).** `PlaceOrder` needs a package directory, so a package-less kind
   cannot be placed through the controller or to a remote node (same gap as `computer`). Options: add a
   package-less order to the plane, or keep config-driven local placement. Recommendation: keep config-driven
   until a second package-less kind needs the plane; then build it once for both.
4. **Instances lock held across stop and start.** `instance_op` holds the host's instances lock while a
   leader stops (up to `grace_secs`, max 120 s) or an operator START waits for the socket, so other instance
   verbs on this node wait. The supervisor's own restart path does not hold it. Options: lower the maximum
   grace, or release the lock around the stop. Recommendation: release the lock in a follow-up; it is a
   change to shared host code.
5. **Operator verbs.** There is no `weaver` verb to list or stop leaders; status is the chain
   `workload.lifecycle` events and the host's instance list. Options: add `workload.leader.*`, or extend
   the existing instance verbs to local package-less instances. Recommendation: extend the existing verbs
   when option 3 lands, not a new RPC family.
6. **Daemon shutdown reach.** Graceful stop runs from the shutdown watch channel in `daemon.rs`; if the
   process is killed or the runtime exits before the task finishes, the adapter's drop SIGKILLs the leaders
   and the journal entry is lost. Options: await the shutdown task before exit, or accept. Recommendation:
   await it (bounded by the largest grace), in the daemon exit path.
7. **Tool children on macOS.** Per the Tapestry contract a leader crash can orphan tool children on macOS;
   the supervisor kills the leader's group only after the leader exits (`Supervised` behaviour). Leader-side fix.
8. **Sessions on unload.** `unload` keeps `home/` and sessions. Options: keep, or delete on unload with an
   explicit flag. Recommendation: keep (data loss is not reversible).
9. **`home` override.** The body may name an absolute `home`. Options: keep, or drop it so homes are always
   `<instance dir>/home`. Recommendation: keep, with the overlap check (equal or nested homes refused).
10. **Pre-existing clippy errors** in `cgroup*.rs` and `supervise*.rs` on macOS (above) block a green
    `build.sh clippy`; they need an owner for those files.
11. **Diff-gate owner rows** for the `sensitive-crate` and `net` findings above.

The feature and its tests are complete and green. The result is PARTIAL because two gate steps are not green for
reasons outside this change: clippy (pre-existing dead-code errors in files this branch does not touch) and the
diff gate (owner `sensitive-crate` and `net` rows). The board ticket is closed on the tests and build evidence,
not on a green full gate.

LEADER-KIND: PARTIAL

## Review fixes (docs/tapestry-leader/leader-kind-review.md)

Branch `w2/leader-workload-kind`, commits `8c7cf8521` (kernel adapter and kind), `67ce7550c` (governance and ctl),
`a201af109` (weave and daemon), then the docs commit. Nothing was pushed.

### Findings fixed

| # | Finding | Fix |
|---|---|---|
| 1 | Stale or foreign listener on `leader.sock` taken for the leader | `start` refuses when something already answers (names the pid from `peer_cred`, starts nothing), unlinks a dead socket, refuses a non-socket path. A probe counts only when the listener's `peer_cred` pid is the spawned child. `leader_probe.rs`, `leader_proc.rs::free_socket`. |
| 2 | Leaders stopped in a detached task that the daemon exit could cut off | `workload_leader::stop_for_exit` is a bounded `Shutdown::step` in `daemon.rs` (after the accept loops, before the kernel step); the detached task is gone. The adapter also sets a `closed` flag, so a health restart cannot respawn a leader during or after shutdown. |
| 3 | `run_as` accepted but not backed by a handover of the directories | Refused in `workload_leader::load` (clear error) and in the adapter's `admit`/`load`. No chown. |
| 4 | `home` settable from a placed order | `home` is removed from the body and `LeaderPayload`; only `tapestry-leaders.json` can set it. Refused: the runtime dir and its ancestors, anything under `leaders/` other than the principal's own default, equal or nested homes, a home reused after unload while another leader holds it. `leader_fs.rs::check_home`. |
| 5 | Body could forward any environment variable | Operator `env_allow` in `tapestry-leaders.json`, intersected with the body's `env_passthrough`. The body can never name the `TAPESTRY_` prefix, `PATH`, `LD_*`, `DYLD_*`, `MALLOC_*`, `GLIBC_TUNABLES`, `GCONV_PATH`, `LOCPATH`, `NLSPATH`. |
| 6 | `LEADER-OWNER-PERMIT` with empty owners | `WorkloadPolicy::validate` refuses it. |
| 7 | A broad principal-less permit admitted a leader from any controller | New `GateBackend::permit_names_principal(kind, principal)` (default false). `leader_order` needs it for any requester other than this node: a permit whose `kinds` names `tapestry-leader` exactly (not `*`) and whose `principals` lists the requester. |
| 8 | Binary could be replaced by another user | The binary and every ancestor must be owned by root or the daemon's uid and not group/world-writable (sticky dirs allowed). `leader_fs.rs::check_trusted`. |
| 9 | `startup_secs` and `grace_secs` uncapped | Both capped at 30; 31 refused. |
| 10 | Symlink and permission races on the instance dir and `client.env` | Trivial, so done: `private_dir` refuses a symlink or non-dir and forces 0700; `write_private_file` removes then creates exclusively at 0600. |
| 12 | `place_configured` ignored an edited file when the journal restored the leader | Reports a loud error plus a warning when the restored body differs from the file (parsed `LeaderBody` equality), and says how to apply it (unload, restart). |
| 13 | Missing tests | Stale and orphan socket, non-socket path, `run_as`, home reuse after unload, empty-owners permit, `DYLD_` name, graceful stop through the daemon's exit step, restart refused after shutdown, planted `client.env` symlink, python3 absent (stub tests skip). |

### Left

- 11: pid reuse in `Supervised::finish`. Predates this branch and sits in the supervisor, not the leader kind.
- Open choice 4 (the `instances` lock is held across a stop): only bounded by the 30 s caps; releasing the lock is a follow-up.

### New open choices

1. The daemon `SHUTDOWN_BUDGET` is 7 s with 3 s kept for the kernel, so the leaders step gets about 4 s. A leader whose graceful stop needs longer is SIGKILLed when the step is abandoned. Options: raise the budget when leaders are configured, or begin the leader stop earlier.
2. A body can no longer forward `PATH`; the leader runs with the C library's default search path. An operator who needs one can add it to the leader's own start script.
3. The probe assumes the leader listens from the spawned pid. A leader that double-forks fails the probe.
4. A leader that outlived its daemon is refused and named, never adopted or stopped. Adoption is a separate feature.
5. The adapter keeps `with_run_as`, but admit and load refuse it. Chown support is a later option.
6. The daemon passes its euid (`nix::unistd::geteuid`); without it the adapter falls back to the owner of the leaders root.
7. `GateBackend` gains a trait method, which touches `crates/clawft-kernel/src/gate.rs` (a sensitive file).
8. Old open choice 9 (`home` override) is superseded: `home` is operator-file-only.

### Tests (weftos-ci lane `leader-fixes`, `scripts/build.sh test <crate> --no-fail-fast --filter <substr>`, HEAD `a201af109`; python3 present, so the stub tests ran)

| Command | Result |
|---|---|
| `clawft-kernel --filter leader` | 60 passed (isolated run, job t7); 57 of 60 in a first run at load average about 30 |
| `clawft-kernel --filter workload_ctl` | 224 passed |
| `clawft-kernel --filter workload_kind` | 38 passed |
| `clawft-kernel --filter workload_governance` | 37 passed |
| `clawft-weave --filter leader` | 10 passed |
| `clawft-weave --filter workload_place` | 21 passed |
| `clawft-weave --filter workload_host_serve` | 4 passed |

The three failures in the loaded run (`an_operator_stop_is_graceful_and_final`, `a_leader_that_never_answers_fails_the_start_and_is_killed`, `a_leader_that_ignores_sigterm_is_killed_after_the_grace_and_only_its_group`) are the stub tests with real 1-5 s windows; xpc was running other lanes. They passed 60 of 60 when rerun alone. The earlier one-off flake on the sigterm test came from the same cause, so the stub's freshness window was widened (`FRESH_SECS` 1.5, the `gone` timeout 5 s). These tests stay load-sensitive.

Mutation checks (apply a one-line break on the lane, run the covering test, restore):

- No `free_socket` in `start`: `a_start_refuses_when_something_already_answers_on_the_socket` and `a_start_refuses_a_socket_path_that_is_not_a_socket` fail.
- No pid check in `probe`: `leader_probe::tests::a_listener_that_is_another_process_is_not_the_leader` fails.
- Permit-names check disabled in `leader_order`: `a_broad_permit_does_not_admit_a_leader_for_a_stranger` fails.

Clippy (`cargo clippy -p clawft-kernel -p clawft-weave --all-targets --no-deps --keep-going -- -D warnings` on the lane), filtered to the files this branch changes (`leader*`, `host_leader`, `gate.rs`, `policy.rs`): no findings. The pre-existing `cgroup*`/`supervise*` findings listed above remain.

### Diff gate re-run (`scripts/diff-gate.sh --worktree --base 488d93a2a`, log `leader-kind-logs/diff-gate-final.log`)

41 files, 3399 failed, 0 approved. Per rule: `sensitive-crate` 3398, `net` 1, `unsafe` 0, `process` 0, `ffi` 0.

- The one `net` row is `crates/clawft-kernel/src/workload_runtime/leader_probe.rs:15` (`use tokio::net::UnixStream;`). It moved from `leader.rs:62`; nothing new.
- No new `unsafe`, `process` or `ffi` rows. `peer_cred` is a safe tokio call, and no new `Command::new` exists (the spawn still goes through `Supervised::spawn`). Two earlier `unsafe` hits were the word in doc text and were reworded.
- The sensitive-crate rows are the expected whole-file rows for the added and changed kernel and weave files. New against the original gate list: `crates/clawft-kernel/src/gate.rs` (the `permit_names_principal` default, lines 108-115, 9 rows).

### Self-review (rust-review rules)

Must fix: none found. Should fix, done: `home` and `run_as` were stringly checked in the adapter; they are now typed config. Consider: `LeaderRuntime::instances` is still one `Mutex<HashMap>` held across stops (see open choice 4); `Occupant::Answering(Option<i32>)` could carry a `Pid` newtype. Good: no `unwrap` on input paths, every refusal names the path or name, files stay under 500 lines (`leader.rs` 468, `tests_leader.rs` 467), the new modules have unit tests next to them, and the mutation checks show the new tests fail when the fix is removed.

LEADER-FIXES: DONE

## Shutdown budget (L-12) and adoption of a surviving leader (L-15)

Owner answers: `/Users/mathewbeane/tapestry-wt/legal-drop/docs/tapestry/owner-survey-answers-2026-12-12.md`, set B2 (L-15) and set D (L-12). Board cards: L-12 `6c26c7b9-e7e4-441d-991d-e4ec4cbe08d3`, L-15 `fe921909-3926-4ae3-8191-d75bc40cce6b`. Nothing pushed.

### L-12: shutdown budget when leaders are configured

- `workload_leader::shutdown_budget(base)`: when `tapestry-leaders.json` lists leaders, the budget is the larger of `base` and (longest configured `grace_secs` + the kernel's 3 s `KERNEL_RESERVE`); with none it is `base` unchanged. `load` records the longest grace; `daemon.rs` applies it to both the signal-escalation watcher and `Shutdown::begin` (the nested budget too).
- Choice made: the budget is never lowered below the usual 7 s (the owner said "raise"), so a 20 s grace gives 23 s and a 1 s grace stays 7 s.
- Not covered: a leader placed later by a signed order with a longer grace than any in the file is not counted; time spent in the steps before the leaders step (listeners, accept loops, normally milliseconds, at most 3 s) comes out of the leaders' window.
- `weaver kernel stop` (`kernel_cmd.rs` `STOP_WAIT`) still waits 10 s and then reports the daemon still running (it keeps shutting down; `--force` would SIGKILL it). With a grace above 7 s the operator CLI needs to wait longer: not changed here.

### L-15: adoption of a leader that outlived its daemon

- New `workload_runtime/leader_adopt.rs`. `start` finds an answering `leader.sock`: it reads the listener pid (`peer_cred`) and the kernel's `/proc/<pid>` entry and adopts only when all hold: the process is not the daemon; its executable canonicalises to a binary on the allowlist and equal to the instance's binary; real and effective uid are the daemon's; it leads its own process group; its command line ends with `agent leader --no-exit-on-disconnect` (a `--relay-on-demand` client-spawned leader fails); its environment names this instance's principal, home and socket; and the normal probe then passes with that pid as the listener.
- Anything else is refused as before (`already answers` ... `nothing was started`), now with `not adopted: <reason>`, and the process is never signalled. The refusal tests also assert the refused process was still alive and had written no journal entry.
- Adopted leaders are held as `State.adopted` (pid plus start time from `/proc/<pid>/stat`, so a reused pid is not mistaken). Health uses the same probe (status detail `pid N (adopted)`); a leader that vanishes is reported Exited. Stop (the operator's `stop`, the host's restart path, `LeaderRuntime::shutdown` at daemon exit) sends SIGTERM to its process group, waits the instance grace (the caller's grace can only lengthen it), then SIGKILL, then a group SIGKILL once it is gone. A leader already gone is not signalled (its pid may be someone else's).
- `Supervised::signal_group` became `pub(super)` to reuse the existing group-signal code, so no new `unsafe` was added.
- Platform: adoption reads `/proc`; on macOS it adopts nothing and the start refuses as before. A `proc_pidpath` implementation would add `unsafe` rows and could not be tested on weftos-ci: left as an open choice.
- Known limits: the verification reads the process's initial environment and command line; a process that fakes all of them while being the same uid, the same binary and its own group is indistinguishable from the real leader (same uid can do anything anyway). `run_as` is still refused at load and admit, so the expected uid is always the daemon's.

### Tests (weftos-ci lane `leader-adopt`, HEAD snapshot of this worktree on `269e21f77`, python3 and `/proc` present)

| Command | Result |
|---|---|
| `clawft-weave --filter workload_leader` | 12 passed (job l12; 5 new) |
| `clawft-kernel --filter leader` | 75 passed (job k1; 15 new: 5 in `leader_adopt::tests`, 10 in `tests_leader_adopt`) |

New tests: budget formula and no-leader case, file load raises the budget, slow journal written under the new budget (5 s write, 6 s grace); stat and uid parsing, a real process read back, every verify mismatch; adopt a verified orphan (same pid, no second leader, second start says already running), graceful stop of an adopted leader, SIGKILL after grace for one that ignores SIGTERM, daemon-exit stop, an adopted leader that dies reads Exited and unloads, refusals for another principal, a binary outside the allowlist, a foreign process group (group not signalled), a relay-on-demand leader, and a uid mismatch.

Mutation checks (job mut: break the check, run the covering tests; worktree restored, not committed):

- `budget_for` returns `base`: `the_shutdown_budget_grows_...`, `loading_a_leader_file_raises_...`, `a_leader_whose_journal_write_outlasts_the_old_window_still_writes_it` fail.
- uid check removed: `a_process_owned_by_another_user_than_the_daemons_is_refused` and `every_mismatch_is_refused_and_named` fail.
- process-group check removed: `a_process_in_somebody_elses_process_group_is_refused_and_the_group_not_signalled` fails.
- argv check removed: `a_client_spawned_relay_leader_is_refused` fails.

### Diff gate (`scripts/diff-gate.sh --worktree --base 488d93a2a`, log `leader-kind-logs/diff-gate-adopt.log`)

47 files, 4158 failed, 0 approved. In this mode the 33 approval rows at `config/diff-gate-approvals.toml` 2918-3150 report "not on the trusted base tip and have no owner ledger entry: it approves nothing", so every row fails and is listed as `approvals-change` (33). Per rule: `sensitive-crate` 4121, `net` 1, `process` 3, `unsafe` 0, `ffi` 0, new dependency 0.

- `net` 1: `leader_probe.rs:15` (`use tokio::net::UnixStream;`), unchanged from before.
- `process` 3, all in test code: `tests_leader_adopt.rs:9` (`CommandExt`), `:11` (`std::process::{Child, Command, Stdio}`), `:94` (`Command::new`), the orphan the tests start.
- Changed or new since the approved blobs (need fresh rows): `workload_runtime/leader.rs`, `leader_admit.rs`, `leader_proc.rs`, `mod.rs`, `supervise.rs` (one word: `signal_group` visibility), new `leader_adopt.rs`, `leader_adopt_tests.rs`, `tests_leader_adopt.rs`; `clawft-weave/src/workload_leader.rs`, `workload_leader_tests.rs`, `daemon.rs`.

### Open choices

1. macOS adopts nothing (needs `proc_pidpath`, `unsafe`).
2. Budget is `max(base, grace + 3 s)`; a strict "grace + 3 s" would lower it for graces under 4 s.
3. `weaver kernel stop` waits only 10 s (see L-12).
4. Orders placed at runtime with a longer grace than the file's are not counted in the budget.
5. The kernel crate gained `tests_leader_adopt.rs` (about 360 lines) that starts real processes through `std::process::Command`.

LEADER-ADOPT: DONE
