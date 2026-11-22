# Sensor health tracker (`weftos-sensor-health`)

The crate turns contradiction votes into a per-sensor health state, the effects the host acts on,
and the records it persists. It is pure: no I/O, no clock, no async, no `unsafe`, std-only
(`serde` is an additive feature). Time enters only as `UnixMillis` inside votes and explicit
arguments. Every default below is an **EMPIRICAL DEFAULT**: report it with each decision.

## State

Health is one of `Clear < Watching < Probation < Persistent`. `Persistent` and `Probation` make
the sensor abstain from fusion; the other two let it contribute.

| Transition (lane level) | Rule |
|---|---|
| Clear to Watching | first contradicted tick |
| Watching to Clear | a full window of eligible ticks with none contradicted |
| Clear or Watching to Persistent | in the enter window: eligible ticks at least `min_eligible`, contradicted fraction at least `p_enter`, contradicted ticks in at least `min_buckets` buckets |
| Persistent to Clear | recover window: eligible at least `min_eligible`, contradicted fraction at most `p_exit`, at least `min_buckets` buckets with a supported tick |
| Persistent to Probation | a recalibration completes (`recalibration_completed`, `probation_all`) |
| Probation to Clear | a full recover window has elapsed and the recover rule holds |
| Probation to Persistent | `probation_min_eligible` eligible ticks since probation began, fraction contradicted at least `p_enter`; no bucket or time rule |

Only eligible ticks (Supported or Contradicted after validation) move counters. Uncorroborated and
Ineligible ticks and silence never change health, so silence cannot recover a Persistent sensor.

| Setting | Default |
|---|---|
| `chi2_gate` | 9.0 |
| enter window | 300 s, lengthened to `min_eligible x native period` for slow sensors |
| recover window | `max(600 s, 2 x enter window)` |
| `min_eligible` / `probation_min_eligible` | 20 / 20 |
| `p_enter` / `p_exit` | 0.5 / 0.1 |
| buckets / `min_buckets` | 5 / 3 |
| `max_fanout` | 2 distinct sensors per enter window |
| `rho_max` / `rho_release` / `rho_min_pairs` | 0.8 / 0.6 / 30 |
| late tolerance, residual ring, tick history cap | 1 bucket, 256, 4096 per lane |

## Producers and the M-of-N vote (Q1)

State is kept per (sensor, producer) lane and lanes are never merged. Producers that share any
`common-cause:<kind>:<group>` tag (transitively) are one independent group; all untagged
producers form one group. A group's severity is its worst lane. With N groups the policy picks
M (default: 1 for N up to 2, 2 for N of 3 or more; configurable per `SensorClass`). The sensor's
health is the highest severity that at least M groups reach. A lane above that health produces
a `LaneWarning` (warning effect and record field). A warning never changes health or disposition.

## Q5 rescore

Each lane keeps a bounded per-tick history. When a rig is suspended, ticks that listed it are
re-scored without it; a tick left with fewer than two independent rigs becomes Uncorroborated.
A lane in Persistent whose entry no longer holds returns to Watching (reason
`RescoredAfterRigSuspension`). If the history cannot cover the span (cap overflow or older than
the span), that lane is left unchanged and the tracker emits `Effect::RescoreIncomplete { sensor,
rig }` and sets `rescore_incomplete` in the record flags until the sensor is Clear.

## Fan-out latch (S11)

A rig that contradicts more than `max_fanout` distinct sensors within one enter window is
suspended. Suspended rigs are stripped from later votes. The rig, as a sensor, is held at
Persistent by a tracker-level latch with `Trigger::FanOut` evidence (`suspended_rigs` lists the
rig; counts are zero) and a `RecalibrationRequested` effect. The latch is a structural finding,
not a producer vote, so it sits outside the M-of-N count: derived health is the lane vote raised
to at least Persistent. Recalibration does not lift it. Release needs the rig's own lane vote
Clear, its fan-out count back at or under the limit, and a full recover window since it was last
over; health then falls back to the lane vote with a sensor transition (`FanOutReleased`). The
fan-out table never drops a suspension: a full table evicts the quietest unsuspended rig, then
grows to a hard cap of 8192 rigs, past which `FanoutTableFull` is emitted.

## Restore

The host passes the latest record per sensor to `restore` (no vote replay). Persistent restores
Persistent, Probation restarts its window at `now`, Clear stays Clear. A registered sensor with
no record starts in Watching with `no_persisted_state`. An unreadable record, or an unrecognised
state or cause, floors the sensor at Watching (never Clear) and an unknown cause slug is kept raw
and re-emitted. Downtime earns no credit. A rig recorded as suspended is suspended again. A rig
latched Persistent restores with its lanes at Persistent too, because the record holds one
derived health; it needs a recalibration to leave. If the fan-out table is full the report says
`RigSuspensionLost`.

## Host durability contract

The crate returns transitions, effects and records as data. A transition counts as committed
only when the host has appended it (ordered, on disk, confirmed by a watermark). Records carry a
monotonic `seq`; the highest `seq` per sensor is the latest. Writes may queue; none may be lost
or reordered.

## Graft seam

`window.rs` and `lane.rs` hold no registry or provenance types, so RuView can lift or
reimplement its simplified counter latch from them. The registry, producer voting, fan-out,
correlation demotion and rescoring stay on the WeftOS side.

## Not in this crate

Fusion weights (C7 maps the contradicted fraction to a weight), clock and lag ineligibility
(C3 decides it and sends Ineligible), recalibration itself, persistence, transport, and signing
of votes. Golden vectors are in `crates/weftos-sensor-health/tests/vectors/`.
