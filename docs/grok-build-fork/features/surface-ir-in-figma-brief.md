# Brief: design the surface IR in Figma first

- **Status:** brief for the Claude GUI session, which has the Figma connector. Written 2026-11-06. Nothing built yet.
- **Owner direction (2026-11-06):** build the IR in Figma first; the Claude GUI session will do it.
- **Context:** [../pdr-mesh-bots.md](../pdr-mesh-bots.md) §4a (bots define their own interface), §4c (rooms and doors), and MB-28 to MB-31, MB-54 and MB-55.

## Why Figma first

Bots will generate their surfaces at runtime as data: the `clawft-surface` IR, which is canon primitives plus bindings. Figma is where we decide, before any code:
- what that vocabulary looks like;
- what a good surface looks like;
- where the shell's trusted chrome stops and bot space begins.

The Figma file becomes the design source for three things:
1. **The canon library:** one Figma component per canon primitive, with variants for its options.
2. **Reference surfaces:** golden examples that bots and tests aim at.
3. **The shell:** trusted chrome plus the framed area where bot surfaces render.

## What exists to mirror

- **The canon primitives.** These are in `crates/clawft-canon/src`, frozen by ADR-001 with 21 rows, each identified by a `ui://` IRI:
  - controls: `pressable`, `chip`, `field`, `toggle`, `select`, `slider`;
  - data: `gauge`, `plot`, `table`, `tree`, `stream-view`;
  - layout: `stack`, `grid`, `strip`, `dock`, `sheet`, `tabs`;
  - other: `modal`, `canvas`, `media`, `thread-dock`.

  Shared types include `Affordance`, `Confidence`, `ActorKind`, `ChipTone` and `Modality`; read `types.rs` for the fields.
- **The surface IR.** It lives in `crates/clawft-surface`:
  - surfaces are written in TOML or built in Rust;
  - binding expressions use `count`, `filter`, `sort`, `len`, `first`, `last`, `fmt_*` and `exists`;
  - user-defined compositions (`[compositions.*]`);
  - a compose-time governance snapshot (`ComposeGovernance`).

  There is no ternary operator and no nested lambdas yet.
- **Themes.** Use the WeftOS design tokens (the `weftos-design` skill; ADR-016 multi-target theming).

## What to build in Figma

1. **The canon component library.** Use one component per `ui://` primitive, named exactly by its IRI, and model its options as variants and properties. For example, `pressable` has styles, `chip` has tones, and `field` has kinds.
2. **Rich primitives that canon lacks today**, marked "proposed":
   - code editor;
   - diff view;
   - terminal;
   - live chart.

   Bots must use these, not assemble them from boxes (MB-55).
3. **The shell frame with trusted chrome** (MB-54). This covers:
   - rooms and doors navigation;
   - the approval prompt;
   - grant request;
   - the identity of whoever is asking;
   - holds;
   - the pending-decisions tray;
   - the framed, labelled bot area.

   Mark every chrome element "host only".
4. **Reference door surfaces**, built only from library components:
   - a CI or test bot answering "show me the failing tests": a table plus a re-run action;
   - the CoS status tick: fixed fields, collapsed delta;
   - a bot directory row and a bot detail view;
   - the merge-request view: diff plus review state, with the approval itself in chrome, not in the surface;
   - one surface in its egui, pad (800×480), phone and text forms, to show that one description serves every renderer.
5. **Annotations.** On each reference surface, mark which parts are bindings (data paths) and which are static, so an exporter can turn the frame into IR.

## How it connects back to code

- **Code Connect:** map each Figma component to its canon primitive (`ui://…`) and the Rust type in `clawft-canon`.
- **Export:** a later step reads a Figma frame (component instances, properties, annotated bindings) and writes `clawft-surface` TOML. The reference surfaces become golden test files.
- The Figma file is the design source; the IR and canon crates stay the runtime source of truth. When they disagree, open a card; don't let them drift.

## Not in scope here

- Any runtime code.
- Designing what a specific client's bots show.
- Treating Figma as a runtime dependency. Bots generate IR at runtime; Figma is design-time only.
