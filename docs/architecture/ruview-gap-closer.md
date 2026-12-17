# RuView gap closer

- **Status:** design note, draft (2026-11-20)
- **Framing:** Mathew, 2026-11-20 8:05 PM ET
- **Branch:** `feat/c21-fusion-guard` (local). Items 5 and 8 below are started here.
- **Relates to:** ADR-111 (sensor evidence and readings contracts), ADR-122 (cog data plane, "cogbus"), ADR-124 (node clock and reading time), ADR-107 (catalog), [sensor-node.md](sensor-node.md); RuView ADR-424 (any-source sensor ingestion), RuView ADR-302 Amendment 1 (persistent contradiction), RuView ADR-311 (fusion).

## Framing

WeftOS's world model is fundamentally different from what RuView is building. WeftOS's LeWM is a learned latent predictor (`weftos-worldmodel*`, `weftos-sensor-pipeline`). RuView's world model is a fused, graded, symbolic picture of a space (ADR-311 fusion, WorldGraph, ADR-306 ontology). The two stay distinct; `docs/plans/world-model-data-and-training.md` already says so.

The sensors-as-cogs, cog bus and ADR-424 bridging work is a **gap closer** between the two systems, not a merger of the two world models:

- WeftOS acquires and decodes (cogs), carries readings (cogbus), and sends them to RuView in the form RuView chose.
- RuView validates, grades and fuses. WeftOS never assigns or raises an evidence grade.
- RuView's upstream ingest route is ADR-424 (JSON-lines readings at `POST /api/v1/sources/readings`). WeftOS's own contract, ADR-111 (`spatial.evidence.v1` and the SenML profile), stays as it is. The gap closer adds a mapping from one to the other and changes neither side's route.
- Neither side takes a build dependency on the other. Code shared between them is ported, with attribution.

## Adoption list

From the 2026-11-20 review of RuView's C21 work and the sensor-ingestion synthesis. S/M/L is size.

| # | Item | Lands in | State | Size |
|---|------|----------|-------|------|
| 1 | **Cogbus "RuView sink"** that turns sensor topics into ADR-424 lines and posts them with each source's token | `weftos-cogbus/src/sink.rs`, a new `clawft-weave` module next to `cogbus_ingest.rs`; ADR-122 §9 amendment | new | M |
| 2 | **Validator and cogbus vectors for `spatial.evidence.v1`.** The id is already in `SCHEMA_IDS`, but `check_message` always refuses it ("validated by weftos-spatial-core", which is not in this repo) and `contracts/cogs/vectors` has none | `clawft-types/src/cog_topics`, `contracts/cogs/vectors` | partly present | S–M |
| 3 | **ADR-111 → ADR-424 mapping**: `source_id`→`source`, `t_ns`→`timestamp_ms`, region→room/zone, `SYNTHETIC`→`synthetic: true`, proof carried as a side field. Needs a `presence_probability` quantity (ADR-111 has 17 quantities, none for presence) | ADR-111 amendment, `contracts/sensors/quantities.v1.json`, sink | new | S spec, M code |
| 4 | **Bus identity and signatures never raise a grade**; ADR-111's proof only caps; RuView alone grades | short ADR or ADR-111/122 amendment | partly present (ADR-111 has no `CLAIMED`; cogbus carries no grade) | S |
| 5 | **Per-source outbound tokens** for RuView-bound `source_id`s, plus a digest-only operator helper | `clawft-weave/src/ruview_source_token.rs`, `examples/ruview_source_digest.rs` | **started on this branch** | M |
| 6 | **Optional fusion-role field** on `[[outputs]]` (`evidence`, `reading`, `cue`, `covariate`, `none`); the sink forwards only `evidence`/`reading` | `clawft-kernel/src/workload_runtime/cog_decl.rs` (`RawOutput` denies unknown fields), `scripts/cog_lint.py` | new | S–M |
| 7 | **Common-cause tags** on installed sources (`tx:`, `board:`, …) | ADR-107 catalog, ADR-124 source record | new (the guard crate can already parse them) | S–M |
| 8 | **Chi-square contradiction latch** as a guard in the LeWM pipeline's aggregate step | `crates/weftos-fusion-guard`, `weftos-sensor-pipeline` | **started on this branch** | M |
| 9 | **Honest staleness and health** from the sink: producer capture time, never a re-sent old value (RuView treats > 10 s as stale) | sink, ADR-124 | partly present (both stamps exist) | S |
| 10 | **MR60BHA2-to-cog pattern**: native decoder stays (firmware or ESPHome), producer emits on cogbus, old paths retire only after recorded side-by-side runs; LD6004 is the template | weftos-cogs; pattern note in sensor-node.md | new | M per sensor |
| 11 | **One radar output profile**: `radar_range`, `radar_track_point`, SenML `heart_rate`/`respiration_rate` (+ presence) | ADR-111 profile note, weftos-cogs radar cogs | partly present | S spec, M cogs |
| 12 | **CSI is RuView's**: WeftOS carries CSI frames and may emit derived SenML; CSI reaches RuView as ADR-424 `wifi_csi` | sensor-node.md, `cog-sensor-sources` | doc edit | S |
| 13 | **C5 multi-producer sensor health, decided for RuView** (the reverse direction: a WeftOS policy into RuView). Per-(sensor, producer) lanes, M-of-N over independent common-cause groups, single dissenting lane is a warning | `crates/weftos-sensor-health` (not on this branch); RuView Cog Factory PRD CFR3, enterprise PRD D115 | **decided by owner ruling 2026-11-21; implemented and verified in WeftOS (local, not yet merged), checked 2026-11-22 against the C5 build report** | — |

### Started on this branch

- **Item 8.** `weftos-fusion-guard` (new, pure crate): `ContradictionLatch` (ENTER 10, CAP 20, PERSIST 120 s, MAX_GAP 30 s; clears only through supported votes, never on silence), `leave_one_out_votes` (reduced chi-square line 9.0; rigs agree pairwise, share no common-cause group with the target, include an independent pair), and `FusionGuard` (one latch per source, each reading counted once). All thresholds are EMPIRICAL DEFAULT. `SensorPipeline::with_fusion_guard` runs it in the aggregate step and holds latched sources out of the frame. It guards WeftOS's own derived data only and never grades.
- **Item 5.** `clawft_weave::ruview_source_token`: issue, store (0600, fail closed, one source per token), digest lines for RuView's `RUVIEW_SOURCE_TOKENS_FILE`, and RuView's constant-time verifier. The daemon's sink holds the tokens; cogs never see them. Nothing sends yet; that is item 1.

Both are ported from RuView local branch `live/app-runtime-fusion` (commits 211b0402, 38044fba, 021202eb, 05021e2f, eb2afdb2, dcb0ec87; unpushed as of 2026-11-20). RuView is MIT (Copyright (c) 2024 rUv) and its crates declare `MIT OR Apache-2.0`, the same terms as WeftOS.

### Adopted from WeftOS into RuView

- **Item 13, C5 sensor-health policy.** Decided by owner ruling, Nov 21. WeftOS implementation verified Nov 22 against the C5 build report (238 tests pass, gates clean); implemented and verified in WeftOS (local, not yet merged). RuView adopts the ruling, takes no build dependency on the crate, and records it as Cog Factory CFR3 and enterprise D115.
  - Each (sensor, producer) pair is a lane. Lanes combine by an M-of-N vote over independent common-cause groups: N <= 2 gives 1ooN, N >= 3 gives 2ooN; configurable per sensor class as operator data, one global default for v1.
  - A single dissenting lane is a WARNING in the evidence record and never changes DomainState. Intermediate external lane states are warning-grade in v1.
  - New common-cause kind `bus` (shared fieldbus, gateway or PLC); a shared enclosure maps to `mount`. Untagged producers count as one group, plus a one-time notice when tags would have raised N. Same-host software producers are one vote; independent hosts are independent votes.
  - For the C5 build report (crate as read 2026-11-21, `voting.rs`, `group.rs`, `lane.rs`, `config.rs`, tracker query): `CommonCauseKind` has no `Bus` (`Host` reads "host, gateway or fieldbus poll cycle"); no one-time untagged notice found; same-host grouping only through a shared `host` tag; Watching and Probation lanes vote and Probation maps to `Degraded`, where the ruling makes intermediate external states warning-grade. `VotingPolicy::default()` (`{1,1}`, `{3,2}`) matches the ruling's defaults.
  - Resolved 2026-11-22 by the C5 sensor-health build (checked in code): `CommonCauseKind::Bus` added and no `enclosure` kind; `Effect::UntaggedProducersCollapsed` is emitted once per sensor and survives restore; `ProducerSpec::with_host` makes same-host producers one vote; only Persistent groups count toward M, so Watching and Probation lanes are warning-grade (`LaneWarning`) and the record stays known. Still no insufficient-quorum state; that rule stays RuView's (P1.18).
  - Where RuView differs: RuView keeps an insufficient-quorum state (enterprise P1.18) on top of the vote. Common-cause tags (item 7) decide how much the vote is worth.

## Open decisions

1. Bus vs HTTP per host: cogbus plus the RuView sink on WeftOS hosts, direct HTTP on Seeds and Macs, one path per cog?
2. How ADR-424 should carry MEASURED vs CODE: a field proposed upstream, or WeftOS lines capped as claims until token-verified? (RuView's C21 grades a token-verified line as L2 and ranks synthetic above an unverified claim.)
3. Where the `spatial.evidence.v1` reference validator lives.
4. Adding a `presence_probability` quantity to ADR-111.

## Order

Items 2, 3 and 4 first; then 1, using 5 and 9; 8 stays a local guard throughout.
