# Wasmtime project kernel: nested supervision beyond depth 1 (WO-139, pile AT)

Date: 2026-11-11. Base 9523587e1. Decision: **not prototyped; needs an owner
design call.** No code was changed. Tracker card ae2eaa7e.

## 1. What limits wasm nesting to depth 1

It is a missing capability, not a resource cap. Three separate gaps, each
sufficient on its own.

1. **Depth is a constant, not a counter.** The launcher writes the runner
   config with `"depth":1,"parent":"user"` literally
   (`crates/clawft-weave/src/project_supervisor/wasmtime.rs:241`). The runner
   copies it through (`crates/clawft-wasm-host/src/project_kernel/main.rs:363-364`)
   and the guest only echoes it in `kernel.status`
   (`crates/clawft-wasm/src/project_kernel/supervisor.rs:292`). Nothing computes
   or checks depth anywhere on the wasm path.
   Native has a real cap: `NestedSupervisor::new` refuses `depth >= 32`
   (`crates/clawft-weave/src/nested_supervisor.rs:63`) and hands children
   `depth + 1` (`nested_supervisor.rs:179`).
2. **The guest has no supervisor and no spawn path.** The guest's dispatcher
   (`supervisor.rs:265-360`) serves `kernel.handshake`, `kernel.status`,
   `kernel.stop`/`kernel.shutdown`, `chain.status`, `chain.append`,
   `governance.parent.update` and refuses the rest. It registers with
   `features: ["anchor"]` only (`supervisor.rs:82`). ADR-103 D9 "Not done" item 3
   states it: no agents, no workload execution, "Max-process/spawn limits are
   merged but there is no spawn path"
   (`docs/research/daemon-topology/adr103-wasm-project-slice.md`, Not done 3).
3. **The runner relays exactly five parent methods and refuses the rest.**
   `check_parent_request` allows `mesh.challenge`, `mesh.register`,
   `mesh.heartbeat`, `mesh.unregister`, `project.anchor.submit`
   (`crates/clawft-wasm-host/src/project_kernel/main.rs:106-121`), pinned by
   `sandbox_tests.rs:16`; `project.start` is a tested refusal. The runner also
   has one fixed parent socket and no child-runner launch code, and the WASI
   context deliberately has no process spawning
   (ADR-103 D9, "Delivered boundary").

Also relevant: `prepare.rs:116` `check_nested_parent` and `is_weave_master`
(D10) gate nested *native* projects under a registered master. Nothing makes a
Wasmtime project eligible to be a master, and `wasmtime::selected` /
`OperatorConfig::load` (`prepare.rs:103-105`) are keyed per project against the
user-daemon operator pins only.

## 2. Is depth 2+ feasible inside ADR-103's rules?

Feasible in principle, but not as a small prototype. It is not a depth counter
change; it needs a new trusted component. What would have to exist:

- **A supervisor role in the runner, not the guest.** The guest must stay
  unprivileged (no spawn, no sockets). A depth-1 runner would have to launch a
  depth-2 runner. That makes a Wasmtime-sandboxed project hold process-spawn
  authority, which contradicts the delivered boundary (no process spawning,
  the approved artifact has signing authority; D9 Not done 5). The alternative,
  an in-guest second Wasmtime instance, has no wasm32-wasip1 Wasmtime to run
  and would double the fuel/memory accounting problem.
- **Method ceilings that narrow per level.** The mechanism exists natively:
  `NestedSupervisor::capped` re-signs a child policy that must tighten the
  master's (`nested_supervisor.rs:118-134`), and the guest already does
  tighten-only overlay merge (`governance.parent.update`). A depth-2 wasm child
  would need the depth-1 guest to *sign* a child policy, but the guest key
  signs only its own chain; there is no "master key" semantics for a project
  guest (D10 assigns `weave.master` to a daemon instance, not a project).
- **Owner RPC and cleanup cascade.** Native cascade is depth-first through
  `terminate` with revocation (`nested_supervisor.rs:383-401`) and the AL fix
  (38f851e7f) keeps the liveness pipe until exit. The wasm runner has a single
  `Stop` flag and one lifetime deadline; a child would need its own PID lock,
  runtime dir, parent socket and adoption record (D9: the daemon verifies a
  signed adoption receipt per runner). Cleanup would have to be kept correct
  across a depth-1 runner crash (orphan depth-2 runner), which today's
  adoption/scan (`Supervisor::scan_project`) does not model.

D10's boundary ("an inner instance never joins the outer mesh unless its master
registers it") is compatible, but only if the registering master is a daemon
instance. Letting a Wasmtime guest be that master is the owner decision.

## 3. Why no prototype

The four tests requested (a depth-2 guest starts; ceilings narrow per level;
shutdown cascades depth-first; a depth cap is enforced) have nothing to attach
to: there is no spawn verb, no child launcher and no depth counter on the wasm
path, so each test would exercise code written only for the test. A fake that
passes them would claim a capability the slice explicitly does not have
(D9 "must not be advertised as full Kernel::boot parity"). Also, D9 Not done 4
says the driver has not run under a real user daemon even at depth 1; adding
depth before that gate is the wrong order.

## 4. Owner decisions needed

1. May a Wasmtime project hold spawn authority (runner launches runners), or
   must nesting go through the native `NestedSupervisor` with a wasm leaf only?
   Recommendation: the latter. A wasm leaf under a native nested master needs
   no new wasm capability; `depth` for the wasm leaf is `master depth + 1`
   instead of the literal `1` at `wasmtime.rs:241`.
2. If yes to (1): is a project key a legitimate master key for policy caps?
3. Depth cap value for wasm (native uses 32; fuel and memory are per runner, so
   a lower cap such as 4 would bound total pinned memory).

## 5. Cheap, safe follow-up that is not nesting

Replace the literal `"depth":1,"parent":"user"` with values derived from the
supervisor's own depth when the project sits under a native master. This is
the smallest change that makes depth honest and enforceable for a wasm leaf. It
needs decision 1 first, and a real-daemon run (D9 Not done 4) to verify.

## Not established

- No code or test was run for this item. `scripts/build.sh test-wasm-project`
  was not run because nothing changed.
- Whether Wasmtime 48 inside a wasm32-wasip1 guest is buildable was not
  checked; it is assumed not to be practical.
- Whether `wasmtime::selected` already rejects a project under a master (no
  test found; not read to completion).
