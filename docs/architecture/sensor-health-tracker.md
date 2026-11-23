# Sensor health tracker (`weftos-sensor-health`)

The crate turns contradiction votes into a per-sensor health state, the effects the host acts on,
and the records it persists. It is pure: no I/O, no wall clock, no async, safe Rust only, std-only
(`serde` is an additive feature). Time enters only as `UnixMillis` inside votes and explicit
arguments. Every default below is an **EMPIRICAL DEFAULT**: report it with each decision.

## Time and bounds

Vote timestamps are producer-supplied and untrusted. The tracker keeps one monotone clock, fed
only by `advance(now)` (and by `restore`'s `now`). The host calls `advance` before the first vote
(`VoteError::ClockNotSet` otherwise) and regularly after; `advance` also rolls every lane's
windows to the clock, so a vote more than one bucket behind it is Late. A vote stamped more than
`max_future_skew` (default 60 s, one enter-window bucket; must be above zero) ahead of the clock is
rejected as `FutureTimestamp`, counted, and never moves a window; votes never move the clock.
Fan-out release runs only from `advance`, never from a vote's own time.

Votes are bounded at the boundary: at most 32 rigs and 32 residuals (`TooManyRigs`,
`TooManyResiduals`). The tracker holds at most 32 lanes per sensor and 16,384 sensors; a vote that
would pass either is rejected (`CapacityExceeded`, counted, nothing allocated). A lane is created
only when its first vote is counted or audit-counted, so late, duplicate and rejected votes
allocate nothing. `rejected_votes()` totals every rejection; `future_timestamp_votes()` is the
future-dated share.

## State

Health is one of `Clear < Watching < Probation < Persistent`. Every state applies to a producer
lane. At sensor level the M-of-N vote gives only `Clear` or `Persistent` (see Producers): lane
Watching and Probation are warning-grade. A sensor reads Watching or Probation only while it
holds a restored state with no counting lane yet. `Persistent` and `Probation` make the sensor
abstain from fusion; the other two let it contribute. So a sensor whose lanes are on probation
after a recalibration contributes, carrying a Probation lane warning, and abstains again only if
a lane fails probation and returns to Persistent.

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
| `max_fanout` | 2 distinct common-cause groups of targets, each target counted for its own enter window |
| `max_future_skew` | 60 s |
| `restored_lane_expiry` | 1 h (nonzero, at least `recover_window`; `ConfigError::RestoredExpiryBeforeRecoverWindow` otherwise) |
| `rho_max` / `rho_release` / `rho_min_pairs` | 0.8 / 0.6 / 30 |
| late tolerance, residual ring, tick history cap | 1 bucket, 256, 4096 per lane |

## Producers and the M-of-N vote (Q1)

State is kept per (sensor, producer) lane and lanes are never merged. Producers that share any
`common-cause:<kind>:<group>` tag (transitively) are one independent group; all untagged
producers form one group. N counts only groups that have at least one lane that counted an eligible
tick, was restored from a record, or is above Clear: a producer whose votes are always
Uncorroborated or Ineligible does not raise N (an owner-visible deviation from "any lane"; it stops
a lane with no evidence turning 1-of-2 into 2-of-3 and masking a real Persistent). A group's severity is its worst lane. With N groups the policy picks
M (default: 1 for N up to 2, 2 for N of 3 or more; configurable per `SensorClass`). The sensor is
Persistent when at least M groups are Persistent, otherwise Clear. Only Persistent votes, and
Watching or Probation groups never count toward M. A lane above the derived health produces
a `LaneWarning` (warning effect and record field). A warning never changes health or disposition.

ADR-302 Amendment 1 section 6 decisions (owner, 2026-11-21):

- **Kinds.** The closed `common-cause:<kind>:<group>` kind list is `board`, `power`, `clock`, `tx`,
  `thermal`, `mount`, `host` and `bus`. `bus` is a shared fieldbus, gateway or PLC poll cycle and
  clock. A shared enclosure is `mount`; there is no `enclosure` kind and such a tag is rejected like
  any unknown kind. The producer and rig parsers share the list.
- **Untagged producers are ONE group** (fail safe: an untagged deployment stays 1ooN, as before).
  When tags would have raised N above 1, that is, the first time two or more untagged producers
  have counting lanes for a sensor, the tracker emits one
  `Effect::UntaggedProducersCollapsed { sensor, untagged_producers }`. The crate does no I/O, so
  the host logs it. It is emitted once per sensor: the record flag `untagged_notice_emitted`
  (omitted from JSON while false) keeps it from repeating after a restore.
- **Same-host software producers are ONE vote.** `ProducerSpec::with_host(name)` adds an
  operator-configured `common-cause:host:<name>` tag. A compensator and RuView on one host are one
  group (N counts it once, and its severity is its worst lane), but if their lanes disagree the lane
  warning still names them. Producers on independent hosts are independent votes.
- **Intermediate lane states are warning-grade (5.4).** A producer lane in Watching or Probation
  never counts as degraded in the vote. However many groups are in those states, they neither trip
  the vote nor make up a missing Persistent vote. They surface only as a `LaneWarning`, and the
  record stays `known`. `derive_health` counts only Persistent groups.
- **Per-class policy is operator data.** `TrackerConfig` holds one global default `VotingPolicy`
  (1ooN for N up to 2, 2ooN from 3) and an optional per-`SensorClass` override
  (`class_policy`); neither is a constant in the code. v1 needs only the global default.
- **No mandatory minimum number of groups (owner, 2026-11-22).** A class may be served by one
  group of one sensor type: six microphones of one array share `common-cause:mount:mic-array-1`,
  which is ONE group, N = 1, policy 1oo1, and that is valid. The group going Persistent makes the
  sensor Persistent. A floor is optional operator data: `VotingPolicy::with_group_floor(n)` (default
  none; `VotingPolicy` is not serialised, so there is no wire shape to carry). With a floor, a
  sensor with 0 < N < floor is below the floor. That is warning-grade, like a lane warning: it never
  changes health or disposition. It is exposed as `SensorVerdict::below_group_floor`, the
  `below_group_floor` record flag (omitted from JSON while false) and the reading tag
  `sensor-health:below-group-floor`. N = 0 (no lane yet) is not flagged.
- **Tags carried by a vote (owner, 2026-11-22: "any sensor reading can carry tags").**
  `ContradictionVote::with_producer_tags(ItemTags)` attaches the producer's common-cause tags. The
  tags are NOT wire data (serde skips them): trust is the host's call, made after it checks the
  transport, which is why the argument is an `ItemTags` carrying a `TagTrust`. On ingest, when the
  producer is not registered, the tags are non-empty and their trust counts for voting, the tracker
  registers it with them (as `register_producer` would), re-derives every sensor the producer has a
  lane on, and puts the resulting transitions and effects in the `IngestOutcome`. Rules: a
  registered producer's spec always wins (vote tags are ignored); self-advertised or empty tags are
  ignored (fail safe, the producer stays untagged); the first accepted tags stick and later
  differing tags are ignored; only a vote that reached a lane (counted or audit-counted) may
  register, so a rejected, late or duplicate vote registers nothing. The count is bounded by
  `MAX_TAGS_PER_VOTE` (16, `VoteError::TooManyTags`). The registration is in-memory registry state:
  after a restart the producer is unregistered until it next votes with tags. A spec adopted from
  vote tags is not an operator registration: a later host `register_producer` for that producer
  replaces it (once; a second operator registration is `DuplicateProducer` as usual), so a wrong
  vote tag can always be corrected.
- **Authentication.** An external producer's result counts only when the transport authenticates
  its sender (ADR-305). That is the host's gate: results that fail it are not ingested. In this
  crate, tags that a producer only claims for itself (`TagTrust::SelfAdvertised`) give it no
  independence and it joins the untagged group.

## Vote validation

Beyond the downgrade-only rules, the target of a vote never corroborates itself, and a rig that
shares a trusted common-cause group (or a demoted-pair link) with the target is dropped before
counting, because it shares a cause with the thing it vouches about. The shared untagged group does
not exclude (spec extension: owner to confirm).

## Q5 rescore

Each lane keeps a bounded per-tick history. When a rig is suspended, ticks that listed it are
re-scored without it; a tick left with fewer than two independent rigs becomes Uncorroborated.
A lane in Persistent whose entry no longer holds returns to Watching (reason
`RescoredAfterRigSuspension`). If the history cannot cover the span (cap overflow or older than
the span), that lane is left unchanged and the tracker emits `Effect::RescoreIncomplete { sensor,
rig }` and sets `rescore_incomplete` in the record flags until the sensor is Clear.

## Fan-out latch (S11)

A rig that contradicts more than `max_fanout` distinct common-cause groups of targets is
suspended. The groups are the tracker's sensor independence map: transitive over shared
`common-cause:` tags, with same-host tags as one group and demoted correlated rig pairs linked.
Untagged and unregistered sensors are all one group. Each (rig, target) entry stores the target's
group, and the tracker re-groups the stored entries whenever it rebuilds the map (a sensor
registered, a pair demoted or restored), so the count follows the current grouping at once.
A re-grouping that raises a rig over the limit (a restored pair or a newly tagged target splits a
group) suspends it at once, fail closed, with the same `RigSuspended` effect, re-score and latch as
a vote-driven suspension; the operation that caused the rebuild reports it (registration, the
ingest that restored the pair), or at the latest the next `advance`. Re-grouping never releases a
rig: release is still decided only by the release check.

Why groups: several faulty targets that share a cause (three links on one faulty clock) exclude
each other as rigs, so every honest source is listed in all of their Contradicted votes. Counting
sensors suspended every honest rig for what is one fault. Counting groups treats that as one
cause. A rig that is really wrong across independent groups still fans out. The consequence: in a
deployment where targets carry no `common-cause:` tags, all targets are one group and no rig
ever fans out. Operators should tag targets (board, host, clock, power) for S11 to protect them.

Each (rig, sensor) entry lives for the enter window of the contradicted sensor itself (a CO2 sensor's 1200 s, a
radar's 300 s), so detection does not depend on the order of events. Suspended rigs are stripped from later votes. The rig, as a sensor, is held at
Persistent by a tracker-level latch with `Trigger::FanOut` evidence (`suspended_rigs` lists the
rig; counts are zero) and a `RecalibrationRequested` effect. The latch is a structural finding,
not a producer vote, so it sits outside the M-of-N count: derived health is the lane vote raised
to at least Persistent. Recalibration does not lift it. Release needs the rig's own lane vote
Clear, its fan-out count (groups) back at or under the limit, and a full recover window since it was last
over, judged at the tracker clock; silence alone cannot release a rig whose own lane is Persistent; health then falls back to the lane vote with a sensor transition (`FanOutReleased`). The
fan-out table never drops a suspension: a full table evicts the quietest unsuspended rig, then
grows to a hard cap of 8192 rigs, past which `FanoutTableFull` is emitted.

## Restore

The host passes the latest record per sensor to `restore` (no vote replay). Persistent restores
Persistent (a Persistent record is a floor: lanes that would derive lower are raised to it). A
Watching or Probation record with a lane vector restores its lanes at those states and the vote
decides, so it usually comes back Clear with a lane warning. A Probation lane restarts its recover
window at `now`. Clear stays Clear. A registered sensor with
no record starts in Watching with `no_persisted_state`. An unreadable record, or an unrecognised
state or cause, floors the sensor at Watching (never silently Clear): with no lane the sensor
holds Watching, and with a lane vector every lane is raised to the floor, so the sensor carries a
Watching lane warning. The floor and any carried unrecognised state or cause are released only
once every counting lane has earned Clear, and an unknown cause slug is kept raw
and re-emitted. Downtime earns no credit. A rig recorded as suspended is suspended again. If the
fan-out table is full the report says `RigSuspensionLost`.

The record carries the full lane vector (`lanes`: producer, canonical group name, state) of every
lane that counts toward N. Restore rebuilds every lane at its recorded state, so N, M, the derived
health and a lone-dissent warning come back as they were; a warning never restores as Persistent.
The record's health is a floor: if the rebuilt lanes derive lower, every lane is raised to it.
A record without `lanes` (an older writer) restores conservatively from the producers named in
its evidence and warning, at the record's health, so a lone-dissent warning in such a record
restores as a lone Persistent lane.

### Expiry of silent restored lanes

A lane that restore created, that has had no vote reach it since (any status, including Late and
Duplicate; a recalibration that moves it also counts), and whose state is Watching or Probation
expires once `advance(now)` sees `now - restored_at` at or past the longer of
`restored_lane_expiry` and the sensor's own recover window (a long native period stretches it). The lane is dropped
from the sensor, the sensor is re-derived (the warning can clear, and the settled rule may release
the inherited floor if the remaining counting lanes are Clear), the record `seq` is bumped, and
`Effect::RestoredLaneExpired { sensor, producer }` is emitted per lane. Never expiring: a restored
Persistent lane (fail closed), a lane created by a vote, and a restored lane that took one vote.
Expiry never touches the registry, so the producer keeps its spec and group.

A producer can always come back: its next vote creates a fresh lane through the normal path, with
no re-registration. The new lane starts from the inherit rule: from the inherited restored floor
while the sensor has not settled, and Clear once it has. If every lane expires and the sensor has
not settled, it falls back to the inherited floor (Watching, Probation or Persistent per the
record), with no warning, until a vote arrives and the lanes earn Clear. A restart before expiry
restarts the clock, because the lane's age counts from the restore.

## Reading tags

The state behind the 5.4 side effects is visible on the reading itself (owner, 2026-11-22: both
side effects confirmed). `ContradictionTracker::reading_tags(&SensorId) -> Vec<ReadingTag>` returns
the caveats in force, sorted and without duplicates. They are derived from current state, so they
clear as the state settles. `ReadingTag` is a `non_exhaustive` enum whose `as_str()` slugs are
stable and live in the `sensor-health:` namespace:

| Slug | Set while |
|---|---|
| `sensor-health:probation` | the sensor derives Probation (it abstains from fusion), or any counting lane is in Probation while the sensor is Clear (it still feeds fusion, with this caveat) |
| `sensor-health:restored-unverified` | restored state is not settled: a carried unrecognised cause or state, or an inherited restored floor, is still held (a restored record can read `known`; this is the marker) |
| `sensor-health:no-persisted-state` | restart found no record and the inherited cautious start has not settled |
| `sensor-health:lane-warning` | a lane is above the derived health (the `LaneWarning`) |
| `sensor-health:below-group-floor` | 0 < N < the policy's group floor |
| `sensor-health:rig-suspended` | the sensor is suspended as a rig (fan-out latch) |

`SensorHealthRecord` carries the same slugs as `tags: Vec<String>` (serde default, omitted when
empty). Strings, not the enum, so a reader never fails on a slug from a newer writer. `restore`
ignores the field: it is derived, and a stored tag is not trusted. A change of the tag set alone
bumps the record `seq`, so a consumer that follows `seq` sees it.

## Persisted shapes

Groups are persisted by canonical name (`GroupLabel`: the smallest `kind:group` tag in the group,
or `untagged`), never by the positional in-process `GroupId`. Evidence lists are capped so one
evidence line stays under the ADR-111 16 KiB line cap for typical (about 40 byte) ids: 64 `rigs`,
64 `suspended_rigs`, 32 `demoted_pairs`, with `*_truncated` counts for what was left out (omitted
from JSON when zero). Output records (`SensorHealthRecord`, `Transition`, `SensorVerdict` and the
like) are `non_exhaustive` with public fields: downstream reads them and builds them only through
serde or the crate's constructors.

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
of votes. Golden vectors are in `crates/weftos-sensor-health/tests/vectors/`. The `fanout` vector tags its
targets one group each; `fanout_untagged_targets` (header `"untagged_targets": true`) replays the
same stream with untagged targets and expects no suspension.
