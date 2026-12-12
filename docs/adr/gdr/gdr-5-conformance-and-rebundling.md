# GDR-5: Conformance and rebundling

- **Status**: Accepted (2026-12-12, owner, as drafted)
- **Deciders**: owner
- **Parent**: [ADR-134](../adr-134-cog-codex.md) (section 4 rebundling, K1 to K11 checklist), [GDR-1](gdr-1-compositional-ui-canon.md) to [GDR-4](gdr-4-manifests-and-mounting.md)
- **Builds on**: symposium AGENDA success criterion 1 ("renderer-disposability": a second renderer can implement
  the ADRs without touching composition logic), `docs/DESIGN.md`, the existing snapshot tests
  (`clawft-gui-egui/src/snap_tests.rs`, `snap_support.rs`) and `scripts/gui-colour-snapshot.sh`

## Context

ADR-134 claims one composition can ship as egui, web, mobile, CLI or voice by changing only the interface layer.
GDR-1 to GDR-4 make that claim precise. A claim like this is worth only what the checks behind it are worth, and no
check for it exists today: there is one renderer (egui), the web form is unbuilt, and the head, state-diff and
return machinery is specified and not wired. This record lists the checks and the order they become possible, and
it fixes how the GDRs themselves change.

## Decision

### Conformance suite

| # | Check | Passes when | Possible when |
|---|---|---|---|
| **C1** | **Manifest corpus** | A set of valid and invalid `cog.toml`, `panel.toml` and `weftos-app.toml` fixtures: the validator accepts every valid one and rejects every invalid one for the stated reason (all GDR-4 M3 cross-checks, plus an unknown IRI, a cycle, a missing `requires`). | Now (extend `clawft-app` tests). |
| **C2** | **Generated head** | The consolidated primitive head (ADR-006, -012, -014, -019) is generated from the CDDL files, and a fixture frame missing any mandatory field is rejected at the kernel boundary. No hand-copied schema. | After GDR-1 R4 step 1. |
| **C3** | **State-diff round trip** | A surface composed in one process, updated by patch lists, and read cold by a second renderer yields the same tree; a `base_version` mismatch triggers a fresh `surface.get` (ADR-004). | After the spine exists. A second non-egui renderer needs this first. |
| **C4** | **Canon snapshots** | Every canon primitive renders in each declared state (empty, loading, offline, populated) at two sizes, compared with a golden image. A version bump (GDR-2 E1) refreshes them in one change. | Now for the shipped 21; the four ADR-020 primitives as they land. |
| **C5** | **Static audit** | In CI: a panel crate has none of the forbidden dependencies (GDR-2 E2); D-TK01 is zero; `ui.push_id` wraps the root (E6); the panel builds for `wasm32-unknown-unknown` and its size delta is inside budget (E4); frame budget measured (E7). | Now for E2, E5 and E4; E6 and E7 need the `clawft-panel` crate. |
| **C6** | **Rebundle test** | One fixed bundle (two cogs, three panels, wiring) is mounted in the dock host, in the tabs host at a narrow width, and as a CLI topic tail. Across the three, the diff of cog manifests, schemas and wiring is empty; only `surface_refs` and the host differ (codex section 4 invariant). A voice host joins when ADR-019 part C is built. | After `clawft-panel` and the cogbus adapter (X3). |
| **C7** | **Second renderer equivalence** | The same surface description, rendered by egui and by the web renderer (the control panel's React host), serialises to the same **semantic tree**: node type, id, resolved bindings, affordances, accessible label and state. Pixels are not compared. | After C3 and a web renderer exist. |
| **C8** | **Panel checklist** | The codex K1 to K11 checklist runs against each panel: automatically where a check can be mechanical (K-items on boundaries, no devices, topic-only), by review otherwise. A panel that fails is graded `split` or `not-a-cog` as the codex says and is not mounted by default. | Now, by review; automated as C1 and C5 land. |

Renderer-disposability (the symposium's first success criterion) is proved when C7 passes for the bundle in C6
with the web renderer. Until then it is a goal, and nothing in this set should be described as having met it.

### The second renderer

The control panel is the first non-egui host. Its renderer (a React component set for the canon) reads the same
surface descriptions (ADR-016) and the same head fields. It is new work (the architect's estimate was 5 to 10
days, not verified here), and it is the only way to prove C7. The surface parser must build without egui (it
should already: it is a parser; building it for wasm is unverified). Four rules for it:

1. It renders only canon rows (GDR-1 R2). A description with another type is rejected, not guessed.
2. An egui-wasm panel appears in the web only inside a sandboxed iframe (D6) and talks to the host by the same
   ops path (GDR-3 X5).
3. A web host sends influences, never calls. Its caps are the control panel's `cap:` names (D7).
4. Any behaviour present only in the web renderer is a bug against C7, not a feature.

### Amending the GDRs

- A record changes by a dated amendment note at its top. The note says what changed and why, and the changed text
  stays visible. Nothing is silently edited. (ADR-020 already follows this pattern.)
- A changed decision gets a new record that says it supersedes the old one; the old one stays, marked Superseded.
- The `gdr-1/` copies carry the symposium text unchanged. Their review block changes only when the owner accepts or
  rejects a row, in which case its status line changes and the date is added.
- Statuses: **Proposed**, **Accepted** (owner), **Rejected** (owner), **Superseded**. Only the owner moves a record
  to Accepted or Rejected.
- Adding a canon primitive follows GDR-1 R1. A change to the panel API (GDR-2 E3) is an amendment to GDR-2 and a
  new panel-API version; panels declare the version they were built for.

## Consequences

- The set gets a test list before it gets code, so each build item in GDR-1 R4 has a pass condition.
- C1, C4 and C5 can start immediately on shipped code and need no new crate. They are the cheapest way to turn a
  specification into something enforced.
- C7 makes the control panel's web renderer a proof, not only a feature. It also means the web renderer's cost
  has a reason beyond the control panel.
- C3 gates every non-egui renderer; skipping it would put two renderers on an unspecified diff format.

## Alternatives considered

- **Pixel comparison across renderers.** Rejected: different toolkits never agree pixel for pixel; semantic trees
  can.
- **Declare disposability proved by reading the ADRs.** Rejected: the symposium's own criterion is an
  implementation by a second renderer.
- **Test panels only inside the host.** Rejected: E12's shim exists so a panel can be exercised alone.

## Non-claims

This record does not say any check exists today beyond C1, C4 and parts of C5 (extending existing tests), and it
does not size the web renderer beyond the architect's estimate.
