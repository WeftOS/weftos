# GDR-7: Two app targets, egui and Tauri

- **Status**: Proposed (2026-12-12). Needs the owner's word. It amends the Accepted GDR-5 (C7 and "The second renderer") and adds one field to GDR-4.
- **Parent**: [ADR-134](../adr-134-cog-codex.md); [GDR-2](gdr-2-egui-implementation-requirements.md), [GDR-3](gdr-3-composable-boundaries.md), [GDR-4](gdr-4-manifests-and-mounting.md), [GDR-5](gdr-5-conformance-and-rebundling.md)
- **Source**: the owner's ask of 2026-12-12: generate Tauri apps and egui apps **separately**, because they have different roles. egui is for small interfaces. Tauri is for a full web stack.

## Context

A working note proposed "egui stays the native shell, with a Tauri web renderer over the same surface IR". That reading is wrong for this set. It makes Tauri a second renderer of the egui-shaped canon, and it ties the web side to `clawft-surface`, which is hard-wired to egui (`crates/clawft-surface/Cargo.toml` depends on `egui` 0.34 and `egui_extras`). GDR-5 C7 and its section "The second renderer" were written the same way: one surface description, two renderers, equal semantic trees.

The owner wants two products from the same platform, each used for what it is good at.

## Decision

**T1. Two targets, generated separately.** An app declares one target in its manifest: `egui` or `tauri`. Each target has its own generator, its own toolchain and its own tests. Neither is a renderer for the other.

| | `egui` target | `tauri` target |
|---|---|---|
| Role | Small native interfaces: panels, trays, device and sensor views, the dock host | Full web-stack apps: dashboards, editors, anything that wants a web framework |
| Code | Rust; the `clawft-panel` API (GDR-2); the canon (GDR-1) | The app's own web package (any web framework it chooses) in a Tauri shell with a Rust backend |
| UI vocabulary | The canon, rows of GDR-1 R1 plus GDR-6 extensions | Whatever the web app uses. The canon does **not** bind it |
| Mounts in | The egui dock host and the tabs host | Its own window or the system tray. It is not hosted inside the egui dock |
| Build gate | GDR-2 and GDR-5 C1 to C6 and C8 | Its own web gates plus the shared contract tests (T2) |

**T2. What both targets share is the contract, not the renderer.** Every app, either target, obeys GDR-3: it reaches the kernel only through ops and topics (X3, X4), under capabilities (X6), with failure and resource limits (X7, X8), and third-party code never runs in the host (X9). It is mounted, enabled, disabled and recorded on the ledger the same way (GDR-4). A Tauri app's Rust backend is the only place that talks to the kernel; the web view talks to that backend. The contract tests (C2, C4, C5 and the topic-only checks of C8) run against both targets.

**T3. The surface IR (ADR-016) is optional, not a bridge.** A `tauri` app may use surface descriptions if it wants to, but nothing requires it, and `clawft-surface` is not made renderer-neutral to serve it. If the owner later wants a surface description drawn by a web renderer, that is a new GDR with its own cost.

**T4. The control panel is a web host, not a Tauri app.** The composable control panel (a Next.js app that mounts `weftos-app.toml` packages) keeps its own model (GDR-4 M5). A control-panel app and a Tauri app may share a web package, but each has its own manifest `target`.

## Amendments to accepted records (apply when the owner accepts this record)

- **GDR-4**: `weftos-app.toml` gains `target = "egui" | "tauri" | "web-host"` in `[package]`. `web-host` is the control panel's existing mount. Absence of the field is an error for new manifests; today's control-panel manifests are read as `web-host`.
- **GDR-5 C7** ("Second renderer equivalence") stops being a general conformance row. It applies only to a surface that is declared `portable = true`, which no current surface is. Until one exists, C7 is not run. The section "The second renderer" (the 5 to 10 day React renderer) is removed from the plan.
- **GDR-5 "renderer-disposability"** is proved by the rebundle test C6 across hosts and by C3 (state-diff round trip), not by a second renderer of one description.
- **GDR-5 C7 is replaced for the Tauri target by C9**: *Tauri contract.* A fixed Tauri app mounted against the test kernel passes C2, C4 and C5, and its backend makes no call outside its declared ops. Proposed, not built.

## Consequences

- The RC threads F (`clawft-panel`), G (`clawft-app` manifest extensions), H (conformance) and I (GDR-6 primitives) are egui work or contract work. None of them needs a web renderer. G adds the `target` field.
- The 5 to 10 day web renderer estimate leaves the plan. A Tauri generator is a new, unsized piece of work.
- The control panel keeps its own React components and is not obliged to match egui trees.
- Two ways of drawing the same screen are now two ways, not one. The cost is two sets of UI code per feature that wants both. The owner accepted that cost in the ask.

## Open questions (owner)

1. **Q1. Signing and packaging.** Is a Tauri app signed as a package like a cog (D5), and does its shell bundle live in the same package format? Recommendation: yes, same package and signature, with the shell as a payload.
2. **Q2. Tauri shell ownership.** One shared WeftOS shell crate that every Tauri app uses, or one shell per app? Recommendation: one shared shell crate and a per-app web package, so the kernel client is written once.
3. **Q3. Universal binary.** RuPro already makes a universal macOS binary (arm64 and x86_64 joined with `lipo`). Does the Tauri generator output a universal binary by default? Recommendation: yes on macOS, using the same step.
4. **Q4. A first Tauri app.** Which app is first, to size the generator against a real case? Nothing in this set names one.
