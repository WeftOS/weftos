# Golden vectors

Replayed by `tests/vectors.rs`. All data here is **SYNTHETIC**: hand-written vote streams, not
captured from a sensor. Each `*.jsonl` file is one scenario, one JSON object per line.

## Line 1: header

```json
{"vector":"enter","label":"SYNTHETIC","description":"...","sensors":["s"],"producers":{"p1":[]}}
```

- `label` must be `"SYNTHETIC"`; the replay refuses a file without it.
- `sensors`: target sensors to register, each in its own `common-cause:mount:<name>` group (fan-out
  counts groups, S11), unless the header sets `"untagged_targets": true`, which leaves them
  untagged and so one group. Eight rigs, `rig-a` to `rig-h`, are always registered,
  each in its own `common-cause:board:<rig>` group, so any two rigs are independent.
- `producers`: producer id to its `common-cause:` tags. Untagged producers share one group.
- The tracker runs at default configuration (EMPIRICAL DEFAULTs).

## Lines 2 to N: steps

| `op` | Fields | Effect |
|---|---|---|
| `vote` | `vote` (a `ContradictionVote` in its serde wire shape) | `advance` to the vote's time when it is ahead of the tracker clock (as the host's clock does), then `ContradictionTracker::ingest`; what `advance` releases is observed with the vote |
| `advance` | `at` (ms) | `advance` |
| `recalibrated` | `sensor`, `at` | `recalibration_completed` |
| `restart` | `at` | rebuild the tracker with `restore` from its own current records |
| `restore` | `at`, `records` (a list of `SensorHealthRecord`) | rebuild the tracker from the given records |

Any step may carry `expect`. Every key is optional and compared exactly when present:

- `status`: `accepted`, `downgraded`, `uncounted`, `late`, `duplicate` (votes only).
- `transitions`: ordered list of `"<sensor>|<level>|<from>|<to>"`, level `sensor` or `lane:<producer>`,
  health `clear`, `watching`, `probation`, `persistent`.
- `effects`: ordered list of `recalibration_requested:<s>`, `rig_suspended:<rig>`,
  `rig_released:<rig>`, `warning_raised:<s>`, `warning_cleared:<s>`, `pair_demoted:<a>:<b>`,
  `pair_restored:<a>:<b>`, `rescore_incomplete:<s>:<rig>`, `fanout_table_full:<rig>`, `untagged_collapsed:<s>`.
- `restore`: ordered restore report labels, `restored:<s>:<health>`, `no_persisted_state:<s>`,
  `unrecognised_state:<s>:<raw>`, `unrecognised_cause:<s>:<raw>`, `floored_to_watching:<s>`,
  `rig_suspension_restored:<s>` (`restart` and `restore` steps only).
- `health`, `disposition` (`contributes` or `abstains`), `cause` (slug or `null`): maps from sensor
  to the value after the step. `warning`: map from sensor to the list of warned producers, or `null`.

## Health rule

ADR-302 Am.1 section 6, 5.4: only a Persistent lane group counts toward M. `Watching` and
`Probation` are lane-level, warning-grade states, so a `sensor` level transition only ever moves
between `clear` and `persistent`, and `health` is `clear` or `persistent`. Lane transitions
(`lane:<producer>`) still show `watching` and `probation`. A restored record that names no lane
holds its recorded health (including `watching`) until a lane counts.

## Scenarios

`enter`, `exit`, `probation`, `failed_probation`, `silence`, `fanout`, `fanout_untagged_targets`, `restart`, `unknown_slug`,
`second_producer`, and the Q1 M-of-N set `q1_one_dissenter`, `q1_two_of_three`,
`q1_common_cause_counted_once`, and the ADR-302 Am.1 s6 set `s6_bus_one_vote`, `s6_untagged_notice`, `s6_same_host_one_vote`. A new scenario is a new file; `the_required_scenarios_are_present`
lists the required names. Timestamps are milliseconds on an arbitrary epoch. Each producer's votes must not go back in time
relative to the tracker clock by more than one bucket, because `advance` rolls every lane to the
clock: stream producers one after another rather than rewinding.
