# GDR-3: Composable boundaries

Rule labels here are **X1 to X9** (cross-boundary rules), to avoid a clash with the codex's cog boundary rules B1 to B6.

- **Status**: Accepted (2026-12-12, owner, as drafted)
- **Deciders**: owner
- **Parent**: [ADR-134](../adr-134-cog-codex.md) (C1 to C8, B1 to B6, P1 to P14, I1 to I6), [GDR-1](gdr-1-compositional-ui-canon.md), [GDR-2](gdr-2-egui-implementation-requirements.md)
- **Builds on**: symposium ADR-004, -005, -008, -009, -012, -017 (copies in `gdr-1/`), ADR-122 (cogbus)
- **Input**: the control-panel mountable-apps design (`cp-mountable-apps.md`, platform-infra), which found that code
  running inside a host process can reach the host's secrets and signing key

## Context

"Bundle several apps in one window" and "rebundle under another interface" both fail the same way when a
boundary leaks: a panel reads another panel's state, a cog draws, a host call bypasses governance, one panel's
crash takes down the window. Four parties are involved, and each decision below names which one owns what.

| Party | Owns | Never owns |
|---|---|---|
| **Cog** | One job, its state, its device or network access, its topics and schemas. | Any interface, any panel state. |
| **Panel** | Drawing, its own view state, its subscriptions and influences list. | Devices, sockets, files, cog state, the window, other panels. |
| **Host (shell)** | The window and event loop, the `DockState` or tab stack, the topic multiplexer, the ops sender, the mount and unmount decision, theme, persistence store. | Domain logic. |
| **Kernel / governance** | Primitive-head enforcement, capability grants, goals, the ledger, consent. | Layout, drawing. |

## Decision

| # | Boundary | Rule |
|---|---|---|
| **X1** | **Panel to cog** | A panel never calls, links to or names a cog. It sees topics only (codex P3). A cog never links to a panel crate. A companion panel is a separate crate with its own `panel.toml` (codex 4.2). |
| **X2** | **Panel to panel** | Panels share nothing: no common `Arc`, static, channel or file. One panel's output reaches another only as a topic. Selection or focus that must cross panels is a topic on `ux/focus/*` that the host publishes. Two panels that need the same data each subscribe. |
| **X3** | **Topics to surface (data)** | A panel's `reads` are cogbus kinds (or, in the control panel, read ops; GDR-4). The host reaches them through **one generic cogbus adapter**: an ADR-017 `OntologyAdapter` that turns a cog's declared output kinds into `TopicDecl`s, with sensitivity taken from the cog manifest and buffer policy from the subscription. Its deltas feed the ADR-004 state-diff tree. A panel never sees a raw cogbus frame. No adapter per cog. |
| **X4** | **Namespace** | A panel's ids, persisted state and any topic it owns live under its panel id (`panel://...`). A panel may publish only under `panel/<its-id>/...`. IRIs follow the ADR-010 context rule: a surface declares its context frame, and a binding to an IRI outside that frame's closure is rejected at compose time. |
| **X5** | **Authority (influences)** | A panel acts only by an influence: an `invoke` or `mutate` verb (ADR-005) with an op URI, arguments and the `goal_id` it serves. It never calls a cog, an API or a tool. The host routes every influence through the governed ops path, so MCP, HTTP and panel callers pass the same checks and the same ledger. A mounted panel holds a seat (ADR-009): principal = panel id, affordances = its declared influences. The `goal_id` comes from the object the influence acts on (a task, card or ticket has its own goal; GDR-1 D4, ADR-008 A1); there is no ambient session goal, and an influence on an object that carries no goal is rejected. One exception, decided by the owner on 2026-12-11: **named system loops** (for example the control panel's `swarm-poll` and `archie-daily` workflows) run with no goal. The list of exempt loops is itself recorded on the signed ledger, and a loop not on the list is rejected like any other goal-less call. |
| **X6** | **Capabilities gate mounting** | The host mounts a panel only if every entry in its `requires` is granted to the signed-in principal (codex P8). A revoked grant unmounts the panel in the same frame. Grants are recorded on the signed ledger. Capture (microphone, camera, screen) is never a panel capability: it lives in an ingress cog (codex P14). |
| **X7** | **Failure isolation** | Native: the host calls each panel's `ui` under `catch_unwind` and shows an error frame in that panel's rectangle; the other panels keep running. wasm32 builds with `panic = abort` and cannot do this, so the rule there is one panel per module whenever isolation matters (a bundle from an untrusted source is such a case, and runs in a sandboxed iframe). A panel that fails its frame budget (GDR-2 E7) three frames in a row is suspended and the host says so. |
| **X8** | **Resources** | The host caps each panel's subscriptions and buffer sizes from its manifest. A panel gets the space the host gives it (`ui.available_size`); it declares `min` and `preferred` only (codex 4.2) and never reads the window size to decide a layout. Narrow or touch hosts render the same panels as tabs (codex P6), and the panel does not know which. |
| **X9** | **Third-party code never runs in the host process** | A panel, app or cog from outside the first party runs in its own process or sandbox, behind the hub, with no access to host secrets, the node key or the ledger. First-party panels are compiled into the host. This holds the cog codex's own rule (a cog never holds keys or the ledger: I5, K4) at the interface layer too. In-process hosting is first-party only. |

## Consequences

- X3 is the first build item for panels (GDR-1 R4 step 2). Without it no cog can feed a panel, and everything else in
  codex 4.3 stays on paper.
- X2 rules out the shortcut of a shared "app state" struct across the scope apps; each becomes a panel with its
  own state and a topic it reads.
- X5 means the control panel's agent API, the MCP server and every panel use one ops table. The control panel's
  caps (`card.read`, `worksheet.write`, ...) are the same names as the panels' `requires` (GDR-1 D7).
- X7 costs wasm modules size and startup if each panel is a module; the default for first-party panels is shared
  (one module), and isolation is opt-in per bundle.
- X9 means the control panel's in-process app plan stays first-party only. Anything third-party is a container or a
  cog with a manifest the hub can inspect.

## Alternatives considered

- **A shared blackboard for panels.** Rejected: it recreates the coupling that the cog boundary removed, and
  breaks rebundling under CLI or voice, which have no shared memory.
- **Panels call cogs through typed clients.** Rejected: bypasses governance and the ledger (X5).
- **Adapter per cog.** Rejected: one generic adapter reads the cog's declared outputs, so a new cog is a manifest,
  not Rust in the host.
- **wasm module per panel always.** Deferred: it gives isolation but multiplies bundle size (GDR-2 E4).

## Open questions (owner)

1. Is `catch_unwind` per panel acceptable in the native host given `panic = unwind` for the shell crate?
2. Which `ux/focus/*` topics exist at the start? Proposal: none until a bundle needs one.

## Non-claims

Does not define the ops table format, the cogbus wire format (ADR-122), or how a host authenticates a person
(control-panel and kernel concerns).
