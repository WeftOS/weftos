# The `tapestry-leader` workload kind

Date: 2026-12-11. Status: implemented on branch `w2/leader-workload-kind`, not pushed.
Contract: Tapestry `docs/tapestry/optionb-supervised-leader.md` (engine-shape option B).

## What it is

A weaver workload kind that packages, starts, health-checks, restarts and stops one
Tapestry **supervised leader** per principal:

```
tapestry agent leader --no-exit-on-disconnect
```

The leader is started without `--relay-on-demand`. WeftOS owns the process, so
clients that find no leader must not spawn one: they run with
`TAPESTRY_LEADER_NO_SPAWN=1` and fail with `TAPESTRY_LEADER_NO_SPAWN` instead.

It follows the `computer` kind's shape: no signed package, one manifest body,
one runtime adapter, one built-in owner permit.

| Piece | Where |
|---|---|
| Kind (validation, health policy, spec) | `crates/clawft-kernel/src/workload_kind/leader.rs` |
| Adapter (`leader` route) | `crates/clawft-kernel/src/workload_runtime/leader.rs` |
| Package-less place path | `crates/clawft-kernel/src/workload_ctl/host_leader.rs` |
| Owner permit | `leader_owner_permit` in `workload_governance/policy.rs` |
| Daemon wiring, `tapestry-leaders.json` | `crates/clawft-weave/src/workload_leader.rs` |

The process is spawned by the existing `Supervised::spawn` (`workload_runtime/supervise.rs`),
so there is no new `Command::new` site.

## Spec (the kind's manifest body)

| Field | Required | Meaning |
|---|---|---|
| `binary` | yes | Absolute path of the Tapestry binary. No shell, no search path. Must be on the node's allowlist. |
| `principal` | yes | Principal id `[a-z0-9][a-z0-9_-]*`, at most 64 characters. Also the placed name. |
| `home` | no | Absolute `TAPESTRY_HOME` override. Default: `<instance dir>/home`. Two leaders may not share or nest homes. |
| `env_passthrough` | no | Names of daemon environment variables to forward (upper case). The owned names and loader variables (`LD_*`, `DYLD_*`) are refused. |
| `grace_secs` | no | Seconds a stopping leader gets to write its session-journal entry. Default 20, maximum 120. |
| `startup_secs` | no | Seconds a start waits for the socket to answer. Default 15, maximum 120. |

Unknown fields are refused (`deny_unknown_fields`): there is no `args`, no `relay_on_demand`.
The adapter owns the command line.

## What the adapter does

Instance id `leader-<principal>`, directory `<runtime dir>/leaders/leader-<principal>/` (mode 0700):

- `home/` is `TAPESTRY_HOME` (per principal).
- `leader.sock` is `TAPESTRY_LEADER_SOCKET` (refused if the path is over 100 bytes, the OS limit).
- `client.env` holds `TAPESTRY_LEADER_SOCKET=...` and `TAPESTRY_LEADER_NO_SPAWN=1` for clients of this principal.

The environment is cleared; the leader gets the passthrough values and then the
three owned variables (`TAPESTRY_HOME`, `TAPESTRY_LEADER_SOCKET`, `TAPESTRY_PRINCIPAL`),
which cannot be overridden.

Start waits up to `startup_secs` for the socket to **accept a connection and keep it
open** (probe: connect within 1 s, then 100 ms without an EOF). A leader that exits
first fails the start with its exit code; one that never answers is terminated and the
start fails. Both roll the placement back.

Health (`status`): leader alive and probe ok is Running; alive but the probe fails is
Degraded; exited is Exited with the code.

Stop: SIGTERM to the leader's recorded process group, wait the spec's grace for it to
write its session digests and exit, then SIGKILL. Only the recorded PID/group is signalled; nothing
is killed by name or pattern. A caller cannot shorten the spec's grace (the longer of the
two wins). `unload` keeps `home/` and sessions.

## Supervision and restart

The host's existing supervisor runs it: poll every 5 s, two consecutive bad polls make
it Unhealthy, then restart through the restart policy (default budget and backoff,
`restart_on_unhealthy = true`, never migrated). A crash restarts the leader with the same
home and socket; the replacement removes the stale socket and lock itself. When the budget
is spent the instance is Failed and held. Each step is a chain lifecycle event.

## Governance

The built-in `LEADER-OWNER-PERMIT` admits place/load/start/stop/unload of kind
`tapestry-leader` for this node's own principal at operator-attested trust. It is
shipped only when `tapestry-leaders.json` exists. A remote controller is not an owner;
add a permit with `principals` to `workload-permits.json` to admit one.

Because a leader runs a program the operator did not sign into a package, there are two
extra gates: the file `tapestry-leaders.json` (the adapter exists only when it does) and
its `allowed_binaries` list (a body naming any other binary is refused after symlinks are resolved).

## How to run it

1. Install Tapestry at an absolute path and create `<runtime dir>/tapestry-leaders.json`
   (mode 0600, owned by the daemon's user, same checks as the other policy files):

   ```json
   {
     "allowed_binaries": ["/opt/tapestry/bin/tapestry"],
     "run_as": {"uid": 501, "gid": 20},
     "leaders": [
       {"binary": "/opt/tapestry/bin/tapestry", "principal": "mathew",
        "env_passthrough": ["ANTHROPIC_API_KEY"], "grace_secs": 20}
     ]
   }
   ```

   `run_as` is required when the daemon runs as root and optional otherwise.
2. Restart the daemon. After the journal restore it places each listed leader that was not
   restored, through the signed `workload.place` path with the real gate.
3. Clients read `<runtime dir>/leaders/leader-<principal>/client.env`, or set
   `TAPESTRY_LEADER_SOCKET` and `TAPESTRY_LEADER_NO_SPAWN=1` themselves.
4. On daemon shutdown every leader is stopped gracefully (SIGTERM, grace, SIGKILL).
5. Lifecycle (Running, Unhealthy, Restarting, Failed) is on the chain as
   `workload.lifecycle` events.

A signed `workload.place` from this node's key with
`{"name": "<principal>", "variant": "leader", "start": true, "config": {"mode": {"mode": "listener"}}, "leader": {...body...}}`
places one directly; this is what the boot placement sends.

## Limits and open points

See `leader-kind-progress.md` (OPEN CHOICE list). In short: controller (plane) placement
of package-less kinds is not built (same as `computer`); the host holds its instances lock
while a leader stops or starts; the probe is connect-and-hold, not an ACP `initialize`.
