# GBF-002: Mesh bots under a chief of staff, replacing "Grok Bot" with WeftOS-native orchestration

- **Status**: Proposed (draft, 2026-11-06). Phase A code (bot identity, grants, signed Defer
  approvals, the `agent` workload kind, `mesh.bot.start|stop|list|lookup`) is on the 0.8.6 lane
  branch `lane/086-meshbots` (2026-12-19), not merged; see [../phase-a-design.md](../phase-a-design.md).
  Still Proposed until the owner accepts it.
- **Updated**: 2026-12-21 (owner-only approvers location outside the runtime dir; signed allows refused when the chain is off; see [../phase-a-design.md](../phase-a-design.md) section 10; decision text unchanged). Earlier: 2026-12-19, status note only.
- **Series**: GBF (grok-build fork), after [GBF-001](gbf-001-hard-fork-seams.md), which it builds on and does not change.
- **Product requirements**: [../pdr-mesh-bots.md](../pdr-mesh-bots.md).
- **Evidence**: [../research/10](../research/10-tapestry-control-plane.md), [11](../research/11-cos-as-top-level-bot.md), [12](../research/12-weftos-substrate-for-mesh-bots.md), [13](../research/13-grok-bot-usage-today.md). Engraph store `engraph-tapestry-mesh-bot-cos-as-the-top-level-bot-over--2026-11-06-9b5d44`.
- **Main ADRs it relies on or would amend**:
  - ADR-099 (placement): a new `agent` workload kind;
  - ADR-101 (inference roles);
  - ADR-103 (daemon topology);
  - ADR-112 (agent teams; TM5 runtime);
  - ADR-118 (CoS console, Proposed);
  - ADR-121 (AI org, Accepted; decisions 5 and 6);
  - ADR-126/128/131 (mesh filesystem, Proposed).

## Context

The owner runs his agent instances through "Grok Bot": grok-build sessions used as orchestrators that take a high-level task, keep it moving across Claude Code, Codex and Grok sessions on several machines, and act as his interface to them. Research 13 found the actual mechanics:

- weave-comms boards (1,146 posts on one board in a week);
- tmux paste-nudges;
- file inboxes;
- a 20-minute status loop;
- a relay whose code is in none of our repos.

The same research found where it fails: duplicate relays, permission prompts the bot cannot answer, no way to check or nudge lanes on a host while it is offline (instructions are still taken and saved for later), silent message loss, and a merge train that ignored NO-GO reviews.

Upstream grok-build does not contain this orchestrator. It ships the *contract* for one (research 10 §2.7): eleven `bot.*` hub methods, a `bot_client` role, and twelve controller tools (`bot_create_agent`, `bot_send_prompt` returning a handle, `bot_await_turn`, transcript reads), all backed by a hosted per-user "box" that is not in the tree. Inside the harness there is no bot above sessions: one leader per machine, sessions, then subagents capped at depth one.

WeftOS already has most of the substrate (research 12):

- a per-user daemon with project kernels;
- a Noise-authenticated mesh with signed node facts;
- a governance gate with Permit, Defer and Deny, every verdict chained; G0 is fixed in code, with re-verification pending;
- inference gateway roles;
- placement for cog, inference and project workloads;
- a CoS agent (`weftos-cos`, `cos.v1`) with confirm gates, audit traces, an MCP catalog and owner surfaces.

What is missing:

- **Spawning an agent on another node.** `SpawnBackend::Remote` is unavailable, and there is no `agent` workload kind.
- **A mesh-wide bot directory.**
- **Durable bot identity.**
- **Approver identity on a governance Defer.**
- **Persistent tasks, holds and schedules in the CoS.**

The owner decided on 2026-11-06:

- Grok Bot is the starting point, not the spec. Today's behaviour is a floor that must not regress, and the design should do far better where WeftOS allows (PDR §4b).

- The CoS lives on the mesh on the user's primary node, which can be moved. Mathew's is aepod-xpc.
- It is a bot, not the WeftOS front door, and it is the owner's own front door, with wider latitude including wearables.
- Any bot may be given that latitude, with the CoS as the handler.
- The CoS stays multitenant, now edge-based: one CoS per user, on that user's own primary node, not a central service.
- The existing egui wrapper is the first UI.
- Tapestry integration waits until it has stabilised.

## Decision

1. **The chief of staff is the top bot.** It replaces "Grok Bot" as the owner's orchestrator.
   - It is a mesh bot with the same lifecycle as any other: definition, identity, home node, grants.
   - It runs on the user's primary node and can be moved: stop, move state, start.
   - Tenancy is edge-based: each user's CoS runs at the edge, on their own node. Several users' CoSs can share one mesh, each holding only its own user's grants and data.
   - It is not the WeftOS front door. WeftOS identity, admission and exposures stay the front door for every user.
2. **Latitude is granted, not built in.**
   - The CoS's wider powers are named capability grants checked by the governance gate on every use, and recorded on the chain when granted and revoked: owner channels, wearables, spawn, steer, hold, carrying approvals, filesystem scope, egress, inference role.
   - The CoS may delegate a subset of its own grants to other bots. No bot can grant itself anything.
   - A fixed set of owner-only limits sits outside the grant system entirely:
     - no commit or push to trunk;
     - no edits to approval, permission or CLAUDE.md files;
     - never setting `DIFF_GATE_OWNER_APPROVED`;
     - no answering another bot's permission prompt;
     - no signing or releases.
3. **A new WeftOS bot service, `mesh.bot.*`, modelled on upstream's bot-relay contract with neutral names.** Bot ids live under `weftos://mesh.bot.*`, and the same scheme covers namespaces inside client projects (owner, 2026-11-06).
   - It owns:
     - the mesh-wide directory, which aggregates each node's agents into Tapestry's `ExternalRoster` with `RosterOrigin::Remote`;
     - the command and event contract, with sequence numbers and resync;
     - subscriptions;
     - the controller tools, exposed as a `weft mcp-server` profile.
   - The CoS is its `bot_client`.
   - We copy upstream's "send returns a handle; await by handle; never re-send" rule exactly.
4. **Starting a bot on a node is a placement.** ADR-099 gains a workload kind `agent` (owner-confirmed 2026-11-06; it also covers openclaw-style agents).
   - The request is "start definition D on node N with grants G".
   - The node confirms locally (ADR-121 decision 6).
   - Request, placement, confirmation and start are chained.
5. **Bot engines.** A bot's engine is either:
   - a Tapestry session, hosted by a daemon-supervised Tapestry leader (one per principal per node) and reached only through a governed ACP proxy that checks a WeftOS capability token; or
   - a native WeftOS agent.

   The leader's local socket is never exposed on the mesh. Upstream's shared-secret `agent serve` is not used as a remote surface.
6. **Bots are peers under the CoS, not a tree.** Depth stays one. Cross-node children wait for R15. A bot's unit of work is a Tapestry `/goal` with a budget and evidence-checked completion. The verifier's fail-open path, where an infrastructure failure counts as "achieved", is disabled for bots.
7. **Approvals are bound and authenticated.**
   - Every approval names its exact object (SHA, path, command, footprint) and is void if that object changes.
   - Only the owner's authenticated channel or key approves. A relayed or bot-to-bot "approved" never does.
   - A governance Defer records who decided it.
   - Standing approvals are explicit owner-written records with scope and expiry, off by default.
   - Messages carry idempotency keys.
   - Every bot runs under a declared permission regime: `ask`, `policy`, or `bypass` with a named guard set. Research 14 found that today's Grok Bot has no policy engine: it runs unrestricted, its workers run bypass or ask, and only written rules plus a human GO naming the exact object hold irreversible actions.
   - An owner-edited policy file sorts actions into three classes:
     - **Auto**: read-only, the bot's own worktree and scratch, channel appends.
     - **GO naming the object**: merges to protected branches, releases, production, accounts and grants, anything sent to a client.
     - **Never**: trunk commits, approval and permission files, credentials on disk, signing keys.
   - The three classes were adopted as written on 2026-11-06. Silence means no.
   - A tmux paste into a lead's pane is an interrupt: it is never delivered into a running turn, only queued until the turn ends.
   - Only the owner answers a bot's permission prompt. Production writes need two keys: an owner approval and a gate-minted flag no bot can set.
8. **The CoS carries forward the orchestration patterns that work today.** Holds (persistent, scoped, acknowledged), focus fire, fixed-field status ticks that collapse when nothing changed, numbered decision pages with one-message answers, and handoff records. Research 13 §5 is the testable list.
9. **Owner channels.**
   - The first UI is the existing egui wrapper (`clawft-gui-egui`, confirmed by the owner 2026-11-06 and to be renamed Tapestry), extended with the bot directory, a live ACP session view, the approval queue and holds.
   - The CoS's existing surfaces (pad, e-ink, voice, `/phone`) remain.
   - The Cogs Bot is itself a Grok Bot (owner, 2026-11-06); the CoS replaces it, reached through a `clawft-channels` adapter.
10. **Bots define their own interfaces.** A bot is an app inside the app.
    - **Surfaces, not code.** It returns surface descriptions (the `clawft-surface` IR: canon primitives plus bindings to its published data), which the host composes and draws. It never ships code, HTML or script.
    - **Actions go through governance.** Surface actions are bot-service commands checked against grants, and ungranted affordances are hidden at compose time (`ComposeGovernance`).
    - **One description for every renderer.** The same description drives egui first, then the pad, e-ink, phone and voice.
    - **The wrapper is confirmed.** It is `clawft-gui-egui` (owner, 2026-11-06).
11. **Rooms and doors (later phase) replace the stock sidebar.** The 12 stock apps become doors in a built-in `system` room; navigation is a strict path tree with Up and Home always available; every room and door meets the checklist in [../features/rooms-and-doors-contract.md](../features/rooms-and-doors-contract.md). The structure follows a BBS. WeftOS is the board and front door. The CoS is the user's home menu. Rooms are governed spaces with signed, typed envelope logs. Doors are bots and apps you step into, each naming the grants it needs. Single-use join tokens admit guests. A MUD layer may come later. The pattern is taken from AgentBBS (ruflo `federation_bbs_*`, ADR-164), which is FSL-licensed, so it is a pattern only and never vendored code (PDR §4c).
12. **Order.** The directory, grants and CoS work (PDR phases A and B) don't depend on Tapestry and can start once Tapestry Phase 1 is underway. Tapestry-engine bots (phase C) wait until the owner judges Tapestry stable. Claude Code and Codex stay on boards and messages until a control channel is decided.

## Consequences

- The CoS gains execution: tasks, holds, schedules, supervision. Its prompt must stay thin, so supervision tools load as an MCP profile, not as built-in tools (research 11, tool-count concern).
- Governance becomes load-bearing for grants, so the Q16 re-verification of G0 must happen before grants go live (WeftOS Claude verifies, the owner signs off), and Defer gains an approver identity.
- DESIGN.md §9 ("Sidebar layout") is superseded by decision 11 and needs an edit, with the `weftos-design` skill's validation updated to match. Proposed, not yet applied.
- Tapestry takes in-place edits at a few hot files: the proxy seam (`agent/server.rs`), roster publishing (`leader/roster_merge.rs`, `agent/roster.rs`), an agent location for mesh bots (`acp/mod.rs`) and `main.rs`. Each is listed in `MODIFICATIONS.md`. This goes against GBF-001's "new files beside upstream" preference, and it is accepted for these seams only.
- One leader per principal per node changes upstream's one-leader-per-machine default (via `GROK_LEADER_SOCKET` and the config home) and keeps tenants isolated.
- The primary node is a single point of failure for the CoS until moving it is routine. Bots on other nodes keep their work and holds.
- Grok Bot and the CoS run side by side during the cut-over, one project at a time. The success test is one real project day with no Grok Bot and no file relay. tmux stays, as a governed and logged channel.
- Product and trademark: the service, tools and docs never use "Grok Bot". The `mesh.bot.*` names are ours, with a compatibility table to the upstream method shapes.

## Alternatives considered

- **Keep using Grok Bot.** It works today, but it depends on xAI's hosted service and on local glue whose code we don't own, with the failures research 13 lists. It also contradicts GBF-001's zero-xAI-backend goal.
- **Implement upstream's hosted box and hub as-is.** The controller logic isn't in the tree, and the contract assumes an xAI account, a Cursor link and a per-user hosted VM. We keep the shapes and drop the hosting model.
- **A separate supervisor bot under the CoS** (research 11 D2). It keeps the CoS thin, but splits the owner's front door in two. The owner chose the CoS as the handler, and thinness is kept by loading the supervision tools as a profile instead.
- **CoS hosted centrally on Vercel or PG** (the 2026-10-13 direction). A cloud orchestrator can't reach loopback ACP on the owner's machines without bridges, and a central host isn't what the owner wants. Multitenancy is kept, made edge-based: each user's CoS on their own primary node. A cloud relay may remain as a phone and wearable surface.
- **Drop tmux for a native protocol only.** Rejected by the owner (2026-11-06). tmux lets a human work in Claude Code, Codex and other tools alongside the bots. It stays as a first-class human surface and becomes a governed bot-service channel (PDR MB-48). Native or ACP channels are used where a tool offers one.
- **Nested bot trees.** Upstream caps subagents at depth one and keeps children local. Building trees now would mean building R15 first.

## Open questions

The PDR §11 carries these with recommendations:

- O4, the Claude Code and Codex channel;
- O9, whether mesh membership alone grants read of the mesh root;
- O10, whether a bot that needs its own space gets a room or doors nested in its door.

O1, O3, O5, O6, O7 and O8 were answered on 2026-11-06 (PDR §3, decisions 9–17).
