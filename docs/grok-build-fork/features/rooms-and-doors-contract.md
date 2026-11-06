# Rooms and doors: traversal model and required contract

- **Status:** draft · fabrication-ready=false · spec only, no code
- **Date:** 2026-11-06
- **Owner direction:** rooms and doors **replace** the OOB 12-app sidebar (not added as a sidebar entry). Traversal must be very structured: it must always be easy to get back to the top of the current mesh, and later across meshes. Every room with doors must meet a standard contract. Inside that contract, a room is free to do what it likes.
- **Builds on:** pdr-mesh-bots.md §4c, MB-50 (rooms), MB-51 (doors), MB-52 (join tokens), MB-53 (MUD layer), MB-54 (trusted chrome), MB-55 (IR versioning). Owner decision 4: `weftos://mesh.bot.*` with room for client-project namespaces.
- **Companion:** [surface-ir-figma-review.md](surface-ir-figma-review.md)

## 1. Hierarchy

```
mesh (root room)                          weftos://<mesh-id>/
 └─ room                                  weftos://<mesh-id>/<room>
     ├─ sub-room (rooms nest; a project/client namespace is a room)
     │                                    weftos://<mesh-id>/<client>/<project>
     └─ door  → bot or app                weftos://<mesh-id>/<room>/@<door>
          └─ surface (IR vN, canon-only)  weftos://<mesh-id>/<room>/@<door>#<surface>
```

- **Mesh**: the trust domain. Its root is itself a room (the "lobby"), and it is the only room with no parent.
- **Room**: a named, governed space with members, a signed typed envelope log, child rooms, and doors (MB-50). Client projects and namespaces are rooms, which covers decision 4's `weftos://mesh.bot.*` with project scope: a bot's id is `mesh.bot.<name>`, and its door is placed at a room path.
- **Door**: a registered entry point to a bot or app (MB-51). It is a leaf, so you can't put rooms inside a door. A door that needs its own space opens into a room instead.
- **Surface**: what a door renders, in host frame, as canon IR.
- **The 12 OOB apps** become doors in a built-in `weftos://<mesh>/system` room (Files, Processes, Services, Network, Settings, Scheduler, Monitor, Logs, Terminal, Chat, Admin, Explorer). Apps▾ becomes `…/system/apps`.

### Path rules
1. Every location has exactly **one canonical path**, and the path is a strict tree, so there's always exactly one "up". Cross-links are allowed only as **exits** (see below) and never change the canonical parent.
2. **Up** = drop the last segment. **Home** = `weftos://<current-mesh-id>/`. Both are always available and need no grant (the mesh root is visible to every member).
3. The **mesh id is the first segment**. Cross-mesh (later) = a different first segment, reached only via a **mesh exit** at a mesh root, with its own grant and its own identity check. The breadcrumb always shows the mesh as its first crumb, and the crumb gets a visible "foreign mesh" marker when you're outside your home mesh.
4. **Exits** (MB-53): a named link from a room to another path ("go east → #sales"). An exit is just a shortcut. Back/Up still follow the canonical tree, not the exit history. There's a separate **Back** (history), but Up/Home are deterministic.
5. Paths are the same in every renderer: egui, pad, phone, SSH/tmux text (`look / go <exit|path> / up / home / who / enter @door`), and voice.

## 2. Who draws what

| Layer | Drawn by | Notes |
|---|---|---|
| Mesh bar (identity, breadcrumb, Up, Home, mesh switcher[later], kernel chip) | **host, trusted chrome** | never bot-drawn |
| Room frame (room identity, who-here, exits, doors list, holds hook) | **host** from room metadata | the room supplies data, the host renders it |
| Room body (free area) | room's own surface IR | flexible |
| Door frame (verified bot identity bar, back-to-room, grant state) | **host** (MB-54) | |
| Door surface | bot, canon IR only | untrusted |
| Approvals, grant requests, requester identity, holds, pending tray | **host only** | MB-54 |

## 3. Required ROOM contract (checklist)

A room implementation is valid only if every **R** item holds. Anything not listed is free.

**Identity and metadata**
- [ ] R1 Has a canonical path `weftos://<mesh>/…`, display name, kind (`lobby|topic|project|client|system|dm`), and owner.
- [ ] R2 Declares its parent (except the mesh root) and a list of child rooms, doors and exits as **data** (not as drawn UI), so the host can render nav in any renderer.
- [ ] R3 Declares its membership grant (MB-50) and per-door required grants (MB-51).

**Navigation (host-rendered from R2. A room may not hide or redraw these.)**
- [ ] R4 Breadcrumb from the mesh root to here, with every crumb clickable/`go`-able.
- [ ] R5 **Up** (to the parent) and **Home** (to the mesh root) are always visible and always work, including from error, offline and refused states.
- [ ] R6 A doors list that shows **every** door, including ones the user can't enter. Each door shows a state: `enterable | locked (missing: <grant>) | pending-grant | offline | unknown-IR`.
- [ ] R7 Exits list (MB-53), possibly empty.
- [ ] R8 Keyboard/text parity: every nav action has a text verb (`up`, `home`, `go`, `enter`, `look`, `who`).

**Required functionality**
- [ ] R9 Join/leave are logged as signed envelopes in the room log (MB-50). Join may be by grant or by a single-use scoped token (MB-52).
- [ ] R10 `who` / here list with ActorKind (Human/Agent) and verified identity.
- [ ] R11 Enter door → host checks the grant. If it's missing, **refuse** with a host-drawn reason plus a "request grant" path into trusted chrome (never a bot-drawn dialog). Entering and leaving are logged.
- [ ] R12 Pending-holds/decisions hook: room-scoped holds and pending decisions show in the host tray, filtered to this room.
- [ ] R13 The room log is readable (at least the last N envelopes) in every renderer.
- [ ] R14 Shows the DESIGN.md §5 Loading/Empty/Offline states, with nav (R4–R5) still working.
- [ ] R15 Draws no trusted chrome (MB-54). An approve-style control from the room body renders as an ordinary governed affordance.

## 4. Required DOOR contract (checklist)

- [ ] D1 Registered id (`mesh.bot.<name>` or app id), canonical path under exactly one room, and a verified identity (signing key).
- [ ] D2 Names the grants needed to enter (MB-51) and the affordances it may dispatch (`Affordance` verb + actors).
- [ ] D3 Each surface names its **IR version**. If the host doesn't know the version, it shows an error card, never a crash (MB-55).
- [ ] D4 Offers text form at minimum. egui and voice are recommended (MB-51), and they're the same bindings across renderers.
- [ ] D5 Renders only inside the host frame. The host draws the identity bar and a **Back to room** control, and Up/Home are still reachable.
- [ ] D6 Actions go out only as governed affordances (`mesh.bot.command` + ComposeGovernance, MB-29). Approvals go to trusted chrome.
- [ ] D7 Supports "show surface" inspection (IR, bindings, snapshot) (MB-55).
- [ ] D8 Leaving a door, or a door crashing, always lands back in its room, never on a blank screen.

## 5. Flexibility clause

Inside the room body and the door surface, implementers are free to choose layout, which canon primitives to use, their own sub-navigation (tabs, trees), extra metadata (MUD region/place, node mapping), and theming within tokens. That freedom holds only as long as R1–R15 / D1–D8 hold. In particular, nav, identity and approvals are never moved into bot-drawn space.

## 6. Cross-mesh (later, reserved now)

- The mesh switcher sits in the mesh bar, disabled for now.
- A foreign mesh is entered only from a mesh root via a mesh exit, with a separate grant plus identity verification. The breadcrumb's first crumb changes and is marked foreign.
- **Home** always means the mesh root of the mesh you're *in*. A separate **"my mesh"** action returns to the user's home mesh.
- Room logs never merge across meshes. A cross-mesh door is a proxy door with its own identity bar showing both meshes.

## 7. What to add in Figma next

1. **Shell page:** remove `sidebar (canonical, frozen)`. Add `nav/mesh-bar` (identity "Tapestry, powered by WeftOS", breadcrumb, Up, Home, kernel chip, mesh switcher disabled) and `nav/room-navigator` (tree of rooms + doors from R2).
2. New page **Rooms & Doors**, with components:
   - `room/header` (name, kind, member count, who-here avatars with ActorKind)
   - `room/door-tile` variants enterable/locked/pending-grant/offline/unknown-IR
   - `room/exit-list`, `room/log-preview`
   - `door/frame` (host identity bar + Back to room)
   - `door/refused` (host-drawn missing-grant card → Grant request chrome)
   - `nav/breadcrumb` variants home-mesh/foreign-mesh, overflow-collapsed
3. A worked flow: mesh root → `#client-x/project-y` → `@Stew` → refused → grant → enter → Back → Up → Home.
4. The same flow in the text renderer (`look/go/up/home/enter/who`) on Multi-Renderer Demo.
5. `system` room with the 12 OOB apps as doors (shows the replace, not merge).

## 8. Conflicts / follow-ups

- **DESIGN.md §9 "Sidebar layout"** (the stock desktop manifest, where the sidebar is "the single launcher surface") is **superseded** by this decision. It needs a doc edit + `weftos-design` skill validation update. Note: the brief cites §5, but §5 is the empty/loading/offline contract, which this spec *keeps* (R14). The sidebar freeze is §9.
- PDR §4c says the host is "navigation over rooms and doors". This spec matches that and makes it normative.
- Membership-as-grant (MB-50) vs "mesh root visible to every member" (R5): assumes mesh membership implies root-room read. Owner to confirm.
- Door-as-leaf rule: confirm that bots needing space get a room (e.g. `#stew`) rather than nested doors.

## 9. Proposed DESIGN.md §9 edit (not applied; needs owner go-ahead)

Drafted by WeftOS Claude, 2026-11-06. Nothing below has been changed in `docs/DESIGN.md` or the skill.

**`docs/DESIGN.md` §9, "Stock desktop manifest":**
1. Retitle the "Sidebar layout" paragraph to **"Navigation: rooms and doors"**. Text: the host's launcher is the room navigator plus the mesh bar (breadcrumb, Up, Home, kernel chip; mesh switcher disabled until cross-mesh). It is host-drawn trusted chrome, collapsible to an icon rail as before. It is specified in `docs/grok-build-fork/features/rooms-and-doors-contract.md`.
2. Keep the 12-row table, but change the first column from "Sidebar N" to the door path `weftos://<mesh>/system/@<app>` (for example `…/system/@files`). Network, Logs and Apps become sub-rooms (`…/system/network`, `…/system/logs`, `…/system/apps`) instead of groups. App ids, archetypes and substrate roots stay as they are.
3. The header rows move to the mesh bar. The identity becomes "Tapestry, powered by WeftOS" plus `instance_name`. Explorer becomes a door in `system`.
4. Keep the line "Each has a mandatory `empty_state` + `offline_state` per §5". §5 is unchanged (contract R14).
5. Add a §11 versioning entry: "§9 navigation changed from sidebar to rooms and doors (owner, 2026-11-06)".

**`weftos-design` skill:**
- `references/oob-manifest.md`: mirror the door paths.
- `references/primitives.md` `ui://sidebar`: mark it host chrome superseded by the room navigator. It is not one of the 21 canon primitives, so this changes no canon row.
- `scripts/audit-surface.sh`: the layout allow-list still accepts `ui://sidebar`. Leave that until the navigator lands in code, then swap it.
- `SKILL.md` "Adding a stock app": step 1 becomes "confirm the door path in the `system` room".
