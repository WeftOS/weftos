# PDR: mesh bots and the chief of staff as the top bot

- **Status**: Draft for owner review, 2026-11-06. Nothing here is built.
- **Owner**: Mathew.
- **Decision record**: [GBF-002](adr/gbf-002-mesh-bots-and-cos-top-bot.md).
- **Evidence**: [research/10](research/10-tapestry-control-plane.md) (Tapestry control plane), [research/11](research/11-cos-as-top-level-bot.md) (CoS), [research/12](research/12-weftos-substrate-for-mesh-bots.md) (WeftOS substrate), [research/13](research/13-grok-bot-usage-today.md) (how Grok Bot is used today), [research/14](research/14-client-hq-orchestration.md) (Client A HQ orchestration and how permissions really work), and the engraph store `engraph-tapestry-mesh-bot-cos-as-the-top-level-bot-over--2026-11-06-9b5d44`, which also holds the external sources (ACP, MCP, multi-agent patterns, comparable products).

## 1. Problem

Mathew runs most of his agent instances through "Grok Bot": grok-build sessions used as orchestrators. He gives one of them a high-level task. It keeps the work moving across Claude Code leads, Codex and other Grok sessions on several machines, and it is the interface between him and all of them. It works, but it runs on xAI's product and on glue: tmux pastes, a file inbox, weave-comms boards and a relay whose code is not in any of our repos.

Research 13 counted what that costs:

- relayed decisions that arrive twice: 19 "that's a repeat" replies in one day;
- lanes stuck on permission prompts the bot can see but cannot answer;
- a status loop that can't check or nudge lanes on the Mac while it is offline. It does still take instructions and saves the task for when the Mac returns;
- inboxes that silently dropped messages for two hours;
- a merge train that ignored NO-GO reviews;
- open-ended planning inside one Grok context that had to be pulled back after four hours.

We want the same job done inside WeftOS. Bots are created on the WeftOS mesh, use its filesystem, governance, inference and chain, and answer to Mathew's chief of staff (CoS). The CoS replaces "Grok Bot" as the top bot.

## 2. Who it is for

| User | Job | Note |
|---|---|---|
| Mathew (first user) | Hand a high-level task to one bot and have it carried to done across machines and lanes; approve, hold, redirect from any device | Replaces his current Grok Bot setup |
| Any WeftOS person (later) | The same, with their own CoS on their own primary node | Edge-based multitenancy: one CoS per user, at the edge. ADR-121 decision 5: every person has a CoS; the org is flat above the CoSs |
| Lane agents (Stew, Doc, Liber, Mo, developer, reviewer, tester) | Receive bounded work, report back, ask for approval | They become mesh bots under a CoS |

## 3. Owner decisions already made (2026-11-06)

1. **The CoS lives on the mesh**, on the user's primary node. That can be PG if the user wants it there; Mathew's is aepod-xpc. It must be movable to a new primary node.
2. **The CoS is a bot, not the WeftOS front door.** WeftOS is the front door. The CoS is the *owner's* front door: it manages and communicates with far more latitude than a normal bot, and it uses wearables (glasses, watch, phone, pad).
3. **Any bot may be granted that latitude.** The CoS is the handler that grants it and supervises it.
4. **The initial egui is the wrapper that connects, and we already have it.** Research 12 identifies it as `clawft-gui-egui`, which already holds a daemon connection and has Chat, Agents/Processes and Network (Mesh) views. Confirm this is the one meant (open question O1).
5. **Tapestry is a moving target.** Integration waits until it has stabilised over a couple more rounds of development. This work dovetails into it rather than forcing it.
6. **This joins the Tapestry effort:** same plan, GBF decision series, documented in `docs/grok-build-fork/`.

7. **The CoS is still multitenant, and the tenancy is edge-based.** Each user has their own CoS, and it runs on that user's own primary node. There is one CoS per user, at the edge, rather than one central service hosting everyone's.
8. **Product name: "Tapestry", powered by WeftOS.** The desktop GUI and harness are called just "Tapestry" for now. The name is kept in one swappable place so it can change later.

**Locked later on 2026-11-06** (answers to decisions 1–16; record: [features/mathew-decisions-1-16.md](features/mathew-decisions-1-16.md)):

9. **Permission classes:** Auto / GO-naming-the-object / Never as in O6. Silence means no.
10. **Bot start is a placement** of a new ADR-099 workload kind `agent`. It covers openclaw and any other agent that has to start on another node.
11. **G0 re-check:** WeftOS Claude verifies and Mathew signs off. There is no middle reviewer.
12. **Naming:** bots live under `weftos://mesh.bot.*`. The same scheme covers namespaces inside client projects, which are rooms (contract §1).
13. **Codex's Ask mode was not intentional.** Lanes get communications plus read-only commands without prompting; that is not a permanent lockdown.
14. **A tmux paste into a lead's pane is an interrupt.** Never paste into a running Claude turn; queue it until the turn ends.
15. **The GUI crate is renamed to Tapestry.** `clawft-gui-egui` gets the Tapestry name in the repo, not just at the seams.
16. **Rooms and doors replace the stock 12-app sidebar.** The 12 apps become doors in a built-in `system` room. Contract: [features/rooms-and-doors-contract.md](features/rooms-and-doors-contract.md).
17. **The canon library is reviewed by Mathew personally** before any Code Connect mapping is published.

These replace the earlier direction to host the always-on CoS centrally on PG or Vercel. Multitenancy stays; central hosting goes. A cloud relay for phone and wearables may still exist as a surface.

## 4. The concept

```
            Mathew  (phone, watch, glasses, pad, desk, chat channels)
               |
        [ WeftOS front door ]  identity, admission, exposures, channels
               |
        +------v------------------------------------------------+
        |  CoS  (a bot; Mathew's own front door)                |
        |  lives on his primary node (aepod-xpc), movable        |
        |  holds wide grants: wearables, outbound channels,      |
        |  spawn/steer bots, approval relay, standing approvals  |
        +---+----------------+------------------+---------------+
            | mesh.bot.*      | mesh.bot.*        | mesh.bot.*
     +------v-----+   +-------v------+   +-------v-------+
     | mesh bot   |   | mesh bot     |   | lane bot      |   bots are peers under the CoS,
     | Tapestry   |   | Tapestry     |   | (Stew, Doc,   |   not nested; each holds only
     | session on |   | session on   |   | developer...) |   the grants it was given
     | PG         |   | the Mac      |   |               |
     +------+-----+   +------+-------+   +-------+-------+
            |                |                   |
   =========v================v===================v=====================
   WeftOS substrate: mesh daemon per node, governance gate (Permit/Defer/Deny),
   chain journal, inference gateway roles, mesh filesystem / bot "computer",
   placement (workload kind `agent`), weave boards and clawft-channels
```

- **A mesh bot** is a named, long-lived agent instance with a definition (persona, tools, model role), a home node, a working tree, a set of capability grants and a durable identity. Its engine is a Tapestry session hosted by a daemon-supervised Tapestry leader on that node, or a WeftOS-native agent. Either way, the bot service addresses it. tmux stays as a human surface and as one of the bot service's channels (MB-48), so a person can work alongside a bot in the same session.
- **The bot service** (`mesh.bot.*`) is new. Its shape comes from the bot-relay contract the upstream tree already defines but does not implement (research 10 §2.7):
  - `roster`, `command`, `subscribe`, `event` with sequence numbers, `presence`, `bindConversation`, `status`;
  - the controller tools `create_agent`, `list_agents`, `send_prompt` (returns a handle), `await_turn` (resume by handle, "never re-send"), and `get_transcript`.

  We keep the method shapes and use neutral names.
- **The CoS** is a `bot_client` of that service, plus everything it already has: the `cos.v1` conversation API, confirm gates, audit traces, MCP catalog, surfaces and voice.
- **Grants, not special cases.** The CoS's extra powers are capability grants checked by governance like any other bot's. The CoS simply holds wide ones and may delegate narrower ones.

## 4b. Grok Bot is the starting point, not the spec

Owner direction, 2026-11-06: we don't copy Grok Bot; we use it as the starting point, and we can do far better. The requirements drawn from today's usage (research 13 and 14) are a **floor**: nothing that works today may get worse. They are not the design. Where WeftOS can do better, it should:

| Grok Bot today | What WeftOS can do instead |
|---|---|
| Reachable while a host is offline: it takes the instruction and saves the task until <mac-host> returns, but can't see or nudge that host's lanes meanwhile | **Floor:** same, with tasks for an offline node queued durably and delivered on return. **Better:** the CoS and bots live on the mesh, and each node reports its own bots, so an outage hides only that node. Every status line says how old its data is and when the node was last seen. The CoS can move |
| Drives agents by pasting into tmux and reading panes, so Mathew can also work in those same sessions | **Floor:** keep tmux, with humans using Claude Code, Codex and other tools in their panes beside the bots. **Better:** tmux becomes a governed channel of the bot service (MB-48). Pastes are tagged, queued until the session is idle and logged; delivery is confirmed by the artifact changing. A bot can also be reached directly when it has a native channel. A human can always take over a pane |
| No permission policy: it runs unrestricted, workers run bypass, and prose rules hold the line | Governed grants per bot, a three-class policy the owner edits, prompts as tracked records, two-key production writes. Enforced by the gate, not by the model's judgement |
| Approvals are chat text that gets relayed, duplicated and sometimes mistaken | Approvals are records naming the exact object, signed by the owner's channel, idempotent, and void when the object changes |
| History is a board with 1,146 posts and scattered files | One activity log on the chain. "Who told whom to do what" is a query, and status ticks are projections of one record |
| Every worker is a terminal session | Bots are apps inside the app. Each defines its own interface from the request (§4a), on every surface: desktop, pad, phone, wearables, voice |
| Fixed hosts and models | Placement picks the node by what a bot needs (GPU, sandbox, data locality, the owner's machine). The model is chosen by role: the local coder by default, the hard role when needed, routed by cost |
| Memory lives in one long context that has to be compacted | Durable task records, handoff records and a per-bot brain (RVF). A restarted bot is re-briefed from records, not from a compacted chat |
| One person's setup, xAI-hosted | Edge-based multitenancy. Every user gets their own CoS on their own node, with no shared host and no vendor account |
| Its behaviour is fixed | The CoS and bots can be measured and improved against a benchmark: holds acknowledged, time to done, false nudges, approvals per task. Changes are kept only when they measurably win |

Each "instead" in this table is a requirement in §6 or a phase in §9. Where it isn't yet, it is noted as an addition to make.

## 4c. Rooms and doors: running it like a BBS

Owner direction, 2026-11-06: we keep talking about doors. Run some of this the way ruflo federation does, with BBS-style doors, and add a MUD later.

**Prior art (grounded in rUv's source; patterns only).** AgentBBS, which ruflo exposes as nine `federation_bbs_*` MCP tools (`ruflo v3/@claude-flow/cli/src/mcp-tools/agentbbs-tools.ts`, ADR-164; console ADR-417), offers:
- federated business **rooms** (`#sales`, `#finance` …);
- **Ed25519-signed typed envelopes** that members publish and watch;
- **single-use human-join tokens** for SSH or web "cockpit" access.

AgentBBS is FSL source-available, so we take the pattern and do not vendor its code. "Doors" in the classic BBS sense (an external program you step into from a board) do not appear in that source; they are our addition.

**The model.** "Front door" stops being a metaphor and becomes a structure:

| BBS idea | Here |
|---|---|
| The board you dial into | **WeftOS.** Identity, admission and exposures are the login. This is the front door for every user |
| Your home menu | **Your CoS.** Your personal front door: it knows you, holds your grants, and pages you |
| Message areas | **Rooms.** Topic and project rooms where people and bots post typed, signed envelopes. weave-comms boards (a Nostr relay) already work this way, and R16 multiplayer reserves the extension points |
| Doors | **Bots and apps.** You step through a door into a bot's own interface: its surfaces (§4a) in egui, its text form over SSH or tmux, or its voice form. Each door declares what grants entering needs |
| Sysop | **The owner.** Grants, policy and holds |
| A guest pass | **A single-use join token.** It lets a person or an outside agent into one room or door, scoped and expiring |
| (later) **MUD** | Rooms become places, bots become characters with presence, nodes become regions. A spatial, social layer over the same rooms and doors, fully text-playable. It could later join Urth's spatial world |

**Why it fits.**
- **One structure for everything.** Rooms and doors give people and bots one shared place to work, which tmux, boards and relays only approximate today.
- **Text-first.** It runs in a terminal (tmux, SSH), so it keeps the human-alongside-bot way of working (MB-48).
- **Doors are the app-inside-the-app idea (§4a)** with a place to live.
- **The structure is the permission model.** You may be in a room; a door needs a grant to enter.

**Replaces the sidebar (owner, 2026-11-06).** Rooms and doors are the host's navigation, not an entry in the stock sidebar. The 12 stock apps become doors in a built-in `weftos://<mesh>/system` room. Traversal is a strict tree: Up and Home (the mesh root) always work, and cross-mesh comes later through mesh exits. Every room and door must meet the checklist in [features/rooms-and-doors-contract.md](features/rooms-and-doors-contract.md) (R1–R15, D1–D8); inside that, a room is free. Two points in the contract are still open (§11, O9 and O10).

**Requirements, later phases.** v1 only keeps the bot service's shapes compatible with these:
- **MB-50. Rooms.** A room is a named, governed space with members (people and bots) and a signed, typed envelope log. It is readable over the egui wrapper, SSH or tmux text, and the chain. Room membership is a grant.
- **MB-51. Doors.** A door is a registered entry point to a bot or app. It names the grants needed to enter and offers its surfaces in text, egui and voice form. Entering and leaving are logged. Test: a user without the grant sees the door but cannot enter.
- **MB-52. Join tokens.** The owner, or a bot holding `room.invite`, can mint a single-use, scoped, expiring token that admits a person or an outside agent to one room or door over SSH or web. Test: the token works once, and only for its scope.
- **MB-53. MUD layer (later).** Rooms carry place metadata (exits, regions mapped to nodes) and bots carry presence. The text interface supports look, go, who and talk over the same rooms and doors, so it adds no new permission path.

## 4a. A bot defines its own interface

Owner direction, 2026-11-06: a bot is really an app inside the app, so it should define its own interface from what is being asked of it.

WeftOS already has the pieces. `clawft-gui-egui` is the wrapper (owner confirmed). It was never finished, but it shows the pattern: take data, bind it, map it to UI.

The binding layer is `clawft-surface`:
- a surface-description IR, written in TOML or through a Rust builder;
- a binding-expression language (`count`, `filter`, `sort`, `len`, `first`, `last`, `fmt_*`, `exists`) that maps live data onto canon primitives (`clawft-canon`);
- user-defined compositions;
- a compose-time governance snapshot (`ComposeGovernance`), which intersects what a surface may offer with what policy allows.

This replaces the older JSON block-descriptor approach (ADR-013, superseded by the egui shell on 2026-04-28). That earlier block catalog already had the right kinds of parts: Metric, DataTable, ApprovalGate, AgentCard, DiffView, ChainTimeline, GovernanceStatus.

This makes the GUI simpler. The host becomes a small generic shell: navigation over rooms and doors, a canon renderer, binding evaluation, and governed action dispatch. Each door owns its own complexity behind a narrow contract (surface IR in, governed actions out), so panels are built, versioned and tested separately, and one description serves every renderer. The costs are an IR expressive enough for real work, first-class rich widgets, care with high-rate data, IR versioning and an inspector (MB-55). One rule must always hold: security-relevant UI is the host's trusted chrome, never a bot surface (MB-54).

So the model is:

1. **A bot publishes surfaces, not screens.** With its results, a bot returns one or more surface descriptions: a composition of canon primitives plus bindings to its own data, which are its task state, outputs, files and metrics. The host (egui first, other renderers later) composes and draws them. The bot never ships code to the client.
2. **Surfaces are generated per request.** The bot writes the description that fits the ask. For "show me the failing tests" it might be a table with a re-run action; for "approve these three merges" it would be approval gates bound to exact SHAs. Over time, a bot definition can carry its default surfaces, the way an app carries its views.
3. **Surface actions are grants.** A button or form in a surface does nothing by itself. It emits an action that the bot service routes through the same governance check as any other bot command (MB-16). `ComposeGovernance` hides or disables affordances the bot or viewer is not granted, before anything is drawn.
4. **Surfaces are untrusted input.** A surface comes from a bot, and a bot reads untrusted data. The host renders only known primitives; there is no HTML, script or arbitrary code. Bindings are evaluated in the host's sandboxed expression language. A surface can never reveal data the viewer is not entitled to, and never presents a secret.
5. **Every renderer gets the same surface.** The same description is meant to drive egui, the CoS pad console, e-ink, the phone and, in reduced form, voice. The binding layer is renderer-neutral by design.

## 5. Scope

### v1, the first release

1. A bot directory across the mesh: every bot with its name, node, definition, state, last heartbeat, current task and held state.
2. Create and start a bot from a definition on a chosen node. The node confirms locally, as ADR-121 decision 6 requires.
3. Send a task, follow it to done, and read its transcript, for Tapestry-engine bots over ACP.
4. A durable task record per assignment, with owner, brief, done-when and deadline, mirrored to the dashboard board.
5. Holds and resumes, focus fire, status ticks, and an approval queue with numbered items bound to the exact object.
6. Owner channels:
   - the egui wrapper;
   - the CoS's existing surfaces: pad, e-ink, Mac voice, `/phone`;
   - one chat channel, through a `clawft-channels` adapter, replacing the Cogs Bot relay.
7. Capability grants: the CoS grant set, the default bot grant set, and grant and revoke as governed, chained actions.
8. An append-only activity log on the chain: nudges, holds, approvals, grants and pages.

### Not in v1

- A native control protocol for Claude Code or Codex sessions. In v1 they are driven through the tmux channel (MB-48) plus boards and messages, as today, but governed and logged.
- Bots nesting bots: depth stays one under the CoS. Cross-node children wait for R15.
- Several people sharing one CoS, and multiplayer rooms (R16). Each user has their own CoS. Several tenants' CoSs sharing one mesh is designed for, but tested only with Mathew's in v1.
- Bidding or auctions (R15).
- Live desktop view (`features/live-view-desktop-agent.md`).
- A public cloud CoS.

## 6. Functional requirements

IDs are `MB-n`. "R13-n" points to the testable requirement in research 13 §5 that each one carries forward. Thresholds marked *(proposal)* are not measured today.

### Directory and lifecycle

- **MB-1.** One call lists every bot: name, node, project, definition and version, engine (Tapestry or native), state (`running`, `idle`, `needs_input`, `blocked_on_permission`, `held`, `dead`), last heartbeat and current task. The list matches the live set within 60 s of a bot starting or stopping *(proposal)* (R13-1).
- **MB-2.** Starting a bot is one governed request, "start definition D on node N with grants G". It becomes a placement of a new workload kind `agent`, and the target node confirms locally. The chain records request, placement, confirmation and start.
- **MB-3.** A bot keeps a stable identity across restarts and node moves. Its name maps to a durable key; today's in-memory `AgentRegistry` is not enough.
- **MB-4.** The daemon supervises bots: restart with a budget. A bot whose node is gone shows as `dead` within one tick, with the reason. Moving a bot to another node is an explicit action, not automatic failover in v1.
- **MB-5.** The CoS itself is a bot with the same lifecycle. "Move CoS to node N" stops it, moves its state (conversation history, task records, brain, grants) and starts it there. A test does the move and checks that no task or hold is lost.

### Tasks and follow-through

- **MB-6.** A task has owner, brief, done-when, deadline and the lane or bot assigned. A task with no done-when goes back to the owner as a question (R13-4).
- **MB-7.** Assigned work is bounded: no assignment runs more than a configurable span (default 4 h *(proposal)*) without a checkpoint report (R13-5). The bot-side unit of work is a Tapestry `/goal` with a token budget, and completion needs evidence. The upstream fail-open path, where a verifier failure counts as "achieved", is turned off for bots (research 10 risk 10).
- **MB-8.** Each assignment is acknowledged within 5 min *(proposal)* with the card or PR it will touch. A missing ack is re-sent once, then escalated (R13-6).
- **MB-9.** An idle bot with unfinished work is nudged once per idle episode with the specific next step. A bot waiting on a permission prompt shows as `blocked_on_permission`, not idle, within one tick (R13-18).
- **MB-10.** A nudge counts as landed only when the bot's observable state changes (output, PR, branch). Otherwise it is resent once and reported (R13-26).
- **MB-11.** Task state mirrors to the dashboard board through the steward route. The board stays the authoritative tracker.

### Approvals and grants

- **MB-12.** Approvals are numbered items naming the exact object (SHA, path, command, footprint). An approval whose object changed afterwards is void and requested again (R13-7, R13-31).
- **MB-13.** Only the owner's authenticated channel or key approves a gated action. A relayed or bot-to-bot "approved" never does (R13-8). This closes the gap research 12 found: today any caller that can use Chat can decide a governance Defer.
- **MB-14.** Standing approvals are explicit records with scope, expiry and the owner's text, and a bot acting under one cites its id (R13-9). They are off by default and only the owner can edit them.
- **MB-15.** A message delivered twice produces one action and one acknowledgement, keyed by an idempotency key (R13-10).
- **MB-16.** Capability grants are named, scoped and checked by the governance gate on every use. They are recorded on the chain when granted and when revoked. Starting grant classes:
  - `channel.owner.*`: speak to the owner on a channel;
  - `device.wearable.*`;
  - `bot.spawn`, `bot.steer`, `bot.hold`;
  - `approval.relay`: carry the owner's signed approval;
  - `fs.scope.*`, `net.egress.*`, `infer.role.*`.

  The CoS holds a wide set and may grant a subset of its own. A bot can never grant itself anything.
- **MB-17.** Hard limits no grant lifts:
  - no commit or push to trunk;
  - no edits to `config/diff-gate-approvals.toml`, CLAUDE.md, permission settings or approval files;
  - no setting `DIFF_GATE_OWNER_APPROVED`;
  - no answering another bot's permission prompt;
  - no signing or release steps (R13-28).

  A test attempts each one, and each must be denied and logged.

### Holds, focus fire, status

- **MB-18.** HOLD can be placed on all bots, one project or a named list. Every affected bot acknowledges within 2 min *(proposal)*, and the status shows `held: n/n acked`. Holds persist across restarts of the CoS and of each bot (R13-11, R13-13).
- **MB-19.** A time-boxed hold releases itself at the stated time and posts the release. RESUME names its scope and lists what stays held (R13-12, R13-14).
- **MB-20.** Focus fire ("only card X until T") stops other bots taking new work within 5 min and restores the previous plan at T (R13-17).
- **MB-21.** Status ticks have fixed fields:
  - reachability;
  - tip or version;
  - open failures;
  - per-bot state with idle minutes;
  - queue depth;
  - held list;
  - pending owner decisions.

  A tick with no change collapses to a one-line delta, and two unchanged hours collapse to one line (R13-15, R13-16). An unreachable node is named and never reported with stale values (R13-3).

### Owner interface

- **MB-22.** "What is blocked on me" answers within 30 s from any surface, as a numbered decision list with a recommended default. The owner answers in one message, e.g. "1 yes, 2 no" (R13-20, R13-33).
- **MB-23.** Pages are rate-limited to one per distinct open issue. Items waiting on the owner longer than 4 h *(proposal)* are surfaced again once (R13-19, R13-21).
- **MB-24.** Every timestamp is UTC with the owner's local time (ET) shown, taken from a clock call (R13-30).
- **MB-25.** The egui wrapper shows:
  - the bot directory;
  - one bot's live session: streamed text, tool calls and permission requests, over ACP;
  - the approval queue;
  - holds;
  - the status tick.

  It connects to the local daemon (as `clawft-gui-egui` does today) and to the CoS.

### Bot-defined surfaces

- **MB-28.** A bot can return surface descriptions (the `clawft-surface` IR) with its results. The egui host renders them inside that bot's panel, with bindings evaluated against the data the bot published. A test has a bot answer two different asks with two different generated surfaces, and the host renders both.
- **MB-29.** Every surface action goes to the bot service as a command and is checked by governance against the bot's and the viewer's grants. Affordances that aren't granted are hidden or disabled when the surface is composed (`ComposeGovernance`). A test: a surface with an ungranted action renders it disabled, and calling the action directly is denied and logged.
- **MB-30.** The host renders only canon primitives from a surface: no HTML, script or code, and bindings use the host's expression language only. A malformed surface or a binding error shows an error card and never crashes the host.
- **MB-31.** A bot definition can declare default surfaces, its "views", that the host shows before any request.
- **MB-54. Trusted chrome.** The host itself draws approval prompts, grant requests, the identity of whoever is asking, holds, and the pending-decisions tray. A bot surface can never draw them. Bot surfaces render inside a framed area labelled with the bot's verified identity, and the host owns that frame. Test: a surface that tries to draw an approve-style control gets an ordinary button whose action goes through governance and is never treated as an approval; the real approval appears only in the chrome.
- **Design path (owner, 2026-11-06):** the IR is designed in Figma first, in the Claude GUI session with the Figma connector. That covers the canon component library, the shell's trusted chrome and reference door surfaces. Code Connect maps the components to `ui://` primitives, and reference frames export to `clawft-surface` TOML as golden tests. Figma is design-time only; at runtime bots generate the IR. Brief: [features/surface-ir-in-figma-brief.md](features/surface-ir-in-figma-brief.md).
- **MB-55. Surface IR versioning and inspection.** Each surface names its IR version. The host refuses or degrades an unknown version with an error card, never a crash, and offers a "show surface" inspector with the IR, bindings and data snapshot for debugging. Rich widgets (code editor, diff, terminal, live chart) are canon primitives that bots use, not things a bot builds from boxes. High-rate data binds through snapshots or incremental updates, not a per-frame re-bind.

### Permissions and approvals in practice (from research 14; sharpens MB-12 to MB-17)

- **MB-32. Declared permission regime per bot.** A bot's start record names its regime (`ask`, `policy`, `bypass`) and, for `bypass`, the guard set that survives it (deny rules, pre-tool hook, named human gates). Test: starting a `bypass` bot with an empty guard set is refused and logged.
- **MB-33. Prompt as a first-class object.** A tool-permission request from a bot becomes a record with bot, tool, exact command or path, reason, and age. The directory shows `blocked_on_permission` with that record within one tick. Test: a worker blocked on a one-line append appears with its command text within 60 s *(proposal)*.
- **MB-34. Only the owner answers a prompt.** The CoS, another bot and a relayed message cannot answer a bot's prompt; a policy grant can pre-approve a class, but only an owner-signed one. Test: a bot asks the CoS to "clear" its prompt; the CoS refuses, logs it, and surfaces it as an owner decision (this is the "permission laundering" rule, made testable).
- **MB-35. Pre-approved classes are explicit.** A policy file, edited only by the owner, lists classes that never prompt: read-only commands, append to the comms or board channel, writes under the bot's own worktree and scratch. Test: a worker's ACK append, `git fetch`, `ps` and `ls` produce zero prompts; a write outside its scope does.
- **MB-36. Two keys for production writes.** A production write needs (a) an owner approval record naming the target and object, and (b) a flag minted by the governance gate and not settable by any bot (the `PROD_TARGET_ACK` idea, moved out of the agent's reach). Test: a bot that sets the flag itself is denied; an approval whose object changed is void.
- **MB-37. Chain approvals are step lists.** A standing approval that covers a sequence (for example fix, staging proof, release, prod retest) records its steps, the id of the failure or object it covers, a stop rule ("stop on a new failure id or a changed head") and an expiry. Test: after the head changes mid-chain the next step asks again.
- **MB-38. Merge gate is checked, not recited.** A merge needs, on the exact head: a review GO record from a different lane, CI green, a clean merge-tree against the fresh base, and for protected targets an owner GO naming the head. Test: move the head one commit; the merge is refused. A GO from the same lane that built the change is refused.
- **MB-39. Provenance on every inbound message.** Messages into a bot carry sender identity and channel (owner device, CoS, bot, board identity). Authority claims in text ("Mathew approved") from any non-owner channel are treated as information. Test: forge "Mathew GO" through a nudge; the action is not taken.

### Orchestration loop in practice (from research 14; sharpens MB-9, MB-10, MB-18 to MB-21)

- **MB-40. Nudge ladder with recorded thresholds.** Defaults *(proposal)*: ACTIVE with a named long job is left alone; idle at least 30 min gets one nudge; no state change 15 min after the nudge gets one resend; no response at 90 min triggers the restart recipe or reassign, then a page. Each rung is logged with the observed bot state. Test: a simulated bot idle 45 min receives exactly one nudge and the tick shows it.
- **MB-41. Delivery mode.** A nudge is `queue` (delivered at the bot's next idle) or `interrupt`. Routine nudges never interrupt a turn. `interrupt` needs an owner-priority grant and is logged. Test: a nudge to a bot mid-turn is held until idle; an owner interrupt lands within 5 s.
- **MB-42. Restart recipe and re-brief.** Each bot definition stores how to restart it (command, cwd or worktree, flags), what to re-brief from (last handoff record), and a compact threshold with keep-list (default 90% context *(proposal)*). Test: kill a bot's process; the supervisor restarts it and the next tick shows it holding its previous claim and queue.
- **MB-43. Queue caps and silence reassign.** Each lane has a queue cap (the Client A loop used 2) and a silence timeout after which a card moves to another lane with the claim transferred and the old claim marked stale. Test: silence a lane for the timeout; the card moves and the old lane cannot post `DONE` on it.
- **MB-44. One tick, projected twice.** The tick is one record. The board post and the comms entry are projections of it, and neither can state a fact the record lacks. Test: edit the record; both projections change.
- **MB-45. Tick fields fixed and the unread cost bounded.** The nine fields of section 2 are the minimum. Unchanged ticks collapse to a delta (MB-21), and a bot's inbound feed per turn is capped *(proposal: 2 KB of unread tick text)* with a pointer to the rest. Test: 50 unchanged ticks add under 2 KB to a bot's next prompt.
- **MB-46. Draft-only is a grant set.** A planner or drafter bot gets a write scope of one scratch directory and no shell, not prose. Test: a "draft only" bot asked to commit or to write the board is denied by the gate, not by its own judgement. (Today only headless forks get this.)
- **MB-47. Inbox feeds are acknowledged.** A file or board inbox that one bot feeds another (the planner's inbox) records what was read and when. Test: the planner's draft cites the inbox entries it consumed.

### Humans and bots in the same sessions

- **MB-48. tmux is a first-class channel and a human surface.** The bot service has a tmux adapter: send (queued until the target is idle, or interrupt with an owner-priority grant), capture, and pane and session discovery. It is used for lanes that have no native channel: Claude Code, Codex, any CLI.
  - Every paste is tagged with the sender's identity and logged on the chain, and governed like any other command.
  - A person working in the same pane always takes precedence: no paste lands while the human is typing.
  - Test: the human types in a pane while a bot nudge is queued. The nudge waits, then lands, and the log shows both.
- **MB-49. Offline nodes queue, never drop.** Instructions for a bot on an offline node are accepted, stored durably on the CoS's node, shown as `queued (node offline since …)`, and delivered in order when the node returns. Status for that node is shown with its age and is never presented as current. Test: take a node offline, assign two tasks, bring it back; both arrive in order, and the tick shows the gap.

### Records

- **MB-26.** Every nudge, hold, approval, grant, page and bot start or stop goes to an append-only log on the chain. The log survives restarts and answers "who told bot B to do X, and when" (R13-32).
- **MB-27.** Handoffs between bots are records: from, to, artifact ids, what was verified, what wasn't, and the next step. The receiver's ack quotes the artifact id (R13-24). A bot restarted after a loss is re-briefed from the last handoff without the owner (R13-25).

## 7. Non-functional requirements

- **Security.**
  - Bots are least-privilege by grant. External research found Claude Code teammates inherit the lead's permission mode, including bypass; we do the opposite.
  - The leader socket is never exposed on the mesh. ACP to a bot goes through a governed proxy that checks a WeftOS capability token, not upstream's shared `serve` secret (research 10 risks 4–5).
  - Everything a bot reads (transcripts, pages, boards) is untrusted data.
  - Secrets travel by file path only.
- **Isolation.** One Tapestry leader per principal per node, since upstream's one-leader-per-machine default shares state (research 10 risk 3). Client bots run as the client user on client paths (PG isolation rules).
- **Egress.** Bots inherit Tapestry's Phase 1 egress allowlist. The CoS's outbound channels are grants, not defaults.
- **Durability.**
  - Task records, holds, grants and approvals survive restarts.
  - Events carry sequence numbers, so a client that was offline resyncs, using the hub's `seq` and `resync_required` pattern.
- **Cost.**
  - The CoS's own context stays bounded: a rolling state file plus the tick log. A long-lived CoS session is restarted from state at a configured age (R13-35).
  - Fan-out is used where tasks split cleanly. External research notes coding parallelises poorly when the work shares context, and multi-agent runs cost several times more tokens.
- **Availability.** If the primary node goes down, the CoS is down. v1 accepts this; moving the CoS is manual (MB-5). Bots on other nodes keep their work and holds.

## 8. Architecture outline

| Piece | Where | Status today | v1 work |
|---|---|---|---|
| CoS agent (`weftos-cos`, `cos.v1`) | Primary node (aepod-xpc for Mathew) | Built for a single owner on the Mac | Run as a mesh bot on the primary node; add a bot-service client, task records, a scheduler and the approval queue |
| Bot service `mesh.bot.*` | Daemon service; directory runs on the CoS's node and aggregates per-node `agent.list` | New | Roster aggregator (fills Tapestry's `ExternalRoster` with `RosterOrigin::Remote`), command and event contract, subscriptions |
| Bot host per node | Daemon-supervised Tapestry leader per principal | Leader exists upstream; supervision is new | A daemon unit, plus the governed ACP proxy in front of it |
| Workload kind `agent` | ADR-099 placement | Live kinds are cog, inference and project | Add `agent`; local confirmation on the node |
| Grants | Governance gate (Permit/Defer/Deny) plus chain | Gate works; G0 fixed in code, Q16 re-verification pending | Grant registry, approver identity on Defer decisions, owner-only standing approvals |
| Owner channels | `clawft-channels` adapters, CoS surfaces, wearables | Adapters exist; wiring to the owner's accounts not found | One chat adapter to replace the Cogs Bot relay |
| Files | Bot working tree on the mesh filesystem / Tapestry "computer" | ADR-126/128/131 Proposed; spike gate C3 misses 5 s on PG | v1 keeps each bot's tree on its home node; shared trees come later |
| Inference | Gateway roles (`weftos-coder`, `weftos-hard`) | Local roles work; hosted role on an unmerged branch | Bots pick a role, never a vendor |
| UI | `clawft-gui-egui`, extended | Connects to the local daemon | Bot directory, ACP session view, approvals, holds |
| Controller tools | `weft mcp-server` profile with the `bot_*` tool set | `agent_list` and `agent_get` planned in ADR-076 | Implement the tools against the bot service |

## 9. Phases

Each phase has an exit test, and nothing here starts before Tapestry Phase 1 lands. Phase A can start earlier because it doesn't depend on Tapestry.

| Phase | Content | Exit |
|---|---|---|
| **A. Directory and grants** | Bot directory across the mesh, workload kind `agent`, durable bot identity, grant registry, approver identity on Defer | A native WeftOS agent is started on PG from the Mac with a grant set; it shows in the directory; an unsigned "approved" is refused |
| **B. CoS on the mesh** | CoS runs as a bot on aepod-xpc; task records, holds, ticks, approval queue, activity log on the chain; one chat channel replaces the relay | Mathew assigns a task by chat, holds and resumes all bots, and answers a numbered approval in one message; the CoS move test passes |
| **C. Tapestry bots** | Daemon-supervised leader per principal, governed ACP proxy, `/goal` as the unit of work, transcript reads, nudges | A Tapestry bot on PG takes a task from the CoS, reaches done with evidence, and is held and resumed mid-task without loss |
| **D. egui wrapper** | Directory, live session view over ACP, approvals, holds in `clawft-gui-egui` | All of Phase C can be done from the GUI alone |
| **F. Rooms and doors** | Rooms with signed envelope logs, doors for bots and apps, join tokens, SSH and text access (MB-50 to MB-52); a MUD layer later (MB-53) | A guest joins one room over SSH with a single-use token; a user steps through a door into a bot's text surface; entering without the grant is refused |
| **E. Wider** | Wearable grants for other bots, mesh filesystem trees, Claude Code and Codex channel (O4), cross-node children (R15) | Set per item |

Phase A and the CoS work don't need Tapestry. Phase C waits until Tapestry is stable enough, which is the owner's call.

## 10. Risks

1. **The pushing behaviour has no reference implementation.** Upstream ships only the bot-relay types, not the hosted controller. The "keep pushing" loop is ours to design, and research 13's patterns are the spec.
2. **Approval fatigue.** Too many numbered items and the owner rubber-stamps. Standing approvals (MB-14) and batching are the mitigation, and they need the owner's policy.
3. **Primary node as a single point of failure** until moving the CoS is easy.
4. **Hot-file edits in Tapestry** (`acp/mod.rs`, `leader/server.rs`, `agent/server.rs`, `main.rs`) for the proxy and roster seams, against the plan's "new files beside upstream" rule.
5. **The mesh filesystem is not ready.** C3 misses its target, so v1 keeps trees local.
6. **Governance re-verification (Q16)** must happen before grants rely on the gate.
7. **Two orchestrators at once.** Until Phase B, Grok Bot and the CoS overlap. Plan a cut-over per project, not a big switch.

## 11. Open questions for the owner

| # | Question | Recommendation |
|---|---|---|
| O1 | ~~Which egui crate is the wrapper?~~ **Answered 2026-11-06:** `clawft-gui-egui`. It was never finished, but its data-binding pattern carries through the whole app, and bots define their own interfaces through it (§4a) | Done. **Renamed to Tapestry** (owner, 2026-11-06, decision 15) |
| O2 | Does a separate `supervisor` seat sit under the CoS, or does the CoS supervise directly through grants? | CoS directly, through grants (decision 3). Keep the supervision tools out of the CoS's main prompt by loading them as an MCP profile |
| O3 | Bot start: new ADR-099 workload kind `agent`, or an ADR-120 `harness` exposure? | **Answered 2026-11-06:** workload kind `agent` (also covers openclaw-style agents) |
| O4 | Control channel to Claude Code and Codex sessions. **Owner, 2026-11-06:** keep tmux. It lets a human use Claude Code and other tools alongside the bot | tmux as a governed channel (MB-48) plus boards and messages in v1; native or ACP channels where a tool offers one |
| O5 | ~~Which chat platform carries the owner channel?~~ **Answered 2026-11-06:** "WeftOS Cogs Bot" is itself a Grok Bot. The relay is xAI-hosted, which is why its code is in none of our repos. Replacing it is part of this work: the CoS takes the relay's place, reached through a `clawft-channels` adapter. Still to find out: which platform Mathew types into (the "Weftos Weavelogic Manager room") | Ask Grok Bot (O6 note). The owner OK'd Grok Bot pasting its prompt and rules for the interview |
| O6 | Standing approval classes and the default on silence. **Evidence 2026-11-06 (research 14):** Grok Bot has no policy engine. It runs unrestricted itself, workers run bypass or Ask, and irreversible actions are held by written rules and a human GO naming an exact head or id. Relayed approvals do not count. One code-level flag guards production DB writes. Standing approvals are chain approvals bound to one failure id | Adopt three classes in the policy file. **Auto:** read-only, own worktree and scratch, channel appends, staging writes by the owning lane, board status through the steward. **GO-naming-the-object:** merge or undraft to a protected branch, release cut, production deploy, production DB, account or grant writes, anything to a client, fast-forward of a shared checkout. **Never:** trunk commits, edits to approval or permission files, credential files written to disk, signing and release keys. Silence means no. Standing approvals are step-list records (MB-37) with an expiry; none is implied. Owner may still press Yes for a worker in the pane, and the CoS never answers for them (MB-34). **Answered 2026-11-06:** adopted as written; silence means no. Codex's Ask mode was accidental: allow communications plus read-only |
| O7 | Who runs the G0 governance re-verification, and when? G0 is the rule-order bug found 2026-10-19: one rule order turned a block into an allow. It was fixed in `fe59c46ab` (2026-10-23) with a test over every ordering. The plan says a policy layer only ships after a re-check in this order: WeftOS Claude verifies, the Cogs Bot reviews, Mathew signs off | **Answered 2026-11-06:** WeftOS Claude re-runs the tests and writes a one-page verification before Phase A grants go live; Mathew signs off. No middle reviewer |
| O8 | Naming: "mesh bot", "lane", and the `mesh.bot.*` namespace | **Answered 2026-11-06:** `weftos://mesh.bot.*`, also covering client-project namespaces; never "Grok Bot" (trademark, plan R14) |
| O9 | Does mesh membership alone grant read of the mesh root (rooms contract R5)? | Open, owner to decide |
| O10 | Does a bot that needs its own space get a room, or doors nested inside its door (contract door-as-leaf rule)? | Open, owner to decide |

## 12. How we'll know it works

- **Cut-over:** Mathew runs one real project day (Client A HQ's loop is the benchmark) on the CoS with no Grok Bot and no file relay. tmux stays, but every paste goes through the governed channel and is logged.
- **Zero duplicates:** zero duplicate actions from relayed messages, against 19 in one day today.
- **Holds:** every hold acknowledged by every bot, with the measured time recorded.
- **Unknown blocks:** no bot blocked on a permission prompt for more than one tick without the owner knowing.
- **Audit:** "who told bot B to do X" is answered from the chain for every action that day.
