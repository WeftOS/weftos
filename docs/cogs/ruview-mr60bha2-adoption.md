# RuView MR60BHA2 reading sources — WeftOS adoption

Date: 2026-11-28. Local record for the WeftOS adoption list (sibling of
`docs/cogs/inventory.md`, which is auto-generated and was not edited by hand).
Not pushed. Not a catalog listing.

These are C6 host-firmware outputs from the local RuView cog draft on
`feat/mr60-collection-mode-20261127` @ `a8b9dd30`. The radar module itself is
never flashed or modified.

| Source | Packets | fusion_role | evidence_for | Proof | Notes |
|---|---|---|---|---|---|
| MR60BHA2 tracker labels | 0xC511A160 | evidence | position, range, motion, count, breathing_rate | CODE + SYNTHETIC + bench (not MEASURED) | 6.83 Hz; fixed-point C6 CPU 1.79 ms median / 2.69 ms p99 per set. ADR-DRAFT-6 vocabulary. |
| MR60BHA2 raw tiles | 0xC511A163 (ctrl 0xC511A164, ack 0xC511A165) | evidence | raw | CODE + bench (not MEASURED) | Off by default. Bench 2026-11-28: 6.83 complete 4-channel sets/s, 58.6 KB/s, 0 send errors. |
| Two-way node time sync | beacon 0xC511A162 / echo 0xC511A161 | none (timeline service) | — | CODE + bench | Candidate common-timeline service for RuView nodes. Measured bound about 2 ms on Wi-Fi; complements ESP-NOW mesh sync. |
| Per-frame CSI timestamp | ADR-018 v2 extension | — | — | dependency | Needed for label-quality CSI training. CSI was ~1.75 frames/s on the bench AP (no iTWT). |

Package path (draft, local only): `~/Clients/cognitum/ruview/run/mr60bha2-probe/cog/`.
