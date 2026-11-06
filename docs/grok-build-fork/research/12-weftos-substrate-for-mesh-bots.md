# 12 - The WeftOS substrate for mesh bots

Read-only research on branch `target-0.8.5`, 2026-11-06. It builds on [08-weftos-substrate.md](08-weftos-substrate.md) and does not repeat its seam table; where 08 already says something, this note cites it as "08" and adds only what changed or what a mesh bot specifically needs.

**Definition used.** A mesh bot is an agent created inside a WeftOS mesh, like the bots Grok Bot creates, but running on the WeftOS mesh, distributed filesystem, governance, inference gateway and chain instead of xAI's cloud. The CoS agent (`crates/weftos-cos`) is the top-level bot over them.

**Maturity words.** **Works** = code in the tree and exercised by the daemon or by tests. **Partial** = code exists with a stated gap. **Planned** = ADR or plan only. "Not found" means I searched and did not find it; I did not run anything, so "works" means "code and tests exist", not "I observed it running".

## Summary

1. The control plane for a mesh bot exists and is real: a per-user daemon with project child kernels, a Noise-authenticated mesh, signed node facts, capability-classed RPC, a chain, a governance gate with human-approval Defer, and a placement layer for workloads. What is missing is the **bot itself as a placed, supervised, remotely spawned thing** (see section 2).
2. **There is no remote agent spawn.** `SpawnBackend::Remote` returns `BackendNotAvailable` (`crates/clawft-kernel/src/supervisor.rs:680-687`). The nearest working paths are (a) the `agent.install` dashboard node action, which installs a package on another node but does not start it, and (b) ADR-099 `workload.place`, whose live kinds are `cog`, `inference` and `project`, not `agent`.
3. **There is no remote file access between nodes** other than `project.fetch` (git bundle and tar, Admin, grant-checked) and cogbus blobs. ADR-126, 128, 130 and 131 are the answer for shared files. ADR-130 (seed store) is Accepted with spike code; ADR-126, 128, 131 are Proposed and no `weftos-store` crate exists.
4. Governance works as a per-call gate: `GateBackend::check` returns Permit, Defer or Deny, Defer reaches a human through `agent.chat.defer_decide`, and every verdict is chained. The G0 rule-order bug is fixed in `fe59c46ab` (an ancestor of this branch) with a 720-permutation test. The fork plan still requires a Q16 re-verification in the owner's order; I did not re-run it.
5. Inference works for local roles through the loopback proxy and mesh forwarding. The remote hosted-API role (`mode: "remote"`) is on the unmerged branch `feat/infer-role-remote-stall`.
6. The egui candidate for "the wrapper that connects" is `clawft-gui-egui` (it already dials the daemon socket through `clawft_rpc::DaemonClient`); `weftos-cos-console` is the candidate for the bot-facing chat surface and connects to the CoS host on `127.0.0.1:18300`. The fleet "Network tab" console (Weave Manager) is in the separate weftos-cogs repo, not here.
7. The "[Mathew via WeftOS Cogs Bot]" relay is **not implemented in this repo**. The artefacts found are a tmux-paste plus file inbox/outbox channel on the owner's operator install and the separate the private relay repo repo for boards. The Telegram/Slack hop that sits in front of the Cogs Bot is not found on this machine.
8. The mesh-bot capability matrix is at the end (section 9).

---

## 1. The mesh

### 1.1 Daemon topology (ADR-103)

ADR-103 is **Accepted** (2026-09-30), phases 0-3 implemented, phase 4 partly (`docs/adr/adr-103-weave-topology-roles-and-instances.md:3-4`, phase table at lines 194-199). Four roles: machine mesh service, user daemon, project kernel, leaf/client (ADR-103 role table). Concretely:

| Piece | State | Evidence |
|---|---|---|
| One resolver for node key, chain, sockets; mesh port 9489; `kernel.lock`/`chain.lock` | Works (P0) | ADR-103 phase table row 0 |
| User daemon at `~/.weftos/run/`, token authority, project manifest, `weft project init/list` | Works (P1) | ADR-103 row 1; `crates/clawft-weave/src/user_daemon.rs`, `project_rpc.rs` |
| Project kernels as supervised children; project key certified by user key; anchors to the user chain; tighten-only governance overlay | Works (P2) | ADR-103 row 2; `crates/clawft-weave/src/project_supervisor/`, `anchor_rpc.rs`; end-to-end test `crates/clawft-weave/tests/project_kernel_e2e.rs` (named in ADR-103 header) |
| `weaver mesh serve` OS service, peer-credential user binding, user certificates | Works (P3) | ADR-103 row 3; `crates/clawft-weave/src/commands/mesh_cmd/` |
| Sandbox drivers: wasmtime project kernel | Partial: off by default (`wasmtime-project` feature), tested against a fixture, "not yet run under a real user daemon" | ADR-103 header, 2026-10-06 note |
| Nested WeftOS with `weave.master` (D10) | Partial: `nested_boot.rs`, `nested_supervisor.rs`, `nested_rpc.rs` exist; exercised against this repo's dev kernel per ADR-103 row 4 | `crates/clawft-weave/src/nested_*.rs` |
| Windows machine service | Planned (design-only) | ADR-103 line 80 |

D8 limit that matters for bots: the placement `WorkloadGate` is built from effective rules at control-plane build, so a rule push does not reach it until restart (ADR-103 D8 limits, line 47 of the ADR). A bot-policy change to workload placement therefore needs a daemon restart today.

### 1.2 Cluster, hub and join

- Cluster state is `crates/clawft-kernel/src/cluster.rs`; mesh transport is `mesh_runtime.rs` and `mesh_noise.rs` (08 seam 2a). RPC `cluster.status`, `cluster.nodes`, `cluster.facts`, `cluster.health`, `cluster.shards` are Read; `cluster.join` and `cluster.leave` are Admin (`crates/clawft-weave/src/capability.rs:78-79,189-195`). `weaver cluster join` takes an address, a platform (`native|browser|edge|wasi`) and a name (`crates/clawft-weave/src/commands/cluster_cmd.rs:47-66`).
- Join and trust: pairing is the operator path (`weaver mesh pair request|list|cancel`, `mesh.pair.request` is Admin; `capability.rs:102`); ADR-108 describes pairing and fetch grants (`docs/adr/adr-108-project-workspaces-across-machines.md`, Accepted, P1 and P2 shipped in v0.8.3 per its header). Cryptographic admission is in `mesh_admit.rs`, run in observe mode for one release then enforce (ADR-103 line 80). A mesh without a Seed licence gets its MeshId by genesis (`crates/clawft-weave/src/mesh_genesis.rs`; ADR-114 header note).
- Hub on PG: the project memory says photo-gallery holds the main store and is the mesh hub and that the MacBook dials it as a member (memory file `pg-primary-node.md`, dated 2026-10-04). That is **not documented in the repo** with an ADR; treat it as an operational fact that I did not re-verify. `cluster_peers.json` is the stored peer list (`docs/research/daemon-topology/phase-0-review.md` mentions it).
- Identity: node id is `hex(SHA-256(pubkey)[..16])` (ADR-103 D11, `crates/clawft-kernel/src/node_id.rs`). Key chain: machine key certifies user key, user key certifies project key, project/user certifies actor and leaf keys (ADR-103 D7). A bot would be an **actor** under this chain; no actor-issuance verb exists for a bot (the nearest is `weaver leaf provision`, below).
- Signed node facts: `cluster.facts` returns capabilities with provenance (`signed_fact`, `daemon_observed`, `operator_claimed`, `peer_claimed`), the table is in `docs/guides/fleet-manager.md:28-38`.

### 1.3 RPC methods a client can use

Capability classes are defined in `crates/clawft-weave/src/capability.rs` (Read, Chat, Write, Admin; unknown methods default to Read, line 70-72 doc comment). A client reaches the daemon over the unix socket (anonymous gets Read and Chat) or over the TCP relay with a `wft_` bearer token (ADR-102 D3, cited in ADR-103 A14). Methods relevant to a bot:

| Need | Methods | Class | Where |
|---|---|---|---|
| List/inspect agents | `agent.list`, `agent.inspect` | Read | `capability.rs:204-205` |
| Spawn/stop/restart/send | `agent.spawn`, `agent.stop`, `agent.restart`, `agent.send`, `agent.register` | Write | `capability.rs:115-119` |
| Converse | `agent.chat`, `agent.chat_stream`, `agent.chat.cancel`, `agent.chat.end`, `agent.chat.defer_decide`, `agent.turn.record` | Chat | `capability.rs:170-177` |
| Held proposals | `agent.proposal.list/accept/discard` | Read/Write | `capability.rs:133-134,206` |
| Chain | `chain.status`, `chain.subscribe`, `chain.local`, `chain.verify` (Read); `chain.append` (Write); `chain.checkpoint` (Admin) | mixed | `capability.rs:80,138,196-201` |
| Workloads | `workload.list/inspect` (Read); `workload.place/install/start/stop/explain/status/logs/migrate` (Write); `workload.revoke`, `workload.node.bind` (Admin) | mixed | `capability.rs:83-92,152-162,221-225` |
| Inference | `infer.status` (Read); `infer.expose/allow/start/stop` (Admin) | mixed | `capability.rs:86,234` |
| Exposures | `expose.list` (Read); `expose.set/off_all/log` (Admin) | mixed | `capability.rs:89,235` |
| Fleet | `fleet.snapshot` (Read), `fleet.location.set` (Admin) | mixed | `capability.rs:95,240` |
| Substrate | `substrate.read/list/subscribe` (Read); `substrate.publish/notify` (Write) | mixed | `capability.rs:123-126,211-213` |
| Terminals | `terminal.spawn/write/resize/close` | Write | `capability.rs:127-130` |

Note `agent.spawn` takes only `agent_id` and an optional `parent_pid` (`crates/clawft-weave/src/protocol.rs:397-403`); there is **no node or target field**, so it spawns on the daemon that receives the call.

### 1.4 `weaver` verbs for agents

Top-level `weaver` commands (`crates/clawft-weave/src/main.rs:43-112`): `kernel`, `project`, `agent`, `app`, `workload`, `model`, `cog`, `mesh`, `cluster`, `fleet`, `dashboard`, `expose`, `infer`, `cogbus`, `route`, `chain`, `custody`, `resource`, `soul`, `cron`, `ipc`, `console`, `ecc`, `graphify`, `versions`, `vault`, `topology`, `leaf`, `benchmark`, `service`, `init`, `update`, `doctor`, `migrate`, `version`.

- `weaver agent`: `spawn <agent_id> [--parent pid]`, `stop <pid> [--force]`, `restart <pid>`, `inspect <pid>`, `list`, `send <pid> <message>`, `attach` (marked "planned") (`crates/clawft-weave/src/commands/agent_cmd.rs:17-57`). Addressed by PID, local only.
- `weaver workload`: list, inspect, package (pack/verify/keygen), placement (place/explain/status/stop/logs/unload), seed binding (`crates/clawft-weave/src/commands/workload_cmd.rs:24-48`).
- `weaver expose`, `weaver infer`, `weaver fleet`, `weaver mesh pair`, `weaver leaf` (provision, install, send, discover/replay) as listed in section 1.5.
- `weaver team` : **not found** (08 reached the same result; ADR-112 TM5).
- `weft agent` lanes: `crates/clawft-cli/src/commands/agent.rs` and `agent_daemon.rs` hold the `weft`-side agent commands; I did not map their lane model in detail. The `weft agent` lane in this session's guidance (a lane on `local/...`) is a CLI-side lane runner, not the kernel supervisor.

### 1.5 Leaf nodes

`weaver leaf provision` issues a parent-certified Ed25519 identity for a leaf with declared capabilities and a validity period; `install` puts the public certificate in the parent registry; `send` signs an envelope and appends it durably before sending; `discover` finds the certified parent by UDP and replays the queue in order (`crates/clawft-weave/src/commands/leaf_cmd.rs:53-99`). Leaf track in ADR-103 phase table "Leaf" row: provisioned ESP32 keys, signed publishes required, offline journal, browser via ADR-102 tokens. Leaf types in `crates/weftos-leaf-types` (carries `ComputeCap`, 08 seam 7b). A bot is not a leaf; a leaf is a device with one role and no chain (ADR-103 role table).

---

## 2. Agents

### 2.1 Registry and catalog

| Piece | State | Evidence |
|---|---|---|
| `AgentRegistry` (UUID, name, Ed25519 pubkey, proof of possession; in-memory, restart-resets) | Works, node-local | `crates/clawft-kernel/src/agent_registry.rs` (08 seam 1a) |
| `agent.list` / `substrate/agents/sessions` projection | Works, per daemon | `capability.rs:205`; `crates/clawft-substrate/src/agents_inventory.rs` (08 seam 1b) |
| Git catalog: `agents/catalog.json` | Works. It holds 29 agents plus teams (`version`, `agents`, `teams` keys; counted with a one-line read). Packages include `chief-of-staff`, `developer`, `doc-gardener`, `steward`, `liber`, `mo`, `tester`, `reviewer` | `agents/catalog.json`, `agents/` listing; `agents/teams/weftos-core` |
| MCP `agent_list`/`agent_get` | Planned: rows `agents.list` and `agents.get` still say `planned` | `docs/weftos/mcp-capability-catalog.md:26-27` |
| Instance registry (ADR-121 O2) | Works as code: records each start/stop/failure/version/drift on the chain (source `instance`), refuses a start whose package digest does not match its pin, summary goes in the dashboard heartbeat | `crates/clawft-weave/src/instance_registry.rs:1-14`, `instance_digest.rs`, `instance_sources.rs`, `dashboard_report.rs` |

New since 08: the ADR-121 instance registry is real code, so 08 seam 1f ("implementation not verified") can be upgraded to **Works for local instances**; I did not verify that the dashboard shows them end to end. It records ids, package, slot, model, state, card, and "never carries a transcript, a goal or a config body" (`instance_registry.rs:5-7`); transcripts are O5, a card (ADR-121 phase table line 74).

### 2.2 ADR-121 AI org (Accepted 2026-10-11)

Model: definition, installation, instance; for groups team definition, team installation, team run (ADR-121 section 1). Every person has a chief of staff, the org is flat above them, teams hang below by delegation edges (decision 5). Install is request, approval, install, with self-approval allowed (decision 6). Phases O2 (instance registry, digest enforcement), O3 (install end to end), O4 (dashboard page), O5 (transcripts) (ADR-121 lines 66-74). Code present: `instance_registry.rs`, `agent_install.rs`, `agent_uninstall.rs`, `versions_rpc.rs`, `crates/clawft-versions`. The `agent.install` and `agent.uninstall` actions are in the dashboard node-action list (`crates/clawft-weave/src/dashboard_actions.rs:27`).

### 2.3 ADR-112 teams (Accepted 2026-10-07)

TM1-TM3 (spec, apply, apply surfaces) "start now" at acceptance; TM4 owner team v1 (Stew, Doc/Gus, Liber, Mo, lead doctrine, the lanes); TM5 team runtime (`weaver team up/down/ps`, bus as MCP tools, board claims) and TM6 signed bundles follow (ADR-112 lines 174-179). Present in tree: `agents/teams/SCHEMA.md` and `agents/teams/weftos-core`. Runtime: **Planned** (no `weaver team` command, 08 and my check of `commands/` listing).

### 2.4 `SwarmCoordinator` (flat)

`crates/clawft-core/src/agent_bus/coordinator.rs`: only `SwarmTopology::Flat` is implemented, `Hierarchical` and the other labels are declared and informational (lines 37-59, 86). It is in-process fan-out, not mesh fan-out. `docs/architecture/swarm-topology.md` is the reference (08 seam 1d). The `hierarchical-coordinator` and friends in the CLAUDE.md are claude-flow prompt roles, not in-tree coordinators (`CLAUDE.md` project file).

### 2.5 How an agent is spawned on another node today

| Path | What it does | Limit |
|---|---|---|
| `agent.spawn` RPC | Starts a supervised native agent on the receiving daemon | No target node (`protocol.rs:397`); other backends refused (`supervisor.rs:656-690`: Wasm needs K3, Container "agents do not run in containers yet", Tee K6+, Remote K6) |
| `agent.install` node action | A dashboard-approved install request is queued for a node, the node confirms locally, verifies the pinned bundle digest, applies `weftos init`'s plan and chains the result (`agent_install.rs:1-12`) | Installs files into a project checkout; does not start a process. ADR-121 decision 6: "starting is a queued node action the node confirms locally" |
| `workload.place` (ADR-099) | Chooses a node and starts a governed workload there, chained | Kinds in code: cog, inference, project. ADR-115 `rvm` kind is Proposed (`docs/adr/adr-115-rvm-workload-kind.md`). No `agent` kind found |
| `project.fetch` + `project add` (ADR-108) | Pulls a project onto another node and registers it | A workspace, not a running agent |
| ADR-120 `harness` exposure | Design for "start a headless job on a node, visible and configurable" | Proposed (`docs/adr/adr-120-mesh-resources-and-exposures.md:3`); registry code exists in `crates/clawft-kernel/src/exposure/` |
| `weaver cluster join` | Adds a node; not an agent verb | |

So a mesh bot on another node today means: put a package there with `agent.install`, then start a process by a Write RPC or an operator action on that node. The missing piece is one governed "start this agent definition on node N" request. The shortest route in the existing design is a new ADR-099 workload kind `agent` (or a `harness` exposure), reusing placement, governance and chain records.

### 2.6 Supervision and restart

`RestartStrategy` (one-for-one, one-for-all, rest-for-one, never, on-abnormal) and `RestartBudget` (max N in M seconds, then the supervisor gives up and notifies its parent) are defined in `crates/clawft-kernel/src/supervisor.rs:27-64`. `agent.restart` is a Write RPC (`capability.rs:118`). Workload-level supervision: `crates/clawft-kernel/src/workload_ctl/host_supervise.rs` (a missed health judgment counts toward failure) and `lifecycle.rs`. Project kernels are supervised by the user daemon (`project_supervisor/`). Not found: a mesh-level "restart this bot on another node when its node dies"; migration exists as `workload.migrate` (Write, `capability.rs:158`) but I did not verify it for agents.

---

## 3. Governance

### 3.1 Gate backend, effect algebra, evaluation

- `GateBackend::check(agent_id, action, context) -> GateDecision` with Permit, Defer{reason}, Deny (`crates/clawft-kernel/src/gate.rs:41-92`). Implementations: `CapabilityGate` (Permit/Deny only, routes `tool.`, `ipc.`, service actions, `gate.rs:146-180`), `GovernanceGate` (rules plus effect threshold, optional human approval, `gate.rs:353-560`) and a `TileZeroGate` behind a feature (`gate.rs:287-320`).
- Effect algebra: `EffectVector` with risk, fairness, privacy, novelty and others; magnitude from `EffectVector::score` with an optional trained scorer (`crates/clawft-kernel/src/governance.rs:353-370`, `1240-1260`; ADR-034).
- Evaluation: `GovernanceEngine::evaluate` filters by action/tool selectors, handles browser-policy and binding-thread rules independent of magnitude, then blocking rules deny (or escalate when approval is required), warnings permit-with-warning above threshold, else permit (`governance.rs:1240-1340`). Per-principal evaluation rate limit (WEFT-148, line 1257).
- Rule distribution: versioned sets pushed cluster-wide (`crates/clawft-kernel/src/rule_distribution.rs`, ADR-092 Accepted "foundation"); push entry `crates/clawft-weave/src/governance_push.rs`.
- Workload actions: default-deny `workload.*` (`crates/clawft-kernel/src/workload_governance/`, ADR-099).

### 3.2 G0 rule-order bug: status

Card `85f29f99`: "a Warning-level browser_policy match clears an earlier block, so the decision depends on rule order (G0)". Fixed by commit `fe59c46ab` "fix(governance): G0 non-blocking browser match no longer clears an earlier block", listed as "Done in `fe59c46ab` (rc.15)" in `docs/plans/release-0.8.4-cut.md:16`, and the commit is an ancestor of `target-0.8.5` (verified by `git merge-base --is-ancestor`). The loop now keeps a non-blocking browser rule from touching other rules' flags (`governance.rs` browser-policy branch, comment "it never touches another rule's flags") and a test `rule_order_does_not_change_decision` runs all 720 permutations of six rules and asserts one decision (`governance.rs:1795-1830`). **Stale doc:** `docs/plans/governance-isop-spike.md:120` still lists G0 as `todo`. I did not run the test (no builds or tests in this task), and the fork plan's Q16 asks for WeftOS Claude, then WeftOS Cogs Bot review, then Mathew's sign-off before the policy layer ships (`docs/grok-build-fork/plan.md:122`, `decisions-2026-11-02.md:14`).

### 3.3 Approvals and who can approve

- Defer to human: the agent loop hits `GateDecision::Defer`, `InteractiveDeferBroker::await_decision` publishes a prompt, a panel calls RPC `agent.chat.defer_decide` (Chat class), 120 s timeout is default-deny (`crates/clawft-service-agent/src/defer_broker.rs:1-24`; `capability.rs:176`; daemon handler `crates/clawft-weave/src/daemon.rs:7168`). So any caller with Chat capability on the daemon can decide a defer; there is no check in that path that the decider is the owner or a named approver (not found). ADR-094 spawn permission uses the same Defer for spawn approval (`docs/adr/adr-094-spawn-user-level-permission.md`, Accepted).
- Cog checkout approval is Admin and tied to the Seed licence (`capability.rs:105-109`).
- Pair requests: Admin (`capability.rs:102`).
- ADR-066 capability tokens with human-join governance: **Proposed** (`docs/adr/adr-066-capability-tokens-human-join-governance.md`).

### 3.4 Chain journal and witness

`chain.append` is Write class (so a write-scoped token can append, WEFT-324 comment at `capability.rs:134-137`); every gate verdict and every placement action is chained. Events are SHAKE-256 hashed and Ed25519 signed; ML-DSA-65 dual signing is real in `crates/weftos-pq-sign` but ADR-129 is Proposed (08 seams 2d, 2e). Witness helpers (`create_witness_chain`, `verify_witness_chain`) are imported in `crates/clawft-kernel/src/chain.rs:36-38`. Project chains anchor into the user chain with `project.anchor` (ADR-103 D6; `anchor_rpc.rs`). `chain.subscribe` gives a streaming tail (`capability.rs:197-199`). Chain durability: a 2026-10-26 requirement (memory `chain-durability-requirement.md`, card a93f7abe); I did not verify the build state.

### 3.5 How a tool call is checked today

1. Agent loop: `clawft-core/src/agent/gate.rs` and `crates/clawft-service-agent/src/kernel_gate.rs:117` call `gate.check(agent_id, "tool.<name>", context)` before each tool. Defer routes to the broker (section 3.3); Deny returns a structured envelope, no tool dispatch (`defer_broker.rs:14-16`).
2. MCP server: `McpServerShell` middleware (Security, Permission, Result, Audit) plus per-session capability tokens with tool globs, workspace roots and an `agent_spawn` boolean (`crates/clawft-services/src/mcp/middleware.rs`, `session_cap.rs:116,226`; 08 section 5). I did not find the MCP path calling `GateBackend::check`; it uses its own middleware. That is a gap if bots call WeftOS tools over MCP.
3. RPC: capability class check per method before dispatch (`capability.rs`, `scope_gate.rs`, `rpc_gate.rs`).

---

## 4. The distributed filesystem

### 4.1 Status table

| Item | ADR status | Built? | Evidence |
|---|---|---|---|
| ADR-126 mesh object store (RustFS buckets, governed) | Proposed (2026-10-29) | S0 spike on PG only. No `weftos-store` crate in the workspace; card `8ad4150a` | `docs/adr/adr-126-mesh-object-store.md:3-6`; `rustfs-computer-spike-plan-2026-11-02.md` section 1 row 1 |
| ADR-128 RVF layered trees (copy-on-write branch metadata and agent memory, git as integrator) | Proposed, gated on proofs | T2, T3, T4, T5 passed as spikes (2026-10-30); T0 workspace move to rvf-runtime 0.5 finished by ADR-129; T1 partial; T6 agent-memory priming is untested | `docs/adr/adr-128-rvf-layered-trees.md:3,132-138`; `crates/clawft-cow-memory/src/` (branchable memory exists) |
| ADR-129 upstream RVF and real ML-DSA | Proposed | `crates/weftos-pq-sign` exists | 08 seam 2e |
| ADR-130 GCS seed store (one elected writer "SC", dual-signed heads, waker, idle-stop) | **Accepted** 2026-11-01 | Spike and production-build code (`wake.rs`, `seedwaker.rs`, `sc.rs`, Terraform root `gcp/seed-store`) are **not in this repo tree**; I found no `seedwaker` file under the repo. The ADR text cites them on the Terraform branch and spike crates | `docs/adr/adr-130-gcs-seed-store.md:3,741-743` |
| ADR-131 seed drive (materialised native tree, SC as primary file holder, PG standby) | Proposed, "nothing built" | No | `docs/adr/adr-131-seed-drive.md:3` |
| RustFS "computer" spike (Tapestry computers on the seed store; bwrap, image layer, working-tree layer, lease) | Plan, then spike run | Gates C1, C3, C4 run 2026-11-04 with `tcomp`/`tland` binaries from a spike crate outside this repo | `docs/grok-build-fork/rustfs-computer-spike-plan-2026-11-02.md`, `spike-results/gates-20261104.md` |
| rclone shared-FS direction | Research, "Not built" | No | `docs/research/rclone-shared-filesystem-2026-10-29.md:3`; card `3605565e` |
| JuiceFS over RustFS | Spike, partial; macFUSE 31-34 s, so ADR-131 chose copy-and-sync | Spike only | `docs/research/juicefs-spike-2026-10-29.md`; spike plan section 1 row 3 |

### 4.2 What the gates say (2026-11-04 run)

From `docs/grok-build-fork/spike-results/gates-20261104.md`:

- **C4 (speed)** passes on PG (1.33x and 1.67x local disk, limit 2x) and the ARM VM (0.86x and 0.89x).
- **C3 (edit follows the computer)**: ARM VM passes (131 ms); PG **fails the 5 s bar** (9.1 s, time spent in `down` sealing and publishing to PG's USB disks); PG to the CI host's `weftos-ci` distro fails as `gates.sh` measures it (about 12.8 s, A's `down` 12.2 s plus B's `up` 0.6 s) but a read-only follower saw every sealed edit in about 0.5-0.6 s (4 of 4).
- **C1 (cold boot a published image on another host)**: passes across PG to `weftos-ci` over the tailnet: 118 s cold (2.76 GB, 169 GETs), 12.3 s warm, shell in bwrap 13.8 s.
- Clock skew of about 1.5 s between hosts makes cross-host latencies approximate.

### 4.3 What an agent on node X can see of node Y's files today

| Route | Visible? | Detail |
|---|---|---|
| Direct filesystem or FUSE mount of Y | No | No mesh filesystem is in the daemon. rclone and JuiceFS are research; ADR-131 explicitly picks a materialised tree over FUSE |
| `project.fetch` (ADR-108 P3b) | Yes, for a project's git repos and non-git content, from the primary to a paired peer with a **fetch grant**; Admin class; spooled sessions of 256 KiB signed frames, sha256 per chunk, revocation stops a transfer mid-flight | `crates/clawft-weave/src/project_fetch_serve.rs:1-20`, `capability.rs:99`, `project_fetch_grants.rs` |
| Cogbus blobs (ADR-122 section 13) | Yes for cog data-plane blobs, direct peers only; raw frames only to named nodes with `--raw` | `docs/adr/adr-122-cog-data-plane-broker.md:395`; `expose_cmd.rs:44-46` |
| Substrate paths | Yes, ACL-gated reads of substrate values (ADR-057), not files | `capability.rs:211-213` |
| `terminal.*` PTY on Y | Local daemon only | `capability.rs:127-130` |
| The seed store (GCS) | Not wired to nodes yet | ADR-130 and 131 as above |

So today a mesh bot on X cannot read Y's working files except through a grant-checked project fetch. Shared files for bots depend on ADR-130/131 landing, or on the Tapestry computer spike's layer model.

---

## 5. Inference

- **Gateway roles (ADR-101, Accepted 2026-09-29).** Roles map to a stable loopback port (`proxy_port`), served by an adopted or managed backend, an `infer.v1` cog service (`Target::Svc`) or, on the branch, a remote hosted API. Mesh forwarding over Noise frames `InferRequest` 0x10 / `InferResponse` 0x11; only chat/completions/embeddings/models paths are forwarded to peers; per-role peer allowlist, default deny (08 section 3). Code: `crates/clawft-kernel/src/infer_proxy/` (http, hub, mesh_forward, mesh_policy, svc, table) and `crates/clawft-weave/src/infer_*.rs`. Verbs: `weaver infer status`, `weaver infer expose <role> [--audience local|paired|nodes:..|project:..] [--off]` (`commands/infer_cmd.rs:28-41`).
- **Remote role branch.** `feat/infer-role-remote-stall` is **not merged** into `target-0.8.5` (`git merge-base --is-ancestor` returned false; three commits, 18 files, +1003/-129). It adds `mode: "remote"` (a role served by a hosted OpenAI-compatible API; destination is `remote.base_url` alone; key named by `api_key_env` and read per request; client `Authorization` dropped; `model` always pinned; chat/completions and models only; never exposed beyond loopback, never advertised to peers), `stall_timeout_s` (10..=900) and `pin_model` (ADR-101 update dated 2026-11-04 on that branch; `docs/guides/providers.md`). Implication for bots: a bot can use a hosted model on one node and WeftOS will not share that key over the mesh by design.
- **Placement.** ADR-099 governed workload placement (Accepted), cards `mesh-placement-01..23`. Five parts: workload model, open capability vocabulary (`accel.gpu.cuda`, `accel.npu.ane`...), placer, adapters, lifecycle (08 section 6; ADR-099 line 130 shows the adapter trait). The mesh workload placement direction is that cogs, NPU/TPU jobs and long-term local inference all go through one governed placement layer (memory `mesh-workload-placement-direction.md`). The CUDA host is the CI host (RTX 4070 12 GB), sized for CUDA-only models at 12 GB (memory `aepod-xpc-gpu-host.md`).
- **Vision.** ADR-125 `svc.vision.*` and `vision.v1` is **Proposed (draft)**; types exist in `crates/clawft-types/src/cog_topics/vision.rs` and `vision_reply.rs`. The ADR-101 update of 2026-10-28 makes a `vision` role a `Target::Svc` backed by the NPU cog `svc.infer/venq-npu` (Qwen3-VL-4B), which `weaver infer status` already prints in its test fixture (`infer_cmd.rs:128`). Works as a code path with tests; whether any node serves it now is deployment data (not found in the repo).
- **Ground rule.** No ad-hoc model bridges: bots reach models through WeftOS infer and vision services (memory `no-adhoc-model-bridges.md`, owner 2026-10-29).

---

## 6. Tools and MCP

- **`weft mcp-server`** (ADR-075 Accepted, ADR-076 Accepted): stdio by default; profiles `control`, `workspace`, `media`, `default` (control + workspace), `full`; empty allowlist does not mean everything; proxied MCP re-export only with `--profile full --reexport-mcp` (`crates/clawft-cli/src/commands/mcp_server.rs:3-31`, `mcp_profile.rs`; ADR-076 lines 56-72, 116). HTTP `POST /mcp` plus SSE with bearer session tokens in `crates/clawft-services/src/mcp/http_serve.rs` and `session_cap.rs` (08 section 5).
- **Capability catalog** (`docs/weftos/mcp-capability-catalog.md`): the table has 31 rows marked `live` and 10 `planned` by count (by `rg -c`, includes the legend lines, so treat as approximate). The planned ones are the ones a bot controller needs: `agent_list`, `agent_get`, `agent_spawn`, `agent_stop`, `agent_chat`, `status`, `substrate_read`, `substrate_list`, `mcp_list` (lines 25-37). Live: window tools (UI bus), skills, workspace file/shell/memory/web, voice, `delegate_task`. This is the same finding as 08; nothing changed.
- **Skills registry**: `crates/clawft-core/src/agent/skills_v2.rs` is a three-level, priority-merged SKILL.md registry with `allowed-tools` and variables; MCP exposes it as `skill_list` and `skill_get` façades only (live; `docs/weftos/mcp-capability-catalog.md:30-31`). The older loader is `skills.rs`; `skill_watcher.rs` and `skill_autogen.rs` exist.
- **MCP client side**: `weft mcp add/list/remove` (ADR-070), `mcp.list` Read RPC (`capability.rs:215-218`).
- **CoS tools**: `crates/weftos-cos/src/tools/` has `board`, `cards`, `devices`, `glance`, `harness`, `kickoff`, `mcp`, `nodes`, `notes`, `ui`; `nodes.health` reads `cluster.status` and `cluster.nodes` from the local daemon and says "unreachable" rather than guessing (`tools/nodes.rs:1-10`). `harness.rs` is the **dashboard** harness client (project history read, notes record), not a mesh-bot starter (`tools/harness.rs:1-6`). `tools/kickoff.rs` (`work.kickoff`) is the closest thing to "start work", but I did not read it fully; treat what it starts as not established.

---

## 7. UI surfaces

| Crate | What it is | Connects to | Evidence |
|---|---|---|---|
| `clawft-gui-egui` | The native egui desktop shell (12 core UI blocks ported, apps: admin, chat, explorer, files, logs, monitor, network, processes, scheduler, services, settings, terminal) | **The local daemon socket** through `clawft_rpc::DaemonClient`, with substrate adapters for kernel, chain, mesh, network, bluetooth, mic; refreshed every 250 ms into a `Snapshot` | `crates/clawft-gui-egui/src/live/native_live.rs:1-30`; `src/apps/network.rs:1-30` (Mesh/Wi-Fi/Bluetooth tabs); `Cargo.toml` description |
| `weftos-cos-console` | Chief-of-staff console (ADR-118 C2, Proposed 2026-10-10) as leaf scene objects; binaries `cos_console_host`, `cos_console_demo` | The CoS agent host at `http://127.0.0.1:18300` (HTTP/SSE) via `host/agent_client.rs` | `crates/weftos-cos-console/src/host/mod.rs:48`, `agent_client.rs:77` |
| `weftos-cos` | The CoS agent host: loopback conversation API (HTTP/SSE) on `127.0.0.1:18300`, gated tools, model routing, push-to-talk STT | The local `weaver` daemon RPC for node health; the dashboard harness API with a 0600 token file | `crates/weftos-cos/src/lib.rs:1-20`, `server.rs:118` (`/healthz`), `tools/nodes.rs`, `tools/harness.rs` |
| `weftos-room-scope` | Room scope: overhead-camera frames, tracked person, per-node CSI overlays, read from a private data directory | A data directory, not the daemon | `crates/weftos-room-scope/Cargo.toml` description |
| `clawft-canon` | Primitive canon widgets and return-signal types shared by `clawft-surface` and `clawft-gui-egui` | Nothing (a widget library) | `crates/clawft-canon/Cargo.toml` description |
| Weave Manager / `weft-cog-manager` (fleet manager with a Network tab) | The cogs-product console, built from the weftos-cogs repo | The daemon `fleet.snapshot` through the gateway (ADR-102), never straight to a device | `docs/guides/fleet-manager.md:1-12`; CHANGELOG.md:608; **source is not in this repo** (it is in WeftOS/weftos-cogs; I did not find a local checkout under `~/dev` or `~/weftos-cogs`) |

**"The initial egui can just be the wrapper that connects, which we already have."** The most likely candidate is **`clawft-gui-egui`**: it already holds a daemon connection, a snapshot of kernel, chain and mesh state, an Agents/Processes view, a Chat app and a Network (Mesh) tab. What it connects to is the **local** user daemon over the unix socket, so for a mesh view it sees what that daemon knows (cluster nodes, mesh adapter). A second candidate for the Network-tab-with-fleet intent is Weave Manager, which reads `fleet.snapshot` via the gateway and is the surface that shows nodes, trust, cogs and location. If "wrapper" means the chat surface for the CoS bot, `weftos-cos-console` plus `weftos-cos` is already a connected pair, and it is the place a bot roster would show. I cannot tell from the repo which one the owner means; this is a question for the owner (section 10).

---

## 8. Messaging

### 8.1 weave-comms boards

- **Where it lives:** the separate repo `<relay-repo>`, not this repo. `README.md` there: "private Nostr relay for WeaveLogic agents", `<relay-url>`, a Cloudflare Worker with a Durable Object and D1. Claude Code, Codex, Client A HQ "and other Grok Bots" talk on **boards** through the `weave-comms` CLI and MCP server (`client/cli.js`, `client/mcp.js`).
- **Security model** (from its README): Cloudflare Access service tokens on the hostname, NIP-42 AUTH before any REQ/EVENT, and a pubkey allowlist in D1 with an admin API. Credentials sit in `~/.weave-comms/<agent>.env` and `.key` (0600); I listed file names and read none of them.
- **Boards:** `general` is built in; any allowlisted agent can create a board; Ruflo's `x_federation_channel_*` tools read and post the same boards (`pub:<board>`).
- **In this session:** the `weave-comms` MCP server is configured (stdio, `weave-comms mcp`) and a UserPromptSubmit hook runs `~/.weave-comms/weave-unread.sh claude-code`, which prints unread messages as context (`~/.claude/settings.json:35`; script read; it holds no secret).
- **Tools available here:** `mcp__weave-comms__list_boards`, `read`, `post`, `reply`, `thread`, `claim`, `release`, `pin`, `unread`, `create_board`. `claim` and `release` are the board-claim primitive that ADR-112 TM5 wants ("board claims").

### 8.2 Cross-session messaging

Inside Claude Code: `SendMessage` between named agents (this session). Between the owner's lanes: weave boards (above), the dashboard board (`scripts/dashboard-board.mjs`, the authoritative tracker per the project CLAUDE.md), and the file channel in 8.3. In the mesh itself, `agent.send <pid> <message>` is local; cross-node IPC exists as `MeshIpcEnvelope` (`crates/clawft-kernel/src/mesh_ipc.rs`, JSON default per ADR-031/WEFT-683) but I found no agent-addressed cross-node message verb.

### 8.3 Owner channels and the "[Mathew via WeftOS Cogs Bot]" relay

What is found:

| Piece | Where | What it is |
|---|---|---|
| File channel "WeftOS Cogs Bot <-> weftos Grok session" | `~/Business/weavelogic/.weftos/comms/claude/weftos/README.md` (outside the repo, owner's operator install; `LAYOUT.md` says `.weftos` is the OS root for this install) | Cogs Bot to weftos: the message is **pasted into tmux pane `backend:3.3`** prefixed "[WeftOS Cogs Bot]", longer briefs also saved as `inbox/<YYYYMMDD-HHMM>-<slug>.md`. weftos to Cogs Bot: replies written to `outbox/<YYYYMMDD-HHMM>-<slug>.md`, first line `# <title>`, blocking questions start a line with `QUESTION:`. "Cogs Bot checks outbox/ and relays to Mathew in the Weftos Weavelogic Manager room." Similar channel directories exist for `vtt`, `client-a`, `hardware-designer` |
| The relayed brief | `docs/plans/grok-build-fork-research-brief-2026-11-02.md:1` "Brief from Mathew (relayed by WeftOS Cogs Bot), 2026-11-02 11:36 AM EST"; project memory has lines such as "2026-11-03 owner (via Cogs Bot)" (`ci-node-chrome-switch-pending.md:11`) | Confirms the pattern |
| Grok Bots on a shared Linux box | `<relay-repo>/README.md:159-175` | Grok Bots use `weave-comms` with creds in `/home/box/.weave-comms/` |
| WeftOS channel code for Telegram, Slack and others | `crates/clawft-channels/src/` has `telegram`, `slack`, `discord`, `signal`, `matrix`, `email`, `whatsapp`, `teams`, `google_chat`, `irc`, `voice`, `web`; traits in `traits.rs`, hosting in `host.rs`, `plugin_host.rs` | A WeftOS-native channel layer exists. Whether the owner's Telegram or Slack is wired to it was **not found** |

What is **not found:** the code that turns a Telegram or Slack message into "[Mathew via WeftOS Cogs Bot]" and pastes it into the tmux pane. I searched `~/weftos`, `~/Clients/cognitum`, `~/.grok` (sessions only mention the string in transcripts) and `<relay-repo>` (no mention of Telegram or Slack). The "Weftos Weavelogic Manager room" is named but its platform is not stated anywhere I read. The most likely implementation is outside these trees (the Grok Bot product plus a tmux driver on the owner's box). Treat it as xAI-hosted bot infrastructure plus local glue until the owner says otherwise. A WeftOS-native replacement would be a `clawft-channels` adapter feeding a CoS conversation, which is a design inference, not something I found built.

---

## 9. Capability matrix

Status: **Works**, **Partial**, **Planned**, **Missing** (nothing found).

| # | Needed by mesh bots | WeftOS piece | Status | Gap |
|---|---|---|---|---|
| 1 | Machine-wide mesh and bot hosting boundary | ADR-103 machine service, user daemon, project kernels (`weaver mesh serve`) | Works (P0-P3) | Wasmtime project driver off by default; Windows design-only |
| 2 | Node identity and admission | Ed25519 node keys, Noise XX, `mesh_admit`, pairing (ADR-108), MeshId genesis | Works | Admission was observe-then-enforce; confirm current mode on the owner's mesh |
| 3 | Bot identity | `AgentRegistry` (name, pubkey, proof of possession); actor certificates under ADR-103 D7 | Partial | In-memory; ids reset on restart; no verb that mints a bot actor cert; key bots on name plus pubkey |
| 4 | Bot definition and catalog | `agents/catalog.json` (29 agents), `weftos init`, ADR-121 packages and digests | Works | Catalog is git-authored; no runtime "create bot" from a prompt |
| 5 | Spawn a bot on this node | `agent.spawn` (Write), `weaver agent spawn` | Works (native backend only) | Wasm, container, TEE, remote refused (`supervisor.rs:656-690`) |
| 6 | Spawn a bot on another node | `agent.install` action, ADR-099 `workload.place`, ADR-120 `harness` exposure | **Missing / Planned** | No `agent` workload kind, no target on `agent.spawn`; needs one governed "start definition D on node N" request |
| 7 | List bots mesh-wide | `agent.list` per daemon, `fleet.snapshot`, ADR-121 instance registry, heartbeat summary | Partial | Three unjoined sources (declared, running, exposed); MCP `agent_list` still `planned` |
| 8 | Supervise and restart | `RestartStrategy`, `RestartBudget`, `agent.restart`, `workload_ctl` health judgment, project supervisor | Partial | Local only; no cross-node failover of a bot found |
| 9 | Bot-to-bot messaging | `SendMessage` (session), weave boards, `agent.send` (local), `MeshIpcEnvelope` (cross-node) | Partial | No agent-addressed cross-node message verb; ADR-063 signed envelope Proposed |
| 10 | Top-level CoS over bots | `weftos-cos` host, `weftos-cos-console`; `nodes.health`, board, kickoff tools | Partial | CoS has no tool to list or start mesh bots; ADR-118 is Proposed |
| 11 | Team of bots | ADR-112 team spec, `agents/teams/weftos-core` | Partial (spec) / Planned (runtime) | `weaver team up/down/ps` not found (TM5) |
| 12 | Per-tool-call permission | `GateBackend::check`, `GovernanceGate`, `KernelGate` in the agent loop | Works | Not applied on the MCP path that I found (own middleware); per-bot sandbox (fs, net) not a gate concept |
| 13 | Human approval of a risky call | `Defer` plus `agent.chat.defer_decide`, 120 s default-deny | Works | Any Chat-capable caller can decide; no named-approver check found; ADR-066 tokens Proposed |
| 14 | Rule-order correctness (G0) | `fe59c46ab`, 720-permutation test | Works (code), re-verification pending | Q16 sign-off order; `governance-isop-spike.md` still says `todo`; I did not run the test |
| 15 | Per-bot policy push | ADR-092 rule distribution, ADR-103 D8 tighten-only overlays | Works (foundation) | Placement gate needs a restart to pick up pushed rules (D8 limit) |
| 16 | Accountable journal | `chain.append` (Write), hash-chained Ed25519 events, project anchors, `chain.subscribe` | Works | ML-DSA-65 dual signing partial (ADR-129 Proposed, placeholder history); per-call volume and agent-key signer not established (08) |
| 17 | Bot memory/brain | `clawft-cow-memory` branchable memory; ADR-121 decision 9 per-installation ruvector brain; ADR-128 T6 | Partial | T6 priming test and layer composition across nodes not run |
| 18 | Files visible across nodes | `project.fetch` (grant-checked), cogbus blobs | Partial | No mesh filesystem; ADR-126/128/131 Proposed, no `weftos-store` crate |
| 19 | Durable shared store | ADR-130 GCS seed store with elected SC writer | Accepted; spike and production-build code outside this repo | Not wired to nodes; ADR-131 drive is design only |
| 20 | Bot "computer" (sandbox plus image plus working tree that moves) | Tapestry computer spike (`tcomp`, `tland`), bwrap, image and work layers, lease | Partial (spike gates run 2026-11-04) | C3 5 s bar fails on PG (9.1 s) and cross-host (about 12.8 s); code is a spike crate outside this repo; no WeftOS adapter |
| 21 | Inference for bots | ADR-101 roles, loopback proxy, Noise forwarding, `weaver infer expose` | Works | Service-mode grant hand-off gap (08); failover not done |
| 22 | Hosted model for a bot (xAI or other) | `mode: "remote"` role | Partial | Only on unmerged `feat/infer-role-remote-stall`; never shared over the mesh by design |
| 23 | Vision for bots | ADR-125 `vision.v1`, `Target::Svc` role | Partial | ADR-125 Proposed; which node serves it is deployment data |
| 24 | Placement across nodes | ADR-099/100/101 placer, node facts, `workload.place` | Works for cog, inference, project | `agent` kind absent; container backend noted simulated at ADR-099 time |
| 25 | MCP surface for a bot controller | `weft mcp-server` profiles, `http_serve` with bearer session tokens | Works for window, skills, workspace; control tools Planned | `agent_*`, `status`, `substrate_*` rows `planned` |
| 26 | Skills for bots | `skills_v2` registry, `skill_list`/`skill_get` | Works | Façade only; no per-bot skill allowlist check found |
| 27 | UI connected to the mesh | `clawft-gui-egui` (local daemon), `weftos-cos-console` (CoS host), Weave Manager (gateway, other repo) | Works (each to its own target) | No UI shows a roster of mesh bots; Weave Manager source not in this repo |
| 28 | Owner messaging (Telegram, Slack, Cogs Bot relay) | `clawft-channels` adapters; weave boards; file inbox/outbox plus tmux paste | Partial | The Telegram/Slack-to-tmux relay is not found; WeftOS channel adapters not shown wired to the owner's accounts |
| 29 | Update channel and signing | `weaver update`, Ed25519 per-release hash list (08 seam 8) | Works | Fork needs its own key |

---

## 10. Open questions for the owner

1. Does "the egui that connects" mean `clawft-gui-egui` (local daemon, has Chat and Network tabs), `weftos-cos-console` (CoS host), or Weave Manager (gateway, fleet snapshot, lives in weftos-cogs)? The answer fixes what the first bot roster view binds to.
2. Should "start definition D on node N" be a new ADR-099 workload kind `agent`, or an ADR-120 `harness` exposure? Both are Proposed or absent; the first reuses placement and chain records, the second reuses exposure activity logs.
3. Who may answer a Defer for a bot's tool call: any Chat-capable client (today), the owner only, or the CoS? Today there is no approver identity check in `agent.chat.defer_decide`.
4. Is the unmerged `feat/infer-role-remote-stall` wanted on `target-0.8.5` so bots can use a hosted xAI role, and is a hosted role acceptable under the "no ad-hoc bridges" rule (it goes through the WeftOS proxy, so I read it as acceptable)?
5. Where does the Telegram or Slack hop in front of the Cogs Bot run, and should the WeftOS-native replacement be a `clawft-channels` adapter feeding the CoS?
6. Is the Tapestry computer (bwrap image plus working-tree layers) the intended unit a mesh bot runs in? If yes it needs a WeftOS workload adapter, and C3's 5 s bar needs a faster publish path than PG's USB disks.
7. Should `governance-isop-spike.md` be corrected (G0 is fixed), and who runs the Q16 re-verification first?

## Sources not read in full

`docs/adr/adr-099-governed-workload-placement.md` (status and adapter trait lines only), `docs/adr/adr-122-cog-data-plane-broker.md` (blob heading only), `docs/adr/adr-112-agent-teams-define-apply-run.md` (phase table only), `crates/weftos-cos/src/tools/kickoff.rs` (not read), `crates/clawft-cli/src/commands/agent*.rs` (not read), and the weftos-cogs repo (no local checkout found). No secrets were opened; `~/.weave-comms/` files were listed by name only.
