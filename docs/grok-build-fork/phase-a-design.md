# Mesh bots Phase A: design note

- **Status**: Landed on the 0.8.6 base on lane branch `lane/086-meshbots`, 2026-12-19 (ported
  onto the 0.8.5 candidate on `lane/port-mesh-bots`, 2026-12-17; first written for
  `feat/mesh-bots-phase-a`, 2026-11-06). Not merged; see §9 for what the port changed.
- **Source**: PDR `pdr-mesh-bots.md` §9 Phase A (MB-1 to MB-3, MB-12 to MB-17), GBF-002,
  research 12 (substrate), owner decisions 1, 2 and 4 (`features/mathew-decisions-1-16.md`).
- **Board**: card `734e1b92` (stable key `mesh-bots-phase-a`).
- **Exit (PDR §9)**: a native WeftOS agent is started on PG from the Mac with a grant set; it
  shows in the directory; an unsigned "approved" is refused.

Phase A adds no new transport, crate or dependency. Each piece extends something research 12
found working.

## 1. Map: Phase A item to the substrate it extends

| Phase A item | Extends | New code |
|---|---|---|
| Bot names `weftos://mesh.bot.*` (decision 4) | none (new value type) | `clawft-types::mesh_bot::BotUri` |
| Durable bot identity (MB-3) | `node_key::load_or_generate_key_file` (0600, race-free create, symlink refusal); key id = first 16 bytes of SHA-256 like node ids (ADR-103 D11) | `clawft-kernel::mesh_bot::identity::BotKeyStore` |
| Workload kind `agent` (decision 2) | ADR-099 `KindRegistry`, modelled on the `project` kind: authority is not a signed package, so `load` refuses and a host-side `prepare_agent` builds the workload | `workload_kind::agent::AgentKind`, `WorkloadSource::Agent`, adapter `agent` (`workload_runtime::agent_rt`) behind `WorkloadHost` (workload gate plus chain on every transition) |
| Start on another node | The signed `workload.ctl` wire and its node-admin seam (`project.fetch`, `dashboard.*` use it): controller-key check, expiry, nonce guard, chained on both ends; mutating calls need an operator-pinned peer | node-admin methods `mesh.bot.start`, `mesh.bot.stop`, `mesh.bot.list`; daemon RPC routes of the same names (`dashboard_rpc` pattern, `node` param) |
| Bot directory across the mesh (MB-1) | per-node agent supervisor; `workload-peers.json` for the peer list | `mesh_bot::directory::BotDirectory` (persisted), `mesh.bot.list {mesh:true}` fans out to peers and marks unreachable nodes as such, with age, never with stale values (R13-3) |
| Grant registry (MB-16, MB-17, O6) | governance gate (`GateBackend`), chain | `mesh_bot::grants::GrantRegistry` (persisted, chained), `mesh_bot::gate::BotGrantGate` wraps the agent's existing gate |
| Approver identity on Defer (MB-13, MB-34, MB-39) | `InteractiveDeferBroker`, `agent.chat.defer_decide` | `clawft-types::mesh_bot::approval::SignedApproval`; broker `ApproverPolicy`; optional `approval` on the RPC |

## 2. Identity

- One Ed25519 seed per bot in `<runtime>/bots/keys/bot-<h>.key`, where `<h>` is the first 16
  bytes of SHA-256 of the bot URI in hex. The file name never carries the URI, so a hostile
  name cannot steer the path. Written by `load_or_generate_key_file`: mode 0600, created by a
  hard-link publish, a symlink or loose mode is refused or tightened.
- `bots/identities.json` maps URI to public key and key id. It holds no secret.
- The seed never leaves `BotKeyStore`: no `Debug`, no accessor that returns bytes. Callers get
  a `BotIdentity` (URI, public key, key id) and may ask the store to sign.
- The key id is stable across restarts (the MB-3 test). Moving a bot to another node (MB-5) is
  Phase B: it will move the key file under the same rules.

## 3. Workload kind `agent`

- `AgentKind`: id `agent`, `migratable() == false` (moves are explicit in v1, MB-4),
  `validate` refuses any signed-package body (like `project`), `spec` requires capability
  `runtime.agent.native`, adapters `["agent"]`.
- `WorkloadSource::Agent(AgentPayload { bot_uri, bot_key_id, definition, engine, grants_digest })`.
- The `agent` adapter (`AgentRuntime`) owns no process. It delegates to an `AgentLauncher`
  that the daemon implements by spawning a supervised native agent (`spawn_and_run` with the
  kernel agent loop, as `agent.spawn` does). Its gate is the agent's normal gate wrapped in
  `BotGrantGate`.
- Engine `native` only in Phase A. `tapestry` and external agents such as openclaw are named
  in the type and refused by the adapter until Phase C provides their launcher.

## 4. Grants and standing-approval classes

Decision 1 and PDR O6, as written. Silence means no.

| Class | Meaning | Examples (the default policy floor) |
|---|---|---|
| `auto` | allowed while the grant is valid | `fs.read`, `fs.scope.worktree`, `channel.append`, `board.status`, `infer.role.*`, `tool.*` reads |
| `go` | allowed only with an owner GO naming the exact object | `merge.protected`, `release.cut`, `deploy.production`, `db.production`, `grant.write`, `client.send`, `checkout.fast_forward`, `bot.spawn` |
| `never` | no grant can lift it (MB-17) | `repo.trunk.write`, `approvals.edit`, `permissions.edit`, `claude_md.edit`, `diff_gate.owner_approved`, `prompt.answer_other`, `release.sign`, `credentials.write` |

- A grant names a capability (exact, or a prefix ending in `.*`), a class, an optional object
  scope, an expiry and the grantor's key id. The registry raises the class to the policy floor
  (a `go` capability cannot be granted as `auto`) and refuses a `never` capability outright.
- Who may grant: an owner key (the approver set), a controller (the local Admin caller, or a
  remote controller the node-admin wire verified) through a start order, or a bot that itself
  holds the capability and `grant.write`. A bot never grants to itself. Grants and revocations
  are chained.
- A bot delegation needs an owner GO over the exact grant. The GO is single use: its nonce is
  burned in the persisted store, so after a revocation the same GO cannot bring the grant back,
  also across a restart. A delegated grant cannot outlast the grantor's own grant.
- An object scope is a boundary, not a string prefix: `/repo/a` covers `/repo/a` and
  `/repo/a/x` (also `.` and `:` boundaries) but not `/repo/ab`; an empty scope covers nothing;
  an object with a `..` segment is never in scope. The gate reads the object or path from the
  context in full (no truncation) and denies a context whose object and path differ.
- Gate order for a bot principal: `never` list, then grant lookup (none or expired: Deny),
  then class (`go`: Defer naming the object), then the inner gate. The most restrictive answer
  wins, so a grant can only narrow what governance already allows.

## 5. Signed approvals on Defer

- `ApprovalStatement { v, approver_key_id, subject, object, object_digest, decision, issued_at,
  expires_at, nonce }`, signed with Ed25519 over the domain `weftos-mesh-approval-v1\n` plus
  canonical JSON (the same construction as project certificates).
- `subject` is the `defer_id`; `object_digest` is SHA-256 of the conversation, tool and
  argument preview the gate deferred, so an approval for one object is void for another (MB-12).
- `ApproverSet` holds the owner's public keys. The file is `approvers.json` in an owner-only
  directory outside the runtime dir (`$WEFTOS_APPROVERS_DIR`, else `<home>/.weftos/approvers`,
  directory 0700, file 0600; see §10), owner-edited, never written by a bot. The broker's `ApproverPolicy::RequireSigned` refuses an `allow` that is
  unsigned, signed by a key outside the set, signed over another subject or object, expired, or
  replayed (nonce seen). The waiter stays pending, so a refused approval never resolves it
  either way. `deny` and `cancel` need no signature: refusing is always safe.
- Defer ids carry a random 32-bit prefix drawn at broker start, so an approval signed before a
  restart names an id the new broker never issues. The nonce table keeps each nonce until its
  approval expires and refuses new approvals when it is full of live nonces (fail closed).
- Every signed `allow`, accepted or refused, is appended to the chain as
  `agent.defer.approval` (conversation, defer id, approver key id, nonce, object digest, error).
  Under `RequireSigned` the broker refuses every `allow` while it has no record sink (a daemon
  whose chain is off), with a clear error, before the signature or nonce is looked at (§10).
- The default policy stays `Open` (today's behaviour) unless an approvers file exists, so
  shipping this changes nothing on a node until the owner installs a key.

## 6. Directory

- Record: URI, key id, public key, node, definition and version, engine, state (`running`,
  `idle`, `needs_input`, `blocked_on_permission`, `held`, `dead`), last heartbeat, current task,
  grants digest. Persisted to `bots/directory.json` on the bot's home node.
- `mesh.bot.list {mesh:true}` lists this node, then asks each peer in `workload-peers.json`
  over the signed wire. Each node block carries `fetched_at` and `reachable`; an unreachable
  node is named with its error and its bots are not reported as current.
- The supervisor's process table is the live truth: a record whose PID is gone is shown `dead`
  with the reason within one listing.

## 7. Governance and chain

- Every start, stop and grant change is chained on the node it happens on (`mesh_bot.*` event
  kinds), and the wire call is chained on both ends by the node-admin layer.
- The bot host refuses to start without a chain: a bot whose grants and starts cannot be
  recorded does not run.
- `mesh.bot.start` and `mesh.bot.stop` are Admin on the local daemon and need the peer at tier
  `pinned` (the existing node-admin rule). `mesh.bot.list` is Read locally; contacting a peer is
  Admin, as for `dashboard.status`.
- The bot's own tool calls go through `BotGrantGate` around the gate the kernel already uses.

## 8. What is not decided here

- **O9** (does mesh membership alone grant read of the mesh root) and **O10** (room or nested
  doors for a bot that needs its own space) stay open. Phase A has no rooms or doors.
- **O7**: the G0 re-verification has to happen before grants are relied on in production. This
  branch does not claim it.
- Where the owner's approver key lives on each device, and how a phone or watch signs (Phase B).
- Whether grant sets should also be expressible in an agent package manifest (ADR-121) rather
  than only in the start order.

## 9. Port onto the 0.8.5 release candidate (2026-12-17)

The release candidate already carries a different bot: the vendored Tapestry bot host (U1),
with the single route `mesh.bot.call` and its own standing approvals in `bot-proto`
(`docs/tapestry-leader/u1-bot-host-plan.md`). It does not replace Phase A; the U1 plan names
this branch as the one that adds its four routes. The port keeps both:

- Weave files are named `native_bot_host.rs`, `native_bot_rpc.rs` and `native_agent_spawn.rs`,
  because `mesh_bot_host.rs` and `mesh_bot_rpc.rs` are the Tapestry host's.
- Routes: `mesh.bot.start` and `mesh.bot.stop` (Admin), `mesh.bot.list` and `mesh.bot.lookup`
  (Read) beside the Tapestry `mesh.bot.call` (Write). Only these four are node-admin methods;
  `mesh.bot.call` is never served over the node-admin wire.
- The Tapestry bot-proto's standing approvals and these grants are separate stores. Joining them
  is an owner decision.

Hardening added in the port (each has a test that fails without it): scope boundary and `..`
refusal; no truncation and no two-object context in the gate; single-use GO nonces, persisted;
delegations bounded by the grantor's expiry; random defer-id prefix; nonce table that fails
closed; chain record for every signed allow; no bot host without a chain.

Known limits, unchanged by the port: the kernel agent loop answers a `Defer` by refusing the
action, so a GO-class tool call by a native bot is refused, not executed after approval. The
chat-agent effect gate passes no object or path, so a scoped grant denies in that path.

## 10. Owner decisions of 2026-12-21 (0.8.6 hardening, lane 086-botfix)

Four of the five open decisions from the port were settled; this is what each changed.

1. **Same `mesh.bot.` route prefix**: kept. The Tapestry `mesh.bot.call` (Write) and the four
   native routes stay under it; no code change.
2. **`approvers.json` leaves the runtime dir.** A bot or sandboxed agent with file tools can
   reach `<runtime>`, so a key planted there would have been trusted. The file is now
   `approvers.json` in `$WEFTOS_APPROVERS_DIR`, else `<home>/.weftos/approvers/` (the same
   `<home>/.weftos` that holds `user.key`), directory 0700, file 0600. `weaver bot owner-key
   <key> --install` creates both with those modes and merges into an existing file.
   - A file at the new location that is a symlink, writable by group or others, or in a
     directory writable by others, is `Unusable`: no approval verifies (fail closed). A corrupt
     new file is not rescued by an old one.
   - The old `<runtime>/approvers.json` is still read when the new one is absent, so an installed
     node keeps working through the move, but never silently: the loader returns
     `ApproversFile::Legacy` and the daemon and the bot host log a one-time warning naming both
     paths and the fix. The old file is not deleted. When both exist the new one wins and a
     warning says the old one is ignored.
   - Tests that boot a daemon should set `WEFTOS_APPROVERS_DIR` to a temp dir, so they never read
     the real home.
3. **Approvers set, chain off**: signed allows are refused. The broker keeps its record sink
   (`set_approval_recorder`, the chain) as a condition: under `RequireSigned` with no sink every
   `allow` returns an error saying so and the waiter stays pending; `deny` and `cancel` still
   work. The daemon logs an error instead of the old warning. With no approvers (`Open`) nothing
   changed. The bot host already refuses to start without a chain.
4. **`agent` kind native-only, grants and `bot-proto` standing approvals two stores**: unchanged.
