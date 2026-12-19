# Lane 086-meshbots: progress

- **Card**: 734e1b92 (mesh bots Phase A). **Branch**: `lane/086-meshbots`, cut from `target-0.8.6`
  (f13c8b221). Nothing pushed.
- **Source**: the four commits of `lane/port-mesh-bots`, cherry-picked in order, no conflicts
  (the touched files had not moved on the 0.8.6 base): wire types and design note, signed
  approvals on Defer (MB-13), identity/grants/gate/directory/`agent` kind, native bot host with
  `mesh.bot.start|stop|list|lookup` and `weaver bot`. One docs commit on top updates status text.
- **Design note**: [../../grok-build-fork/phase-a-design.md](../../grok-build-fork/phase-a-design.md).

## Overlap with the bot host already on the base

The base carries the Tapestry bot host (U1 slice S1): vendored crates `bot-host`, `bot-hostd`,
`bot-journal`, `bot-proto` under `crates/vendor-tapestry-bots/`, optional deps of `clawft-weave`
behind the default feature `tapestry-bots`, wired by `mesh_bot_host.rs` / `mesh_bot_backend.rs` /
`mesh_bot_rpc.rs` behind the single route `mesh.bot.call` (Write).

| | Tapestry host (base) | Phase A host (this lane) |
|---|---|---|
| What a bot is | an external Tapestry bot process speaking GW-19 envelopes, journalled by `bot-journal` | a supervised native kernel agent (`agent` workload kind) with a durable key |
| Authority | `bot-proto` standing approvals, daemon gate on `mesh.bot.<method>` | grant registry (auto/go/never classes), `BotGrantGate` in front of the kernel gate, owner-signed approvals on Defer |
| Routes | `mesh.bot.call` | `mesh.bot.start`, `.stop` (Admin), `.list`, `.lookup` (Read) |
| Starts when | `tapestry-bot-host.json` exists in the runtime dir | always, if the daemon has a chain; refused without one |
| Files | `mesh_bot_*.rs` | `native_bot_host.rs`, `native_bot_rpc.rs`, `native_agent_spawn.rs` |

Findings: no shared state, no shared types, no duplicated code path. The only collision is the
`mesh.bot.` route prefix, which `rpc_ext.rs` resolves by exact match before prefix, and the
capability table (`mesh.bot.call` Write exact, `mesh.bot.*` Admin prefix, the two reads exact);
both are covered by tests (`capability` 24, `rpc` 299 pass) and `docs/reference/rpc.md` is
current (`gen-rpc-reference.py --check`). Both hosts expose a `global()` accessor and a `BotHost`
type, in different modules; they are never imported together. Reconciling them into one host
would mean running Phase A bots through the Tapestry envelope protocol, or Tapestry bots through
`workload_runtime`, which is a design change beyond Phase A. Left as the existing owner decision
(grants vs `bot-proto` standing approvals, one store or two; design note section 9).

## Verification (all on this Mac, `scripts/build.sh`, target dir on the external drive)

| Command | Result |
|---|---|
| `scripts/build.sh check` | pass (workspace plus the feature-set and wasm assertions the script runs) |
| `scripts/build.sh clippy clawft-kernel clawft-types clawft-service-agent clawft-weave` (`-D warnings`, `--all-targets`, `--no-deps`) | clean, no warnings |
| `test clawft-types --lib` | 693 passed (mesh_bot filter: 15) |
| `test clawft-kernel --lib --filter mesh_bot` | 23 passed |
| `test clawft-kernel --lib --filter agent` | 82 passed |
| `test clawft-kernel --lib --filter workload_governance` | 37 passed |
| `test clawft-kernel --lib --filter workload_` | 663 passed |
| `test clawft-service-agent` (all, includes the signed-approval tests) | 254 passed |
| `test clawft-weave --lib --filter bot` (native_bot_host 7, mesh_bot_host 12, rest) | 35 passed (1 leaky, no failure) |
| `test clawft-weave --lib --filter capability` | 24 passed |
| `test clawft-weave --lib --filter rpc` | 299 passed |
| `python3 scripts/gen-rpc-reference.py --check` | up to date |

## Not verified

- No full workspace test run (owner rule). The `bots/*` vendored crates were not touched, so
  their tests were not run.
- The fifteen bite checks from the port lane (mutate one fix, watch its test fail) ran on
  weftos-ci in the earlier lane; they were not re-run here.
- No live daemon run: no PG start from the Mac (the Phase A exit criterion). The host and RPC
  are tested with fake launchers.

## Rust review (rust-review skill; library plus application mix, edition 2024)

**Must fix**: none found. No `unsafe`, no `unwrap`/`expect` on reachable paths outside lock
poisoning (`defer_broker.rs:154,207,216`, per the poisoned-lock rule), clippy clean.

**Should fix**
1. `native_bot_host.rs` `BotHost::start` (about line 285): if `directory.upsert` fails after
   `host.start` succeeded, the call returns `Err` while the bot keeps running and its handle is
   already stored. Rule: errors must not leave a half-applied state (Effective Rust, error
   items). Fix: on upsert failure stop the instance and clear controller grants, as the earlier
   failure arms do.
2. `native_bot_host.rs` `BotHost::stop`: controller grants are cleared only when the directory
   still has the record (`if let Some(rec) = self.directory.lookup(uri)`); a missing record
   leaves them. Fix: keep the key id on the handle map entry.

**Consider**
- Public error type `String` (`start`, `stop`, `init`). Acceptable for application code
  (rust-best-practices, application errors); a small enum would let the RPC layer map kinds
  without string matching.
- The `handles` tokio mutex is held across `host.start` and `host.stop`. Deliberate: it
  serialises start/stop per node. Note it in the doc comment if more verbs are added.
- `let _ = self.host.unload(..)` drops the unload result in four places; a `tracing::warn!`
  would make leaks visible.

**What is already good**: grants and approvals fail closed (nonce store, expiry, scope
boundary), every authority change goes through the chain journal and the host refuses to run
without one, the file names avoid the Tapestry host's, tests assert the refusal paths by name.

## Rows drafted

`/Volumes/ai-models/weftos-worktrees/lane-logs/086/rows-meshbots-2026-12-19.toml`: 29
`sensitive-crate` blob rows (the gate reports nothing else: no unsafe, build.rs, net, process,
ffi, CI file or new-dep finding). Sixteen of those files had a row at base; those rows no longer
match and need replacing. The only dependency change is a dev-dependency edge,
`ed25519-dalek` in `clawft-service-agent` (already a workspace dependency and in Cargo.lock),
which the gate did not flag; noted in the rows file header. Pinned on the commit before this
report; this report only adds a doc.

## Owner decisions still open (from the port lane, unchanged)

1. Same `mesh.bot.` prefix for Tapestry `mesh.bot.call` and the native four, or rename one?
2. Should `approvers.json` live outside the runtime directory so no agent with file tools reaches it?
3. Approvers set but chain off: warn (current) or refuse signed allows? (A chain is now required
   for the bot host itself; the broker-only path still warns.)
4. Should the `agent` kind also serve Tapestry bot-proto delegated work, or stay native-only?
5. One approval store or two (grants vs `bot-proto` standing approvals)?
