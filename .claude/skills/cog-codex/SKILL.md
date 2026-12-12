---
name: cog-codex
description: The normative definition of a WeftOS cog (ADR-134): what is and is not a cog, boundary rules, apps as compositions of cogs plus wiring plus an interface, rebundling under another interface (egui, web, mobile, CLI, voice, surface), egui panels and bundles in one window, panels as canon primitives (reverse-DDD), input/output cogs with their direction, secrets and caps, the inventory of I/O cogs, anti-patterns, grades and the K1 to K12 checklist. Load it before you judge whether code should be a cog, design or review a cog, an app manifest, a panel or an egress/ingress, grade library entries or scan finds, or when someone asks "is this a cog", "where is the cog boundary", "how do I bundle these apps" or "which I/O cogs exist". cog-spotter, cog-gap-scan and cog-library all build on it.
---

# cog-codex

Read `references/cog-codex.md` (a snapshot of `docs/cogs/cog-codex.md` in WeftOS; when that file is present, it wins). ADR-134 records the decision.

## Use it like this

1. Name the job in one sentence (K1). If you need an "and", there are two cogs.
2. Run the checklist K1 to K12 (codex section 7) in order and note each failing id.
3. Give a grade: `fits`, `split` (name the cut) or `not-a-cog` (name what it is instead: library, platform, firmware, interface, glue).
4. Before proposing a new cog, check the library (K10): `weftos-cogs/docs/cogs/software-cogs.toml` and the I/O inventory (codex 8.3, 8.4).
5. For interfaces, use the panel contract (4.1, P1 to P8) and the canon rules (4.3, P9 to P14). For I/O, use section 8 (I1 to I6): `direction`, `interfaces`/`[[devices]]`, `secret_refs`, `requires_caps`.

## Engine

`scripts/cogscore.mjs` is the shared scoring engine, used by cog-spotter's hook and CLI, by cog-gap-scan and by cog-library's renderer. `scoreSource()` returns a score from 0 to 100, the job category and a first-pass codex grade (`fits?`, `split`, `not-a-cog`), plus the checks the text alone can prove failed (K3, K4, K5, K6, K7, K11). A `fits?` grade still needs a reader to confirm K1, K2 and K7.

## Limits

- The codex is a proposal (ADR-134 Proposed), and it builds on symposium ADRs that are themselves Proposed. Say so when you cite it.
- Grading is advice. A split, a rename or a library edit happens only after the user agrees.
