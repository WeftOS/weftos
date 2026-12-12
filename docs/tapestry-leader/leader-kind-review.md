# Review of the `tapestry-leader` workload kind (2026-12-11)

Scope: branch `w2/leader-workload-kind`, `488d93a2a..f72342f9c`, `crates/` only. Read-only review by the `leader-kind-reviewer` agent. It ran neither clippy nor tests; it ran `scripts/diff-gate.sh` only. Lead's note: this file records the findings so the fix lane has a stable list; none are fixed yet.

Summary: a signed `workload.place` makes the daemon spawn `<binary> agent leader --no-exit-on-disconnect`, probe its socket, restart it, and stop it with SIGTERM, a grace period, then SIGKILL. The argv, allowlist, process-group and governance parts are mostly sound. The most important defect is that the adapter trusts whatever answers on `leader.sock`.

## Must fix

1. **Start and health trust any process on the socket** (`workload_runtime/leader.rs:464-478`, `:560`). `start` never checks or removes an existing socket, and `probe()` passes for any listener. After a daemon SIGKILL or SIGHUP re-exec (`daemon.rs:4023`) the leader survives (own pgid, no parent-death signal). The new daemon's first probe then connects to the orphan, so `start` returns `Ok`. The new child either loses Tapestry's host lock and restart-loops until held failed, or waits on the lock and shows Running; `stop` signals only the new group and the orphan is never stopped.
   Fix: before the spawn, refuse if something already answers, then unlink a dead socket; accept a probe only from our own process (`UnixStream::peer_cred()` pid equals the spawned pid; no `unsafe`). Adds one more `net` gate row.
2. **Daemon shutdown does not wait for the graceful stop** (`clawft-weave/src/daemon.rs:3104-3117`). The stop runs in a detached `tokio::spawn` that the exit path (`:3905-4031`) never joins; the runtime drops and `Supervised::drop` (`supervise.rs:544`) SIGKILLs the group. A leader whose journal write outlasts the remaining shutdown steps loses its journal entry (default `grace_secs` 20). This is open choice 6 and is a bug, not an option.
   Fix: `shutdown.step("tapestry leaders", secs(MAX_GRACE_SECS), crate::workload_leader::shutdown()).await;` before the `kernel` final step; drop the detached task.

## Should fix

3. **`run_as` is broken when the daemon runs as root** (`workload_runtime/leader.rs:198-204, 411-413`). `private_dir` creates `leader-<p>/` and `home/` as the daemon uid, mode 0700; `apply_in_child` drops to `run_as` after `chdir`, so the leader cannot write its home or bind `leader.sock`. A non-root daemon naming another uid gets EPERM. No test. Fix: chown the instance dir and home to `run_as`, or refuse `run_as` in `workload_leader::load` until that works.
4. **`home` override can take over an unloaded principal's sessions** (`:412-426`). The overlap check only compares loaded instances and `unload` keeps `home/`. Place `x`, stop and unload it, place `y` with `"home": "<rt>/leaders/leader-x/home"`: accepted. `home` can also be any writable directory (for example the runtime dir with keys); the mode is not applied to an existing directory. Fix: refuse any `home` under `cfg.root` other than the principal's own default and refuse the runtime dir and its ancestors; better, allow `home` only in `tapestry-leaders.json`, not in a placed order.
5. **Body-chosen `env_passthrough` reads the daemon's secrets** (`workload_kind/leader.rs:166-191`). Names come from the order, values from the daemon environment, so a placer can name `AWS_SECRET_ACCESS_KEY`, `GITHUB_TOKEN`, `WEFTOS_*`. Only `LD_*`/`DYLD_*` and four `TAPESTRY_*` names are refused; other `TAPESTRY_*` names (for example one that could turn on relay-on-demand) and `PATH` pass. "`--relay-on-demand` impossible" is therefore not established for the env surface (argv is safe). Fix: an operator `env_allow` list in `tapestry-leaders.json` intersected with the body; refuse the whole `TAPESTRY_` prefix and `PATH`; consider `GLIBC_TUNABLES`, `GCONV_PATH`, `MALLOC_*`.
6. **Docs promise empty `owners` is refused; the code does not** (`workload_governance/policy.rs:233-239` vs `:315`; empty `principals` matches any requester at `:404-405`). Latent today because `permits()` always passes the node id. Fix: extend the empty-principals check to `LEADER_OWNER_PERMIT_ID` and add a test.
7. **A broad existing permit admits leaders from other controllers** (`policy.rs:408`): a `workload-permits.json` rule with `kinds:["*"]`, actions `workload.*`, trust at or below `operator_attested` and no `principals` admits `tapestry-leader` from every configured controller. Fix: in `leader_order` require a permit that names `tapestry-leader` with non-empty `principals`, or require the requester is this node.
8. **Allowlist checks the path, not ownership** (`workload_runtime/leader.rs:247-272`). Check and `execve` are separate (`:463-464`); an allowlisted file mode 0777, or in a directory another uid can write, can be swapped. Symlinks, `..`, `/./` and macOS case are handled. Fix: reject the binary and each ancestor if group- or other-writable or owned by a uid other than root or the daemon's; reuse the `workload_place_policy::parse` owner and mode check.
9. **Node-wide stall from the instances lock** (open choice 4). `instance_op` holds the host's instances lock across a start wait (up to 120 s) plus a kill grace (up to 120 s); a `startup_secs:120, grace_secs:120` body whose binary never listens blocks every other instance verb for about 240 s. Fix: cap both at about 30 s now, release the lock in a follow-up.

## Consider

10. Symlinked instance dir (`leader.rs:411, 431`): `create_dir_all` and `fs::write("client.env")` follow a pre-planted symlink. Needs same-uid write to `leaders/`. Fix: `symlink_metadata` with owner and mode check after creation.
11. Old pid reuse in `finish()` (`supervise.rs:500`): `kill(-pgid, SIGKILL)` after the child is reaped. Microsecond window; predates this branch.
12. Journal body goes stale: `place_configured` (`workload_leader.rs:158`) skips journal-restored leaders, so edits to `tapestry-leaders.json` are ignored until an unload.
13. Tests: they depend on `/usr/bin/env python3` under a fixed PATH (`leader_stub.rs`) and fail rather than skip without it. Missing tests: stale or orphan socket (1), `run_as` (3), home reuse after unload (4), empty-owners permit (6), a `DYLD_*` name, daemon-exit graceful stop (2; `shutdown_stops_every_leader_gracefully` calls the adapter directly so it cannot catch it). The reviewer found no test that cannot fail among those present.

## Already good

- Argv is a `const` array, env cleared, no shell, every spawn through `Supervised`; the order's `args` are refused; `deny_unknown_fields` blocks extra body keys; a `--relay-on-demand` argv is impossible (`host_leader.rs:50`, tests `:426,435`).
- Principal validation is ASCII `[a-z0-9][a-z0-9_-]{0,63}`; `check_abs_path` checks text segments.
- Signals only the recorded process group, never by pattern; a caller's grace can lengthen the stop wait but not shorten it.
- Opt-in is strict: without `tapestry-leaders.json` there is no adapter, route or permit; `plane_place` hard-codes `leader: None`.

## Diff gate (`scripts/diff-gate.sh --worktree --base 488d93a2a`)

`REJECTED: 31 files, 2404 failed, 0 approved`. `net` 1: `crates/clawft-kernel/src/workload_runtime/leader.rs:62` (`use tokio::net::UnixStream;`, used at `:208`). `sensitive-crate` 2403: every added line in the 19 `clawft-kernel/src/workload_*` and clawft-weave placement files listed in `leader-kind-progress.md:84-88`; these need owner blob rows. No `unsafe`, `process` or `ffi` rows added. Fix 1's `peer_cred()` adds one `net` row and no `unsafe`.
