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
| `env_passthrough` | no | Names of daemon environment variables to forward (upper case). Only names on the operator's `env_allow` are forwarded; a name not on it is refused at admission. Never forwardable: `PATH`, anything `TAPESTRY_*`, `LD_*`, `DYLD_*`, `MALLOC_*`, `GLIBC_TUNABLES`, `GCONV_PATH`, `LOCPATH`, `NLSPATH`. |
| `grace_secs` | no | Seconds a stopping leader gets to write its session-journal entry. Default 20, maximum 30. |
| `startup_secs` | no | Seconds a start waits for the socket to answer. Default 15, maximum 30. |

Unknown fields are refused (`deny_unknown_fields`): there is no `args`, no `relay_on_demand`,
and no `home`. The adapter owns the command line; only `tapestry-leaders.json` may move a
leader's home, so a placed order cannot point a leader at another principal's sessions.
The 30 s caps bound how long one leader's start or stop can hold the host's instances lock.

## What the adapter does

Instance id `leader-<principal>`, directory `<runtime dir>/leaders/leader-<principal>/` (mode 0700):

- `home/` is `TAPESTRY_HOME` (per principal).
- `leader.sock` is `TAPESTRY_LEADER_SOCKET` (refused if the path is over 100 bytes, the OS limit).
- `client.env` holds `TAPESTRY_LEADER_SOCKET=...` and `TAPESTRY_LEADER_NO_SPAWN=1` for clients of this principal.

The environment is cleared; the leader gets the passthrough values and then the
three owned variables (`TAPESTRY_HOME`, `TAPESTRY_LEADER_SOCKET`, `TAPESTRY_PRINCIPAL`),
which cannot be overridden.

Before it spawns, a start looks at `leader.sock`: a socket file nobody listens on is removed;
something that answers (a leader that outlived its daemon) is adopted when it verifies as this
instance's own leader, and otherwise refuses the start, named with its pid and left alone (never
signalled); a non-socket file refuses it.

Adoption (L-15) reads the kernel's `/proc` entry of the socket's listener and requires all of:
it is not the daemon; its executable canonicalises to the instance's allowlisted binary; its
real and effective uid are the daemon's; it leads its own process group; its command line ends
with `agent leader --no-exit-on-disconnect`; its environment names this instance's principal,
home and socket. An adopted leader is supervised by pid: the same probe for health, a stop
signals its process group with the instance's grace and then SIGKILL (the operator's stop and the
daemon's exit step both do), and it is told apart from a reused pid by its start time. Without
`/proc` (macOS) nothing is adopted and the start refuses as before.

Start waits up to `startup_secs` for the socket to **accept a connection and keep it
open** (probe: connect within 1 s, then 100 ms without an EOF), and the listener's pid
(`peer_cred`) must be the pid the adapter spawned. A leader that exits
first fails the start with its exit code; one that never answers is terminated and the
start fails. Both roll the placement back.

Health (`status`): leader alive and probe ok is Running; alive but the probe fails is
Degraded; exited is Exited with the code.

Stop: SIGTERM to the leader's recorded process group, wait the spec's grace for it to
write its session digests and exit, then SIGKILL. Only the recorded PID/group is signalled; nothing
is killed by name or pattern. A caller cannot shorten the spec's grace (the longer of the
two wins). `unload` keeps `home/` and sessions. After `shutdown` the adapter refuses every start
and load, so the host's health restart cannot bring a leader back while the daemon exits.

Checks before a leader is loaded or started: the binary is on the allowlist, is a regular
executable, and it and every directory above it are owned by root or the daemon's user and not
group- or world-writable (a sticky directory such as `/tmp` may be); the instance directory, the
home and `leaders/` are real directories (a symlink is refused) and are made 0700; `client.env`
is created exclusively with mode 0600. An operator home may not be, or contain, the runtime
directory, may not lie under `leaders/`, and may not overlap another loaded home.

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
add a permit with `principals` to `workload-permits.json` to admit one. A leader order from
any requester other than this node is refused unless a permit rule names `tapestry-leader`
(not a `*` selector) and lists that requester: a broad permit written for another kind cannot
admit a leader. An empty `owners` list on the built-in permit is refused by the gate.

Because a leader runs a program the operator did not sign into a package, there are two
extra gates: the file `tapestry-leaders.json` (the adapter exists only when it does) and
its `allowed_binaries` list (a body naming any other binary is refused after symlinks are resolved).

## How to run it

1. Install Tapestry at an absolute path and create `<runtime dir>/tapestry-leaders.json`
   (mode 0600, owned by the daemon's user, same checks as the other policy files):

   ```json
   {
     "allowed_binaries": ["/opt/tapestry/bin/tapestry"],
     "env_allow": ["ANTHROPIC_API_KEY"],
     "leaders": [
       {"binary": "/opt/tapestry/bin/tapestry", "principal": "mathew",
        "env_passthrough": ["ANTHROPIC_API_KEY"], "grace_secs": 20,
        "home": "/data/tapestry/mathew"}
     ]
   }
   ```

   `env_allow` is the only list of daemon variables a leader may be given (the leader
   starts with a cleared environment, so a leader that needs `PATH` for its tools gets the
   C library's default search path). `home` is optional and valid only here. `run_as` is
   refused: the daemon does not hand a leader's directories to another user, so run the
   daemon as the user the leaders should be. An edited file does not change a leader the
   journal restored: `place_configured` reports the difference; unload the leader and
   restart to apply it.
2. Restart the daemon. After the journal restore it places each listed leader that was not
   restored, through the signed `workload.place` path with the real gate.
3. Clients read `<runtime dir>/leaders/leader-<principal>/client.env`, or set
   `TAPESTRY_LEADER_SOCKET` and `TAPESTRY_LEADER_NO_SPAWN=1` themselves.
4. On daemon shutdown every leader is stopped gracefully (SIGTERM, grace, SIGKILL) in a
   bounded step of the daemon's own shutdown (`tapestry leaders`, before the kernel step). When
   leaders are configured the daemon's shutdown budget is the longest configured `grace_secs`
   plus the kernel's 3 s reserve (never below the usual 7 s; L-12), so a leader may use its
   whole grace. Leaders placed later by order with a longer grace than any in the file are not
   counted. `weaver kernel stop` still waits only 10 s for the daemon to exit.
5. Lifecycle (Running, Unhealthy, Restarting, Failed) is on the chain as
   `workload.lifecycle` events.

A signed `workload.place` from this node's key with
`{"name": "<principal>", "variant": "leader", "start": true, "config": {"mode": {"mode": "listener"}}, "leader": {...body...}}`
places one directly; this is what the boot placement sends.

## Limits and open points

See `leader-kind-progress.md` (OPEN CHOICE list). In short: controller (plane) placement
of package-less kinds is not built (same as `computer`); the host holds its instances lock
while a leader stops or starts; the probe is connect-and-hold, not an ACP `initialize`.
