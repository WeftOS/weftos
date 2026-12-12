# GDR-6: Compositional extension

- **Status**: Accepted 2026-12-11 by the owner ("yes on the adr and gdr"), as drafted. The reading in "Where this comes from" stands. The open questions below were not answered separately, so their proposed defaults stand until the owner changes them.
- **Deciders**: owner
- **Parent**: [GDR-1](gdr-1-compositional-ui-canon.md) (core canon, R1 and R2), [ADR-134](../adr-134-cog-codex.md)
- **Contains**: [`gdr-6/`](gdr-6/): GDR-6.01 is symposium ADR-020 (sensor and telemetry primitives), moved here from GDR-1

## Where this comes from

The review of GDR-1 found three claims on the 25-primitive ceiling: ADR-020's four sensor primitives, ADR-010's
four IRIs that are not canon rows (`ui://surface`, `ui://list`, `ui://card`, `ui://context-map`), and the shipped
`ui://thread-dock` that took row 20's place. The owner's answer to all three: wrap them into a
"compositional-extension" record that can go beyond the original twenty. This record is that, as I read it. The
reading is mine and is open to correction.

## Context

The core canon is small on purpose (GDR-1 R1): every primitive satisfies the four predicates, carries the full head,
and has an egui mapping, and the ceiling stops the vocabulary growing by habit. But real consumers keep arriving
with needs that are legitimate and narrow: a radar scope, a spectrogram, a workspace dock for threads. Forcing
each into the core spends the ceiling on the first consumer, and refusing each forces bespoke widgets, which
breaks GDR-2 E8.

## Decision

**X1. Two tables.** The **core** table is ADR-001 as amended in GDR-1: the vocabulary every host must implement,
frozen under GDR-1 R1. The **extension** table is this record: primitives a host may implement. Both are
registries of record; a primitive is in exactly one.

**X2. Extension entry conditions.** An entry satisfies the same four predicates as a core primitive (ADR-002),
carries the full head (ADR-006), has an egui mapping, and also states:
- a **named consumer** (a panel, cog or app that needs it, with its manifest id);
- a **fallback** a host without the extension uses: a stated composition of core primitives, or a Tier-B
  `ForeignSurface`;
- an **owner**.
An entry without a consumer is not registered. An extension no manifest uses for the period the owner sets is
retired.

**X3. The ceiling applies to the core, not the extensions.** The 25 bound in GDR-1 R1 counts core primitives. The
extension table has no fixed bound, but each entry's cost is real (every host must decide whether to implement it),
so entries are added one at a time with a consumer.

**X4. Negotiation is the existing handshake.** `session.initialize` (ADR-005) already carries "supported primitive
IRIs". A host lists the core and the extensions it implements. A surface that uses an unsupported extension is
composed with that extension's fallback, chosen by the composer, not guessed by the renderer. A manifest that lists
an extension in `requires` (GDR-4) is not mounted by a host that lacks it, unless it also declares the fallback is
acceptable.

**X5. IRIs do not change.** An extension keeps its `ui://` IRI. The table, not the IRI, says which tier it is.
Promotion from extension to core is a GDR-1 amendment that also names the core primitive it retires or shows the
core has room (it has none at 25).

**X6. Initial entries.**

| IRI | Source | Built | Fallback | Consumer |
|---|---|---|---|---|
| `ui://radar-sensor` | GDR-6.01 (ADR-020) | no | `ui://plot` + `ui://table` of targets | LD6004 scope panel, mmWave presence cogs |
| `ui://spectrogram` | GDR-6.01 | no | `ui://canvas` | microphone and vibration panels |
| `ui://attitude-3d` | GDR-6.01 | no | three `ui://gauge` (roll, pitch, yaw) | IMU cogs; one hardware consumer so far |
| `ui://timeline-scrubber` | GDR-6.01 | no | `ui://slider` + `ui://stream-view` | record and replay panels |
| `ui://gauge` heading variant | GDR-6.01 | no | plain gauge with a degree field | compass panels |
| `ui://thread-dock` | shipped code (`thread_dock.rs`), replaced row 20 | yes | `ui://dock` + `ui://stream-view` | chat and thread panels |
| `ui://context-map` | ADR-009, ADR-010 (called Tier-A, not in the table) | no | `ui://tree` of contexts with `ui://chip` bridges | multi-context bundles (mission console) |

`ui://surface`, `ui://list` and `ui://card` (ADR-010) are **not** extension entries in this proposal: they are
compositions. `surface` is a `ui://stack` or `ui://sheet` with an addressable path, `list` is a `ui://table` with
one column, and `card` is a `ui://stack` in a frame. If the owner prefers them as entries, each needs a consumer
and a fallback, and the composition above is the fallback.

**X7. Amending.** A new entry or a retirement is a dated amendment to this record, accepted by the owner. The
row in the table of the entry, the consumer and the fallback are stated in the amendment.

## Consequences

- GDR-1 R1 stays true and now has an exit: the core is frozen, and growth goes through this table.
- ADR-020's own wording ("the canon reaches 25, the last margin") is read as an extension count (GDR-6.01 A1); the
  ADR text is unchanged.
- Row 20 of the core table keeps `ui://foreign` (Tier-B) as ADR-001 wrote it; the shipped `thread-dock` widget stays
  working and moves to this table. No code change is needed to make the shipped canon valid.
- A host that implements only the core is a conformant host (GDR-5 C4 and C7 test against the fallbacks).
- Each extension adds a snapshot set to C4 and a fallback case to C7.

## Alternatives considered

- **Raise the core ceiling.** Rejected by the owner's answer, and it removes the check on vocabulary growth.
- **Namespace extensions under a separate IRI stem.** Possible, and it would make the tier visible in the IRI. Not
  proposed because it makes promotion a rename of every manifest that uses the primitive (X5).
- **Let panels draw bespoke widgets.** Rejected by GDR-2 E8.

## Open questions (owner)

1. Is this the reading you meant: the "twenty" is the core vocabulary, and extension primitives go beyond it?
2. Is the `ui://attitude-3d` entry worth registering with only one hardware consumer, or does it wait for a
   second (X2 says it would wait)?
3. `ui://surface`, `ui://list`, `ui://card`: compositions (proposed) or entries?
4. What period retires an unused extension (X2)? This record does not pick a number.

## Non-claims

Does not build any primitive. The "Built" column is a snapshot of `claude/cog-spotter-5fec90` on 2026-12-11.
