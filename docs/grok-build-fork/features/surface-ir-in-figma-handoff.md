# Handoff: surface IR designed in Figma — 2026-11-06

- **Status:** first pass built. Figma is design-time only (per the brief); nothing here touches code.
- **Brief:** [surface-ir-in-figma-brief.md](surface-ir-in-figma-brief.md). Context: [../pdr-mesh-bots.md](../pdr-mesh-bots.md) §4a, §4c, MB-28–31, MB-54, MB-55.
- **File:** "Tapestry — WeftOS Surface IR Design System" — https://www.figma.com/design/EyAloPnPPXIPYkegES48IT

## Naming

Mathew confirmed 2026-11-06 (relayed via the weftos session): the GUI's name is **Tapestry**, full line "Tapestry, powered by WeftOS". "Tapestry" elsewhere in this workspace also names the grok-build CLI fork ([gbf-001-hard-fork-seams.md](../adr/gbf-001-hard-fork-seams.md)) — same brand, two surfaces. The name lives in exactly one place in the Figma file: a `product/name` string variable (and `product/tagline`) on the Cover page, bound to the Cover title/tagline text. Nothing else hard-types it.

## What's in the file (7 pages)

1. **Cover** — name/tagline variables, status legend (canon/proposed/host-only), contents, source links.
2. **Foundations** — `Palette` and `Spacing & Radius` variable collections bound to real swatches, plus a type-scale specimen. Mirrors `docs/DESIGN.md` §2 / `tokens.md` exactly (same hex values, same px values).
3. **Canon Library** — all **21** `ui://` primitives from `crates/clawft-canon/src` (ADR-001), grouped Controls / Data display / Layout / Other, each a named `COMPONENT_SET` with variants pulled from the real Rust enums (`ChipTone`, `PressableStyle`, `FieldKind`, `ToggleStyle`, `MediaFit`, `ThreadPhase`, `StackAxis`, …), described with its Rust path and affordances. `ui://thread-dock` is included (corrected after the weftos session flagged that `sidebar`/`heatmap`/`waveform` aren't canon).
4. **Proposed Rich Primitives** — code editor, diff view, terminal, live chart, each marked `PROPOSED — not in ADR-001 yet`. Per MB-55, bots must use these as primitives, not assemble them from boxes, once they exist.
5. **Shell & Trusted Chrome** — the canonical 220px sidebar exactly as frozen in `DESIGN.md` §5, plus a host-owned "bot-area frame" (MB-54) with a labelled identity bar and a sample bot-generated surface inside it, plus a right-hand trusted-chrome column (approval prompt, grant request, requester identity, holds, pending-decisions tray) — every chrome element tagged `🔒 HOST ONLY`. A "doors" row above the bot frame sketches rooms-and-doors navigation (§4c) as a **proposed addition**, explicitly flagged as not yet reconciled with the frozen sidebar — that reconciliation is an open design question, not decided here.
6. **Reference Doors** — the 4 doors the brief names: CI bot ("show me the failing tests"), CoS status tick, bot directory row + detail, merge-request view (diff + review state, with the real approval left in chrome). Every data field carries a small tag: blue `path/like/this` = bound to a substrate/derived path, yellow `static` = literal copy — the convention a future exporter would read to produce `clawft-surface` TOML.
7. **Multi-Renderer Demo** — the CoS status tick door composed for egui (chip-detail, 420×320), the pad console (800×480, shown at reduced scale with the real size labelled), phone, and a text/voice-reduced form — same fields, same bindings, four renderers.

## Not done / explicitly out of scope this pass

- **Code Connect.** Components are named exactly by their `ui://` IRI and described with the Rust path, but no Code Connect mapping was published — that's the natural next step once the component set is reviewed, not done blind.
- **TOML export.** The binding annotations on Reference Doors are the convention an exporter would read; no exporter exists yet (brief says this is a later step).
- **Rooms-and-doors vs. the frozen sidebar.** Deliberately left as an open question on the Shell page rather than silently mutating the DESIGN.md §5 canonical layout.
- Visual fidelity is wireframe/spec-accurate (correct tokens, correct variants, correct identities), not polished illustration — matches the brief's "decide the vocabulary before any code" intent.

## Open questions for the owner / team

1. Is "Tapestry" the GUI's name only, or should `clawft-gui-egui` itself be renamed/rebranded in the repo? (Not changed here — code is untouched.)
2. Where do rooms-and-doors live relative to the existing OOB sidebar (DESIGN.md §9)? Replace it, sit above it, or merge?
3. Who reviews the Canon Library page before Code Connect mapping is published (avoid Figma/code drift per the brief's closing rule)?
