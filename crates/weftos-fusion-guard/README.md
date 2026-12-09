# weftos-fusion-guard

Cross-source contradiction guard for WeftOS's own derived sensor data:
leave-one-out reduced chi-square votes feeding a per-source
persistent-contradiction latch.

Ported from RuView local branch `live/app-runtime-fusion` (commits 211b0402,
38044fba, 021202eb, 05021e2f, eb2afdb2; unpushed as of 2026-11-20). RuView is
MIT-licensed (Copyright (c) 2024 rUv); its crates declare `MIT OR Apache-2.0`,
the same terms as WeftOS.

All thresholds are **EMPIRICAL DEFAULT** (carried over from RuView, not tuned
on WeftOS data): chi-square line 9.0, ENTER 10, CAP 20, PERSIST 120 s,
MAX_GAP 30 s.

This crate never assigns or raises an evidence grade. RuView grades; WeftOS
only decides what it leaves out of its own aggregates. See
`docs/architecture/ruview-gap-closer.md`.
