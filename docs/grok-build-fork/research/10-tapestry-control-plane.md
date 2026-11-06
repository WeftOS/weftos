# 10 - How the fork lets one top-level bot drive many agents across machines

Research note, 2026-11-06. Read-only. Source: `/Volumes/ai-models/research/tapestry`, branch `tapestry/phase0`. The `r17` worktree (`tapestry-wt/r17`, branch `tapestry/phase1-r17`) was compared with `diff -rq`, no git commands. Its only differences are the vendor-compat changes plus two trivial edits (a sort call in `roster.rs:153`, a test fixture), so every citation below holds for both trees. Nothing was built or run.

Path shorthand: `cg/` = `crates/codegen/`, `cm/` = `crates/common/`, both under the tapestry root. Docs are the user-guide pages in `cg/xai-grok-pager/docs/user-guide/`. "Not found" means I searched and did not find it. It does not mean it does not exist upstream. This note builds on `plan.md` rows R6, R10, R15, R16 and §3a, and on research 03, 05 and 08. It does not repeat them. The chief-of-staff side is in `11-cos-as-top-level-bot.md`.

## 0. Findings that change the picture

1. **The "Grok Bot" in this tree is a wire protocol and a tool list for a hosted service, not code.** The tree names it explicitly: "Grok Bot agents on the user's box" (`cm/xai-computer-hub-core/src/bot_tools.rs:54-70`), a hub subsystem of eleven `bot.*` methods (`cm/xai-tool-protocol/src/bot_relay.rs:15-29`, `cm/xai-tool-protocol/src/methods.rs:153-178`) and a third connection role `bot_client`, described as "Grok-main / X-chat client of the bot-relay subsystem" (`cm/xai-tool-protocol/src/connection.rs:6-15`). The service behind it (the per-user "box", its gateway, the agents on it, the `main agent` pointer) is not in the tree. Only the types are.
2. **The grok-build harness itself has no bot above sessions.** Its hierarchy is leader process, then sessions, then subagents capped at depth one. There is no concept that owns, schedules or re-prompts a set of sessions. Section 2.8 lists the closest things.
3. **The "process on each machine that becomes a proxy" exists in two forms**: the per-machine *leader* (a local ACP multiplexer, `cg/xai-grok-shell/src/leader/mod.rs:1-30`), and the *workspace exposure* that the leader can open to a hub as a tool server (`cg/xai-grok-shell/src/leader/server.rs:1109-1180`). The second is the real "this machine is reachable by a remote controller" mechanism. It is gated server-side per account (`cg/xai-grok-pager/src/app/cli.rs:136-141`, `cg/xai-grok-pager-bin/src/main.rs:495-520`) and the hub it talks to is not in the tree.
4. **Cross-machine session listing is a reserved shape, not a feature.** `RosterOrigin::Remote { host }` exists but "Only `Local` is produced today" (`cg/xai-grok-shell/src/agent/roster.rs:36-43`). The leader already has a seam for rows it did not host (`ExternalRoster`, `cg/xai-grok-shell/src/leader/roster_merge.rs:1-10`). That seam is where mesh bots would be published.
5. **The in-agent hub client is missing.** `crate::gateway_bridge` is referenced from `mvp_agent/agent_ops.rs:789-819`, `mvp_agent/session_setup.rs:436-438` and `mvp_agent/mod.rs`, but there is no `mod gateway_bridge` in `cg/xai-grok-shell/src/lib.rs` and no such file or directory in the tree (`find` found none). Those paths sit behind the `local-workspace` feature, which is off in the default feature set and on only in `default-bazel` (`cg/xai-grok-shell/Cargo.toml:23-30`, `cg/xai-grok-pager-bin/Cargo.toml:107`). `GROK_GATEWAY_URL` is parsed, warned about and ignored (`cg/xai-grok-shell-base/src/env.rs:37-54`). So "agent attaches to a hub-bound remote computer" cannot be exercised from this tree. What can be exercised is the provider direction: leader to hub.
6. **The Cursor worker door is compiled out.** `cursor_worker_stub.rs` answers every worker command with "not compiled in" (`cg/xai-grok-shell/src/leader/cursor_worker_stub.rs:1-5,9-24`; `COMPILED_IN` is false). The hub error enum still carries Cursor account-link states (`cm/xai-tool-protocol/src/bot_relay.rs:490-515`). Read together: the hosted bot product links to a Cursor account in some way I cannot establish from the tree.

## 1. Process topology

### 1.1 The entry points

`grok agent` takes four modes (`cg/xai-grok-pager/src/app/cli.rs:329-340`), dispatched at `cg/xai-grok-pager-bin/src/main.rs:1596-1650`.

| Mode | What runs | Transport to its client | Source |
|---|---|---|---|
| `agent stdio` | The agent, in this process, or via a leader when leader mode is on | JSON-RPC lines on stdin/stdout | `main.rs:1597`; guide `15-agent-mode.md:33-58` |
| `agent serve --bind 127.0.0.1:2419 --secret T` | The agent as a WebSocket server, **one `MvpAgent` shared across connections** | WS at `/ws`, bearer or `?server-key=` | `cli.rs:350-365`, `agent/server.rs:103-135,610-640` |
| `agent headless [--grok-ws-url U]` | An agent that dials *out* to a relay | WS client to the relay | `cli.rs:342-348`, `main.rs:1607-1612` |
| `agent leader` | The shared per-machine leader | Unix socket (named pipe on Windows) | `cli.rs:379-395`, `main.rs:1623-1685` |
| `workspace start/stop/pause/resume/status` | Not an agent. Asks the leader to expose a local workspace to a hub | Leader control frames | `cli.rs:136-141`, `main.rs:631-780` |
| `dashboard` | The TUI, opened on the multi-session view | In-process or leader | `cli.rs:143-145` |

Interactive `grok` and `grok -p` connect to a leader by default (`ClientMode::Stdio`) via `connect_or_spawn` (`cg/xai-grok-pager/src/acp/mod.rs:289-360`, `main.rs:1421-1446`). `-p` is a plain one-shot prompt that can resume by id or title (`14-headless-mode.md:19-30,329-365`). It is a client of the same agent, not a separate bot runtime.

### 1.2 The leader

The leader is one process per machine and per relay URL, hosting a single shared `MvpAgent` for all local clients: "single-leader-per-machine architecture where one leader process manages the agent state while multiple clients (TUI, IDE extensions, headless) communicate via Unix domain sockets" (`leader/mod.rs:1-30`).

- **Lock and socket.** `connect_or_spawn` builds a `LeaderLock` from the relay URL and takes a file lock (`leader/mod.rs:1374-1386`). The winner spawns the leader as a subprocess with `--relay-on-demand` and the relay URL (`leader/mod.rs:1626-1632`). Others wait and connect. The socket and lock are `~/.grok/leader.sock` and `leader.lock`. A non-default relay URL adds a hash suffix (`leader/lock.rs:15-33`). `GROK_LEADER_SOCKET` overrides both paths (`lock.rs:38-47`). Zombie leaders are evicted, at most 3 attempts per pid (`leader/mod.rs:1307-1310`).
- **Who may reclaim a leader.** A leader started without `--relay-on-demand` is treated as an externally supervised daemon (systemd, devbox) and is never reclaimed (`leader/mod.rs:93-96,540-543`). This is the mode a headless per-machine proxy would use.
- **Wire.** 4-byte big-endian length, then a JSON frame, max 64 MiB (`leader/protocol.rs:8-9,60-107`). Client frames are `Register{client_type, mode, capabilities}`, `Acp{payload}`, `Control{request_id, command}`, `Ping`, `Disconnect` (`protocol.rs:485-501`). Server frames include `Registered{client_id, ready, leader_capabilities}`, `Acp`, `ControlResult`, `ShuttingDown` (`protocol.rs:526-556`). `LEADER_PROTOCOL_VERSION` is 1 (`protocol.rs:174`).
- **Per-client capabilities.** A client says at `Register` whether it handles terminal, fs read/write, a status row, and user-message echo. The leader injects the matching flags into `session/new` and `session/load` per client (`protocol.rs:176-230`). A client that sets `terminal`/`fs_read`/`fs_write` receives those tool calls as ACP requests and runs them itself. This is how a remote GUI can be the "machine" for a session.
- **Control plane.** `ControlCommand` is a small list: `GetLeaderInfo`, CPU profile start/stop/status, `WorkspaceStart{hub_url, cwd}`, `WorkspacePause/Resume/Stop/Status`, `CursorWorker*`, `RelaunchForUpdate` (`protocol.rs:365-396`). There is no "start session" or "list sessions across leaders" here. Session work goes through ACP.
- **Internal ACP methods** the leader sends to its own agent: `x.ai/internal/{auth_cleared, evict_sessions, reload_all_mcp_servers, reload_models, reload_models_cache, reload_project_mcp_servers, reload_skills, reload_workflows}` (`protocol.rs:570-592`).
- **Binding and auth.** The Unix listener is `tokio::net::UnixListener::bind(path)` at `leader/server.rs:1522`. I found no peer-credential check and no explicit `chmod` in `leader/transport.rs` or `server.rs`. Access control is whatever the socket directory (`~/.grok`) allows. Not established beyond that.

### 1.3 `run_agent_server` (the WebSocket server)

`run_agent_server` binds an axum router with one route, `GET /ws` (`agent/server.rs:610-640`). A single `MvpAgent` is created on first connection and reused, so "session actors (and any in-flight prompts) survive client disconnects"; a reconnecting client calls `session/load` and ongoing work streams to the new connection (`server.rs:1-6`). Auth is one shared string: `Authorization: Bearer <secret>` or `?server-key=<secret>`, compared with `==` (`server.rs:99-135`). If `--secret` is omitted a random 12-character key is generated (`cli.rs:365-380`). The user guide's own warning: this is "a server you run yourself" (`15-agent-mode.md:93-95`). The agent runs `--always-approve` for unattended use (`15-agent-mode.md:11-27`).

`ServeArgs` also has `--remote <url>` "for proxy mode" (`cli.rs:356-358`), but `main.rs:1612-1622` builds `ServerConfig{bind_addr, secret}` only and never reads it. The proxy-mode flag is a stub in this tree.

### 1.4 The relay (`--grok-ws-url`)

The relay is an *outbound* WebSocket from a leader or headless agent to a relay host, so a remote browser or app can drive the local agent through it (`agent/relay.rs:1-5`; guide `15-agent-mode.md:97-105`). Facts:

- **Gate.** `RelayConfig::for_session` returns `None` unless the credential `is_xai_auth()` (an OIDC or external credential whose issuer is xAI's) and the key is non-empty. BYOK, API-key and non-xAI-issuer enterprise logins get no relay (`relay.rs:60-85`; `cg/xai-grok-login/src/model.rs:155-163`; `config.rs:169-171`). A leader with no eligible credential still serves local IPC clients (`agent/app.rs:578-612`).
- **Eager or on-demand.** A bare `agent leader` opens the relay at startup. A leader auto-spawned by a TUI opens it only when the first headless client registers (`agent/app.rs:578-612`; flag text at `cli.rs:383-388`). A hot-reloaded eligible token arms it later (`DeferredRelayArm`, `app.rs:618-650`). The comment on `spawn_leader_relay` says a bare leader must connect eagerly or "tooling reports 'No online agents'". The relay is how a remote controller finds a machine's agents.
- **Liveness.** 15 s keepalive pings, 60 s read-liveness deadline, 1 s to 60 s exponential backoff, 30 s connect timeout (`relay.rs:17-45`). Reconnect is automatic.
- **Message flow.** The relay forwards raw ACP JSON lines between the WS and the leader's agent boundary. `RosterListMerge` appends external rows to any `x.ai/sessions/list` response from IPC or relay, tracking pending request ids for 60 s (`roster_merge.rs:1-10,28`).
- **Session sync.** Separate modules push and pull session state through the cli-chat-proxy (`relay/sync.rs`, `remote/sync.rs`, `extensions/share.rs`). They are off in Phase 1 (plan R4). I did not read them further.

### 1.5 Computer hub, workspace server, workspace daemon

Detail on the hub protocol and its SDK is in 05. What matters here is who proxies what.

| Piece | Role | Source |
|---|---|---|
| **Computer hub** | JSON-RPC 2.0 over one WS per (url, principal); roles `harness`, `tool_server`, `bot_client`. Not in the tree | `cm/xai-tool-protocol/src/connection.rs:6-15`; 05 §1.3 |
| **Tool server** (the machine) | Registers tools plus one `workspace_rpc` tool with ~98 `workspace.*` methods. Identified by a `server_id` and a `host_kind` of `desktop`, `daemon` or `sandbox` | `cg/xai-grok-workspace/src/hub_server.rs:1-3`; `cm/xai-tool-protocol/src/frames.rs:396-398` |
| **Harness** (the controller) | `session_bind_server{server_id, cwd, metadata}`, then `tools.list` and `tool.call` | `frames.rs:652-666` |
| **`xai-workspace-server`** | Standalone binary for sandboxes. Defaults `--hub-url wss://computer-hub.grok.com/v1/tools`, reads OIDC credentials from `~/.grok/auth.json`, optional `--daemonize`, `--allow-insecure-ws` "only for a mesh-secured transport", `--confine-fs-to-workspace-root` on by default | `cg/xai-grok-workspace/src/bin/workspace_server.rs:1-4,95-215` |
| **`xai-grok-workspace-daemon`** | Only self-daemonize (double fork, `setsid`, pidfile lock) and a preview-proxy supervisor. It is not a protocol crate | `cg/xai-grok-workspace-daemon/src/lib.rs:1-15`; 03 summary item 5 |
| **Leader as tool server** | `WorkspaceStart{hub_url, cwd}` calls `connect_local_workspace`, with metadata `{source, hostname, cwd, device_id, host_kind: "daemon", platform}` and `server_id` = sanitized hostname | `leader/server.rs:1109-1180`; `cg/xai-grok-workspace/src/handle.rs:4498` |
| **Hub URL resolution** | CLI arg, else `[hub].url`, else compiled-in `wss://computer-hub.grok.com/v1/tools`. `[hub]` "does not enable agent-side harness/client connections" | `server.rs:1113-1117`; `cg/xai-grok-shell/src/agent/config.rs:575-591`; `cg/xai-grok-shell-base/src/env.rs:15-17` |
| **Workspace-client** | Typed `workspace.*` RPC client on a `ToolHarness`, the controller side of the above | `cg/xai-grok-workspace-client/src/lib.rs:1-12` |

So on each machine, a leader (or a bare `xai-workspace-server`) can offer that machine's files, git, shell and search to a hub. A controller binds to it by `server_id`. The leader exposes one workspace at a time (a single `exposure` slot, `server.rs:225-245,1119-1170`), with pause and resume that drain tool calls before dropping the hub link (`server.rs:1050-1075,1183-1250`). The leader also donates Prometheus metrics to the hub under the service name `grok_leader` (`server.rs:325-345,1168`). The leader's own sessions are not exposed to the hub. Only the workspace (tools) is. A hub-side controller drives *tools on a machine*, not *an agent on a machine*. Driving the agent is the relay's job.

The legacy path "bind a session to a hub server by `x.ai/cloud_server_id`" is hard-rejected: "Direct hub cloud removed; use Gateway (envId or existing-workspace attach)" (`cg/xai-grok-shell/src/agent/mvp_agent/mod.rs:94-107`). The replacement, `x.ai/local_workspace{mode: own|attach, server_id, cwd}` plus `cloud_existing_workspace`, resolves to `ComputerSession::ExistingWorkspace` and depends on the missing `gateway_bridge` (`mod.rs:168-215`).

### 1.6 Who proxies what

| Question | Answer in this tree |
|---|---|
| Who runs the agent loop and model calls? | The leader's `MvpAgent` on the machine where the work is. Never a hub |
| Who runs tools? | The machine's own process. With a client-hosted terminal/fs capability, the connected client runs them instead (`protocol.rs:176-230`) |
| Who lets a remote controller reach a machine's agent? | The relay (outbound WS, xAI-gated), or `agent serve` (inbound WS, shared secret) |
| Who lets a remote controller use a machine's tools? | The hub, with the machine as `tool_server` (leader `WorkspaceStart` or `xai-workspace-server`) |
| Who lists agents across machines? | Nothing in the tree (finding 4). The hosted `bot.roster` returns agents on one user's box (`bot_relay.rs:212-260`) |
| Who coordinates several machines' agents? | Not found in the tree |

## 2. The multi-agent surface

### 2.1 Subagents and `spawn_subagent`

- The primary session calls `spawn_subagent{prompt, description, run_in_background=true, isolation: none|worktree, resume_from, cwd}` (`16-subagents.md:140-155`). Each child is its own session with its own context. The parent gets a summary on completion.
- Types are `general-purpose`, `explore`, `plan` plus project, user and plugin agent definitions (`16-subagents.md:46-60`). Capability modes are `read-only`, `read-write`, `execute`, `all` (`16-subagents.md:190-200`). Roles and personas are TOML overlays (`16-subagents.md:63-130,262-285`).
- **Depth is one.** "A subagent cannot spawn its own subagents" (`16-subagents.md:392-396`).
- **Children are local.** Spawn and resume validate against the parent's session directory. `resume_from` requires a completed child "belonging to the current session" (`16-subagents.md:178-186`). The resolution crate says it "serves local hosts and any future remote spawn path that needs only pure resolution logic" (`cg/xai-grok-subagent-resolution/src/lib.rs:1-10`). That is a deliberate hook for remote spawn, with no remote implementation present.
- **Messaging.** `send_subagent_message` is off by default (`GROK_ACTIVE_AGENT_MESSAGES` or `[features] active_agent_messages`). The root can steer, queue or interject into a child. A child can message its parent but not the root. A "durable agent id targets another local subagent". Quotas are 4 in flight per pair and 32 outbound per attempt (`16-subagents.md:157-185`). Typed delivery lives in `cm/xai-message-delivery-core`: principals `Human | Agent | Runtime`, operations `Queue | Steer | Interject | InterruptAndSend`, opaque server-minted `AgentAddress` ("A session id is not an address") (`cm/xai-message-delivery-core/src/lib.rs:1-20`, `envelope.rs:1-25`, `address.rs:1-15`). Durable `AgentId` and `AttemptId` index resident root sessions in the `AgentDirectory` (`cg/xai-grok-shell/src/agent/mvp_agent/agent_directory.rs:11-50`).
- **ACP control of children:** `x.ai/subagent/{message, cancel, get, list_running}` (`cg/xai-grok-shell/src/extensions/task.rs:423-469`).

### 2.2 Background tasks, scheduler, monitor

- Background shell commands return a task id. Output is polled with `get_command_or_subagent_output`, up to 20 ids and a 1 hour wait cap. `kill_command_or_subagent` ends commands or children (`20-background-tasks.md:7-40`).
- `/loop` is a wrapper over `scheduler_create/list/delete`. `monitor` streams a script's lines as notifications, with `persistent: true` and automatic shutoff for noisy monitors (`20-background-tasks.md:54-145`). Code is in `cg/xai-grok-tools/src/implementations/grok_build/{scheduler,monitor,task}/`.
- **Completion wakes the agent.** Commands, subagents, monitors and loops can start a new turn, and the TUI shows "N commands, M monitors, K loops, J subagents still running" (`20-background-tasks.md:176-195`). This is the closest upstream thing to "keeps pushing it along". It happens inside one session.
- ACP: `x.ai/task/{list,kill}`, `x.ai/scheduler/delete`, notifications `x.ai/{task_backgrounded, task_completed, monitor_event, scheduled_task_created, scheduled_task_deleted, scheduled_task_fired, schedulerGeneration, schedulerRevision}` (`task.rs:364-409`; `tools/notification_bridge.rs`).

### 2.3 Goals and workflows

- `/goal <objective> [--budget <tokens>]` with `status|pause|resume|clear`. The agent works across rounds, and completion needs an independent evidence review (`04-slash-commands.md:277-291`).
- `update_goal{completed, message, blocked_reason}` is the model-facing report tool. Each call blocks on an ack from the session actor. The classifier verdict can be `ClassifierAchieved`, `NotAchieved`, `CapReached`, `Stalled`, `Blocked`, `CompletedWithoutClassifier` or fail-open (`cg/xai-grok-tools/src/implementations/grok_build/update_goal/mod.rs:1-80`).
- `xai-workflow` is a Rhai engine with journaled host calls and an agent budget (default 128, max 1,024). Workflows can run agents in parallel up to 1,024 (`cg/xai-workflow/src/lib.rs:1-20`; ACP `x.ai/workflows/list`).
- Goal and workflow state persist per session (`persisted_goal_mode`, `persisted_workflow_runs` in `mvp_agent/mod.rs`, `SessionSpawnOptions`).

### 2.4 Dashboard, active and foreign sessions

- **Dashboard** "lists every top-level session *in this pager process*: local sessions and forks", grouped by state; subagents are not listed (`23-dashboard.md:1-8`). Rows: Needs input, Working, Idle, Inactive, Completed, Failed. "Inactive" means roster-only sessions "owned by other pager processes this process has not loaded" (`23-dashboard.md:70-75`). You can dispatch a new agent, reply, answer permissions, pin, rename and stop from it (`23-dashboard.md:1-8,100-140`). State is a SQLite membership and layout store capped at a fixed capacity (`cg/xai-grok-dashboard-store/src/lib.rs:1-30`).
- **Roster API.** `x.ai/sessions/list` returns `RosterEntry{sessionId, title, cwd, isWorktree, sessionKind, modelId, reasoningEffort, yolo, activity, lastTurnSummary, resident, lastChangeUnixMs, origin}`. `x.ai/sessions/changed` broadcasts `{upserted, removed}`. Activities are `working, idle, needs_input, dormant, completed, dead`. The doc comment calls it "the multi-client FleetView dashboard" (`roster.rs:1-100`). This is the structure a mesh bot directory would reuse.
- **Active sessions** is a pid-checked registry of open TUIs in `~/.grok/active_sessions.json`, local to the machine (`cg/xai-grok-active-sessions/src/lib.rs:1-25`).
- **Foreign sessions** are read-only, metadata-only listings of Claude, Codex and Cursor sessions from their SQLite stores, 50 per tool and 30 days max (`cg/xai-grok-foreign-sessions/src/lib.rs:1-35`). It cannot drive them.

### 2.5 `xai-agent-lifecycle`

A host-agnostic set of contributor traits, not a lifecycle manager in the "start/stop agents" sense: command, session-lifecycle, turn-input and turn-lifecycle contributors, with data-only inputs and capabilities injected at install time, "they never own loop control" (`cg/xai-agent-lifecycle/src/lib.rs:1-25`). It is an extension seam for per-turn hooks (idle, turn done, abort), which suits a WeftOS journal or policy hook (see §5). `xai-grok-lifecycle` is unrelated: a pre-stop broker for the VM workspace server (`cg/xai-grok-lifecycle/src/lib.rs:1-20`).

### 2.6 "Agent profile"

"Agent profile" is an agent definition, not a bot. `AgentDefinition` is "portable agent identity, parsed from `.grok/agents/*.md`. Usable as a top-level agent or a subagent" (`cg/xai-grok-agent/src/config.rs:692-746`). It carries prompt mode, tool config, capability and permission mode, skills, tool allow and deny lists, effort, max turns, isolation, background flag and color. `--agent-profile <PATH>` loads one at startup (`15-agent-mode.md:63`). `session/new` `_meta.agentProfile` carries a name or JSON object (`15-agent-mode.md:196-210`; set by the pager at `cg/xai-grok-pager/src/app/effects/helpers.rs:533-536`). Personas and roles are per-subagent overlays (`16-subagents.md:12-26`).

### 2.7 What a "bot" is in upstream terms

In the grok-build harness: nothing. The word does not appear in the codegen crates (a search for `grok_bot`, `GrokBot`, `bot.` found only `cm/` hits and generated Swift and Kotlin). In the common crates "bot" means one thing: **a named, long-running agent on a user's hosted box, reached through the hub's bot-relay.**

- **Methods.** `bot.command{agentId, name, args}` (names and args are "upstream-verbatim", the hub does not type them), `bot.roster`, `bot.status`, `bot.transcript.offbox`, `bot.usage`, `bot.subscribe/unsubscribe{agentIds, fullFidelity}`, `bot.bindConversation{conversationId, agentIds, primary}`, `bot.presence{agentId, viewing}`, `bot.vncDescriptor{agentId} -> {vncUrl, expiresHint}`, and `bot.event` envelopes `{v, agentId, seq, channel, event, eventId}` (`bot_relay.rs:15-29,150-220,425-480,1094-1126`).
- **Lifecycle of the box.** `bot.roster` "may wake a hibernated box"; `bot.status` and `bot.transcript.offbox` "never wake the box". `BotRunState` is `absent | hibernated | running | unknown`. Errors include `box_waking`, `box_hibernated`, `box_migrating`, `box_recreating`, `computer_unavailable`, `usage_exhausted`, `no_plan` (`bot_relay.rs:166-260,490-530`).
- **Event channels.** Hub-owned `hub:turn_started`, `hub:turn_finished`, `hub:resync_required`. Everything else is passed through from the box (`bot_relay.rs:902-935`).
- **Agent identity.** Agents are addressed by `agentId` strings that the box mints. The roster row has `name`, `status` (`running | idle | unknown`), `viewerIsOwner`, `lastTurnAt` and avatar fields (`bot_relay.rs:212-250`).
- **A main agent exists as a pointer.** The only trace is an error reason: the upstream "refused `setMainAgent` because the main bot feature is not enabled for this account: `getMainAgent` still reads the pointer" (`bot_relay.rs:100-104`). So the hosted product has a settable "main agent" per account. Its semantics are not in the tree.
- **Harness tools for a controlling model.** Twelve ids, ten on by default: `bot_create_agent`, `bot_list_agents`, `bot_send_prompt`, `bot_get_agent_transcript[_page|_tail|_window]`, `bot_transcript_offbox`, `bot_await_turn`, `bot_search_agents`, plus `bot_voice_call_plan/tool` (opt-in) (`bot_tools.rs:8-52`). The descriptions encode the control loop: `bot_send_prompt` has `on_busy` of `supersede | reject | queue`, returns a *handle*, and "after a timeout or a missing notification, resume with `bot_await_turn` and the returned handle; never re-send" (`bot_tools.rs:54-90`). `bot_create_agent` agents "greet the user themselves"; they "cannot be deleted" (`bot_tools.rs:56-62`). The hub that registers these tools is not in the tree ("No production `ToolRegistry` impl is in the snapshot", 05 §1.2).
- **Per-command gating.** `command_rejected` reasons show the hub allowlists box commands (`not_yet_enabled`), checks `audience_unsupported` for shared agents, supports a "Live mode" that cannot interrupt or take attachments, and refuses oversize args (3 MiB) and attachments (25 MiB) (`bot_relay.rs:38-135`).

This is the closest match to what the owner describes: one controller that lists agents, sends them prompts, awaits turns, reads transcripts, binds conversations and shows presence. But it is a *client-visible contract*, not an implementation. The controller logic ("keeps pushing tasks along") is presumably in the hosted service or in the controlling model (Grok chat) using the `bot_*` tools. I found nothing in the tree that implements the pushing.

### 2.8 Is there a top-level bot above sessions?

Not in the harness. The nearest ingredients:

| Candidate | What it is | Why it is not a top-level bot |
|---|---|---|
| Leader | Owns all sessions on a machine and routes ACP | Routing and roster only. No goals, no re-prompting |
| `/goal` | A per-session autonomous loop with a verifier | One session. No cross-session state |
| Scheduler and monitor | Timers and event streams that wake a session | Same: inside one session |
| `AgentDefinition` | A profile usable as top-level or subagent | A config object |
| Hosted `main agent` pointer, `bot.bindConversation{primary}` | The product's notion of a primary agent per account or conversation | Contract only, no implementation |

A "top-level bot" for WeftOS is therefore new design, not a graft. §5 maps each ingredient to a seam.

## 3. The ACP surface

Base protocol is `agent-client-protocol` 0.10.4 with `unstable` (`Cargo.toml:123`). The agent implements these trait methods in `cg/xai-grok-shell/src/agent/mvp_agent/acp_agent.rs`:

| Base ACP method | Line |
|---|---|
| `initialize` | 130 |
| `authenticate` | 635 |
| `new_session` | 989 |
| `load_session` | 1002 |
| `list_sessions` | 1008 |
| `resume_session` | 1014 |
| `close_session` | 1020 |
| `prompt` | 1032 |
| `cancel` (notification) | 1878 |
| `set_session_mode` | 1944 |
| `set_session_model` | 1966 |
| `set_session_config_option` | 1972 |
| `ext_method` | 1983 |
| `ext_notification` | 2381 |

Streaming uses standard `session/update` with `sessionUpdate` of `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, `plan` (`15-agent-mode.md:116-126`). `session/set_config_option` accepts `model` and `reasoning_effort` and returns the whole option list, mirrored by a `config_option_update` notification. Boolean options are rejected (`15-agent-mode.md:160-185`).

### 3.1 Extension methods registered in code

The `ext_method` match at `acp_agent.rs:1997-2370` is the source of truth. The guide says the set is "non-exhaustive" (`15-agent-mode.md:140-145`). Exact names are listed where the dispatch names them; prefixes where the match uses `starts_with`.

| Area | Methods (exact or prefix) | Handler |
|---|---|---|
| Auth | `x.ai/getApiKey`, `x.ai/setApiKey`, prefix `x.ai/auth/` (`check_subscription`, `hydrate_team_capability`, ...) | `extensions/auth` |
| Sessions | `x.ai/session/{info, close, list, state, import, updates, load_history, search, rehydrate, resolve_local_for_worktree_resume, add_local_workspace, rename, delete, update_mcp_servers, fork, repair, usage}`, `x.ai/sessions/list`, `x.ai/workspaces/list`, `x.ai/models/list` | `handlers::{session, workspaces, models}`, `extensions::session_admin` etc. (2001-2045) |
| Prompt control | `x.ai/interject`, `x.ai/queue/{edit, hold_edit, release_edit, remove, reorder, clear, interject}` (handled in the notification path, 2507-2520), `x.ai/prompt_history`, `x.ai/suggest`, `x.ai/suggestPrompt`, `x.ai/btw`, `x.ai/recap`, prefix `x.ai/compact_conversation`, prefix `x.ai/rewind` | various |
| Subagents and tasks | prefix `x.ai/task/` (`list`, `kill`), `x.ai/scheduler/` (`delete`), `x.ai/subagent/` (`message`, `cancel`, `get`, `list_running`) | `extensions::task` (2321-2329) |
| Terminal and fs | prefix `x.ai/terminal/`, `x.ai/fs/{list, exists, read_file, write_file, delete_file}` | `extensions::{terminal, fs}` |
| Git | prefix `x.ai/git/`, `x.ai/git/worktree/*`, `x.ai/hunk-tracker/`, `x.ai/pr/` | via `WorkspaceOps` |
| Search and code | prefix `x.ai/search/`, `x.ai/code/`, `x.ai/bundle/` | |
| Extensions | prefix `x.ai/mcp/`, `x.ai/plugins/`, `x.ai/marketplace/`, `x.ai/hooks/`, `x.ai/skills/`, `x.ai/workflows/list`, `x.ai/commands/list`, `x.ai/skills/refresh-baseline`, memory `x.ai/memory/{flush, dream, rewrite, list, toggle, forget}` | |
| Cloud and billing (xAI) | `x.ai/cloud/{terminate, env/list, env/create, env/update, env/delete}`, `x.ai/billing`, `x.ai/auto-topup-rule`, `x.ai/share_session`, `x.ai/privacy/setCodingDataRetention`, `x.ai/consent/record`, `x.ai/rollout/survey`, `x.ai/feedback*`, `x.ai/review*` | xAI-coupled |
| Debug and internal | prefix `x.ai/debug/`, `x.ai/internal/*` | |
| Fallback | any other `x.ai/...` returns `method_not_found` ("unknown ACP extension method") | 2367 |

`ext_notification` (client to agent) handles `x.ai/yolo_mode_changed` (per-client yolo/auto toggles for matching sessions), `x.ai/permissions/reset`, `x.ai/internal/evict_sessions`, `x.ai/toggle_plan_mode`, and `x.ai/queue/*` edits (`acp_agent.rs:2381-2520`).

### 3.2 Notifications from agent to client (names found in code)

`x.ai/session_notification` (the most used; 111 string hits, carries diff review, retry state, auto-compact) and `x.ai/session/update`, `x.ai/session/prompt_complete`, `x.ai/sessions/changed`, `x.ai/queue/changed`, `x.ai/models/update`, `x.ai/mcp/{servers_updated, server_status, tools_changed, init_progress, elicit, elicit_complete}`, `x.ai/ask_user_question`, `x.ai/exit_plan_mode`, `x.ai/folder_trust/request`, `x.ai/hooks/event`, `x.ai/task_backgrounded`, `x.ai/task_completed`, `x.ai/monitor_event`, `x.ai/scheduled_task_*`, `x.ai/scheduler{Generation,Revision}`, `x.ai/announcements/update`, `x.ai/leader/version_mismatch`, `x.ai/leader_reconnected`, `x.ai/fs_notify`, `x.ai/fs/index[/delta]`, `x.ai/search/fuzzy/status`, `x.ai/git/worktree/status`, `x.ai/git_head_changed`, `x.ai/code/status`. Found by pattern match over `cg/` (`rg '"x.ai/...'`). I did not trace each emitter, so treat this as the registered vocabulary, not a guarantee that each fires in this build.

### 3.3 `_meta` keys

On `session/new` and `session/load`: `yoloMode`, `autoMode`, `agentProfile`, `systemPromptOverride`, `rules`, `modelId`, `sessionId` (a client-chosen UUID, validated, `mvp_agent/session_setup.rs:455-470`), `x.ai/local_workspace`, `x.ai/cloud_existing_workspace`, `x.ai/cloud_server_id` (hard-rejected), `clientIdentifier`, `clientSource`, `clientType`, `sessionKind`, `codeNavEnabled`, `traceparent` (`15-agent-mode.md:196-210`; `mvp_agent/mod.rs`; `session_setup.rs`). The leader injects `clientTerminal`, `clientFsRead`, `clientFsWrite`, `clientStatusLine`, `clientUserMessageEcho` and a default `modelId` per registered client (`protocol.rs:176-230`).

### 3.4 What a GUI or bot controller needs from this

- **Connect**: Unix socket to the leader (`Register`, then `Acp` frames) or `ws://host:2419/ws` with a bearer. The egui wrapper over WS needs no leader framing.
- **Enumerate**: `x.ai/sessions/list` plus `x.ai/sessions/changed`. Shape in `roster.rs`.
- **Drive**: `session/new` (with `_meta`), `session/prompt`, `session/cancel`, `x.ai/interject`, `x.ai/queue/*`, `x.ai/session/{fork, close, rename}`.
- **Steer children**: `x.ai/subagent/{message, cancel, get, list_running}`, `x.ai/task/{list, kill}`.
- **Approve**: ACP permission requests, `x.ai/ask_user_question`, `x.ai/exit_plan_mode`, `x.ai/folder_trust/request`.
- **Watch**: `session/update`, `x.ai/session_notification`, `x.ai/task_*`, `x.ai/monitor_event`.
- **Host tools on the client** (so the GUI machine is the computer): advertise `terminal` and `fs_read/fs_write` at `Register` or `initialize` (`protocol.rs:176-230`).

## 4. Identity and authority assumed today

| Piece | Credential and authority | Source |
|---|---|---|
| Leader socket | None beyond filesystem access to `~/.grok`. No peer-credential check found. Anyone who can open the socket can send ACP and control frames, including `WorkspaceStart` | `leader/server.rs:1522`; `transport.rs:1-10` |
| `agent serve` | One shared string, `==` comparison, no expiry, no per-client identity. Generated 12 characters if omitted (`cli.rs:365-380`). `?server-key=` in the URL means it can leak into logs | `agent/server.rs:99-135` |
| Relay | The xAI login bearer. Gate is `is_xai_auth` (xAI issuer). The token header and origin come from `GrokComConfig`. The `-32000` code is treated as an auth error and triggers recovery | `relay.rs:60-85`; `login/model.rs:155-163` |
| Hub, provider side | `LeaderAuthProvider`: the leader's `AuthManager` token, fetched on each (re)connect. Identity is `GrokAuth.team_id` mapped to a `"Team"` principal, else the user's principal fields. A background refresh runs when the token is expired | `leader/server.rs:240-290` |
| Hub, `host_kind` | The leader sends `host_kind: "daemon"` in metadata. 05 records that the hub assigns the real `host_kind` from the minter of the credential | `server.rs:1130-1140`; 05 §1.1 |
| Hub, standalone server | OIDC credentials from `~/.grok/auth.json` and an in-band `auth.refresh`. `--allow-insecure-ws` exists "only for a mesh-secured transport; the bearer crosses the network otherwise" | `workspace_server.rs:1-4,100-125`; 05 §1.3 |
| `grok workspace` command | Enabled "server-side per account"; local override `GROK_WORKSPACE_COMMAND=1` | `cli.rs:136-141`; `main.rs:495-520` |
| Bot relay | The xAI account. Errors show a link to a Cursor account (`link_required`, `consent_required`, `enterprise_unsupported`, `legacy_privacy_unsupported`, ...), an entitlement (`no_plan`, `usage_exhausted`) and per-agent audience (`viewerIsOwner`) | `bot_relay.rs:490-530,212-250` |
| Session-to-session | Session ids and durable `AgentId`s are not capabilities. `AgentAddress` is a server-minted token ("a session id is not an address") | `message-delivery-core/src/address.rs:1-15` |
| Per-client origin | `origin_client` (product, from `clientIdentifier` or `clientSource`) is stored per session and used to scope yolo and auto toggles to "matching sessions" | `acp_agent.rs:2381-2440` |
| Tool authority | Permission rules (strictest wins), folder trust, per-command sandbox (macOS Seatbelt only for per-command enforcement, per 03), hooks | 03 summary item 6 |
| Local ACP clients | They set yolo, model and terminal capabilities themselves. The leader trusts the `Register` payload | `protocol.rs:176-230` |

Net effect: authority upstream is "the local user, via filesystem access to a socket", "whoever holds the serve secret", or "the xAI account, via a bearer". There is no per-controller identity, delegation chain or audit record on the leader or serve paths. The relay, hub and bot relay all hang on the xAI account and the hosted service.

## 5. Mapping: upstream piece to WeftOS seam

Status key: **exists** (WeftOS code present, per 08 or checked here), **planned** (a `plan.md` row or ADR names it), **new** (nothing named yet). WeftOS evidence: `crates/clawft-weave/src/capability.rs:116-119` (`agent.spawn/stop/send` are Write-class RPCs, `agent.list` Read), `crates/clawft-kernel/src/cluster.rs:2372` (`cluster_peers.json`), `crates/clawft-core/src/agent/{gate,effects,identity}.rs`, `crates/clawft-kernel/src/exposure/`, and the rest as cited in 08.

| # | Upstream piece | WeftOS replacement or seam | Status |
|---|---|---|---|
| 1 | Leader process: one per machine, one shared `MvpAgent`, Unix socket, lock | Keep it as the per-machine engine host. The mesh daemon (one per machine, cluster peers) supervises it as a long-lived service. A leader started without `--relay-on-demand` is "externally supervised" and never reclaimed (`leader/mod.rs:540-543`), which is the right mode | partial: plan R10 and §4 Phase 3 name machines, not the supervision. **New**: a daemon-managed leader unit |
| 2 | Leader IPC (`Register/Acp/Control`, 64 MiB frames) | Local only. Do not expose it on the mesh. The mesh-facing surface is ACP (row 3) | exists upstream; WeftOS needs nothing |
| 3 | `agent serve` WS plus shared secret | The ACP endpoint for the egui wrapper. Replace the shared string with a WeftOS capability token (the MCP HTTP/SSE listener already issues bearer capability tokens, 08 seam 1/MCP). Bind to the node's mesh address only | **New** (token check at `agent/server.rs:103`); the wrapper is planned (brief) |
| 4 | Relay (`--grok-ws-url`, `RelayConfig`, `spawn_leader_relay`) | A mesh `SessionChannel`: the relay's job (reach a machine's agents without inbound ports) becomes a topic on the mesh, via cogbus topic frames (08 seam 2b) or an outbound WS to the hub node. The xAI gate (`for_session`) is removed by R2/R4 | **planned** (R16 §3a item 2, R4) |
| 5 | Computer hub (~8 methods the client view needs) | WeftOS hub, one per mesh, built on `xai-computer-hub-core` | **planned** (R10) |
| 6 | Hub tool server: leader `WorkspaceStart`, `xai-workspace-server` | The same binaries, pointed at the WeftOS hub. Needs: the `grok workspace` account gate removed (`main.rs:495-520`), `[hub].url` set, a WeftOS-minted credential (the `AuthProvider` trait at `leader/server.rs:240-290` is the seam), and `host_kind` assigned by the hub | **planned** (R10); **new**: gate override and credential provider |
| 7 | Workspace RPC (`workspace.*` ~98 methods, fs, git, search) | Served by the same code over the hub. The Linux per-command sandbox backend and the scoped RustFS view are separate rows | **planned** (R9, R10) |
| 8 | Missing `gateway_bridge` (in-agent hub client, `x.ai/local_workspace` attach) | Write our own attach path: a session `_meta` intent resolves a WeftOS node and `server_id`, then `session_bind_server`. Or use the planned `Computer` variant at `spawn.rs:784-810` | **planned** (R10 "in-process alternative"); the `mvp_agent/mod.rs:168-215` intent parsing is the entry |
| 9 | Roster: `x.ai/sessions/list/changed`, `RosterEntry`, `RosterOrigin::Remote{host}`, `ExternalRoster` | The mesh-wide bot directory. Rows from other nodes (cluster peers, daemon `agent.list` per node) enter through `ExternalRoster` with `origin: Remote{host}`. No change to the wire shape or the TUI list | **planned** in outline (R6 "AgentLocation ... roster"); **new**: the cross-node aggregator. 08 confirms there is no mesh-wide "list the bots" query |
| 10 | Pager `AgentLocation::{Thread, Leader}` (`acp/mod.rs:68-73`) | A third variant for a remote mesh agent (`MeshBot`), so the pager's `AcpConnection` can attach to a bot on another node | **planned** (R6 phase 3) |
| 11 | Dashboard (this process's top-level sessions, inactive roster) | The CoS operating view, reading the same roster plus WeftOS dashboard-board state. In the egui wrapper this is the primary screen | **new** (wrapper) |
| 12 | Subagents (`spawn_subagent`, depth 1, local, `x.ai/subagent/*`) | Local children stay local. A mesh child is a `ChildRunner` decorator that places the child on another node | **planned** later (R15). `xai-grok-subagent-resolution` is the designed hook for "future remote spawn" |
| 13 | Message delivery core (`Principal`, `Operation`, `AgentAddress`) | Map `Principal::{Human, Agent, Runtime}` to WeftOS actor identity, `Operation` to `agent.send` modes, `AgentAddress` to a WeftOS-minted capability. `agent.send` is Write-class (`capability.rs:119`) | **new** mapping; the typed envelope saves design work |
| 14 | `/goal` plus `update_goal` plus verifier | The unit of work a CoS hands to a bot: a goal with a token budget and evidence-checked completion. The WeftOS dashboard board stays the authoritative tracker (project rule), so `update_goal` should mirror state to a ticket via the board CLI or the MCP control profile | **new** (no row) |
| 15 | Scheduler, `/loop`, `monitor` | WeftOS `cron.add` (daemon RPC named in `clawft-weave/tests/project_supervisor_support/rpc_test.rs:179`) and placed workloads for periodic checks across nodes. Local scheduler stays for in-session loops | **exists** (cron RPC); **new**: bridge |
| 16 | Hosted `bot.*` relay contract (roster, command, subscribe, bindConversation, presence, event, usage) | A WeftOS "bot relay" service with the same method names and the same `BotEventEnvelope`, backed by the daemon `agent.list/spawn/send`, the roster aggregator (row 9) and mesh topics for events. A WeftOS-side `bot_client` role for the CoS. Keep names stable so the generated Swift/Kotlin types (`cm/xai-tool-protocol/generated/`) and the closed error enum can be reused | **new**. R6 and R16 point at it without naming it; `11-cos-as-top-level-bot.md` covers the CoS side |
| 17 | `bot_*` harness tools (`bot_create_agent`, `bot_list_agents`, `bot_send_prompt`, `bot_await_turn`, ...) | A `weft mcp-server` profile exposing the same ten tools to the CoS. The `send_prompt` handle plus `await_turn` pattern, `on_busy` modes and "never re-send after timeout" are worth copying verbatim | **planned in part** (ADR-076 `agent_list`/`agent_get`, R6); the rest **new** |
| 18 | `AgentDefinition` / `--agent-profile` | The WeftOS agent catalog (`agents/<id>/`, `agents/catalog.json`) materialised to a plugin dir | **planned** (R6 step 1) |
| 19 | Session journal (`events.jsonl`, `EventWriter::emit`) and `xai-agent-lifecycle` contributors | The chain: signed turn/session digests via `chain.append`. The turn-lifecycle contributor trait is the hook point for done/abort events | **planned** (R8) |
| 20 | Permissions (strictest-wins layers), `ask_user_question`, folder trust | WeftOS governance (`GateBackend` Permit/Defer/Deny) as one managed layer; `EffectGate` at tool calls. A remote controller's approvals arrive as ACP permission replies, so the controller identity must be recorded on the receipt | **planned** (R9, R17); G0 rule-order bug must be re-verified first (plan §4) |
| 21 | Model roles | Gateway roles `infer.<role>`; the CoS picks a role per bot | **planned** (R3, R18); **exists** (ADR-099/101) |
| 22 | Hosted box lifecycle (`absent/hibernated/running`, `box_waking`) | Daemon service state per node; "wake" is a placement or start. The error enum is a ready vocabulary | **new** |
| 23 | VNC descriptor, `HOST_KIND_DESKTOP`, "connect to desktops" | The live-view desktop agent note (`features/live-view-desktop-agent.md`): a node streaming the screen with input commands. Upstream has no computer-use tool pack (05 summary item 1), only a VNC URL contract | **new** (noted, not scheduled) |
| 24 | Files: `x.ai/fs/*`, workspace RPC fs, worktrees, `grok clone` (Grove) | The mesh object store or RustFS "computer" filesystem; the per-bot working tree sits there. `x.ai/git/worktree/*` is the way to give each bot an isolated tree | **planned** (R9 scoped view, R10 "Computer" variant) |
| 25 | Identity: xAI account, hub bearer, serve secret | WeftOS node and agent keys (`AgentRegistry`: agent id to Ed25519 key, proof of possession, in-memory, per node), mesh admission, capability tokens | **exists** per node; **new**: durable agent identity across restarts and nodes (08 seam 1a, plan "joined agent directory") |

### 5.1 The shape this suggests

Two layers, matching what upstream already separates:

- **Machine layer (reuse upstream).** Per machine: one daemon-supervised leader (rows 1, 2), optionally exposed as a tool server on the WeftOS hub (rows 5-7), reachable by ACP over a capability-token WS (row 3). A controller that only needs *tools* uses the hub. A controller that needs the *agent* uses ACP.
- **Bot layer (new, with the hosted contract as a template).** One WeftOS service that owns the directory (row 9), the command and event contract (row 16) and the controller tools (row 17). The CoS is a `bot_client` of it. Mesh bots are leader sessions that the service has published into `ExternalRoster`. Governance and the chain sit on commands, not on ACP frames (rows 19, 20).

## 6. Risks and unknowns for "mesh bots"

1. **The hosted controller is not in the tree.** Everything about how a Grok Bot "keeps pushing" is inferred from wire names and tool descriptions. If we model our CoS on the contract we copy the shape, but we do not copy behavior (retry policy, how the box decides to wake, what `setMainAgent` does). Each needs a WeftOS-side spec of its own. *Unknown*: whether the owner's daily workflow depends on features of the hosted box (voice calls, X chat entry, Cursor linkage) that have no WeftOS equivalent.
2. **No cross-machine roster upstream.** `RosterOrigin::Remote` is reserved but unproduced (`roster.rs:36-43`). The aggregator, its consistency model (a node dropping off mid-turn), and de-duplication by session id are all ours. Session ids are UUIDs chosen by the client (`session_setup.rs:455-470`), so collisions across nodes are unlikely but not designed out.
3. **Single leader per machine and per relay URL.** The lock key includes the relay URL hash (`lock.rs:15-33`). Two projects, tenants or Unix users on one machine share one agent state unless `GROK_LEADER_SOCKET` and `GROK_HOME` differ. This collides with the client-isolation rules (per-client user accounts). A mesh bot host needs one leader per principal.
4. **The leader socket has no authentication of its own** (§4). A WeftOS service that exposes ACP on the mesh must never forward leader control frames, since `WorkspaceStart` lets a caller attach the machine to any hub URL. Place a governed ACP proxy in front of the leader instead of exposing the leader.
5. **`agent serve` is weak as a remote surface.** Shared secret, no expiry, query-string variant, one `MvpAgent` for all connections (so every connected client sees and can steer every session). Fine for one owner; wrong for multiple bots or participants without per-connection scoping. The proxy-mode flag is dead (`cli.rs:356-358`).
6. **The in-agent hub path is missing.** An agent cannot attach to a hub computer from this tree (`gateway_bridge`, finding 5). Plan R10 assumes the "Computer variant" alternative. That is real work at `spawn.rs:784-810`, and it touches a hot file.
7. **`grok workspace` is gated server-side by account** (`main.rs:495-520`). The `GROK_WORKSPACE_COMMAND=1` override works locally, but the gate must be removed at the seam. Otherwise the feature silently reports "disabled" when no xAI remote settings arrive.
8. **Depth-one subagents and local-only children.** A CoS that wants a tree (CoS, bot, worker) cannot get it from `spawn_subagent`. Bots must be peers under the CoS rather than nested, and the CoS needs its own bookkeeping. Cross-node children depend on R15, and the graduation bar for that work is unmet (08 item 9).
9. **Subagent messaging is off by default and local** (`16-subagents.md:157-185`). Agent-to-agent steering on the mesh needs the message-delivery types plus a transport. Quotas are per sender and in memory, so they reset on restart.
10. **Goal verification costs model calls and can fail open.** `ClassifierFailOpenAchieved` treats an infrastructure failure as "achieved" (`update_goal/mod.rs:60-65`). A governed "done" signal needs that policy flipped, and the verifier needs a model role (R18).
11. **Event delivery is not durable across the leader.** Notifications are push-only. The hub bot relay compensates with `seq`, `hub:resync_required` and offbox transcripts. A mesh bot service needs the same, plus the chain digests, so a controller that was offline can resync.
12. **Identity continuity.** Upstream session ids and `AgentId`s survive restarts via persistence, but WeftOS's `AgentRegistry` is in-memory and node-local (08 seam 1a). Mapping a durable bot name to a stable key is open (plan "joined agent directory", needed by Phase 2).
13. **Trust boundary of `Register` capabilities.** A client that says it handles `terminal` receives shell execution requests (`protocol.rs:176-230`). Whoever connects as the GUI becomes the machine for that session. That is correct for the egui wrapper and dangerous for any untrusted participant (R16 §3a item 4).
14. **Hot-file edits.** The seams above touch `acp/mod.rs`, `leader/server.rs`, `agent/server.rs`, `main.rs` and `mvp_agent/mod.rs`. Plan §3 asks for new files beside upstream with minimal in-place edits. Rows 3, 6, 8 and 10 each need an in-place edit.
15. **License and brand surface.** The `bot.*` contract names a third party (Cursor account links) and a trade name ("Grok Bot"). Reusing method names for a WeftOS service is a wire choice. Using the product name is not allowed by plan R14 and 07. Use neutral names (for example `mesh.bot.*`) and keep a compatibility table.
16. **Not established.** Whether `xai-workspace-server` and the leader exposure can both be active on one machine (the hub's `ServerIdCollision` and `ServerIdInUse` errors suggest not, with the same `server_id`; `cm/xai-tool-protocol/src/registry_error.rs:32-37`). The behavior of `session_attach_server` across hub instances (`frames.rs:700-726`). Whether the leader's relay frames carry any identity of the remote controller (I did not read the relay's inbound handler beyond its forwarding). And the behavior of `x.ai/session/*` ids when the same session is loaded by two clients (the code says subscribers share a session, `protocol.rs:200-225`, but I did not read the fan-out).
