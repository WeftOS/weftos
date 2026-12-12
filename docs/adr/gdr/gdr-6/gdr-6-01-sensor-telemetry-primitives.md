<!-- GDR-6.01: copied verbatim (moved from GDR-1 on 2026-12-11 by the owner's decision) from .planning/symposiums/compositional-ui/adrs/adr-020-sensor-telemetry-primitives.md on 2026-12-11. Only this block was added. -->
> **GDR-6.01** | GDR status: **Accepted** 2026-12-11 by the owner, as extension entries | Origin status: Proposed — crosswalk finding, pending round-table review
> **Implementation (checked 2026-12-11 against `claude/cog-spotter-5fec90`)**: None of the four primitives exist in source. The ADR already carries owner corrections (Doppler-only part: `range-m` nullable).
> **Review findings and amendments** (these apply on acceptance; the original text below is unchanged):
> - A1. Owner decision (2026-12-11): these primitives are extension primitives, not core canon. They do not spend the 25-slot ceiling; they register in GDR-6's extension table. Wording in this ADR about 'the last margin' and 'canon reaches 25' is read as 'extension count', not 'core count'.
> - A2. Row 20 drift: see GDR-6 (thread-dock is an extension entry; ui://foreign stays core Tier-B).

---
# ADR-020: Sensor & Telemetry Display Primitives (Radar, Spectrogram, Attitude, Scrubber)

**Date**: 2026-11-06
**Status**: Proposed — crosswalk finding, pending round-table review
**Deciders**: Compositional UI Symposium (canon crosswalk, triggered outside a formal round — see Context)
**Prior-decision check**: AgentDB decision-record consult timed out (2026-11-07T01:58:26Z) before this ADR was written — prior related decisions are **UNKNOWN**, not confirmed absent. Re-run `decision-record.mjs --consult` before treating this ADR as final if that store is reachable later.
**Update (2026-11-06, same day, post owner review)**: the owner (relaying WeftOS Cogs Bot's schematic read) corrected two facts this ADR had wrong and confirmed one capability it had marked speculative — see the "Corrections after owner review" section near the end. Nothing below was silently edited; corrections are additive and dated.

## Context

A real hardware crosswalk — not a demo-surface crosswalk like the one
that produced ADR-013/014 — surfaced this. The owner asked Claude GUI
to design a Figma dashboard for an Infineon XENSIV Shield A on an
Arduino VENTUNO Q (9 sensors: BGT60LTR11 60 GHz FMCW radar, BMI270
IMU, BMM350 magnetometer, DPS368 barometer, SHT35 temp/RH, PASCO2V15
CO2, 2× IM72D128 PDM mics, OPTIGA Trust M, a 0.96" TFT), built
**only from the frozen 21-item canon**, and to report what the canon
is missing. Brief: `docs/grok-build-fork/features/xensiv-ventunoq-dashboard-spec.md`.
Build + notes: `docs/grok-build-fork/features/xensiv-ventunoq-dashboard-figma-notes.md`.
Figma: `https://www.figma.com/design/EyAloPnPPXIPYkegES48IT` (page
"XENSIV VENTUNO Q — Sensor Dashboard").

This is the same kind of exercise as the 2026-04-19 egui-demo-lab
crosswalk (ADR-013/014's origin): point the canon at a real surface
outside the symposium's own imagination, build everything that fits,
and name precisely what does not. Four demo behaviors did not fit:
a live FMCW radar scope, an audio/vibration spectrogram, a 3D
attitude + calibration view, and a shared multi-stream record/replay
transport. A fifth gap turned out to be a variant, not a primitive
(see "Alternatives considered" #2).

### Naming collision this ADR must not create

`foundations.md`'s **active-radar loop** and **ADR-007** already own
the words *radar*, *doppler*, *range*, and *bearing* — they are the
four return-signal channels every `CanonResponse` carries
(`topology` / `doppler` / `range` / `bearing`, interaction telemetry,
not sensor data). A literal hardware radar sensor's natural
vocabulary is the same four words, for an unrelated reason (it is
measuring physical range/bearing/Doppler shift off a target, not
interaction coherence). Reusing any of `radar` / `doppler` / `range`
/ `bearing` as a bare primitive name or bare state-field name on the
new sensor primitive would make every future grep for "doppler" or
"bearing" in this codebase ambiguous between "a user's interaction
velocity" and "a target's radial velocity." This ADR deliberately
avoids all four as top-level identifiers — see naming below and the
`targets[]` nesting in the `ui://radar-sensor` schema.

## Decision

Add **four new Tier-A primitives** (rows 22–25) and **amend `ui://gauge`**
(row 15) with one new shape variant. This takes the canon from 21 to
**25 — the exact ceiling `foundations.md` and ADR-001's "Negative"
consequence called out** ("any future addition needs an explicit
ADR", "composition-over-primitive keeps the canon ≤25"). See
Consequences — this ADR is written fully aware it spends the last of
the margin, and recommends the owner treat the ≤25 ceiling as hit,
not just approached.

### 22. `ui://radar-sensor` — Doppler / FMCW radar display

**Correction (2026-11-06)**: the triggering board's part, BGT60LTR11AIP,
is **Doppler-only** — single TX, single RX, no ranging. The schema
below keeps `range-m` nullable specifically so this primitive still
fits a future FMCW/multi-RX part without a second primitive; it is
not evidence this board provides range. Do not render a range value
for this board. See "Corrections after owner review" at the end of
this ADR for the full list.

```cddl
radar-sensor = primitive-head // {
  type        : "ui://radar-sensor",
  state       : {
    mode          : "autonomous" | "spi",
    presence      : bool,
    targets       : [* target],           ; empty when presence = false
    iq-samples    : [* [2*float]] / null,  ; raw I/Q, SPI mode only
    spectrum-bins : [* float] / null,      ; FFT magnitude, SPI mode only
  },
  affordances : [
    * { name: "set-threshold",  verb: "mutate",  ... },
    * { name: "set-mode",       verb: "mutate",  ... },
    * { name: "enable",         verb: "mutate",  ... },
    * { name: "snapshot",       verb: "observe", ... },
  ],
}

target = {
  id              : tstr,
  range-m         : float / null,    ; null on single-RX Doppler-only parts (no ranging) — e.g. this board's BGT60LTR11AIP
  azimuth-deg     : float / null,    ; null on single-RX parts (no angle)
  velocity-mps    : float,           ; radial velocity, signed (+ departing) — always present, this is what Doppler-only gives you
  confidence      : float,
}
```

Deliberately **not** named `ui://radar-scope` or `ui://doppler-view`
— see the collision note above. Physical measurements live inside
`targets[]`, named `range-m` / `azimuth-deg` / `velocity-mps`, never
the bare `range` / `bearing` / `doppler` that ADR-007 already owns at
the response-head level.

### 23. `ui://spectrogram` — scrolling time-frequency view

```cddl
spectrogram = primitive-head // {
  type   : "ui://spectrogram",
  state  : {
    freq-bins    : uint,
    window-s     : float,          ; visible time window
    color-scale  : "linear" | "log" | "mel",
    frame        : bstr,           ; latest magnitude row, row-major
  },
  affordances : [
    * { name: "set-window",  verb: "mutate",  ... },
    * { name: "subscribe",   verb: "observe", ... },
  ],
}
```

Distinct from `ui://live-chart` (amplitude-only, no frequency axis,
already proposed in `Proposed Rich Primitives`) and `ui://plot`
(time-series, too low-rate for audio). Needed for the two IM72D128
mics; applies equally to any future vibration/accelerometer
high-rate channel.

### 24. `ui://attitude-3d` — 3D orientation + calibration surface

```cddl
attitude-3d = primitive-head // {
  type    : "ui://attitude-3d",
  state   : {
    quaternion   : [4*float],
    mode         : "attitude" | "calibration-sphere",
    cal-points   : [* [3*float]] / null,  ; calibration mode only
  },
  affordances : [
    * { name: "rotate-view",       verb: "invoke" },   ; viewport only, not the sensor
    * { name: "run-calibration",   verb: "invoke" },
    * { name: "reset-calibration", verb: "invoke" },
  ],
}
```

**Implementation note, following ADR-013's Custom3D precedent
exactly**: this stays Tier-A only if rendered as a CPU-side wireframe
projection (`Painter::line_segment` after a manual rotation-matrix
transform — a cube and a point cloud are both cheap this way). A
GPU/shader-backed 3D renderer would need a `glow::Context` handle,
which fails predicate 1 the same way Custom3D does in ADR-013 — that
case stays a Tier-B `ui://foreign` kind=`custom-gl` wrapper, not this
primitive. If the owner wants real GPU 3D here, this row should be
withdrawn and the attitude view built as a `ForeignSurface` instead.

### 25. `ui://timeline-scrubber` — shared record/replay transport

```cddl
timeline-scrubber = primitive-head // {
  type       : "ui://timeline-scrubber",
  state      : {
    recording    : bool,
    position-ms  : uint,
    duration-ms  : uint,
    lanes        : [* lane],
  },
  affordances : [
    * { name: "record",  verb: "invoke" },
    * { name: "seek",    verb: "mutate" },
    * { name: "play",    verb: "invoke" },
    * { name: "pause",   verb: "invoke" },
  ],
}

lane = { stream-id: tstr, label: tstr, markers: [* uint] }
```

Generalises beyond this one dashboard: any multi-stream record/replay
need (sensor rigs, agent trajectory review, Mission Console session
replay per ADR-009) hits the same shape. `ui://table` and
`ui://stream-view` are both single-list; neither models a shared time
cursor across *N* lanes.

### Amendment: `ui://gauge` gains a `shape` axis

Not a new primitive. `ui://gauge` (row 15) is linear / radial-percent
only today. Add `shape: "linear" | "radial-percent" | "circular-heading"`
to its state. `circular-heading` is a 0–360° dial (magnetometer
compass, wind direction, any bearing-like display elsewhere in the
product — again deliberately not reusing ADR-007's `bearing` as the
field name; the gauge's own field stays `heading-deg`). Mutation axis
list, `egui::Painter::arc` implementation, and `Thresholds` type are
otherwise unchanged.

## Consequences

### Positive
- Closes every gap the XENSIV crosswalk found; the dashboard this
  ADR is evidence for could be rebuilt canon-only once these land.
- `ui://spectrogram` and `ui://timeline-scrubber` are not
  single-dashboard asks — both generalise to any future high-rate or
  multi-stream sensor/telemetry panel (ADR-009 Mission Console replay
  is a direct beneficiary of the scrubber).
- The naming-collision audit against ADR-007 is done once, here,
  instead of being rediscovered (expensively, in code review) the
  first time someone wires a real radar sensor into the mesh.

### Negative
- **Canon reaches 25, the explicit ceiling.** Unlike ADR-013 (18→19)
  and the tabs amendment (20→21 counting Tier-B), this ADR proposes
  spending the *entire* remaining margin `foundations.md` allowed in
  one pass. The owner should treat approval of this ADR as also
  closing the "any future addition" door until something is retired
  or demoted to composition.
- `ui://attitude-3d`'s CPU-wireframe constraint is a real limitation,
  not a formality — a textured, shaded, or physically-rendered
  attitude view is explicitly out of reach for this primitive.
- `ui://radar-sensor`'s `targets[]` shape assumes multi-target radar;
  BGT60LTR11 in its simplest autonomous mode only reports
  presence/direction, not a target list. The schema is sized for the
  SPI-mode ceiling, not the common case — implementers will render a
  one-element `targets[]` most of the time.

### Neutral
- `ui://live-chart` (already `PROPOSED` on the Proposed Rich
  Primitives page) and `ui://spectrogram` are siblings, not
  duplicates — recommend they land in the same implementation pass
  since both are high-rate, both need the back-pressure handling the
  ROADMAP already flags as a Round-3 open question.

## Alternatives considered

1. **Route the radar/spectrogram/attitude views through `ui://foreign`** —
   rejected per the same reasoning as ADR-013: these are typed,
   hit-testable, governance-relevant surfaces (sensor data is
   substrate-worthy telemetry, the exact thing the active-radar loop
   and ECC want to ingest), not opaque pixels. Foreign-surfacing them
   throws away predicate 1 for data the rest of the system already
   wants structured.
2. **Make the compass dial its own primitive (`ui://compass`)** —
   rejected: it is a circular-percent gauge with a 0–360° domain and
   a heading affordance, nothing else. A variant on `ui://gauge`
   covers it exactly and keeps the canon count unchanged for this
   one. This is the smaller finding the dashboard crosswalk also
   produced and the reason the amendment above exists.
3. **Collapse radar-sensor and spectrogram into one "high-rate scope"
   primitive** — rejected: a radar return (range/azimuth/velocity per
   target) and an audio spectrogram (frequency bins over time) have
   incompatible state shapes and axes; forcing one schema to cover
   both repeats the mistake ADR-013 avoided when it kept `ui://plot`
   and `ui://canvas` separate.
4. **Defer all four until a real radar/audio sensor actually ships in
   a WeftOS product** — considered, but the naming-collision finding
   (radar-sensor vs. the active-radar loop's own vocabulary) is cheap
   to fix now and expensive to fix after code exists using the
   colliding names. Recording the finding costs one ADR; discovering
   it later costs a rename across however much code by then depends
   on `doppler`/`bearing`/`range` meaning one specific thing.

## Related

- Triggering work: `docs/grok-build-fork/features/xensiv-ventunoq-dashboard-spec.md`,
  `docs/grok-build-fork/features/xensiv-ventunoq-dashboard-figma-notes.md`,
  Figma page "XENSIV VENTUNO Q — Sensor Dashboard" in
  `https://www.figma.com/design/EyAloPnPPXIPYkegES48IT`.
- ADR-001 (canon table — this ADR proposes rows 22–25 and the gauge
  amendment; **see also the separate drift note below, found while
  reading ADR-001 for this crosswalk**).
- ADR-007 (active-radar return schema — the vocabulary collision this
  ADR deliberately avoids; `targets[].range-m/azimuth-deg/velocity-mps`
  vs. the response head's `topology/doppler/range/bearing`).
- ADR-013 (`ui://canvas` — direct precedent for both the crosswalk
  method and the Tier-A-only-if-CPU-rendered rule applied to
  `ui://attitude-3d`).
- ADR-009 (Mission Console seat/witness — a direct future consumer of
  `ui://timeline-scrubber` for session replay).
- Foundations: four predicates (all four primitives checked against
  them above), the ≤25 canon-size anti-rule (this ADR hits it
  exactly).

---

## Separate finding, surfaced while reading ADR-001 for this crosswalk (not part of the Decision above)

ADR-001's frozen table (row 20) still reads `ui://foreign` (Tier-B
`ForeignSurface`), and `ROADMAP.md`'s M2 section is explicit that
`ThreadDock` "ships as an app-level composition over Canon primitives
(Stack + Tree + StreamView), **not a new primitive**." The code that
actually shipped (`crates/clawft-canon/src/thread_dock.rs`, `pub mod
thread_dock` in `lib.rs`, which calls itself "the 21-item vocabulary
... frozen by ADR-001") implemented `ui://thread-dock` as a full
Tier-A canon primitive instead, and no `ui://foreign` module exists
anywhere in `clawft-canon` — only references in `clawft-surface`
(`tree.rs`, `compose/runtime.rs`), consistent with ROADMAP's own
"Tier-B `ForeignSurface` stubs (M2+)" marking it not-yet-built. The
Figma canon library page (same symposium, built 2026-11-06) matches
the *code's* 21 — chip … tabs, with `thread-dock`, without `foreign`
— not ADR-001's table. Three documents (ADR-001, ROADMAP M2, the
code) each say something different about this one row. Not fixed
here — this ADR is already large — but flagged concretely per the
standing "surface drift once" rule, for the owner to reconcile: either
amend ADR-001's row 20 to `ui://thread-dock` and retire the `foreign`
row to the Tier-B stub list, or demote `ThreadDock` back to the
composition ROADMAP always said it should be.

---

## Corrections after owner review (2026-11-06, same day)

The owner reviewed the triggering dashboard (relaying WeftOS Cogs
Bot's read of the shield schematic) and sent back three corrections
plus one new requirement. All four are folded into the dashboard
build directly; this section is the ADR-level record of what changed
and why, so the reasoning does not live only in a Figma text layer.

### 1. This board is Doppler-only, not FMCW — and it was mislabeled K-band

Two separate errors in the first pass: the radar primitive's
description leaned on "FMCW/Doppler" language for *this specific
board*, and the dashboard's PLL knob was labeled "61.0 GHz (K-band)".
Both are wrong. BGT60LTR11AIP is single-TX/single-RX Doppler-only (no
ranging), and its fixed ISM-band PLL sits in **V-band** (~60 GHz) —
K-band (18–27 GHz) is a different, unrelated band an order of
magnitude lower in frequency. Fixed everywhere this ADR and the
dashboard said either: `target.range-m`/`azimuth-deg` are now
explicitly nullable in the schema above (§22), the Figma hero leads
with a correctness banner ("Doppler-only ... NOT FMCW — no range, no
angle"), and the PLL knob now reads "61.0 GHz (V-band, ISM)". The
canonical fact now lives in `xensiv-sensor-config-schema.toml`
(`[radar].notes` and the `pll_freq` knob's `fixed`/`value` fields),
not duplicated prose.

### 2. Raw I/Q is real, not speculative — upgrade from "pending" to "confirmed, pin trace in progress"

The first pass hedged the I/Q scatter and spectrum panels as
placeholder/pending, treating raw I/Q access as uncertain. It is not:
the shield's own schematic routes the radar's two analog IF outputs
(`LTR11_IFI`, `LTR11_IFQ`) through a low-pass filter and an analog
mux out to the header, alongside the radar's SPI lines and its
detect/direction/interrupt pins. This is a real, confirmed hardware
path — what remains is tracing exactly which header pins they land on
and what controls the mux, not whether the capability exists.

This matters beyond the dashboard's framing. With one TX/RX, raw I/Q
still gets real capability:
- **True Doppler spectrum** — real speed, multiple moving targets
  resolved as separate speeds (an FFT over I/Q, not the chip's
  built-in single yes/no detect).
- **Micro-motion** — breathing, and heartbeat at close range when
  the subject is still, via I/Q phase tracking (the standard
  single-channel vitals-radar technique).
- **Gesture / activity signatures** — from the micro-Doppler pattern
  over time.
- **Custom detection** — thresholds and filters the system chooses,
  instead of only the chip's onboard presence/direction detector.

Limits are unchanged and are exactly what predicate the `range-m`/
`azimuth-deg` nullability above: no angle (single RX), no range (not
FMCW), and two targets moving at similar speed will blur together in
the Doppler spectrum.

This is recorded once, structurally, in
`docs/grok-build-fork/features/xensiv-sensor-config-schema.toml`
under `[radar.iq]` (`available = true`, `pins`, `enables`, `limits`),
so it does not have to be re-asserted in prose again.

### 3. Knob min/max belong in a schema, not hand-typed into each UI

The first-pass dashboard deliberately left knob ranges out of the UI
rather than invent numbers. The owner's follow-up made the right
fix explicit: ranges are config-schema data, and the *same* schema
both the dashboard and the sensor cog firmware should read — defined
once, not twice. `xensiv-sensor-config-schema.toml` (new, same
directory as the dashboard spec) is that file: per sensor, per knob,
with `range = { min, max }` where a real number is already on hand
(cited to the dashboard spec's own prose — BMI270 accel/gyro/ODR,
SHT35 periodic rate, PASCO2V15 measurement period) and an explicit
`range = { status = "tbd", note = "..." }` everywhere else, rather
than a fabricated plausible-looking number. Radar's own knobs
(threshold, hold time, PRT, duty cycle, TX power, gain, hysteresis)
are *all* still `tbd` — none of those ranges were in the dashboard
spec, and none are invented here; they need an actual
BGT60LTR11AIP register-map read. The Figma inspector now says so
directly instead of silently showing unranged sliders.

### 4. New requirement: a "tune and explore" mode, not just staged knobs

The owner's framing: *"the gui needs a way to explore and tune this
in. More like a shortwave \[radio] ... run different patterns,
sweeps, duty cycles, etc."* The existing inspector (knob → Apply →
Revert, a staged-mutation model) is right for a configuration panel
but wrong for this — a shortwave tuning dial gives continuous,
immediate feedback as you turn it, and "run a sweep across a range
and see the response curve" is a distinct action from "set one value
and commit it."

Added to the Figma dashboard as a concept panel (`TUNE — live
sweep`, hero frame, explicitly marked `CONCEPT` — not implemented,
not fully specified) with two distinct modes:
- **Live tune** — a control mutates the radar immediately on every
  drag tick and the presence/spectrum panels update live, instead of
  queuing a pending change.
- **Sweep** — a control (PRT, duty cycle, threshold, in the mockup)
  automatically steps across its range, records the response at each
  step, and plots the result — an automated experiment, not a single
  live pulse. A named pattern (pulsed / SPI burst / custom duty) is
  just a config-schema preset, the same mechanism the existing
  preset row already has.

**No new primitive is proposed for this**, deliberately, given
ADR-020 already spends the canon's entire remaining margin (21→25,
see Consequences above) — adding a 26th row here is not on the
table. Composition covers it: `ui://radar-sensor` (this ADR) +
`ui://slider` bound live instead of staged + `ui://plot` for the
recorded sweep curve. The one structural gap this surfaces, for a
future ADR, not this one: **ADR-006's primitive head has no field
distinguishing "staged" (mutate → pending → explicit apply/revert)
from "live" (mutate → immediate effect) application semantics** —
today every primitive's mutation affordances are implicitly staged.
A `mutation-mode: "staged" | "live"` flag on `Affordance` (alongside
the existing `invocations` field ADR-019 Part B already adds) would
let a tuner panel like this one declare itself live-bound without a
bespoke convention per implementation. Flagged here, not resolved —
this is an ADR-006 amendment candidate for whoever picks up the tune
panel for real.
