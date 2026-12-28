# GDR: GUI Decision Records

The GUI sub-record set under [ADR-134](../adr-134-cog-codex.md) (the cog codex). ADR-134 says a cog has no interface
and that interfaces are panels or surfaces. The GDRs hold the decisions that make that buildable and checkable:
which canon of primitives a panel may use, how egui code is written, where the boundaries between panel, host, cog
and kernel sit, how apps are declared and mounted, and how we prove a second renderer works.

- **Status**: On 2026-12-11 the owner accepted 16 of the 20 GDR-1 rows and GDR-6. On 2026-12-12 the owner accepted GDR-2 to GDR-5 as drafted. GDR-1 rows 001, 008, 010 are Proposed until the owner says so.
- **Branch**: `claude/gdr-gui-decision-records`, cut from the codex branch `claude/cog-spotter-5fec90`.
- **Prior decisions**: the decision-record consult was not run for this set. Earlier recorded decisions on GUI
  topics are unknown here. The symposium ADRs and `docs/DESIGN.md` were read instead.

## The set

| Record | What it decides | Status |
|---|---|---|
| [GDR-1](gdr-1-compositional-ui-canon.md) | Adopts the compositional-UI symposium ADRs (19 copied into `gdr-1/`, each reviewed), fixes the core canon table of record and the 25-primitive ceiling on the core. | 16 rows Accepted, 3 Proposed (001, 008, 010); 020 moved to GDR-6 |
| [GDR-2](gdr-2-egui-implementation-requirements.md) | egui implementation requirements E1 to E12: versions, crate layers, panel signature, wasm parity, tokens, ids, frame discipline, accessibility, tests. | Accepted 2026-12-12 |
| [GDR-3](gdr-3-composable-boundaries.md) | Composable boundaries X1 to X9: panel, host, cog, kernel; data, namespace, authority, failure, resources, layout, third-party code. | Accepted 2026-12-12 |
| [GDR-4](gdr-4-manifests-and-mounting.md) | The three manifests (`cog.toml`, `panel.toml`, `weftos-app.toml`), host tables, lifecycle, compatibility, signing. Takes the control panel's field list. | Accepted 2026-12-12 |
| [GDR-5](gdr-5-conformance-and-rebundling.md) | Conformance suite C1 to C8, the rebundling proof, the second renderer (control panel web), and how a GDR changes. | Accepted 2026-12-12 |
| [GDR-7](gdr-7-two-app-targets.md) | Two app targets, generated separately: `egui` for small native interfaces, `tauri` for full web-stack apps. Shared contract, not a shared renderer. Amends GDR-5 C7 and adds `target` to GDR-4. | Proposed (2026-12-12) |
| [GDR-6](gdr-6-compositional-extension.md) | The extension table: primitives beyond the core canon (sensor displays from ADR-020, `thread-dock`, `context-map`), with consumer, fallback and negotiation. Holds GDR-6.01 (ADR-020 copy). | **Accepted 2026-12-11** |

## GDR-1 review ledger

Each copy in [`gdr-1/`](gdr-1/) (19 files; 020 is in [`gdr-6/`](gdr-6/)) is the symposium text unchanged, with one review block on top: the implementation
status checked against the code, the findings, and the amendments that apply on acceptance. "Accept with
amendments" means the amendments in that block become part of the record.

| GDR-1.nnn | Title | Status | Built today |
|---|---|---|---|
| 001 | Primitive canon | Proposed (accept with amendments recommended; GDR-6 is now Accepted) | 21 widgets, `thread-dock` in row 20's place |
| 002 | Two-tier model, promotion | **Accepted 2026-12-11** (accept with amendments) | Not built |
| 003 | WSP transport bindings | **Accepted 2026-12-11** (accept) | UDS rail yes; mesh variant not verified |
| 004 | State-diff tree, event-sourced tapestry | **Accepted 2026-12-11** (accept) | Not built (`surface_version` absent) |
| 005 | WSP verb set | **Accepted 2026-12-11** (accept with amendments) | Partly |
| 006 | Primitive head | **Accepted 2026-12-11** (accept with amendments) | Partly; `privacy_flags`, `AffordanceGate` absent |
| 007 | Active-radar return schema | **Accepted 2026-12-11** (accept) | `CanonResponse` yes; `ux/returns` emission absent |
| 008 | Goal aggregate, delegation | Proposed (accept with amendments recommended; D4 answered, two open questions) | Barely (`goal_id` in 3 files) |
| 009 | Mission console seat, witness | **Accepted 2026-12-11** (accept with amendments) | Not built |
| 010 | Reverse-DDD mapping | Proposed (accept with amendments recommended; GDR-6 is now Accepted) | Design only |
| 011 | Dev-panel embedding | **Accepted 2026-12-11** (accept with amendments) | M0, M1 shipped |
| 012 | Capture privacy | **Accepted 2026-12-11** (accept) | Not built |
| 013 | `ui://canvas` | **Accepted 2026-12-11** (accept) | Built |
| 014 | Modal modality | **Accepted 2026-12-11** (accept) | Built |
| 015 | App manifest | **Accepted 2026-12-11** (accept with amendments) | `clawft-app` crate |
| 016 | Surface description | **Accepted 2026-12-11** (accept) | `clawft-surface` |
| 017 | Ontology adapter | **Accepted 2026-12-11** (accept with amendments) | Trait and adapters; no cogbus adapter |
| 018 | IDE bridge | **Accepted 2026-12-11** (accept) | Not verified |
| 019 | Input modality, avatar, narration | **Accepted 2026-12-11** (accept with amendments) | Not verified |
| 020 | Sensor and telemetry primitives | Moved to GDR-6.01 as extension primitives (owner decision) | None of the four |

Three are built outright (013, 014, 016). Five are partly built (001, 003, 007, 011, 015). The other twelve are
specifications ahead of the code. Accepting them makes them the
target, not a claim that they are shipped.

## Owner decisions

Answered by the owner on 2026-12-11 (D1 to D4) and still open (D5 to D8, with recommendations).

| # | Decision | Status |
|---|---|---|
| D1 | ADR-001 row 20 drift (`thread-dock` shipped, `foreign` specified). | **Answered**: wrap into the compositional-extension record (GDR-6). Core keeps `ui://foreign` Tier-B in row 20; `thread-dock` is an extension entry. |
| D2 | ADR-020 sensor primitives against the 25 ceiling. | **Answered**: they are extension primitives (GDR-6.01), outside the core count. |
| D3 | ADR-010's four IRIs that are not canon rows. | **Answered** in the same way for `context-map` (extension entry). `surface`, `list`, `card` are compositions (GDR-6 default, accepted with the record). |
| D4 | `goal_id` on calls with no WSP goal. | **Answered**: the goal belongs to the object the call acts on (a task has a goal). ADR-008 amendment A1 records it. Open: which objects must carry a goal, and the goal of an object the call creates. |
| D5 | Where an app manifest is signed (ADR-134 Q1). | Open. Recommendation: as a package, like a cog. |
| D6 | Web form of a panel (ADR-134 Q2). | Open. Recommendation: both; rendered surface preferred; egui-wasm only in a sandboxed iframe. |
| D7 | Capability names (ADR-134 Q3). | Open. Recommendation: one `cap:` namespace shared with control-panel roles, privileged by default, existing names kept. |
| D8 | May a control-panel app hold its own data, ops and workflows? | Open. Recommendation: yes, as a host-native package that is not a cog (GDR-4 M5). |

Rows still Proposed in GDR-1: **001** and **010** (their amendments now point at GDR-6, which is Accepted; they need the owner's word) and **008** (amendment updated for D4; two open questions in its block).

## How a GDR changes

See GDR-5 section "Amending". In short: a record is edited only by a dated amendment note at its top; a changed
decision gets a new record that supersedes the old one; the symposium originals under `.planning/` are left as
they are and each copy here is the version of record.
