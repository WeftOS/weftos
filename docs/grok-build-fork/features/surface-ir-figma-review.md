# Surface IR Figma review — type / canon coverage

- **Status:** draft · fabrication-ready=false · design-time only, no code changed
- **Reviewed:** 2026-11-06, Figma "Tapestry — WeftOS Surface IR Design System" (`EyAloPnPPXIPYkegES48IT`), pages 1:2–1:7 via Figma MCP `get_metadata`, against `crates/clawft-canon/src` (`types.rs` + per-primitive enums).
- **Owner decisions applied:** the OOB sidebar gets **replaced** by rooms and doors; `clawft-gui-egui` gets renamed to **Tapestry**; Mathew reviews the canon library himself before any Code Connect publish.
- **Companion:** [rooms-and-doors-contract.md](rooms-and-doors-contract.md)

## 1. Canon Library (page 1:3): the 21 primitives

All 21 `ui://` IRIs that the code declares have a matching `card/ui://<name>` and a component set. The names match the code exactly (`ui://stream-view` and `ui://thread-dock` are hyphenated in both). Variant coverage is uneven:

| ui:// | Figma variants (evidence) | Code enum / fields | Verdict |
|---|---|---|---|
| pressable | style=Primary/Secondary/Ghost/Destructive | `PressableStyle` (4) | ✅ complete. Missing: disabled/hover/pressed states. No affordance or "governed" marker |
| chip | tone=Neutral/Ok/Warn/Crit/Info | `ChipTone` (5) | ✅ complete |
| field | kind=Text/Number/Choice/Date/Code | `FieldKind` Text{multiline,password}/Number/Choice/Date/Code | ⚠ kinds complete. Missing the `multiline`/`password` booleans and invalid/disabled states |
| toggle | `=style×value=Switch,Off`, `Switch,On` | `ToggleStyle` Switch/**Checkbox** | ❌ Checkbox missing. The property name is malformed (leading `=`, combined `style×value`), so split it into `style` + `value` |
| select | state=Closed | — | ⚠ single variant. Add Open |
| slider | state=Default | — | ⚠ placeholder variant |
| gauge | value=Healthy(72%)/Warn(88%)/Crit(97%) | `warn_at`/`crit_at` thresholds | ✅ ok. Rename the property to `band=` so it isn't tied to sample values |
| plot | state=Default | — | ⚠ no series/empty variants |
| table | state=Default | columns{min_width,remainder}, sort/row click | ⚠ add sorted, row-selected, empty |
| tree | state=Default | TreeNode, expand/collapse | ⚠ add expanded/collapsed |
| stream-view | state=Default | — | ⚠ add collapsed (the CoS tick door relies on it, MB-21) |
| stack | axis=Vertical/Horizontal | `StackAxis` (2) | ✅ |
| grid | state=Default | — | ⚠ |
| strip | axis=Horizontal | `StripAxis` H/**V**, `CellSize` Exact/Remainder/AtLeast/Relative | ❌ Vertical missing. CellSize not represented |
| dock | position=Left | — | ⚠ one position only. Add Right/Bottom if the code allows them |
| sheet | state=Open | — | ⚠ add Closed |
| tabs | position=Top | — | ⚠ |
| modal | state=Open | shared `Modality` Modal/Floating/Tool/Toast | ❌ Modality not modelled. Needs a `modality=` property (4 values) |
| canvas | state=Default | offset/scale | ⚠ |
| media | fit=Contain/Cover/Stretch | `MediaFit` (3) | ✅ |
| thread-dock | phase=Idle/Thinking/Streaming/AwaitingInput/Done/Error | `ThreadPhase` (6) | ✅ complete |

About 7 of 21 are fully covered. The rest are mostly "state=Default" placeholders.

## 2. Shared types in `types.rs`: none are in Figma

The metadata has no component, variable, or annotation for any of these:

- **`Affordance`** {name, verb, actors[], args_schema, reorderable}. This is the governed-action contract (MB-29). The only trace is a prose note on the Shell page's "Re-run" button. **Must-have:** an `affordance` annotation component (badge/tag like the blue binding tags) that can be attached to any pressable/field/toggle and shows verb + actors.
- **`ActorKind`** Human/Agent/Any. **Must-have:** an actor glyph with 3 variants, used in the affordance tag, the who/here list, and the requester identity.
- **`Confidence`** + `ConfidenceSource` Deterministic/Inference/Cache/Input with value + interval. **Must-have:** a confidence marker with 4 source variants and an optional value. Without it, inferred data looks the same as deterministic data.
- **`Modality`** Modal/Floating/Tool/Toast. See modal above. A Toast variant is also needed for non-blocking notices.
- **`MutationAxis` / `FrozenBy`** Brand/Safety/Consent/UserRequest. **Nice:** a "frozen" lock marker on properties that bots can't mutate. It ties in directly with trusted chrome, because chrome is effectively frozen by Safety/Consent.
- **`Tooltip`**: nice to have, as a tooltip component.
- **Compose-governance affordances.** There's no visual distinction between an *ordinary governed action* (bot-drawn, dispatched via `mesh.bot.command` + ComposeGovernance) and a *host approval* (chrome). The Shell page explains it in text only. Add a `governance=ordinary|requires-grant|refused` variant on pressable (or a wrapper) so the MB-54 test ("approve-style control renders as ordinary button") can be drawn.

## 3. Missing states across all primitives

DESIGN.md §5 (the empty/loading/offline contract) defines **Loading / Empty / Offline** for every surface, and none of the three is drawn anywhere. MB-55 also requires an **unknown IR version error card** and a **"show surface" inspector**, and neither exists. **Must-have:** a `surface-state` frame with Loading/Empty/Offline/Error(IR version)/Refused(no grant) variants, plus an inspector panel (IR · bindings · snapshot).

## 4. Proposed rich primitives (page 1:4)

`ui://code-editor`, `ui://diff-view`, `ui://terminal`, `ui://live-chart` exist, but as **plain frames** ("card/… (proposed)"), not component sets, and they have no variants. Gaps:
- diff-view: unified vs side-by-side, per-hunk state (pending/accepted/commented). The merge-request door already uses it.
- terminal: idle/running/exited(code), plus read-only vs input-enabled (input goes through Affordance).
- live-chart: live/paused/stale, plus a rate badge.
- code-editor overlaps `FieldKind::Code`. The difference should be decided: field=single buffer, editor=multi-file/LSP?
They stay marked PROPOSED until there's an ADR-001 amendment. That's correct, but convert them to component sets so Code Connect can map them later.

## 5. Shell & Trusted Chrome (page 1:5): changes required by "sidebar → rooms/doors replace"

Current: `sidebar (canonical, frozen)` lists the DESIGN.md §9 menu (Files, Processes, Services, Network▾, Settings, Scheduler, Monitor, Logs▾, Terminal, Chat, Admin, Explorer, Apps▾), plus a separate `doors (rooms & doors nav — proposed addition)` strip (#general, #sales, Stew, Doc, ▸CoS).

Required changes:
1. **Delete the frozen sidebar frame.** Replace it with a host-owned `nav/room-navigator`. The 12 OOB apps become **doors inside a built-in room** (e.g. `weftos://<mesh>/system`), so nothing is lost.
2. Add **mesh-path breadcrumb + Up + Home(mesh root)** as trusted chrome (see the contract §3).
3. Add a **room header** (identity, members/who-here, exits) and a **door tile/list item** component with variants: enterable / locked-no-grant / offline / pending-grant.
4. Rename the header from `WeftOS v0.8.0 · clawft` to **"Tapestry, powered by WeftOS"** + mesh/instance identity.
5. Keep the Kernel connection chip, but move it into the global (mesh) chrome bar.
6. The trusted chrome column (Approval, Grant request, Requester identity, Holds, Pending tray) is good. Make each one a component set (it's frames today), and add a **mesh-switcher** placeholder (disabled, "later") for cross-mesh.
7. Mark DESIGN.md §9 "Sidebar layout" as superseded in a note on the page. The doc itself needs an edit by the owner/Claude lane, not by Figma.

## 6. Do Reference Doors + Multi-Renderer exercise enough types?

Reference Doors uses thread-dock, table, pressable, chip, stream-view (collapsed) and the proposed diff-view. That's **6 of 21 canon** primitives plus 1 proposed. Binding tags are good: every one is a blue `bound:` frame on real paths (`derived/ci/tests[].name`, `mesh/bots[].state`, `mesh/mr/42.review_state`…).
Not exercised: field, toggle, select, slider (no input door at all), gauge, plot, tree, grid, strip, dock, sheet, tabs, modal, canvas, media, and every shared type (Affordance/Confidence/Actor). Suggested extra reference doors:
- **Bot settings / grant-scoped config door**: field(all kinds), toggle(both), select, slider, with affordances + a refused-grant state.
- **Node monitor door**: gauge, plot/live-chart, grid, Confidence (inference vs deterministic).
- **Room view door** (the rooms/doors model itself): tree (mesh path), tabs, sheet, who-here list with ActorKind.
- **Log/artifact door**: stream-view, media, modal Toast.
Multi-Renderer (egui/pad/phone/text-voice) of the CoS tick is good. Repeat it for the room navigator so text/SSH `look/go/who` (MB-53) is shown to be the same contract.

## 7. Prioritized additions

**Must-have (before Code Connect review):**
1. Toggle `style=Checkbox` + fix the malformed property name. Strip `axis=Vertical`.
2. Modal `modality=Modal/Floating/Tool/Toast`.
3. Affordance tag + ActorKind glyph + Confidence marker (shared annotation components).
4. Surface-state set: Loading / Empty / Offline / IR-version-error / Refused-no-grant + "show surface" inspector (DESIGN §5, MB-55).
5. Shell page rework: remove the frozen sidebar, add room navigator, breadcrumb/Up/Home, room header, door tile states (contract doc).
6. Trusted-chrome cards as component sets.

**Should:**
7. Real state variants for select/table/tree/sheet/tabs/dock/stream-view (collapsed).
8. Proposed rich primitives as component sets with states.
9. Input-heavy and monitor reference doors (§6).

**Nice:**
10. FrozenBy lock marker, Tooltip, field multiline/password, pressable disabled/hover, CellSize demo, mesh-switcher mock.
