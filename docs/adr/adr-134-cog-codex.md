# ADR-134: The cog codex: cog boundaries, app composition and rebundling

- **Status**: Proposed (2026-12-11)
- **Deciders**: owner
- **Builds on**: ADR-100 (cog workload kind), ADR-104 (sensor guides), ADR-122 (cogbus), compositional-UI
  symposium ADR-001 (canon, `ui://dock`), ADR-005 (WSP verbs), ADR-011 (egui-wasm embedding), ADR-012
  (governance-gated permissions), ADR-015 (app manifest), ADR-016 (surface description), ADR-017 (ontology
  adapter), and `.planning/ontology/ADOPTION.md` section 6 (data shape defines the interface).
- **Normative text**: [`docs/cogs/cog-codex.md`](../cogs/cog-codex.md)
- **Sub-records**: [GDR-1 to GDR-6](gdr/README.md), the GUI decision records. GDR-1 adopts the symposium ADRs this one cites (16 of 20 rows accepted by the owner on 2026-12-11); GDR-2 to 5 fix the egui requirements, boundaries, manifests and conformance checks; GDR-6 holds primitives beyond the core canon. All other records are Proposed.
- **Prior decisions**: the decision-record consult timed out on 2026-12-11, so earlier recorded decisions on this
  topic are unknown here. The ADRs above were read instead.

## Context

The 2026-12-11 fleet-messaging spike found three generic software cogs (gateway, collector, durable ring), and
the first cog-gap scan found more. The owner wants apps that "can just be rebundled with a different interface",
and several egui apps opened in one window. Both depend on cog boundaries being drawn the same way every time.

Today the rules are spread across ADR-100, ADR-122, the sensor-cog skill and the symposium ADRs, and the code
shows the drift:

- egui scope apps own `eframe::App` and open devices that a cog already owns;
- a crate described as an "owner cog" has no manifest and does three jobs;
- one file both buffers and uploads.

## Decision

1. **One normative definition.** `docs/cogs/cog-codex.md` covers:
   - what a cog is (rules C1 to C8);
   - its boundary (B1 to B6);
   - an app as a composition of cogs, wiring and interface, in ADR-015's manifest extended with `[[cogs]]` and
     `[[wiring]]`;
   - rebundling (section 4);
   - the egui panel contract and panel manifest (P1 to P8);
   - the three grades (`fits`, `split`, `not-a-cog`) and the checklist K1 to K11.
2. **A cog has no interface.** Interfaces are panels or surfaces. They subscribe to topics and send influences
   back through the governed ops path. The same composition ships as egui, web, mobile, CLI or voice by changing
   only the interface layer. A cog may ship a companion panel, but in its own crate with its own
   `panel.toml`, never inside the cog process.
3. **egui apps are panels.** A panel exposes `ui(&mut self, &mut egui::Ui)` plus its subscriptions, and owns
   neither `eframe::App` nor `main`. A bundle is a manifest of panels that one host shell opens in a single
   `egui_dock` window through `ui://dock`. The same manifest renders as tabs on mobile.
4. **The helpers apply it.** The `cog-codex` skill loads the codex and holds the shared scoring engine. The
   `cog-spotter`, `cog-gap-scan` and `cog-library` skills depend on it, grade against its checklist, and ship
   separately. Every library entry carries a codex grade.

5. **Panels compose canon primitives.** A panel's `surface` is an ADR-016 tree of compositional-UI canon
   primitives, chosen by the reverse-DDD mapping (symposium ADR-010) and fed from cogbus topics through one
   ADR-017 ontology adapter (codex 4.3, P9 to P14). Those symposium ADRs are Proposed, and this one depends on them.
6. **I/O cogs declare a direction.** `[cog] direction = "ingress" | "egress" | "both" | "none"`. It sits beside
   `category`, which stays the domain axis. Credentials go only in `secret_refs`, the caps a caller needs go in
   `requires_caps`, and egress grants and removals are recorded on the cogbus signed ledger (codex section 8,
   I1 to I6, with the inventory).


- The existing scope apps (`cog-ld6004-scope`, `cog-t8l-scope`, `weftos-room-scope`) are graded `split`.
  Turning them into panels is follow-up work.
- ADR-015's manifest gains `[[cogs]]`, `[[wiring]]` and `[[panels]]`. That amends a Proposed symposium ADR and
  needs recording there when this ADR is accepted.
- A bundle host shell (a dock built from a panel manifest) does not exist yet. `ui://dock` and the
  `SubstrateViewer` registry are its parts.
- The platform-infra control-panel design (mountable apps, egress cogs) is aligning its manifests to this one
  rather than defining a second one.
- No code changes in this ADR. It changes what reviews and the cog helpers check.

## Open questions (owner)

1. Where is an app manifest signed: as a package like a cog (`cogpkg`-style), or only its cogs?
2. Is the web form of a panel the egui-wasm build (ADR-011), a surface description rendered natively (ADR-016),
   or both, with the surface preferred?
3. Do panel capabilities reuse ADR-012 permission strings, or a new `cap:` namespace shared with the control
   panel's roles?

4. Is `direction` added to the ADR-100 manifest schema (and checked by `cog_decl.rs`), or kept advisory in the
   catalogue?
5. Does ADR-100 gain place-time topic parameters (needed by the ring cog), or does each edge stay its own package?

## Non-claims

The codex does not decide the cogbus wire format (ADR-122), signing or release (ADR-105, COG-008), or the surface
binding grammar (ADR-016). It does not claim that the bundle host, `panel.toml` or the `[[wiring]]` table are
implemented.
