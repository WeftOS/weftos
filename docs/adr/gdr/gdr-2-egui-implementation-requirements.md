# GDR-2: egui implementation requirements

- **Status**: Accepted (2026-12-12, owner, as drafted)
- **Deciders**: owner
- **Parent**: [ADR-134](../adr-134-cog-codex.md) (P1 to P6, P9 to P14), [GDR-1](gdr-1-compositional-ui-canon.md)
- **Builds on**: `docs/DESIGN.md` (tokens, section 2; states, section 5; accessibility, section 7), the
  `weftos-design` skill and its `audit-theme.sh` (rule D-TK01), `docs/architecture/wasm-bundle-size.md`
- **Applies to**: every panel crate, the canon crate, and the host shell that mounts panels

## Context

ADR-134 says what a panel is (a type with `ui(&mut self, &mut egui::Ui)`, no `eframe::App`, topics in, influences out).
It does not say how egui code is written so that a panel keeps working when it is mounted in a dock, run standalone,
compiled to wasm, or rebundled under a different host. Today the code shows the gaps:

- each GUI crate pins its own egui versions (`clawft-canon` and `clawft-gui-egui` both list 0.34, 0.35, 0.19);
- the theme audit (`audit-theme.sh`, D-TK01) reports 1 colour literal outside the theming module today, so the rule holds and can be made absolute for panels;
- the scope apps own `eframe::App` and open devices (codex section 5);
- return signals (`ux/returns`, ADR-007) are specified and not emitted.

These are requirements, each checkable (GDR-5 section "Conformance"). "Must" means a failing check blocks a merge.

## Decision

| # | Requirement |
|---|---|
| **E1** | **One version of each GUI crate.** egui and egui_extras 0.34, egui_plot 0.35, egui_dock 0.19 for panels and the canon; eframe 0.34 only in host crates. Panel, canon, surface and host crates resolve to a single version of each (no duplicate in the lockfile). A bump is a change to this record plus a refreshed canon snapshot (C4), made once for all crates. |
| **E2** | **Three layers, one direction.** `clawft-canon` (egui widgets, no eframe) is used by `clawft-surface` (composer) and by panel crates. `clawft-gui-egui` is the host shell and the only place that depends on eframe. A panel crate depends on `egui`, `clawft-canon` and the panel API crate only. It must not depend on eframe, tokio, an HTTP or socket client, a device crate, or a cog crate. |
| **E3** | **The panel signature.** A panel implements a `Panel` trait: `manifest()` returns its `panel.toml` data, and `ui(&mut self, ui: &mut egui::Ui, cx: &mut PanelCx)` draws one frame. `PanelCx` is the only handle to the world: a read view of the panel's subscribed topics, a sender for influences (op id plus arguments), read-only theme tokens, the frame clock, and a keyed store for persisted state. It has no way to open a device, socket or file. This extends codex P1 with the `cx` argument, which the codex draft leaves implicit ("plus its subscriptions"); the codex wording changes when this is accepted. |
| **E4** | **wasm parity unless declared otherwise.** A panel compiles for `wasm32-unknown-unknown` unless its manifest `targets` omits `wasm`. Native-only code sits under `cfg(not(target_arch = "wasm32"))`. Time uses `web-time`. Image features are PNG only. A panel's wasm size is measured as a delta against the bundle budget (1700 KB raw, 600 KB gzip at 0.8.0; the gzip figure is the load-bearing one). |
| **E5** | **Tokens only.** A panel takes every colour, spacing and font from the theme tokens (`theming::Tokens`) through `PanelCx`. A panel crate contains no `Color32::from_rgb*` literal (rule D-TK01 at zero, which is the current state) and never calls `set_visuals` or `set_style`. Colour never carries state alone: glyph or text too (DESIGN.md section 7). |
| **E6** | **Ids and memory are scoped.** The panel's root `ui` is wrapped in `ui.push_id(panel_id)`. No panel calls `egui::Id::new` with a bare literal. Persisted state goes through the `PanelCx` store, keyed by panel id and panel version; a stored value of another version is dropped, not migrated silently. Two instances of one panel get distinct instance ids. |
| **E7** | **Frame discipline.** `ui` does no blocking I/O, starts no thread and no async task, and allocates only in proportion to what it draws (virtualised lists and tables; plots decimate to the pixel width). Idle means zero repaints: a panel calls `request_repaint_after` only when new topic data or an animation needs it. A frame-time budget is set per panel in its manifest and checked in C5. The budget number is chosen by measurement on the reference hardware; this record does not assert one. |
| **E8** | **Stateful controls come from the canon.** Buttons, fields, toggles, selects, sliders, tables and plots are canon widgets (ADR-001 table, GDR-1 R1), so each carries its primitive head and returns a `CanonResponse`. egui's layout helpers and painter are free to use. A bespoke stateful widget is a canon proposal (GDR-1 R1), not a panel detail. |
| **E9** | **Returns are emitted by the host.** The canon widgets produce `CanonResponse`. The host forwards it to `ux/returns` (ADR-007), stamped with the variant id. A panel never builds or sends a return signal itself. This is the wiring ADR-007 leaves unbuilt. |
| **E10** | **Accessibility floor.** AccessKit stays enabled. Every interactive widget has a keyboard path in declared order, a focus ring, a text label, and a hit target of at least 22 by 22 logical px (larger when the session input is `touch`, ADR-019 part A). Text on a surface is at least 4.5:1. ESC closes the topmost modal or sheet. |
| **E11** | **Three honest states.** Each panel renders offline, loading and empty differently, with a stated next step (DESIGN.md section 5). A panel with no topic data and no installed cog still renders a usable screen (the out-of-the-box rule, DESIGN.md section 8). |
| **E12** | **One shim for standalone.** A panel crate's only `main` is a `bin/` shim that wraps one panel in `eframe::run_native` (desktop) or `eframe::WebRunner` (web). The shim contains no panel logic. The host shell mounts the same type without the shim. |

## Consequences

- Moving the three scope apps (graded `split` in ADR-134) onto this is the first test of E2 to E4.
- E3 needs a small `clawft-panel` API crate (trait, `PanelCx`, manifest types). It is the one new crate the set
  requires. Its design is the first build item after the kernel-boundary quartet in GDR-1 R4 (it can proceed in
  parallel, since it needs the canon only).
- E6 is the check most likely to fail on existing code; E5 already holds (D-TK01 reports 1 literal).
- E7's budget is deliberately left to measurement. A number written now would be a guess.

## Alternatives considered

- **Let each panel own its `eframe::App` for standalone.** Rejected: that is the current drift (codex section 5).
- **Panels as plugins loaded at runtime (dynamic libraries or wasm modules inside the host).** Not adopted here.
  It would need a stable ABI and an isolation story (GDR-3 X7, X9). The rebundle target is source-level
  composition with one version of each crate (E1).
- **Allow raw egui widgets and audit later.** Rejected: head fields and returns (E8, E9) cannot be recovered after
  the fact.

## Non-claims

Does not set colours, spacing or fonts (DESIGN.md does), choose the cogbus wire format, or define the panel
manifest (GDR-4).
