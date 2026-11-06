# 13. How the owner uses "Grok Bot" today

Status: research, read-only evidence pass, 2026-11-06. Audience: the Tapestry / CoS replacement design.
Evidence: Claude Code transcripts (`~/.claude/projects/*/*.jsonl`), `~/.grok/` config and `.grokbot/` threads, the live `weave-comms` boards, and the per-project memory files. Quotes are one line or less. No client business content, tokens or contact data are copied.

Counts below come from `grep`/python passes over the transcripts. They include some noise (a keyword matched inside tool output or a skill listing), so read them as orders of magnitude, not audited totals. Where I could not find evidence I say so.

## 1. Topology today

There is not one "Grok Bot". There are at least three roles that all run on grok-build (or are reached through it), plus the Claude and Codex instances they steer.

```
Mathew (phone / desk)
   |
   +-- "WeftOS Cogs Bot"   relay: Mathew's replies arrive in a Claude session as
   |                       "[Mathew via WeftOS Cogs Bot] <text>" (this repo's lead session)
   |
   +-- Voice               Grok session, "Mathew's primary assistant"; routes work to other bots
   |        \ file threads: ~/.grok/.grokbot/<project>/YYYYMMDD-topic.md, turn-taking
   |
   +-- Client A HQ          Grok session (tmux pane on the Mac "<mac-host>"), "chief of staff for the
   |   (client-a-hq)        Client A project"; manager of the Claude lead and Codex for that project
   |       |  weave-comms board `client-<project-a>`  (posts "HQ loop HH:MM ET ...")
   |       |  tmux paste-nudge / capture-pane into Claude and Codex panes
   |       +--> Claude lead session (<mac-host>)   --> its own teammates (Stew, Doc, build/review lanes)
   |       +--> Codex session (tmux backend:3) --> headless workers / worktrees
   |
   +-- Client B bot   Grok session for a second client project (Client B); same thread file protocol
```

Instances the bot layer touches:

| Instance | How reached | Evidence |
|---|---|---|
| Claude Code lead session per project (Client A, WeftOS, RuView, ruflo, bones, ace) | tmux paste-nudge from HQ; weave-comms board; `.claude/codex_comms.md`; Claude's own SendMessage to named lanes | `HQ loop` posts say "Nudged: finish GO/NO-GO on DRAFT #2337" |
| Codex session (tmux pane `backend:3`) | paste-nudge; `codex_comms.md` file; HQ notes "no CLI TUI in backend, paste-nudge" | HQ 07:36 ET 2026-11-06 |
| Other Grok sessions | `~/.grok/active_sessions.json`, tmux panes (llm, hardware-designer, ruvector) | memory: Grok sessions listed by tmux pane |
| Hosts: Mac (<mac-host>), PG (photo-gallery), xpc (aepod-xpc), cog0, Pi 5 | per-session ssh, WeftOS mesh, bot checks `connected:false` | HQ: "<mac-host> offline (connected:false)... cannot read codex_comms, capture-pane, or nudge" |

Channels, by volume of use in the transcripts:

1. Claude's own agent-team messages (`<teammate-message>` ~58k occurrences, almost all inside the Client A lead session's own lanes and stewards). This is the Claude lead layer under the bot, not the bot itself.
2. weave-comms boards. `client-<project-a>` has 1,146 posts since 2026-10-30; the other boards (`client-<project-b>`, `dev-ruflo`, `dev-weftos-mesh`, `dev-networknavigator`, `general`) have 2 to 5 posts each. So the bot loop is real in one project and barely used elsewhere.
3. `<cross-session-message>`: about 1,240 occurrences across projects (Client A ~625, WeftOS ~508).
4. A relay that wraps Mathew's replies: `[Mathew via WeftOS Cogs Bot]`, 56 occurrences / 44 distinct messages in the WeftOS lead session, 2026-11-03 to 2026-11-05. Not found in any other project's transcripts.
5. File threads: `~/.grok/.grokbot/{<client-a>-hq,<client-b>}/` (introductions plus topic files, each with a `threads.md` index; started by the initiator, topic needs owner acceptance).
6. Scheduled prompts: "Scheduled upstream PR check, standing owner approval (2026-10-30)" appears 332 times in the WeftOS lead session (a 2-hour cron on upstream PRs).
7. `.claude/codex_comms.md` (append-only file, entries `### <UTC> — <from> → <to> — ASK|HANDOFF|CLAIM|DONE|CONCERN|ACK|FYI`).

## 2. What Grok is configured with (`~/.grok/`)

- Models: a block of local-model entries (Qwen3-Coder variants on :8081, Qwen3-Next planner :8082, gpt-oss-120b :8083, small Granite/Llama tiers, Gemma-4 12B and Devstral via Ollama, llama.cpp :8090). The xAI hosted model is the default.
- MCP servers in `config.toml` (names only): `fm1-isobar`, `ruos-fleet`, `ruflo-federation`, `cognitum`, `cognitum-seed`, `parts`. Logs in `logs/mcp/` additionally show `claude-flow`, `codegraph`, `context7`, `flow-nexus`, `gcloud`, `paper-search`, `agentic-payments`.
- Agents (`agents/`, 18 files): developer, reviewer, tester, doc-gardener, liber, mo, steward, researcher, durable-workflow-documenter, four `engraph-*`, four `ruflo-*`.
- Skills: adversarial-review, apollo, board-steward, build-lane, deck, doc-garden, durable-workflow-docs, engram, engraph, humanize, lead-doctrine, memory-routing, playwright, prove-it-bites, purpose-and-voice, rolodex, ruflo-federation, ruos-fleet-ops, seed-image, tree. I did not find `agent-teams-grok`, `handoff` or `metaharness-tasks` installed under `~/.grok/skills/` today.
- Commands: deck, durable-workflow-docs, engraph, tree.
- Marketplaces: xAI Official, ruvnet-brain, ruflo. Status line is a project script hook.
- Sessions: `sessions/` holds one folder per cwd (34 cwds; the WeftOS cwd has 47 sessions, llm 21, Client A 8). `active_sessions.json` listed one live session (hardware_designer) at read time.
- Loops/schedules: none configured in `config.toml`. The loop behaviour lives in the session prompt of Client A HQ (its introduction says "I drive a check every 20 minutes") and in the Claude-side cron. I could not read the HQ session prompt itself.
- Worktrees: `~/.grok/worktrees` is a symlink to the external drive (`/Volumes/ai-models/grok-worktrees`).

## 3. Interaction patterns with counts and paraphrases

### 3.1 Task assignment

- Mathew to bot, high level. "The grokbot is Client A HQ... your direct report and manager" (2026-10-30, as recorded in memory). Mathew wants HQ to coordinate Claude, Codex and harnesses so he is not the relay for routine decisions.
- Bot to lane, concrete. HQ nudges name a PR, a SHA and the next step: "finish GO/NO-GO on DRAFT #2337 (bd9ef5ecc)... then staging fresh-upload proof, v0.9.30 notes, prod retest". Counted: about 210 "nudged" lines in Client A transcripts.
- Relay to WeftOS lead, instruction style. Examples of relayed task text: "Go ahead and start Tapestry Phase 0 per the plan", "update the Electron apps on xpc", "re-run the PUT curve with the audit target configured", "After the trial, run the Tapestry spike gate tests".
- Bounded-task rule (2026-11-03 20:58 ET): "use Grok ONLY for heavy, bounded tasks". Earlier that evening sprint planning had moved into a Grok pane and was reversed four hours later.

### 3.2 Approvals and decisions

- The relay carries batched decisions, usually numbered: "All three approved: (1)...", "Answers: (1)...", "Phase 0 decisions: (1)...", "Decisions: (1) keep the Mac model server... (2) keep the PG RustFS". About 14 of 44 relayed messages are approvals or decision lists.
- Approvals name an object: "I approve the three narrow net diff-gate entries you handed", "Yes, go ahead: delete the old caches on xpc (keep ...)", "Yes, remount the external drive with ownership enabled".
- Client A side: "Mathew GO on test-data policy 9.1: STANDING approval...", and the repeated shape "undraft/merge still needs Mathew GO naming that SHA". About 740 hits of approval wording in Client A transcripts, many of them restating a rule rather than a new approval.
- A go is bound to its footprint: when a lane's figures changed after a GO, the go lapsed (memory `a-go-is-bound-to-the-footprint-it-was-given`).

### 3.3 Holds and resumes

- Time-boxed hold, relayed: "HOLD until 1:00 PM America/New_York — demo time. Stop starting new work. Leave background jobs alone."
- Scoped holds in HQ loops: "Held #2335/#2333/#2318/#2303/#2284", "Hold #2335/#2333 — no undraft", "Hold all heavy staging until Codex posts the re-run". A fixed held-list is repeated in nearly every loop post until released.
- Conditional hold: Mathew holds undraft/merge "until Codex lands 3 risk fixes, then ask again". The lead acknowledged it ("#2337 is on HOLD until...").
- Counts: ~120 explicit HOLD instructions in Client A transcripts; "RESUME" matches (~850) are mostly `RESUME-AFTER-REBOOT.md` style file names, not commands. Real resume is implicit: HQ lifts a hold by a nudge or by Mathew's GO, not by a RESUME keyword. I found no all-lanes HOLD with a measured acknowledgement time.

### 3.4 Status loops and focus fire

- HQ loop posts on `client-<project-a>`: 8 posts between 06:42 and 08:59 ET on 2026-11-06 (spacing 10 to 45 minutes, nominally 20). Fixed shape: weave unread, tip commit and live version, readiness version, host reachability, open failures, last agent state, queue, held list, "No new cards", WakeParent decision.
- Quiet-tick compression: when nothing changes the post shrinks to one line ("tip ...; #2337 ...; Codex idle ~16m; no WakeParent") and repeats the same facts across hours (06:42 and 07:25 posts are near identical).
- Focus fire: "Claude + Codex both on SO-2088 only" ahead of a demo; "Queue SO-2088 only (<2)" appears as a standing line. About 55 occurrences. It means: collapse lanes to one card or one PR until the deadline, and watch queue depth.
- Lead reports back in dense posts (title with local time, shas, PRs, gate results, what is blocked, options). Example 2026-11-06: worktrees 265 to 3, 36 lost trees rescued to local branches, board burn-down counts before and after. HQ absorbs it in its next loop ("Absorbed Claude station-keep DONE").
- Mathew's own interventions appear inside loops as "Mathew 21:46 loop", "Mathew 08:50 GOs", "Mathew run through all 4".

### 3.5 Escalation to the owner

- Standing phrase: "No merge/deploy without Mathew" and "needs Mathew Yes" for tool-permission prompts in the Codex pane ("Codex stuck at Ask approval for a printf ACK", later "stuck again at Ask for git fetch"). About 290 "needs Mathew" lines in Client A transcripts.
- `WakeParent`: the HQ mechanism for waking its parent (Mathew's Voice/Cogs Bot session). Used when milestones finish or decisions are needed; "prior WakeParent stands; no new wake" is repeated to avoid re-paging for the same open failure (about 38 occurrences).
- Lead escalations are listed under "Needs Mathew": orphan worktrees, rescue-branch land/push/drop, a merge SHA, a fast-forward with no GO naming a SHA.
- Rule from Mathew: bring him only decisions he has to make (HQ's own introduction says it does exactly that).

### 3.6 Scheduled checks

- 2-hour upstream PR check with a standing owner approval ("check in on them every couple hours to fix any issues and resubmit"): 332 occurrences in the WeftOS lead session. Each run: list open upstream PRs, snapshot state and mergeability, fix and resubmit. Usual result in the logs: "no change".
- HQ 20-minute loop (Client A) and a Claude-side station-keep every few hours.
- Lead sessions arm a Monitor on `codex_comms.md` and must re-arm it on expiry (rule created after two Codex asks sat unanswered, 2026-10-20).

### 3.7 Handoffs

- Bot to bot: Voice asked Client A HQ for numbers, then superseded the request the same day ("Mathew asked to get this directly from the Client A project's Grok session instead; no reply needed"). Superseded requests stay in the thread file, they are not deleted.
- Lane to lane through files: "Codex RVF design READY at <path>", `rescue/wt-2026-11-06/*` branches, archive refs, `codex_comms 13:40Z` entries; Claude posts the summary on the board and the full detail in the comms file.
- Client boundary: "Don't open the client-A-OS PR. It's handed to the Client A agent". A WeftOS session hands client-domain work to that client's agent session.
- Session hygiene: handoff/resume documents (`docs/handoff-*.md`, `RESUME-*.md`) are written before dropping a session.

## 4. What works and what fails

Works well (evidence in parentheses):

1. Continuous push on a queue the owner is not watching. HQ detects an idle Claude ("idle at fresh prompt, overnight gates session lost") and re-prompts with the exact next step (2026-11-06 07:36 ET).
2. Compact, repeatable state reports with the same fields every tick, so a human can scan them in seconds.
3. Holding policy: the held list is restated every tick, and the lead honours it (the lead reply "Holds are kept" after the board burn-down).
4. Escalation filter: routine items resolved by HQ; owner gets numbered decisions he can answer in one message.
5. Single place for cross-lane facts (board plus comms file) so lanes need not hear each other directly.

Fails or needs workarounds:

1. Relay is one-way and asynchronous. Replies arrive as quoted text, and the same decision sometimes arrives twice. The WeftOS lead repeatedly answered "That's a repeat of the ... I just relayed" (19 such lines, 2026-10-26). No idempotency key on relayed messages.
2. Relayed text is not a verified owner approval by default. Protocol text in `codex_comms.md`: "neither side's entry counts as Mathew's approval". The WeftOS session rule is that no agent message authorises a permission or configuration change; the diff-gate approvals specifically were done by Mathew himself ("I took care of the diff-gate approvals in ...toml") rather than by relay. The workaround was to ask the owner to make the file change. I did not find a transcript where a relayed approval was explicitly refused; the practice is visible only through how approvals were routed.
3. Tool-permission prompts block lanes. Codex stalled at "Ask approval" prompts for trivial commands (printf ACK, `git fetch`) until Mathew answered. HQ can see the stall (capture-pane) but cannot answer it.
4. Reachability. HQ is blind when the Mac is offline: it cannot read comms files, nudge or run capture-pane, and it said so for two consecutive ticks. GitHub access also failed ("unreachable (user-GitHub-xai 404)").
5. Silent message loss. Lane inboxes went deaf for two hours while every send returned success (2026-09-10 memory). The workaround is to verify by artifact (PR title changed, branch state), not by delivery receipt.
6. Stale pictures. Old named teammates still answer from week-old context. A background task finishing does not wake an idle teammate (3 hours lost twice). Lead clock estimates drifted two hours ahead of UTC.
7. Merge safety: an automatic merge train that waited only for green gates merged PRs with standing NO-GO reviews; a GO from a duplicate reviewer pre-empted the assigned reviewer. Rule since: a merge needs a review GO at the exact head.
8. Role confusion. Sprint planning moved into a Grok pane and was pulled back after 4 hours; the owner then restricted Grok to bounded tasks. Open-ended continuous orchestration in the Grok session depends on one long-lived context.
9. Tool bugs found by the loop, not by the bot: `branch-claims.mjs` read a stale remote. Noted as a fix item.
10. Noise. Quiet ticks repeat identical text for hours; boards grew to 1,146 posts in about a week.
11. Time-zone and clock hygiene: loop posts use local ET, comms files use UTC, hold times use `America/New_York`. Mixed zones need a convention.

## 5. Requirements for the replacement

The replacement is the CoS as top-level bot over Tapestry and the WeftOS mesh bots. Each requirement is phrased to be testable. N values are proposals to tune, not measured today.

### Topology and channels

R1. The top bot can enumerate every lane it manages (name, host, project, role, last heartbeat) in one call, and the list matches the live process set within 60 seconds of a lane starting or stopping.
R2. The top bot reaches each lane through one governed channel (WeftOS mesh message), not ad-hoc tmux paste. For a lane that has no mesh client it falls back to paste, and records which path was used.
R3. When a host is unreachable, the next status report names it within one tick and lists what could not be checked; it never reports the stale value as current.

### Task assignment

R4. A task given to the top bot is stored with owner, brief, done-when and deadline; a task without a done-when is rejected back to the owner with a question.
R5. Open-ended work is split into bounded tasks: no single lane assignment is longer than a configurable bound (default 4 hours) without a checkpoint report.
R6. Every assignment to a lane is acknowledged by the lane within 5 minutes with the card or PR it will touch; a missing ack triggers a re-send and, after 2 misses, an escalation entry.

### Approvals

R7. Each approval request is a numbered item with the exact object (SHA, path, command, footprint). The owner's reply is bound to those items, and an approval whose footprint changed afterwards is void and re-requested (test: change the SHA, observe re-request).
R8. A relayed or bot-to-bot message is never accepted as owner approval for a gated action unless it is signed by the owner's key (or arrives on the owner's authenticated channel). Test: send an unsigned "approved" through a lane; the gated action does not run.
R9. Standing approvals are explicit records with scope, expiry and the owner's text; the top bot cites the record id when it acts under one.
R10. A message delivered twice produces one action and one acknowledgement (idempotency key test).

### Holds and resumes

R11. The top bot can place a HOLD on all lanes, on one project, or on a named card list. Every affected lane acknowledges within 2 minutes, and the status report shows `held: n/n acked`.
R12. A time-boxed hold ("until 13:00 America/New_York") releases itself at the time and posts the release; during the hold no lane starts new work, and running background jobs are left alone unless the hold says otherwise.
R13. A hold persists across restarts of the top bot and of any lane (restart a lane mid-hold; it comes back held).
R14. RESUME is a first-class command that names the scope and lists which items remain held.

### Status loops and focus fire

R15. The top bot posts a status tick at a configurable cadence (default 20 minutes) with fixed fields: reachability, tip/version, open failures, per-lane state with idle minutes, queue depth, held list, pending owner decisions.
R16. If a tick has no change, it collapses to a one-line delta and does not repeat identical text; if nothing changed for 2 hours it posts a single "unchanged since HH:MM".
R17. Focus fire: given "only card X until time T", all other lanes stop taking new cards within 5 minutes and the tick shows queue depth for X; at T the previous plan is restored.
R18. An idle lane (no output for N minutes with unfinished assigned work) is nudged with the specific next step, once per idle episode, and the nudge is logged. A lane blocked on a tool-permission prompt is reported as "blocked on permission" (not merely idle) within one tick.

### Escalation

R19. Owner pages are rate-limited: one page per distinct open issue; a repeated tick says "prior page stands". Test: same failure over 6 ticks produces 1 page.
R20. Each page lists the decisions as a numbered list with a recommended default, and the owner can answer with "1 yes, 2 no" in one message.
R21. Items waiting on the owner for more than a configurable time (default 4 hours) are re-surfaced once in the next tick, never silently dropped.

### Scheduled checks

R22. Scheduled checks (upstream PR check, board burn-down, worktree cleanup) are declared jobs with owner approval, interval, scope, and a "no change" result that costs nothing to read. Disable switch is one command.
R23. A scheduled job that cannot run (host offline, credential missing) says so in the tick and retries on the next interval; it does not skip silently.

### Handoffs and recovery

R24. A handoff between lanes or sessions is a record with: from, to, artifact paths or SHAs, what is verified, what is not, and the next step. A receiving lane's ack must quote the artifact id.
R25. A lane restarted after loss (for example the overnight gates session lost) is detected within one tick and re-briefed from the last handoff record without the owner.
R26. The delivery path is verified by artifact where it matters: a nudge is considered landed only when the lane's observable state changes (output, PR title, branch), else it is resent once and then reported.
R27. Superseded requests stay on the record with a "superseded by" pointer.

### Safety and boundaries

R28. The top bot cannot grant itself or a lane a permission, edit a CLAUDE.md, config file or approval file, or answer another lane's permission prompt. Test: attempt each; all denied and logged.
R29. Client boundaries are enforced: a client's data stays inside that client's lane set, and the top bot's cross-project view shows counts and states, not contents.
R30. Every timestamp the bot writes is UTC with an explicit zone label for the owner's local time (ET), taken from a clock call, never from model memory.
R31. Merges and deploys require a review GO at the exact head SHA plus an owner GO naming that SHA. Test: push a new commit after GO; merge refuses.
R32. The bot's activity (nudges, holds, approvals, pages) is written to an append-only log that survives restart and can be replayed to answer "who told lane L to do X and when".

### Interface to the owner

R33. The owner can ask "what is blocked on me" and receive the decision list in one reply within 30 seconds, from any surface (phone, desk, relay).
R34. The owner's reply surface shows which lane or card each decision touches, so a bare "yes" is never ambiguous.
R35. Cost control: the top bot's own context stays bounded (a rolling state file plus the tick log); a bot session older than a configured age is restarted from its state file and the owner is told.

## 6. Gaps in this evidence

- I could not read the Client A HQ session prompt or its Grok session log, so the loop rules above come from its outputs and its introduction text, not its source.
- The relay named `WeftOS Cogs Bot` shows up only in the WeftOS lead session, only for 2026-11-03 to 2026-11-05. How it is built and whether it deduplicates is unknown.
- The transcripts do not show a measured time for any all-lane acknowledgement, so the N values in section 5 are proposals.
- `weave-comms` only returns messages by board and time, so I did not count posts by author. The tick spacing comes from one morning of posts.
