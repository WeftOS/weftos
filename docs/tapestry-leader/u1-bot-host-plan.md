# U1: a bot host inside the WeftOS daemon (plan)

Date: 2026-12-14. Branch `lane/weft-u1`, cut from `w2/rc-integration` (`4519fbd0b`). Nothing is pushed.

**Update 2026-12-14 (after the owner's answers): S1 is built.** Decisions: form B, a vendored snapshot, a derived subkey, one host
per daemon owned by the node identity, polling with resume, script model only, Admin required for the `ManageAgents` and `Admin`
scope commands. Where the build differs from the text below:

- The route takes `{ "body": <envelope> }` only. The method is `body.method` and must be a registered `mesh.bot.*` name. Any other
  key beside `body` (`session`, `token`, `principal`) is refused.
- The daemon overwrites `body.principal` with the owner (the node id) instead of refusing a different one; a caller scoped to a
  project is refused in S1 (the host has one owner).
- The vendored files are scanned by the diff gate (the "not scanned" note in section 8 was wrong). The net and process code of the
  host (listener, TCP client, gateway client, `ps`/`kill` probe) was therefore removed from the snapshot; see
  `crates/vendor-tapestry-bots/VENDORED.md`.
- The feature is `tapestry-bots` (default on), and the file `tapestry-bot-host.json` takes `data_dir`, `cos` and `bots` only; the
  owner, the model and the key are not the file's to set.
- A stale `host.lock` from a dead host is cleared by the daemon before start (the vendored process table is inert).

Q1 to Q8 below are answered except as listed in `u1-progress.md` under "Unconfirmed".

Sources read: `docs/tapestry-leader/` (leader kind, project-only view, owner calls, RC verify),
`docs/grok-build-fork/pdr-mesh-bots.md`, `docs/grok-build-fork/adr/gbf-002-mesh-bots-and-cos-top-bot.md`, the held branch
`feat/mesh-bots-phase-a` (ideas only: its design note and `mesh_bot_rpc.rs`; nothing merged or picked), ADR-099, ADR-103,
ADR-122, ADR-114, ADR-065, ADR-133, `docs/development/diff-gate.md`; on the Tapestry side `docs/tapestry/handoff-2026-12-12.md`,
`owner-survey-answers-2026-12-12.md`, `mesh-session-channels-design.md`, and the `bots/` workspace (`bot-proto`, `bot-host`,
`bot-hostd`, `bot-journal`, `bot-client`; read only).

## 1. What exists today

Tapestry side (standalone `bots/` workspace, wire frozen at `bot-proto` 1.0.0):

- `bot-hostd` is a headless process: `bot-hostd --config <file> [--key-file <file>]`. It binds **IPv4 loopback TCP**, writes the
  bound address to a file, and speaks one JSON object per line: request `{"token", "session", "body"}` (body = the GW-19 common
  envelope), reply `{"ok": ..}` or `{"error": ..}`. A connection that subscribes with `push` also receives `{"event"}`,
  `{"heartbeat"}` and `{"closed"}` lines unasked.
- The host library is already separable from TCP: `Host::start(cfg, crash, rx)` takes an `mpsc::Receiver<Request>`
  (`Request { line, reply, events: Sink }`) and `Host::start_with_keys` takes keys directly. Only `server.rs` (the listener) and the push
  `Sink` (wraps a `TcpStream`) are TCP-bound.
- Identity today: the transport admits **any loopback peer as the owner principal** (`wire::parse_call`), and the request's `session`
  field (`owner_client` or `delegated`) is **self-asserted by the client**. A capability token (random, in the host data dir)
  then limits scopes. The spec says "a mesh transport replaces this" (milestone M7).
- Keys: `HostKey` (Ed25519, id string, `sign_message(domain, msg)`) and `OwnerKey` (32-byte symmetric secret: quarantine copies and the
  sealed set at rest). Both live in `host.keys` (0600) in the data directory, or at `--key-file`. The owner survey (Set D) says: keep
  `host.keys` for now; **"get U1 done and added to the RC instead, so the host uses the mesh identity key"**; key rotation waits on U1.

WeftOS side (RC `w2/rc-integration`), seams that already exist and that U1 would use:

| Need | Seam (file) | Notes |
|---|---|---|
| A new RPC method with an explicit capability | `rpc_ext.rs` `ROUTES` (`ExtRoute { prefix, capability, handler }`) | Capability is stated per route; unlisted methods default to `Read`. `mesh.bot.` is not a registered prefix in the RC. Ext routes **cannot stream** (streaming intercepts are matched first in `dispatch_json_line`). |
| Caller identity | `caller_principal.rs` (`VerifiedProject`: token scope, signed forward header, kernel's bound project), peer credentials on the unix socket | `Request.project` is a claim, never a source. |
| Governance per call | `GateBackend::check` (chains) and `check_detailed_for_caller` (read-only, per-caller quota) in `clawft-kernel/src/gate.rs`; `governance_check_rpc.rs` is the read-only client form Tapestry already calls | `check_detailed` returning `None` means "cannot decide": treat as deny. |
| Chain audit | `chain_bridge.rs` / `ChainManager`; `workload.lifecycle` events from the host | Journal entries of the host are its own durable log, not ExoChain. |
| Place and supervise a process | `tapestry-leader` kind: `workload_kind/leader.rs` (354 lines), `workload_runtime/leader*.rs` (about 1,450 lines with admit, adopt, fs, probe, proc), `workload_ctl/host_leader.rs` (116), `clawft-weave/src/workload_leader.rs` (357); spawn goes through the existing `Supervised::spawn` | The switch is the presence of `tapestry-leaders.json` in the runtime dir (mode 0600, owner checks). Absent file: no adapter, no route, no permit. |
| Node identity key | `clawft-kernel/src/node_key.rs` (`load_or_generate_key_file`, Ed25519, 0600); the daemon already signs `workload.place` with it (`workload_leader.rs`) | ADR-025; ADR-133 adds PQ dual signing (ML-DSA-65) for node identity. |
| Directory / roster | `agent_directory_rpc.rs`, `weftos::agent_directory::join` | Tapestry's `weftos-weave-wire` types `agent.directory` and leaves row shape to the daemon. |

Held branch (`feat/mesh-bots-phase-a`): native WeftOS agents as a workload kind `agent`, `BotKeyStore`, a grant registry,
signed approvals on Defer, and `mesh.bot.start|stop|list|lookup` routes. That is a **different bot** (a WeftOS-native agent, PDR
phase A), not the Tapestry Bots host. It stays out of the RC and out of this plan. Two overlaps to keep in mind at merge time are
in section 7.

## 2. What "a bot host inside the daemon" has to mean

For the owner's stated purpose (host uses the mesh identity key, calls are governed, and it is in the RC) the host must:

1. Run under the daemon's lifecycle (starts and stops with it, restarts after a crash, off by default).
2. Be reachable by a Tapestry bot client **through the daemon's socket**, not by a second, ungoverned loopback port.
3. Have each call authenticated to a **daemon-verified principal** (never the client's self-asserted `session` or `principal`),
   checked by the governance gate, and recorded on the chain (method and outcome, never the body).
4. Sign its journal records with a key rooted in the node's identity.

## 3. Three ways to host it (the decision, Q1)

| | A. Supervise `bot-hostd` as a workload | B. Embed the host library in the daemon | C. Proxy only (A plus a loopback client) |
|---|---|---|---|
| How | New kind (sibling of `tapestry-leader`) places the `bot-hostd` binary under `Supervised::spawn` | Daemon thread runs `Host::start_with_keys` and feeds `Request`s from an ext route | A, plus the daemon connects to the host's loopback port and forwards governed calls |
| New dependency in WeftOS | none | **yes**: `bot-host`, `bot-hostd` (lib), `bot-proto`, `bot-journal`, ... from another repository | none |
| New net surface | none (clients still reach the host's own port, bypassing daemon governance) | none (no listener; the `server` module is not used) | **yes**: `TcpStream` loopback client in `clawft-weave` |
| New process surface | none new `Command::new` (reuses `Supervised::spawn`), but a new place/adapter | none | none new |
| Governance of calls | lifecycle only | every call | every call |
| Host uses the mesh identity key | only through a key file the daemon writes (a secret on disk, a derivation to design) | directly, `start_with_keys` in memory | key file, as A |
| Tapestry-side change | none | **yes**, additive: a non-test `HostKey` constructor from a seed, an in-process entry point, `Sink` as a trait instead of a `TcpStream` | none |
| Size (non-test Rust) | about 1,000+ lines (a kind, an adapter, daemon glue; the leader kind is the measure) | about 400 to 600 lines in `clawft-weave` plus the Tapestry change | A plus about 250 |
| Gate | sensitive-crate (kernel, weave), new-dep none, net none | sensitive-crate (weave), **new-dep** | sensitive-crate, **net** |

**Recommendation: B**, because it is the only form that meets items 2 to 4 of section 2 without a second port and without a key
file on disk, and it adds no process or net surface to the daemon. C is the dependency-free fallback if the owner will not take a cross-repository
dependency before the RC; A alone does not meet the purpose (calls bypass the daemon) and I would not build it.

## 4. The smallest vertical slice (recommended form B)

"S1: hello, governed." One bot client connects to the daemon, makes one real call, and every step is governed and chained. No model
gateway, no events push, no mesh.

Switch (default OFF): the file `tapestry-bot-host.json` in the runtime dir (mode 0600, same owner checks as the other policy
files, parsed with `workload_place_policy::parse`). No file: no host thread, no key derived, `mesh.bot.*` answers
`method not found`-class refusal, nothing on disk is created. This is the same switch the leader kind uses, so there is no new config
mechanism.

```json
{ "data_dir": "/data/tapestry/bot-host", "owner": "mathew", "cos": "bot-a", "bots": ["bot-a"], "model": {"kind": "script"} }
```

Behaviour:

1. **Start** at daemon boot when the file exists: build the host config, derive the host key (Q3), `Host::start_with_keys`, hold a
   `BotHostHandle` (request sender plus a join handle). Failure to start is logged and the daemon keeps running with the feature off
   (a bot host must not stop the node).
2. **Route** `mesh.bot.call` (one ext route, one handler; capability `Write`, the call's own scope is checked again inside):
   params `{ "body": {..GW-19 envelope..} }` (built: the method is `body.method`). The handler:
   - sets the envelope principal from the **verified caller** (built: overwritten with the owner, not refused);
   - sets `session = owner_client` only when the caller is the daemon's own user over the unix socket and holds `Admin`;
     otherwise `delegated` (so approvals and secrets cannot be answered by a delegated caller; the host already refuses them);
   - asks the gate with action `mesh.bot.<method>` and context `{source: "tapestry-bot", bot, method}`; `Deny`, `Defer`, no
     engine and an exhausted quota all fail closed (the bot call is refused, no host request is sent);
   - forwards `Request { line, reply, events: null-sink }` to the host thread and waits with a bound;
   - appends one chain event `mesh_bot.call` with `{principal, method, outcome_class}` and **never the body or any token**.
3. **Token layer**: the host's own capability token is held by the daemon and never returned to a client. The weave socket's
   authentication replaces the loopback "any peer is the owner" rule, which is what the spec's M7 note asks for.
4. **Stop**: daemon shutdown drops the sender and joins the host thread with a bound (the host's journal is already crash-safe;
   the kill -9 harness exists on the Tapestry side).
5. **Reads only through polling**: `mesh.bot.subscribe` works as replay with `resume {subscription_id, last_seq}`, which the host
   already supports. No `push` (see out of scope).

Exit test (the vertical proof, on a temp runtime dir with `WEFTOS_RUNTIME_DIR` pinned): start a daemon-side host with the script
model; through the route, `mesh.bot.probe.capabilities` answers; `mesh.bot.send` to the CoS returns an acceptance id and a
following `mesh.bot.transcript.tail` shows the scripted reply; a call with a mismatched `principal` is refused and chained; a gate
that denies `mesh.bot.send` stops the call before the host sees it (assert the host's request counter did not move); with the
file absent the route is refused and no `data_dir` exists.

## 5. Seams used, and no new transports

- Ingress: the existing weave unix socket and `rpc_ext` (no listener, no relay change). `RequestLine`/`Reply` framing from
  `weftos-weave-wire` is unchanged; `mesh.bot.call` is one more method name.
- Governance: the existing gate object the daemon already holds. No new rule syntax; operators write rules for the action prefix
  `mesh.bot.` (selectors on `principal` work today, ADR-103 A18).
- Chain: the existing append path; one new event kind.
- Identity: `node_key` (Ed25519), read in process. ADR-133 PQ dual signing is not extended to journal records in this slice (Q3).
- Placement: not used. The host is a daemon-owned thread, not a placed workload, so ADR-099 gets no new kind in S1. If the owner
  later wants placement across nodes, the host becomes the `agent` workload kind the PDR already names; S1 does not block that.
- Cogbus: not used in S1 (see out of scope).

## 6. Out of scope for S1 (named, so nobody assumes them)

- Model gateway wiring (`ModelConfig::Gateway`): S1 uses the script model. Mapping the host's roles onto the daemon's inference gateway
  roles (ADR-101) is the next slice (Q7).
- Pushed event streams. The weave socket's push channels are streaming intercepts in `daemon.rs` (`ipc.subscribe_stream`,
  `substrate.subscribe`, `kernel.logs_stream`), not ext routes. A `mesh.bot.subscribe push` intercept touches the hottest file in the
  daemon and needs the owner's say (Q6). Cogbus fan-out of host events is the cleaner second route (ADR-122 topics under
  `weftos://`); it is not designed here.
- Mesh transport between nodes, rooms and R16, cross-owner anything, native WeftOS bots, the `agent` workload kind, grants and
  signed approvals on Defer (held branch territory), key rotation (waits on U1 per the owner survey), PQ journal signatures,
  `agent.directory` rows for bots (roster stays inside the host; Tapestry reads `mesh.bot.roster`).
- Multi-user daemons: S1 is one host per daemon, bound to the daemon's own user.
- Per-project hosts inside project kernels (Q4).
- Windows (the weave socket path used here is unix; the RC verification hosts are unix).

## 7. Risks

1. **Cross-repository dependency** (B). The WeftOS CI runner cannot see the Tapestry checkout; the bots workspace has its own
   lockfile, edition 2024, `unsafe_code = "forbid"`, and will be public only after the owner's publish go. A dependency means a git
   dependency on a private repo (CI credential), a vendored snapshot, or published crates. Each has a cost and an owner call (Q2). The
   transitive set must be checked before the Cargo.toml diff is proposed: `ed25519-dalek`, `sha2`, `chacha20poly1305`, `toml` and
   `thiserror` already appear in `Cargo.lock` (version agreement not checked); the bots crates' other dependencies were not enumerated.
2. **Self-asserted `session`/`principal`** in the standalone loopback wire. If the daemon forwarded the client's values, a delegated
   tool could answer approval cards (GW-14, AR-18). The route must overwrite both from the verified caller. This is the main
   security test of the slice.
3. **Fail open on missing governance.** `check_detailed` returns `None` when no engine exists. The route must treat that as a
   refusal, and the test must cover a gate with no engine.
4. **Key reuse across protocols** (Q3). Signing journal records under the node's mesh key mixes two protocols under one key;
   the host's `sign_message` is domain-separated, which helps, but ADR-065 chose a derived subkey for the same reason in the bridge.
   `OwnerKey` is a symmetric at-rest secret and must not be the mesh key itself.
5. **Node key rotation** (ADR-133, `anchor_rotation`) changes the key that signed past journal records. The host's `KeyRegistry` keeps
   trusted key ids, so old records stay verifiable only if old ids are kept; this is why the survey parked host key rotation behind U1.
6. **A host thread must not take the daemon down.** A panic in the host is contained in its thread; the route reports the feature as
   down and does not restart in a loop (a bounded restart, as `Supervised` does for processes, is not in S1).
7. **Naming overlap with the held branch.** `mesh.bot.` is the prefix the PDR gives the whole service. The frozen `bot-proto` names
   are `mesh.bot.agent.*`, `send`, `steer`, `cancel`, `await`, `roster`, `subscribe`, `transcript.*` and so on; the held branch's
   `mesh.bot.start|stop|list|lookup` do not collide by name but share the prefix, and both touch `rpc_ext.rs` `ROUTES`. S1 uses the single
   name `mesh.bot.call` so the frozen method names are data, not routes, and the held branch can still add its four. Whoever lands second
   resolves two lines in `ROUTES`.
8. **Gate cost.** Everything added under `crates/clawft-weave/**` and `crates/clawft-kernel/**` is a `sensitive-crate` finding per
   non-test line (about 400 to 600 lines for B). Tests in `*_tests.rs` files are exempt. Rows are drafted last and are the owner's to append.

## 8. Gate impact (prospective; no code exists yet)

| Rule | Expected for B | For C | For A |
|---|---|---|---|
| `sensitive-crate` | about 400 to 600 added non-test lines in `clawft-weave` (route, config loader, identity derivation, host handle) | plus about 250 | about 1,000+ across kernel and weave |
| `new-dep` | yes: the bots crates in `clawft-weave/Cargo.toml` (and possibly the workspace manifest) | none | none |
| `net` | none (no listener, no `TcpStream`; the dependency's own `server.rs` is not scanned because the gate reads only this diff) | yes: loopback client | none |
| `process` | none | none | none new (`Supervised::spawn` reused), unless the kind needs its own probe |
| `unsafe` | none | none | none |
| `build-script` / `proc-macro` | to be read from `cargo metadata` once the dependency is approved (the transitive set is unknown today) | none | none |
| `approvals-change` | the rows themselves, as for every earlier lane | same | same |

This docs-only branch adds no code, so its gate count is zero findings except the ledger rule if the owner later adds rows; the
measured result is in `u1-progress.md`.

## 9. Test plan when unblocked (red first)

All tests in `*_tests.rs` files (gate-exempt), targeted with `-p clawft-weave --lib -- mesh_bot_host`, runtime dir pinned.

1. `no_file_means_no_host_and_no_route`: absent policy file, route refused, no data dir created.
2. `bad_file_is_refused_and_node_keeps_running`: wrong mode, wrong owner, unknown field (`deny_unknown_fields`).
3. `principal_comes_from_the_caller_not_the_envelope`: mismatch refused, chained, host untouched.
4. `session_is_set_by_the_daemon`: a delegated caller claiming `owner_client` cannot resolve an approval.
5. `gate_deny_defer_noengine_quota_all_refuse_before_the_host`: four cases, host request counter unchanged.
6. `send_then_tail_round_trip`: the S1 exit test above.
7. `chain_event_has_method_and_outcome_but_never_body_or_token`: serialised event scanned for the token and a planted secret string.
8. `host_thread_panic_marks_feature_down`: injected panic via the crash-point hook; the route answers "down", the daemon lives.
9. `shutdown_joins_the_host_within_the_bound`.

## 10. Open owner questions

- **Q1. Which hosting form?** B (embed, new dependency, Tapestry-side additive change), C (loopback proxy, new `net` row, no
  dependency), or A (supervise; calls bypass the daemon). Recommendation: B. If B, **Q2** follows.
- **Q2. How do the bots crates reach WeftOS builds?** Git dependency on the private repository (needs a CI credential), a vendored
  snapshot under a WeftOS directory (needs a refresh rule and the clean-room notice), or publish them. Also: is Apache-2.0 code
  inside the WeftOS tree acceptable alongside its licence marks?
- **Q3. Which key does the host sign with?** Options: the node key directly with the host's domain separation; a derived subkey
  (domain-separated hash of the node seed, the ADR-065 pattern) with the derivation written into an ADR; or keep the file key and
  only bind the key id to the node's identity by a signed statement. Also: does the `OwnerKey` (symmetric, at rest) stay in
  `host.keys`, or is it derived from the node key? Does journal signing need the ADR-133 PQ dual signature now or later?
- **Q4. One host per daemon or per project kernel?** The project-only view and per-project kernels suggest per project eventually;
  S1 assumes per daemon (one user, one host). Which principal string does the host's `owner` take: the node's user id, or the project id?
- **Q5. Naming.** Is `mesh.bot.call` (one route carrying the frozen method names) acceptable, or does the owner want one route
  per frozen name under the `mesh.bot.` prefix? And which ADR carries this (a new ADR after Q1, or an amendment to ADR-103)?
- **Q6. Push events.** Accept polling-with-resume in the RC, or approve a streaming intercept in `daemon.rs`, or route host events
  through cogbus (ADR-122) as the second slice?
- **Q7. Model source.** Script model only for the RC hello, or map the host's role table to the daemon's inference gateway roles
  (ADR-101) in the same slice?
- **Q8. Capability tiers.** S1 puts `mesh.bot.call` at `Write` and re-checks the bot-level scope inside. Does the owner want `Admin` for the
  commands in the `ManageAgents` and `Admin` scopes (create/delete bots, probes), as the held branch does for start/stop?

## 11. Why this stops at a plan

The task allows implementation only when the slice needs no owner decision, no new dependency and no new net, unsafe or process
surface. S1 needs Q1 and Q2 (a new dependency from another repository, or a new net row, or a hosting form that does not meet the
purpose) and Q3 (a key derivation that touches identity and signing). Writing code before those are answered would mean guessing
the dependency form and the key design, and the sensitive-crate rows are blob-pinned, so a wrong guess costs rows twice.
