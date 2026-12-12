---
name: cog-spotter
description: Recognise code that fits the WeftOS cog pattern while work is under way, say so in one line, and offer to split it off into a cog (scaffold the cog, move the logic, wire cogbus topics, leave a thin call site). Use when you are writing or reviewing code that does a single transform, buffer, bridge, adapter, filter, sensor read or sink between streams (a ring buffer, a TCP/UDP intake that publishes, a subscriber that writes JSONL, a rate limiter, dedup, schema mapper, MQTT/OPC UA/Modbus/VDA 5050 bridge, anomaly scorer, recorder or replayer); when a "[cog-spotter]" hook line appears; or when the user asks "should this be a cog", "split this into a cog" or "cogify this". Not for hardware sensor bring-up (use sensor-cog) or for sweeping a whole repo (use cog-gap-scan).
---

# cog-spotter

Speak up when code is cog-shaped, once, in one line, then offer to split it off. Stay quiet otherwise.

## The cog pattern (what qualifies)

A cog (ADR-100 cog workload kind, ADR-122 cogbus) has all of these, or could have them without a redesign:

1. **One job.** You can say it in one sentence without "and": buffer a topic durably, accept NDJSON clients and
   publish them, drop duplicates, map one schema to another, read one sensor.
2. **Typed topics in and out.** It reads one or more `<kind>/<source>` topics (or one external thing: a socket,
   a serial port, a broker) and writes one or more topics (or one external sink). Each topic has a registered
   schema id and a class: `reading`, `stream` or `blob` (ADR-122 section 3).
3. **A manifest.** `cog.toml` with `[cog]` id, version, category, binary; typed `[config.*]`; `[[inputs]]` and
   `[[outputs]]`; `[mesh_limits]` when it crosses nodes; `[resources]`. Run with `--once` or `--interval N`,
   report health, print its version and manifest.
4. **Governed placement.** It runs where `weaver workload place` puts it, as an unprivileged placed workload;
   it does not assume a host, a port it did not declare, or a path outside `COGNITUM_COG_DATA_DIR`.
5. **Portable core.** The job lives in a library that builds for `wasm32` (no sockets, files or threads in the
   core; the host passes bytes in and out). A thin native binary does the I/O. Mobile is always in scope.

What does not qualify: code whose job is to coordinate several others (that is an app or the daemon), code that
needs the daemon's key or chain (that is the platform), glue that is two lines long, or a one-off script.

## When to speak

Speak when **all** hold:

- the code matches the trigger list above and passes the "one job" test;
- it sits between two streams, or between a stream and one external system;
- it is not already in a cog (no `cog.toml` beside or above it) and not part of the cog platform itself
  (cogbus, ingest bridge, workload runtime);
- you have not already offered for this code in this session, and the user has not declined.

Say it in **one line**, then keep doing the task you were asked to do:

> This ring buffer is cog-shaped (one job: durable buffer between `fleet.state` and its readers). Want me to
> split it into a `durable-ring` cog after this?

Check the library first (cog-library skill). If a cog already covers the job, say "use the `<id>` cog instead"
rather than proposing a new one. If the library lists it as `building`, name the branch.

The PostToolUse hook (`scripts/cog-spot-hook.mjs`) may add a `[cog-spotter]` line after an edit. Treat it as a
hint, apply the rules above, and say nothing if it is wrong. It fires at most once per file and three times
per session; `COG_SPOTTER=off` or `~/.cache/cog-spotter/off` silences it.

To score something on demand:

```bash
node ~/.claude/skills/cog-spotter/scripts/cog-spot.mjs path/to/file_or_dir
```

## Splitting it off (only after the user says yes)

Read `references/split-playbook.md` and follow it. In short:

1. **Name and contract.** Pick the cog id (library id if listed). Write the input and output topics with schema
   ids and classes. If a schema is new, it goes in `contracts/cogs/` first.
2. **Scaffold** in the cogs repo the project uses (WeftOS cogs: `weftos-cogs/src/cogs/<id>/`), copying the nearest
   existing cog of the same family: `Cargo.toml`, `cog.toml`, `src/lib.rs` (wasm32-clean core), `src/main.rs`
   (thin native I/O), `guide/` (ADR-104), tests, ADR.
3. **Move the logic** into the core with its tests, unchanged in behaviour. Keep a characterisation test from the
   old call site and run it against the new core.
4. **Wire topics.** The native binary reads `WEFTOS_COGBUS` / `WEFTOS_COGBUS_TOKEN`, subscribes and publishes the
   declared topics, and fails honest (`no_source`) when the bus is absent.
5. **Thin call site.** The original code now publishes to (or subscribes from) the cog's topic, or calls the
   core library directly where a process boundary is wrong. Delete the moved code; do not leave two copies.
6. **Library.** Add or update the entry in `software-cogs.toml` (cog-library skill): status `exists`, `where`.
7. **Gate and track.** Build and test with the project's gate (WeftOS: `scripts/build.sh`; builds go to the CI
   host, not the Mac). Rust work loads `rust-best-practices`, and its review uses `rust-review`. File the work on
   the project's tracker (WeftOS: the dashboard board).

Never split without a yes. Never push, publish or sign a cog release without the owner's explicit go.
`weftos-cogs` is public: no client names, private paths or addresses in what you move there.

## Codex

The cog-codex skill defines the boundary (ADR-134). Before you offer a split, run its checklist K1 to K12 and state the grade: `fits`, `split` or `not-a-cog`. One case to call out: an egui app whose logic sits in `eframe::App::update`, or which reads cog state directly instead of subscribing to topics, fails K11. Say "needs splitting": the logic becomes a cog, and the GUI becomes a panel with `ui(&mut self, ui)` and its subscriptions. An I/O cog must declare `direction`, its edge and `secret_refs` (K12).

## Related

- `cog-gap-scan`: sweep a repo and all its branches for cog-shaped code with no cog.
- `cog-library`: the catalogue of software cogs (what exists, what is building, candidates, ideas).
- `sensor-cog`: the workflow for hardware sensor cogs.
- `cog-dev:cog-development`: Cognitum Seed cog conventions.
