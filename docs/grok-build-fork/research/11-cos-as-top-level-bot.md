# 11. The chief of staff as the top-level mesh bot

Research note for the Tapestry fork. Date: 2026-11-06. Read-only investigation of the repo at
`/Users/mathewbeane/weftos`, the owner's memory notes, the owner's agent definitions and one sibling
repo (`~/dev/weftos-weaver`). Nothing was built or run. Where a claim comes from a document rather than from code I
say so; "not found" means I searched and did not find it.

Evidence marks: **[code]** read in source; **[doc]** stated in a repo document; **[mem]** from the owner's memory
notes (owner direction, not verified against code unless a second mark says so); **[not found]**.

Scope note. I found no document in the repo that describes what "Grok Bot" does for the owner day to day. The
description of its job (intake, pushing tasks along across agent instances, interface with the owner) comes from the
task brief. The repo only names it as a connector target (`docs/plans/grok-build-deep-fork-plan-2026-11-02.md:32`,
"Grok Bot connector at threadcone.weavelogic.ai/grokbot") and as the origin of one owner request
(`docs/plans/cos-dashboard-bridge.md:3`, "Owner request (via Grok)"). So section 2 compares the CoS against the brief's
description, not against Grok Bot's code.

---

## 1. The chief of staff as designed

### 1.1 Purpose

The CoS is one agent per person that reads what is going on across that person's projects, says what matters and
what it would do next, starts work when told to, and keeps notes. It holds no write authority itself: board writes
are staged for the steward, docs go to the doc-gardener, memory to Liber, purpose checks to Mo
(`agents/chief-of-staff/AGENT.md`, front matter and "What you do" 1 to 5) [code/doc]. Its stated "one job" in the
team spec is "Turn the owner's asks into ranked, delegated next moves", authority `supervised`, model tier `top`
(`agents/teams/weftos-core/team.yaml`, member `chief-of-staff`) [code].

It is not meant to be a long autonomous worker: the package says "long autonomous runs (it kicks off lanes, it does
not become one)" is out of scope (`AGENT.md` front matter, "NOT for") [doc].

ADR-121 decision 5 (Accepted 2026-10-11) sets the org shape: "Every person at WeftOS has their own chief of staff.
The org is flat above the chiefs of staff: the people and their chiefs of staff are peers; teams hang below each
chief of staff by delegation edges. `reports_to` is dropped." (`docs/adr/adr-121-ai-org-versions-and-instances.md`,
section 2 table) [doc]. This is the closest the repo gets to "the CoS sits above the other bots". It fixes the CoS as
the top of a person's delegation tree, and says nothing yet about how that delegation is executed.

### 1.2 Surfaces

| Surface | What exists | Status | Source |
|---|---|---|---|
| Green vector console on the edge pad (800x480: split, page, guide layouts, avatar, status, chat log, checklist, steps, survey) | `crates/weftos-cos-console` (~5,700 lines incl. `console.rs`, `chat_view.rs`, `chat_log.rs`, `status.rs`, `guide*.rs`, `page.rs`, `avatar*.rs`, `host/`, two binaries). Runs in a Mac window or on the pad through the daemon's `display.*` RPC | Built for the simulator and Mac window. ADR-118 itself still says "Proposed". Pad leg C4 (button on GPIO, leaf join) and C5 (page mode with rendered markdown) are listed as later phases | ADR-118 phases table; `crates/weftos-cos-console/src/lib.rs`; `docs/design/display-session-transport.md` [code/doc]. I did not verify on-pad status; the memory note `edgepad-crowpanel-hardware.md` lists "certified-leaf join blockers" as of 2026-10-10 [mem] |
| Voice | Push-to-talk (`POST /v1/cos/ptt`), local Parakeet STT, `say` or a command TTS engine; remote endpoints (glasses) do their own STT and TTS | Built on the Mac host. Spoken reply cut at 700 chars | `docs/guides/chief-of-staff.md` "Voice" and "Remote front ends"; `docs/plans/cos-cloud-migration.md` section 2 table [doc] |
| E-ink glance panel | `glance*.rs`, `glance.card` tool, idle art cards | Built (recent commits `23bf42644`, `6028c8e23`) | `crates/weftos-cos/src/glance*.rs`; `git log` [code] |
| Glasses | Mentra glasses via adb scripts in `~/dev/mentra`, owned by a different session. Direction: no Mentra cloud, the phone app is the parent node | Spike scripts exist; the phone-node design is "Proposed design... nothing here is built" | `docs/plans/phone-parent-node.md:3`; memory `glasses-phone-parent-node.md` [doc/mem] |
| Phone | `/phone` dashboard tabs plus a relay (Supabase tables `cos_requests`, `cos_turns`, `cos_status`, `cos_audio`, live in production per PR #29); Android app P0 spike planned (Kotlin shell, Rust core, Galaxy S24 Ultra reference) | Relay live. App is a plan | `docs/plans/cos-cloud-migration.md` section 2 and 3.6; `docs/plans/phone-parent-node.md` section 9; memory `phone-app-scope-direction.md` [doc/mem] |
| Watch | Galaxy Watch7 (Wear OS 5) in the phone app scope | Direction only | memory `phone-app-scope-direction.md` [mem] |
| Cloud (Vercel, multitenant) | `~/dev/weftos-weaver`: one durable Workflow per user (`workflows/cos.ts`), child task workflows (`workflows/task.ts`, `task_spawn` tool), roles via AI Gateway (`src/roles.ts`), per-user budget and `cos_ledger`, read-only fact layer, shadow mode, a speech.v1 P0 endpoint `POST /api/speech/turn`. Last commit 2026-10-13 | Phase M2: "M2 ships `shadow` only"; `cloud` mode is implemented but off unless `WEAVER_ALLOW_CLOUD=1`. Speech is off until a per-user setting is switched on | `~/dev/weftos-weaver/README.md`; `git log` there [code/doc] |
| CoS as an MCP server | `weftos-cos mcp` exposes `cos.say`, `cos.confirm`, `cos.turns`, `cos.status`, `cos.trace`, `cos.devices.status`, `cos.tools.list` over stdio, as a thin client of a running agent on `cos.v1` | Built | `docs/guides/chief-of-staff.md` "weftos-cos mcp" [doc]. Source file `crates/weftos-cos/src/mcp_server.rs` exists [code] |

The agent API all surfaces share is `cos.v1` (frozen 2026-10-12): `POST /v1/cos/{utterance,answer,ptt}`,
`GET /v1/cos/{events,turns,status,traces,tools,devices}`, SSE events `state`, `status`, `token`, `tool`,
`message{final,endpoint,speak}`, `page`. Each remote front end is an "endpoint" with its own id and bearer
(`docs/plans/adr-118-cos-contract.md` section 3; `docs/guides/chief-of-staff.md`; `crates/weftos-cos/src/endpoints.rs`) [doc/code].

### 1.3 MCP-first capability model

Owner direction 2026-10-13 [mem]: the CoS is a thin orchestrator; "it needs to lean in on mcp servers, and we can
provide authorized ones for it"; the heavy lifting is MCP and hosted services. In code [code/doc]:

- Built-in tools (`crates/weftos-cos/src/tools/`): `projects.activity`, `notes.record`, `board.read/search/current`
  (open); `board.claim`, `board.note`, `work.kickoff` (confirm-gated); `board.propose` (stages a manifest for the
  steward); `nodes.health`, `mesh.routes`, `devices.status` (read); `ui.*` and `glance.card` (screen).
- `mcp_servers` in `~/.config/weftos/cos.json`: each server's allow-listed tools appear as `<id>.<tool>`. Empty
  `allow` exposes nothing. A hand-written server is "unvetted": every tool is confirm-gated and `gate: open` is
  refused (`docs/guides/chief-of-staff.md`, "Adding capabilities with MCP servers").
- A publisher catalog (`mcp_catalog`, `mcp_enable`): entries carry `authorized`, per-tool gates, optional Ed25519
  signature. `mcp_enable` can only narrow an allow-list, never widen it or open a gate. Source: `crates/weftos-cos/src/mcp_catalog.rs`.
  The planned signing key, reviewer lane and "outward" sign-off are cloud-plan questions Q21 and Q22, not built.
- Cloud design (plan only): three MCP layers behind the orchestrator: (a) conversation graph and speech shaping
  (WeftOS ECC), (b) facts (board, goals, brain, devices, nodes), (c) the signed tool catalog
  (`docs/plans/cos-cloud-migration.md` section 3.4). Orchestrator language decided as TypeScript; the Rust host
  stays as an optional local orchestrator (same doc, section 3.4 and Q2).

### 1.4 Model choices

Owner direction: thin agent, cheap fast model, no local inference requirement, ElevenLabs TTS by default [mem
`cos-mcp-first-capabilities.md`]. As built on the Mac [doc `docs/guides/chief-of-staff.md` "Models"; mem
`cos-local-model-gotchas.md`]:

- Quick tier: `local/mlx-community/GLM-4.7-Flash-4bit` on `:8081` (Qwen3-4B named tools in prose about half the
  time against the 16-tool prompt, so it is not the default).
- Plan tier: the keyed cloud provider's frontier model, else the quick model; cue words or complexity at or above 0.3
  (`crates/weftos-cos/src/routing.rs`).
- Fallback chain over keyed cloud providers. Memory notes that Anthropic and xAI credits were dead on this Mac in
  October, so a plan turn falls to the local model [mem; may be stale].
- Cloud plan: model roles (`quick`, `plan`, `vision`) resolved by role through the Vercel AI Gateway, never by model id
  (`~/dev/weftos-weaver/README.md`). Q5 default: start with a Haiku-class quick model, gated on a tool-call eval.
- Start-up: `scripts/build.sh cos-up` builds `weftos-cos` with `mic,onnx`, starts the local model detached, serves on
  `127.0.0.1:18300` (`scripts/build.sh:2962`; `docs/guides/chief-of-staff.md`).

### 1.5 Status roll-up

| Part | Status |
|---|---|
| `cos.v1` agent, 17-ish tools, brain (RVF), gates, traces, eval suite (`scripts/cos-eval`) | Built (Mac, single owner) |
| Pad console, e-ink glance, Mac voice loop | Built; pad hardware leg not verified here |
| MCP client with catalog and gates; `weftos-cos mcp` server | Built |
| `work.kickoff` | Built as a stub. With no run surface configured it "records a staged request"; summary text reads "ADR-112 team runtime (TM5) is not built" (`crates/weftos-cos/src/tools/kickoff.rs:68`) |
| Cloud orchestrator (weftos-weaver) | Spike/M2, shadow mode only |
| Surfaces as nodes (M4), signed catalog (M5), conversation layer (M6), Mac off (M7) | Planned (`docs/plans/cos-cloud-migration.md` section 8) |
| Android phone node, glasses `glasses.v1`, watch | Planned (`docs/plans/phone-parent-node.md`) |

---

## 2. What the CoS already does that overlaps Grok Bot's job

Using the brief's description of Grok Bot (task intake, pushing tasks along across agent instances, interface with the owner).

| Grok Bot job | What the CoS has today | Gap in one line |
|---|---|---|
| Take a task from the owner | Voice, typed, phone, glasses and pad utterances on one `cos.v1` API with per-endpoint bearers; MCP `cos.say` lets another agent post a turn | Intake works for conversation. Nothing turns an utterance into a durable tracked task |
| Know what is going on | `projects.activity`, `board.search`, `board.read`, `nodes.health`, `mesh.routes`, `devices.status`; the AGENT.md rule "read the state before you judge it" | All read paths are board, heartbeat and device facts. No tool reads the transcripts or live state of running coding sessions (Claude Code, Codex, Grok/Tapestry). ADR-121 decision 8 defers transcripts (v1 reports a summary only; card O5) |
| Keep tasks moving | `board.claim` and `board.note` (confirm-gated), `board.propose` (staged for Stew), `notes.record` | No follow-up loop: the agent acts only when a turn arrives. No timers, reminders or "check back" |
| Delegate | The prompt tells it to route shared writes to Stew, Doc, Liber, Mo; `work.kickoff` is the "start a team or lane" tool | Delegation is by staging files and by prompt text. `work.kickoff` is a stub (section 1.5) |
| Report to the owner | Status line (task, model, lanes running), chat log, spoken replies, e-ink glance, phone tabs | `lanes_running` exists as a status field (`status.rs`) but there is no lane registry feeding it that I found. Reporting is on request; no proactive push |
| Ask before acting | One confirmation turn per outward, destructive or production action; held gate survives until answered; `mcp`/`test-*` endpoints cannot lift a gate another endpoint raised (`docs/guides/chief-of-staff.md`) | Strong for single actions. No approval inbox or batch approvals across many bots |
| Audit | Every tool call is a `tool` event plus a JSONL line; `GET /v1/cos/traces`; secrets redacted (`crates/weftos-cos/src/events.rs`, `traces.rs`) | Local files and relay rows, not yet chain records |

Short version: the CoS already owns the conversation, the safety gating and the owner-facing screens that Grok Bot
provides. It does not yet own execution: it cannot start, watch or steer another agent session.

---

## 3. The owner's agent team and a CoS-led hierarchy

### 3.1 The team as defined

Packaged as `agents/teams/weftos-core/team.yaml` (team spec v1, ADR-112), applied per project with fresh memory
(`docs/adr/adr-112-agent-teams-define-apply-run.md` TM4). The owner confirmed these agents are theirs, not a
client's (memory `owner-agent-team-is-mine.md`) [mem]. The internal agent definitions mention a client engagement they
were developed on; that is why project facts are kept out of the package.

| Seat | Source | One job and hard limits (from the definitions) |
|---|---|---|
| Chief of staff (CoS) | `agents/chief-of-staff/AGENT.md` | Ranks and delegates. Must not write board, docs or memory itself, kick off or touch production without a confirmation turn, or touch a credential |
| Steward (Stew) | `~/.claude/agents/steward.md`, `agents/steward` | The single writer to the board. Takes staged manifests, dedupes, dry-runs, confirms, applies. Never posts a board comment ("the board is for humans") |
| Doc-gardener (Doc/Gus) | `~/.claude/agents/doc-gardener.md` | Owns the docs estate and per-item card files; never writes the board; may not mark a decision record Accepted |
| Liber | `~/.claude/agents/liber.md` | Memory router: files lessons, acknowledges by read-back, refuses unverified records, never writes a client's own store. `authority: autonomous` in the team spec |
| Mo | `~/.claude/agents/mo.md` | Consult-only purpose-and-voice advisor, read-only tools (`Read, Grep, Glob`) |
| Developer, reviewer, tester | `~/.claude/agents/developer.md`, `reviewer.md`, `tester.md`; `agents/developer` etc. | The build lanes. Developer writes in an isolated worktree, gates before commit, never writes the board, goals or production, never commits to trunk |
| Documenter, measurer | `agents/documenter`, `agents/measurer` | Phase 2 additions, shipped inactive in `weftos-core` |
| Lead doctrine | `~/.claude/skills/lead-doctrine/SKILL.md`, `agents/lead-doctrine` | A skill for the lead session, not a spawnable agent: "spawning 'the lead' as a subagent produces a lane that believes it holds authority it does not have". The team spec has `lead: null` and `shared_skills: [lead-doctrine]` |

Lead-doctrine's rules matter directly for a top-level bot (`SKILL.md`, "What the lead session does / does NOT do"):
the lead dispatches lanes and verifies what they return; integrates work only for approval unless durably
authorized; keeps the handoff record; does not write the board (asks the steward); does not run a privileged action
"on behalf of" a human to get round a refusal; does not commit to the trunk branch; does not author production code
in a shared checkout; and must not relay stale lane status as current fact (the first of its "five ways this seat is
reliably wrong").

### 3.2 How a CoS-led hierarchy would map

The CoS fills the role the team spec leaves empty. `team.yaml` has `lead: null` because the lead doctrine is for a
live session, and the CoS "directs the team" (`team.yaml` comment above the CoS member). In a hierarchy:

- **CoS = the owner-facing top bot.** It carries lead doctrine as its operating discipline: verify before reporting,
  name the subject in every claim, never launder a refusal through another lane. AGENT.md already carries parts of
  this ("Say what you could not establish", "Injection stops the line").
- **Lanes = bots below it.** Stew, Doc, Liber, Mo are specialist lanes with disjoint write authority. Developer,
  reviewer and tester are build lanes. Each project gets its own applied copy with fresh memory (ADR-112 §6, TM4).
  Teams "hang below each chief of staff by delegation edges" (ADR-121 decision 5).
- **Governance per lane.** The mechanisms that exist today:
  - the `authority` and `must_not` fields in `team.yaml`, checked by the TM1 gate lints (authority table, one-job,
    edges) (`ADR-112` TM1) [doc];
  - per-tool `Gate::Open|Confirm` in the CoS (`crates/weftos-cos/src/tools/mod.rs`) [code];
  - ADR-120 exposures for nodes and surfaces ("nothing is exposed by default, local switch wins") [doc];
  - the WeftOS governance engine (ADR-033, ADR-092). It is not wired to CoS tool calls that I could find. The
    governance spike plan records a confirmed rule-order permit bug in `evaluate()` (card G0) and says ADR-092's
    gossip loop "is not yet connected" (`docs/plans/governance-isop-spike.md`; memory `governance-isop-spike.md`)
    [doc/mem]. A top bot that relies on governance for per-lane limits should wait for G0 to be fixed.
- **Bots on the mesh, filesystem and governance.** The owner's framing in the brief. What backs it in the repo:
  ADR-114 names (`weftos://`), ADR-120 exposures, ADR-108 node actions over the heartbeat (queue, ack, result),
  ADR-121 instance reports on the chain (planned, O2), and a shared-filesystem direction (rclone shared working tree
  for horizontal swarming, memory `rclone-shared-fs-direction.md`, card 3605565e) [mem]. The direction says
  rule-breakers are cut by daemon exposure. I did not verify any of it in code.

One conflict to name: the weftos-core `chief-of-staff` entry is `authority: supervised` and the agent definition says
it "kicks off lanes, does not become one". A top-level bot that supervises other bots across nodes needs either a
wider notion of "kick off" (supervise, interrupt, steer) or a new supervisor role beside it. That is open decision D2
below.

---

## 4. Gaps between today's CoS and a top-level mesh bot

### 4.1 Persistence

- Mac host: one process, one token directory, one brain file, one `host` endpoint, 40-message history, turns
  serialized in memory (`docs/plans/cos-cloud-migration.md` section 2: "nothing in `CosAgent` carries a user id").
  A restart loses unfinished work. A held confirmation is held in process.
- Cloud (weftos-weaver): the strongest answer. One long-lived durable workflow per user (hook token
  `weaver-cos:<user>`), a run ends after 500 events and the next starts fresh from `cos_turns`; child task runs are
  rows in `cos_task_runs` with parent, status and cost (`workflows/cos.ts`; `README.md`). It exists but is shadow only,
  and the fact layer is read-only.
- What is missing for a top bot: a durable registry of the bots and sessions it supervises (identity, node, task,
  last heartbeat, last owner approval). I found no such table in the plan or in weftos-weaver. ADR-121's instance
  reporting (O2) would provide the data source but is not built.

### 4.2 Scheduling and follow-up

- Cloud plan: Workflow sleep for reminders and retries, Vercel Cron for housekeeping (`cos-cloud-migration.md`
  section 3.2 "Scheduling"). weftos-weaver has `app/api/cron`. I did not read what the cron does.
- Mac host: no scheduler found in `crates/weftos-cos/src`.
- Gap: "keep pushing a task along" needs a persistent task record with a next-check time and a stuck-detection
  rule. The weaver `task_spawn` child workflow is the nearest thing, but it runs research and plans inside the
  orchestrator, not work on another agent session.

### 4.3 Spawning and supervising bots on other nodes

- `work.kickoff` is a stub (section 1.5). The documented target is the ADR-112 team runtime (`weaver team up/down/ps`,
  agent bus with MCP tools, board claims, recycle, handoff = TM5), which is a phase, not code
  (`ADR-112` phases table; a grep of `crates` for `weaver team` finds only the CoS config comment and kickoff code).
- Mesh placement: a single governed placement layer for cogs, accelerator jobs and local inference is owner direction
  (memory `mesh-workload-placement-direction.md`, 2026-09-28) with a Proposed ADR. Agent sessions are not named as a
  workload kind in what I read. Decision D5.
- `SwarmCoordinator` in `crates/clawft-core/src/agent_bus/coordinator.rs` is flat fan-out and collect only
  (`docs/architecture/swarm-topology.md`). The names "hierarchical-coordinator" and similar are claude-flow prompts,
  not WeftOS runtime types. So there is no in-tree supervisor tree for the CoS to use.
- Node actions (ADR-108 P2): "queue/ack/result over the heartbeat; dashboard buttons" is the generic delivery path
  for commands to a machine. ADR-121 decision 6 says "starting is a queued node action the node confirms locally".
  That fits spawn-on-another-node, and the local-confirm rule means the owner's machines keep a veto. Status: ADR
  text; I did not verify implementation.

### 4.4 ACP control of Tapestry sessions

- Tapestry is a hard fork of xAI's grok-build; its TUI is an ACP client and `serve` already exposes the agent over
  ACP on a loopback WebSocket with a shared secret (`docs/grok-build-fork/plan.md:84`;
  `research/01-pager-tui.md` lines 9 to 15; `research/03-workspace-agent-runtime.md` section 4.5) [doc].
- Fork plan items that matter here: the relay (`agent/relay.rs`, `relay/sync.rs`) "lets a remote client drive a
  local agent"; participant identity on every event (Phase 1 to 2); subagents/tasks becoming bid-and-scored WeftOS
  tasks (deep-fork plan, Phase 2) [doc].
- The CoS has no ACP client. Its MCP server (`cos.say`) is the reverse direction: other agents driving the CoS. A
  top-level bot driving a session would need (a) an ACP client in the CoS host, or (b) Tapestry exposing a session
  as an MCP server or a mesh node the CoS addresses by `weftos://` name, plus (c) the `x.ai/*` namespace decision
  (`03-workspace-agent-runtime.md` item 9) so the wire is stable.
- Note the mixed picture: sessions of Claude Code and Codex are not ACP by default. The deep-fork plan's Phase 2
  "Multi-harness hub: same router serves Claude/Codex/Grok sessions" is about model routing, not session control.
  No document I found describes a uniform control channel to a running Claude Code or Codex session. The nearest
  existing hooks are the agent comms tools in this environment (`SendMessage`, weave-comms boards) and the
  team-spec agent bus (TM5, not built). Decision D4.

### 4.5 Approvals

- Today: one yes per action, in the same conversation, from the owner's own endpoints. `cos.confirm` over MCP only
  lifts a gate raised by the same programmatic endpoint and only on loopback. Phone taps are the plan's route for
  confirming from external agents (Q29: "confirm needs a phone tap") [doc].
- Q18 default: staged board proposals are applied "by the CoS after the owner's confirm, through the steward route;
  the steward lane when the owner is away" (`cos-cloud-migration.md` section 9). That grants the Steward standing
  authority while away, which is a policy change the owner has not recorded as decided.
- Missing for a top bot: an approval queue that groups many bot requests (a Tapestry session wants to run a command,
  a lane wants to merge) with the context, a time limit, and a default on silence. Today the confirm is a single
  `pending` slot (`GET /v1/cos/status` carries one held action).
- The repo diff gate (`scripts/diff-gate.sh`) shows the owner already treats some approvals as owner-only; the
  deep-fork handoff notes `DIFF_GATE_OWNER_APPROVED` is set by the owner, never by an agent
  (`docs/handoff-tapestry-phase1.md`; root `CLAUDE.md`). A top bot must never hold that variable.

### 4.6 Reporting to the owner on his channels

- Built: pad console, e-ink, Mac voice, glasses via Mentra scripts, `/phone` tabs.
- Planned: phone app foreground service, push notifications, SMS as default app, watch, Google Workspace SSO
  (`phone-app-scope-direction.md` [mem]); speech.v1 P0 from the phone node (`weftos-weaver`).
- Gaps: proactive notifications (the CoS is reactive); a channel preference and quiet-hours policy; a daily or
  on-event digest. Not found in the plan, except Q31 (spoken lead length) and Q35 (no backchannel in v1).
- Time zone: weftos-weaver has a recent fix "tell every turn the real local time" (commit `f98cd39`), so scheduling
  data already has a place to land.

### 4.7 Security and tenancy points specific to a top bot

- Prompt injection: AGENT.md says board text, history and fetched content are data, not instructions. A top bot
  reading other bots' transcripts has a much larger injection surface. `cos.say` output is already marked
  `data_trust: "untrusted"`; the same marking is needed on every supervised-session read.
- Credentials: the CoS never sees one (`AGENT.md`; tool layer reads the 0600 harness token file). Supervising other
  bots tempts an agent to forward tokens. The memory rule is to pass secrets by file path only (memory
  `secret-material-by-file-path.md`).
- Per-user, not shared: the cloud plan has "No shared bearers" and a per-user lease (`cos-cloud-migration.md`
  principles 6 and section 3.2). The owner's top bot is one user's CoS; sharing it with other people is a separate
  question under Q41 to Q43 on hosting.

---

## 5. Open decisions for the owner

Numbered D1 to D10 for this note; existing cloud-plan question numbers are in brackets where one applies.

| # | Decision | Options and my recommendation |
|---|---|---|
| D1 | What "top-level bot" means in the first release: owner-facing front door only (intake, status, approvals), or also the supervisor that starts and steers bot sessions | Recommend front door plus approvals first, then supervision of Tapestry sessions only. Everything else stays human-started |
| D2 | One CoS with a wider mandate, or a CoS plus a separate supervisor bot | The team spec limits the CoS to "kick off, not become". Recommend a new `supervisor` seat under the CoS (own `must_not` list), so the CoS stays thin and the supervision tools do not enter its 12-tool prompt (Q15, Q19 tool-count concern) |
| D3 | Where the always-on CoS runs: Vercel (decided 2026-10-13, Q1) versus a mesh node (PG or the GCP seed host) now that Tapestry is a WeftOS-native harness | Not yet reconciled. The Vercel orchestrator cannot open a loopback ACP socket to a Mac or xpc session. A mesh-node supervisor next to the sessions, with Vercel as the owner-facing orchestrator, matches "thin CoS, heavy work as services" |
| D4 | Control channel to non-Tapestry sessions (Claude Code, Codex): none, hooks plus message boards, or ACP wrappers | Not decided in any document I found. Without one, "keeps pushing it along across his instances" is limited to Tapestry |
| D5 | Are agent sessions a workload kind in the placement layer (so the CoS asks "run this on a node with a free GPU/sandbox" and governance decides)? | Matches the placement direction; needs the placement ADR to name it |
| D6 | Standing approvals: which action classes may a lane or the supervisor do without a fresh yes (for example `board.note`, read-only tool calls, merging to a feature branch), and what happens on silence | Recommend per-class policy stored with the team spec, off by default, owner-edited only. The hard rules stay: no commit to the trunk branch, the owner alone approves diff-gate and signing steps |
| D7 | Q18 default (the steward applies staged proposals while the owner is away): accept, change, or refuse | Needs an explicit owner answer; it is a standing delegation |
| D8 | Proactive reporting: which channel for which event (pad, e-ink, phone push, SMS, voice), quiet hours, digest cadence | Not specified anywhere. Needed before the CoS can speak first |
| D9 | Governance for lanes: wait for governance G0 and rule distribution to be fixed, or use the CoS gates and team-spec `must_not` lists as the first line | Recommend the second now, with an explicit marker that governance is not the enforcement point yet |
| D10 | Sequencing against the cloud migration: finish M2 (shadow to cloud), M4 (surfaces as nodes) first, or add Tapestry supervision to the Mac host now | The brief says the CoS replaces Grok Bot. A smaller path is a Mac-host `tapestry.*` tool set over ACP, behind confirm gates, and migrate later. Cost: more Mac-bound code to move at M7 |
| D11 | Naming and brand: the CoS is a per-person agent (ADR-121) while "bot above the bots" implies a role name, and Tapestry has its own brand search | Cosmetic, but it affects package ids (`agents/chief-of-staff`) and the `weftos://` name; decide once |

---

## 6. Suggested next steps for the Tapestry research

1. Read `crates/weftos-cos/src/agent.rs` and `conversation.rs` to confirm the turn loop limits (the cloud plan cites
   6 tool rounds and a 40-message history, `agent.rs:25,29,159,285`; I did not re-verify those lines).
2. Ask the Tapestry research lane (`research/01`, `research/03`) what an ACP session list and "send prompt to session"
   look like for a remote controller, using `x.ai/sessions/changed` and `origin.kind`/`origin.host`
   (`research/01-pager-tui.md:19`), since those fields already model remote origins.
3. Check ADR-108 P2 (node actions) in code, because "start a bot on a node, node confirms locally" is the likely
   spawn path.
4. Read the weftos-weaver `app/api/cron` handlers and `src/dispatch.ts` before assuming what scheduling exists there.
5. Confirm with the owner whether D1 and D2 apply before any tool design: they decide whether the work is a new
   MCP/ACP toolset in the existing CoS or a new supervisor agent.

## 7. Sources read

- `docs/adr/adr-118-chief-of-staff-console.md`; `adr-119-field-slate.md` (head only: the CoS console is its main
  display; no CoS logic); `adr-121-ai-org-versions-and-instances.md`; `adr-112-agent-teams-define-apply-run.md`
  (phases table only).
- `docs/guides/chief-of-staff.md` (all of it except a truncated mid-section on traces); `docs/plans/adr-118-cos-contract.md`
  (sections 1 to 3 head); `docs/plans/cos-cloud-migration.md` (sections 1 to 4 and 8 to 9); `docs/plans/phone-parent-node.md`
  (headings and status line); `docs/plans/cos-dashboard-bridge.md` (status line).
- `crates/weftos-cos/src/tools/mod.rs`, `tools/kickoff.rs` (via grep), `crates/weftos-cos-console/src/lib.rs`,
  `host/mod.rs`, `host/agent_client.rs`, `status.rs` (heads); `scripts/build.sh` (`cos-up` entry).
- `agents/chief-of-staff/AGENT.md`, `weftos-package.yaml`; `agents/teams/weftos-core/team.yaml`;
  `~/.claude/agents/{steward,doc-gardener,liber,mo,developer}.md` (front matter and rule zero); `~/.claude/skills/lead-doctrine/SKILL.md`.
- `~/dev/weftos-weaver/README.md`, `workflows/cos.ts` (head), `git log`.
- `docs/grok-build-fork/plan.md`, `research/01`, `03`, `08` (greps), `docs/plans/grok-build-deep-fork-plan-2026-11-02.md`,
  `docs/handoff-tapestry-phase1.md`; `docs/architecture/swarm-topology.md`; `docs/plans/governance-isop-spike.md`.
- Memory notes: `cos-always-on-pg-multitenant`, `cos-mcp-first-capabilities`, `cos-local-model-gotchas`,
  `glasses-phone-parent-node`, `phone-app-scope-direction`, `owner-agent-team-is-mine`, `mesh-workload-placement-direction`.
  Treated as owner direction, with code claims checked where marked.

Not read or not verified: the pad hardware leg on a real device, `crates/weftos-cos/src/agent.rs` internals,
weftos-weaver cron and dispatch code, whether ADR-108 P2 node actions or ADR-121 O2 instance reporting are implemented,
and any live Grok Bot behaviour.
