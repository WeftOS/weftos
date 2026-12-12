# GDR-1: The compositional-UI canon, adopted

- **Status**: Partly accepted (2026-12-11). The owner accepted 16 of the 20 rows; 001, 008 and 010 stay Proposed and 020 moved to GDR-6.
- **Deciders**: owner
- **Parent**: [ADR-134](../adr-134-cog-codex.md), decisions 3 and 5 (panels compose canon primitives)
- **Source**: the compositional-UI symposium, `.planning/symposiums/compositional-ui/` (`adrs/adr-001` to `adr-020`, all "Proposed" there)
- **Copies**: [`gdr-1/`](gdr-1/), one file per ADR (19; ADR-020 is in [GDR-6](gdr-6-compositional-extension.md)), text unchanged, with a review block on top of each

## Context

ADR-134 makes every interface a panel or a surface built from canon primitives, and cites ten symposium ADRs as
its basis. Those ADRs live under `.planning/`, are all still Proposed, and have drifted from the code and from each
other. The owner wants them adopted as part of the cog record, reviewed as they are copied in. This record is the
adoption: it states what is adopted, what the review found, and the two rules the set needs that none of the twenty
states.

The review compared each ADR with the code on `claude/cog-spotter-5fec90` (egui and eframe 0.34, `egui_plot` 0.35,
`egui_dock` 0.19). The result per ADR is in the ledger in [`README.md`](README.md) and in the block at the top of
each copy.

## Decision

1. **Adopt the twenty.** Each ADR in `gdr-1/` is adopted with its review amendments applied. The copy here is the
   version of record. The `.planning/` originals stay as history and are not edited.
2. **Acceptance is per ADR and by the owner.** On 2026-12-11 the owner accepted 002 to 007, 009, 011 to 019 (16
   rows, each with its amendments). 001, 008 and 010 stay Proposed until GDR-6 is confirmed and the D4 open
   questions are settled. This record becomes Accepted when all its rows are.
3. **R1: one table of record, and a ceiling.**
   - The canon is the table in ADR-001 as amended by GDR-1, not any count in prose.
   - The ceiling is **25 primitives** (the bound ADR-001 and ADR-020 read in `foundations.md`). Tier-B wrappers
     (`ui://foreign` and its wrapper types) are outside the count. There is no Tier-C.
   - The ceiling counts the core only. Growth beyond the core goes through the extension table in
     [GDR-6](gdr-6-compositional-extension.md) (owner decision, 2026-12-11). A new core primitive needs an ADR that
     also names the primitive it retires. A request that fails this test is an extension or composition request.
4. **R2: every IRI a rule names is in a table.** ADR-009 and ADR-010 name `ui://surface`, `ui://list`,
   `ui://card` and `ui://context-map`, which the core table lacks. `context-map` is registered in GDR-6;
   `surface`, `list` and `card` are compositions unless the owner makes them entries. A panel uses only IRIs that
   are rows in the core or extension table, and `clawft-surface` rejects the rest.
5. **R3: one meaning per IRI.** `ui://dock` is the `egui_dock` workspace of ADR-001. DESIGN.md's app-level
   navigation bar becomes `ui://sidebar` or `ui://tabs`, and DESIGN.md section 3 is corrected in the same change as
   acceptance.
6. **R4: the build order of the missing parts.** The accepted-but-unbuilt specifications are built in this order,
   because each later one needs the earlier:
   1. the kernel-boundary quartet: ADR-006 head enforcement, ADR-012 privacy flags and tray chip, ADR-007 return
      emission, ADR-008 `goal_id` (taken from the object a call acts on, D4);
   2. ADR-017 cogbus adapter (GDR-3 X3);
   3. ADR-004 state-diff spine (`surface_version`);
   4. extension primitives (GDR-6, including the ADR-020 sensor primitives), as consumers appear;
   5. ADR-002 foreign wrappers, as consumers appear.

## What the review found (summary)

| Finding | Where it bites | Resolved by |
|---|---|---|
| Row 20: `thread-dock` shipped, `foreign` not | ADR-001, -002, -020, codex P5 | D1 answered: GDR-6; amendment ADR-001 A1 |
| Four IRIs used by the DDD mapping are not canon rows | ADR-010, -009, codex P10 | D3 answered: GDR-6, R2 |
| Three different counts (20, 21, 23, 25) | ADR-001, DESIGN.md, ADR-020 | R1 |
| Two meanings of `ui://dock` | ADR-001, DESIGN.md, codex P5 | R3 |
| `goal_id` required on every call, but ops callers have no goal | ADR-008, ADR-134 P7 | D4 answered: goal follows the target object; amendment ADR-008 A1 |
| Head has eight CDDL fields in four documents | ADR-006, -012, -014, -019 | GDR-5 C2 (generate, do not copy) |
| Capture sidecar is really an ingress cog | ADR-011, codex P14 | amendment ADR-011 A1 |
| Voice contract cited as ADR-015 | codex section 4 | fixed in codex at `cab40af25` |
| `surfaces` in ADR-015 text, `surface_refs` in code | ADR-015 | amendment ADR-015 A2, GDR-4 M2 |
| Twelve of twenty are specifications with no code | all | R4 |

## Consequences

- ADR-134's panel rules P9 to P14 now rest on records that are Accepted when the owner accepts these rows, not on
  Proposed symposium files.
- ADR-015 gains `[[cogs]]`, `[[wiring]]`, `[[panels]]` and host tables through GDR-4. ADR-134 already says that
  needs recording against ADR-015; this is that record.
- DESIGN.md changes in one place (R3) when this is accepted.
- The canon freeze (R1) is a real cost: the next sensor or display idea has to be a composition. That is the
  point of the ceiling, and ADR-020 already notes it spends the last margin.
- The copies are 5,100 lines. The README ledger and this summary are the reading path; the copies are reference.

## Alternatives considered

- **Cite the symposium folder in place.** Rejected: it is outside `docs/adr/`, unversioned in the cog record, and
  has already drifted from the code in the ways above.
- **Accept all twenty unreviewed.** Rejected: the review found ten conflicts a reader would otherwise hit
  independently.
- **Rewrite them into one ADR.** Rejected: loses the per-decision history and the amendment trail.

## Non-claims

This record does not build anything, does not decide cogbus or WSP wire formats beyond what ADR-003 and ADR-122
state, and does not claim any specification above is implemented. The "built today" column is a snapshot of
`claude/cog-spotter-5fec90` on 2026-12-11.
