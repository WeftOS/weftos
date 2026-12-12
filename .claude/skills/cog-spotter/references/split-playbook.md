# Split playbook: from cog-shaped code to a placed cog

Use after the user agrees to split. This is the strangler pattern at the scale of one job: the new cog runs
beside the old code until a test shows they agree, then the old code goes.

## 0. Before you move anything

- Read the library entry (cog-library skill). If the job is `exists` or `building`, stop and reuse it.
- Find the nearest existing cog of the same family in the cogs repo and use it as the template. For WeftOS cogs:
  `weftos-cogs/src/cogs/` (stream consumers: `spectrum`, `can-anomaly`, `wake-word`; producers: `audio-in`,
  `can-fd`; services: `npu-infer`).
- Rust: load `rust-best-practices`. Ports from another language: `rust-port`.
- File the work on the project's tracker before code (WeftOS: `node scripts/dashboard-board.mjs create` then
  `claim`).

## 1. Contract

Write this down before code:

| Item | Example |
|---|---|
| id | `dedup` |
| job (one sentence) | Drop repeated readings per source by seq window or content hash. |
| inputs | `fleet.state/*` reading, schema `senml.v1` |
| outputs | `fleet.state/<id>-unique` reading, `telemetry/<id>` |
| config | `window` (int, readings), `key` (enum: seq, hash) |
| failure | no bus: one `no_source` status line, exit 0 under `--once` |
| limits | `[mesh_limits]` if any output crosses nodes; `[resources]` ram_mb |

## 2. Layout

```text
src/cogs/<id>/
  Cargo.toml        # [lib] + [[bin]] cog-<id>; core has no std::net / std::fs / threads
  cog.toml          # [cog], [config.*], [[inputs]], [[outputs]], [mesh_limits], [resources]
  src/lib.rs        # the job: pure, wasm32-clean, fully tested
  src/main.rs       # thin native host: args, cogbus I/O, health line, --once/--interval, --version, --manifest
  guide/            # ADR-104 guide (start, config, troubleshoot, API)
  tests/            # characterisation test from the old call site + core tests
docs/adrs/ADR-<n>-<id>.md
```

Check the core with `cargo check --target wasm32-unknown-unknown -p cog-<id> --lib` through the repo's gate
script, not raw cargo, where the repo has one.

## 3. Move

1. Copy the logic into `lib.rs` behind a small API (`push(&[u8]) -> Vec<Out>`, or a struct with `ingest` and
   `drain`). Inputs and outputs are bytes or typed records, never sockets.
2. Port the old tests. Add a characterisation test that feeds a recorded input through both the old code and the
   new core and compares outputs.
3. Write `main.rs`: parse config, open the cogbus (`WEFTOS_COGBUS`, `WEFTOS_COGBUS_TOKEN`), subscribe inputs,
   publish outputs, emit one health line per interval.

## 4. Cut over

- Replace the old code with a thin call site: publish to the cog's input topic, or subscribe to its output.
  Where a process hop is wrong (hot path inside one binary), call the core library directly and say so in the ADR.
- Delete the moved code in the same change. One copy only.
- Place it: `weaver workload place` on a test node; check the health line and topic counters.

## 5. Record

- Library entry: status `exists`, `where = "src/cogs/<id>"`.
- ADR with context (where the code came from), decision (contract), non-claims, verification.
- Tracker: done with the commit, tests and build evidence.

No push, tag, publish or signing without the owner's go. The cogs repo is public: strip client names,
private paths and addresses from moved code, comments and fixtures.
