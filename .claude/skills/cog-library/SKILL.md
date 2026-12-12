---
name: cog-library
description: Look up, extend and keep current the software cog library, the catalogue of WeftOS cogs that do not own a device (durable ring, gateway, collector, rate limiter, dedup, schema adapter, MQTT/OPC UA/Modbus/VDA 5050 bridges, anomaly detector, recorder/replay, fan-in/out, heartbeat, notify and more), alongside the hardware cogs. Use before designing or building any cog ("is there a cog for this", "which cog does X"), when adding a cog, a candidate or an idea to the catalogue, when a cog's status changes (idea to candidate to building to exists), or when cog-spotter and cog-gap-scan need to say whether a job is already covered.
---

# cog-library

## Where it lives

| What | Where |
|---|---|
| Data (source of truth) | `weftos-cogs/docs/cogs/software-cogs.toml` (public repo) |
| Rendered catalogue | `weftos-cogs/docs/cogs/software-cog-library.md` |
| WeftOS pointer and gap scans | `weftos/docs/cogs/software-cog-library.md`, `weftos/docs/cogs/cog-gap-scan-*.md` |
| Hardware cogs | `weftos-cogs/README.md` table and `src/cogs/`; hardware parts in WeftOS `docs/hardware/` and the Sensor Explorer catalog |
| Snapshot for offline use | `software-cogs.toml` beside this file (may lag; the weftos-cogs copy wins) |

Why there: cogs are built, signed and released from `weftos-cogs`, so the catalogue sits beside the code and the
hardware table, and a new cog updates both in one change. WeftOS holds the platform contract (ADR-100, ADR-122)
and the scans, and points at the catalogue rather than copying it.

## Entry format

Each `[[cog]]` has `id`, `family`, `job` (one sentence), `inputs`, `outputs` (topic kinds, or `external:<what>`),
`status`, `where`, `effort`, `scan` (cogscore categories that map to it), `links`, `notes`.

Status moves one way: `idea` (no code) to `candidate` (code exists somewhere, not a cog; `where` says where) to
`building` (a branch is turning it into a cog) to `exists` (in `src/cogs/<id>`, or another named cogs repo).

Every entry also carries `codex` (`fits`, `split` or `not-a-cog`, per the cog-codex skill) and `codex_checks` (the failing check ids, for example `["K6","K12"]`).

## Rules

- Public repo: describe private-sourced candidates by what the code does, never whose it is. No client names,
  private paths, hostnames or addresses.
- One job per entry. If the job sentence needs "and", it is two cogs.
- Before adding an entry, search the file for the job; extend the existing entry instead of duplicating.
- After changing the TOML, regenerate the Markdown:

```bash
node ~/.claude/skills/cog-library/scripts/render.mjs \
  ~/dev/weftos-cogs/docs/cogs/software-cogs.toml > ~/dev/weftos-cogs/docs/cogs/software-cog-library.md
```

- Keep `scan` keys in step with the categories in `cog-codex/scripts/cogscore.mjs`; the gap scanner uses them
  to say "covered by".
- Changes go on a branch in the cogs repo; no push without the owner's go.
