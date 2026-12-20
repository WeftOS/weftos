# Lane grokdir progress (0.8.6, card aa0d4f64, vendor-name pass)

Branch `lane/086-grokdir`, cut from `lane/086-final`. Local commits only; nothing pushed.

Owner decision 2026-12-20: the project directory `weftos init --tapestry` writes and WeftOS reads is
`.tapestry/`. An existing pre-rename `.grok/` keeps working: it is a read fallback, never deleted,
never silently moved. When both exist `.tapestry/` wins and one notice line says so.

## What was done

- `crates/weftos/src/init/project_dir.rs` (new): `resolve(base)` (prefer `.tapestry`, else `.grok`,
  else `.tapestry`; one-line notice when both exist or only the legacy one does), `locate(base, rel)`
  (read path: `.tapestry` copy, else legacy copy) and `is_legacy_path`.
- `init/render.rs`: `Host::Tapestry` accepts the old lock value `grok` (`serde(alias)`). Before, an
  `agents.lock.json` written by a pre-rename weftos failed to parse, so `weftos init --tapestry` broke on
  an existing project. This was a regression from the vendor-name pass.
- `init/plan.rs`: files an old lock lists under `.grok/` are always released from the lock and left in
  place (action `release`), never deleted, even when unmodified. Warnings carry the one-line notice and
  a count of released legacy files. Fresh runs write `.tapestry/` only.
- `weftos-store/src/share.rs`: `EDITOR_AGENT_DIRS` now also lists `.grok` (alias line). The list is what a
  scoped view refuses to fetch or publish because an agent host that opens the tree runs what is in it;
  an older host still reads `.grok`, so dropping it from the list would have opened a hole. The doc
  comment says the first five entries are the Tapestry protected floor; the legacy name is an addition.
- `scripts/lib/project-dir.mjs` + `scripts/project-dir.test.mjs`: the same rule for tooling scripts;
  `scripts/metaharness/weftos-brain.mjs` (the one script that reads project-dir contents) uses it.
- Docs: section in `docs/tapestry/README.md`; CHANGELOG Unreleased line corrected (it said `.grok/` is
  not migrated).
- `config/vendor-marks-allowlist.txt`: capped alias lines for the seven files above that now hold the
  term. The gate was not changed.

## Which paths must still hand a `.grok` directory to the pinned Tapestry checkout

Checked in the pinned checkout (git dep rev 30302eb1, `~/.cargo/git/checkouts/grok-build-*`):
`xai-tool-protocol` (the only crate WeftOS links, in `weft-computer-hub`) is wire types and has no
directory reads; the `.grok` / `GROK_HOME` logic lives in the host product crates (`xai-dirs`,
`xai-fast-worktree`), which WeftOS does not link. So **no WeftOS code path needs to create or pass a
`.grok` directory**. Two operational paths touch it:

1. A project used with a host *binary* built from the pinned rev reads only `.grok/`. `weftos init
   --tapestry` no longer writes it, and never removes an existing one, so such a project keeps working
   as long as its `.grok/` stays. A new project used with a pinned host binary needs `.grok` linked to
   `.tapestry` by the operator (documented in `docs/tapestry/README.md`). Nothing automatic.
2. Leader launch (`crates/clawft-kernel/src/workload_runtime/leader.rs:218`) sets `TAPESTRY_HOME`; the
   pinned host reads `GROK_HOME`. That is the home directory, not the project directory, and was already
   so before this lane; left as is (open decision 2).

## Verification (this Mac, `CARGO_TARGET_DIR` on the external drive)

| Check | Result |
|---|---|
| `scripts/build.sh check` | rc=0 (workspace, per-package feature sets, wasm ecc assertion) |
| `scripts/build.sh clippy weftos weftos-store` (-D warnings, all targets, --no-deps) | rc=0 |
| `scripts/build.sh test weftos` | 118 passed (includes 8 new tests) |
| `scripts/build.sh test weftos-store --test s2_worktree_handoff` | 13 passed (includes the new `.grok` refusal cases) |
| `scripts/build.sh test weftos-store --lib --filter share` / `--filter view` | 15 / 65 passed |
| `node --test scripts/project-dir.test.mjs` | 4 passed |
| `scripts/vendor-marks-check.sh --self-test` | ok |
| `scripts/vendor-marks-check.sh` | see "Gate" below |

New tests: `init::project_dir::tests` (5: reads `.tapestry` when only it exists, falls back to `.grok`
when only it exists, prefers `.tapestry` when both exist with one-line notice, neither defaults to
`.tapestry`, legacy-path match is exact), `init_hosts`: `init_writes_tapestry_and_never_the_legacy_directory`,
`a_legacy_project_is_not_touched_and_gets_tapestry_beside_it` (old lock parses, `.grok` bytes identical
before and after, lock rewritten to `.tapestry`, both-exist notice once, then a no-op),
`a_locally_edited_legacy_file_is_released_not_deleted`.

Not run: full workspace tests (owner rule), Windows, container builds, a real Tapestry host reading the
output.

## Gate

`scripts/vendor-marks-check.sh --self-test`: ok. `scripts/vendor-marks-check.sh` on the committed tree
fails only on files this lane did not touch (mesh-bot sources and docs added after the vendor-name pass,
plus a cap on `config/diff-gate-approvals.toml`): `native_bot_host.rs`, `bot_cmd.rs`,
`clawft-kernel/src/mesh_bot/mod.rs`, `clawft-types/src/mesh_bot/mod.rs`, ADR-099, the two mesh-bot lane
reports, `docs/grok-build-fork/phase-a-design.md` (path) and `config/diff-gate-approvals.toml` (5 hits,
cap 3). Every file this lane touched is clean. Not fixed here: the mesh-bot docs belong to the mesh-bot
lane and the approvals file is owner-only.

The gate still fails on a seeded violation: with an untracked `crates/weftos/src/init/seeded_violation.rs`
holding `"grok"` the run printed `FAIL  crates/weftos/src/init/seeded_violation.rs: 1 hit(s), not in the
allowlist; first at ...:1 (grok)` and exited 1 (file then removed). The gate script was not edited.

## Diff gate

`scripts/diff-gate.sh --base lane/086-final`: 4 findings, all `sensitive-crate` on
`crates/weftos-store/src/share.rs` (the `EDITOR_AGENT_DIRS` lines). No new dependency, unsafe, build.rs,
net/process/FFI or CI change. One blob-scoped row is drafted, not applied, in
`/Volumes/ai-models/weftos-worktrees/lane-logs/086/rows-grokdir-2026-12-20.toml`; re-pin after any
further edit of that file.

## rust-review summary

Library (`weftos` init) plus tests; edition 2024; clippy and tests were run (above).
- Must fix: none. Should fix: none.
- Consider: `project_dir::locate` (`crates/weftos/src/init/project_dir.rs`) has no caller outside tests
  (open decision 4); `plan.rs` stale loop now also counts released legacy files, small but mixes counting
  with action choice (rule: single responsibility, left, three lines).
- Good: alias is read-only (`serde(alias)`); a test pins the `.grok` tree byte-for-byte across an apply;
  notices are returned as data (`ProjectDir::notice`) rather than printed from library code; no
  `unwrap` outside tests.

## Open decisions for the owner

1. Hosts built from the pinned rev read only `.grok/`: keep documenting a manual link, or add a
   `weftos init --tapestry --link-legacy` that creates `.grok` -> `.tapestry` (not done: it writes a
   vendor-named path).
2. Leader launch passes `TAPESTRY_HOME` only; a pinned host binary wants `GROK_HOME`.
3. `EDITOR_AGENT_DIRS` now has six entries, so it no longer equals the five Tapestry protected-floor
   subpaths; confirm the extra `.grok` entry is wanted (it only refuses more).
4. `project_dir::locate` has no caller outside tests yet (the init flow needs only `resolve`); keep as the
   public read helper or drop.
