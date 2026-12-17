# Mesh bots Phase A: design note

- **Status**: Implementation note for branch `feat/mesh-bots-phase-a`, 2026-11-06.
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
- Who may grant: an owner key (the approver set), or a bot that itself holds the capability
  and `grant.write`. A bot never grants to itself. Grants and revocations are chained.
- Gate order for a bot principal: `never` list, then grant lookup (none or expired: Deny),
  then class (`go`: Defer naming the object), then the inner gate. The most restrictive answer
  wins, so a grant can only narrow what governance already allows.

## 5. Signed approvals on Defer

- `ApprovalStatement { v, approver_key_id, subject, object, object_digest, decision, issued_at,
  expires_at, nonce }`, signed with Ed25519 over the domain `weftos-mesh-approval-v1\n` plus
  canonical JSON (the same construction as project certificates).
- `subject` is the `defer_id`; `object_digest` is SHA-256 of the conversation, tool and
  argument preview the gate deferred, so an approval for one object is void for another (MB-12).
- `ApproverSet` holds the owner's public keys (`<runtime>/approvers.json`, owner-edited, never
  written by a bot). The broker's `ApproverPolicy::RequireSigned` refuses an `allow` that is
  unsigned, signed by a key outside the set, signed over another subject or object, expired, or
  replayed (nonce seen). The waiter stays pending, so a refused approval never resolves it
  either way. `deny` and `cancel` need no signature: refusing is always safe.
- The default policy stays `Open` (today's behaviour) unless `approvers.json` exists, so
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
