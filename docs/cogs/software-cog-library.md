# Software cog library (pointer)

The catalogue of cogs that own no device (durable buffers, gateways, collectors, rate limiters, dedup, schema
adapters, MQTT / OPC UA / Modbus / VDA 5050 bridges, anomaly detectors, recorders, routers, heartbeat and notify)
lives in the cogs repository, beside the hardware cogs it composes with:

- Data, the source of truth: `weftos-cogs/docs/cogs/software-cogs.toml`
- Rendered catalogue: `weftos-cogs/docs/cogs/software-cog-library.md`
- Hardware cogs: the `weftos-cogs` README and `src/cogs/`; parts in [`docs/hardware/`](../hardware/README.md)

## Why it lives there

Cogs are built, signed and released from `weftos-cogs` (ADR-100, ADR-105). A new cog updates the catalogue row in
the same change as its code, and the hardware table sits on the same page. This repository holds the platform
contract the cogs run on (ADR-100 cog workload kind, ADR-104 sensor guides, ADR-122 cogbus) and the gap scans,
so it points at the catalogue instead of copying it.

## How it is kept current

Three helpers, installed for every project (`~/.claude/skills`, `~/.claude/agents`) and in this repository
(`.claude/skills`, `.claude/agents`, mirrored to `.grok/skills`):

| Helper | Kind | Job |
|---|---|---|
| `cog-codex` | skill | Loads the cog codex ([cog-codex.md](cog-codex.md), ADR-134): the definition, boundary rules, panels, I/O cogs and the K1 to K12 checklist. Holds the shared scoring engine, which gives each find a first-pass grade. The other three helpers depend on it. |
| `cog-spotter` | skill, agent, advisory hook | While work is under way, names code that fits the cog pattern in one line and offers to split it off (scaffold, move, wire topics, thin call site). |
| `cog-gap-scan` | skill, agent (`cog-gap-scanner`) | Sweeps a repo across all branches for cog-shaped code with no cog and writes a ranked report. |
| `cog-library` | skill | Looks up and edits the catalogue; renders the Markdown from the TOML. |

The hook is `~/.claude/skills/cog-spotter/scripts/cog-spot-hook.mjs` on PostToolUse (Write, Edit, MultiEdit). It
never blocks; it speaks at most once per file and three times per session, only at score 80 or more, and stays
quiet when a cog for that job and path already exists. Silence it with `COG_SPOTTER=off` or
`touch ~/.cache/cog-spotter/off`.

Each library entry carries `direction` (ingress, egress, both, none) and a codex grade (`fits`, `split`, `not-a-cog`, with the failing checks).

## Scans

- [2026-12-11](cog-gap-scan-2026-12-11.md): WeftOS (511 refs) and weftos-cogs (15 refs).
