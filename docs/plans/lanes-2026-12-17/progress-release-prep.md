# Lane release-prep progress, 2026-12-17

Branch `lane/release-prep` (worktree `release-prep`), based on RC tip `1ca3d21bb`. Nothing pushed, tagged,
signed, published or merged. No cargo build, test, check or clippy was run (only `cargo metadata`).

## Outcome

| Task | Outcome | Commit |
|---|---|---|
| 2. Release runbook | done: `docs/plans/0.8.5-release-runbook-2026-12-17.md` | `760cc4a5e` |
| 3. Release notes and known issues | done: `docs/plans/0.8.5-release-notes-draft-2026-12-17.md` | `2ee43970a` |
| 1. Version bump, one commit `release: 0.8.5` | done, 19 files, gate clean | `84c596ee0` |
| 1. Re-runnable bump script | `lane-logs/overnight/rc2/apply-release-bump.sh`; run on a fresh detached checkout of `1ca3d21bb` it reproduced all 19 files byte for byte | not in repo |
| 1. Proposed approval rows | `lane-logs/overnight/rc2/rows-release-bump-2026-12-17.toml` (one re-pin row) | not in repo |
| This report | this file | next commit |

Order on the branch: runbook, notes, bump, then this report (the report commit touches only this file, so the
bump can be dropped or re-applied without it).

## What the bump touches (19 files)

`Cargo.toml` (workspace version plus 44 pins), seven member manifests (`clawft-kernel`, `exo-dag`,
`weftos-store`, `clawft-wasm`, `clawft-edge-pad`, `weftos-substrate-envelope`, `tools/weftos-seed-store`),
`agents/catalog.json` (31 fields), four lockfiles (`Cargo.lock`, `crates/clawft-core/fuzz`,
`tools/seed-drive-d1`, `tools/weftos-seed-store`), `docs/src/public/facts.json`, `CHANGELOG.md` (dated
`[0.8.5] - 2026-12-17` section, compare links), regenerated `releases.mdx`, and three docs that quote the
version (`adr-001`, `adr-131`, `docs/deployment/release.md`). Left alone on purpose: crate README install
snippets (still `0.8.4`, as in the 0.8.4 and rc.1 cuts), test fixtures, historical status text. The date in the
CHANGELOG heading is today's; the lead sets it at cut time with `--date`.

## Commands run

| Command | Result |
|---|---|
| `git worktree add -b lane/release-prep ... 1ca3d21bb` | ok |
| `apply-release-bump.sh . --date 2026-12-17` (twice, second run after adding the adr-131 edit; `--check` on the second) | ok; idempotent; `gen-facts --check` ok (Cogs numbers not verified: offline); `build-releases-mdx.sh --check` ok |
| `cargo metadata --offline --format-version 1 --manifest-path <dir>/Cargo.toml` on each of the four lock roots | ok, rewrote workspace-member entries only (76 `version` lines in the root lock, no other change) |
| `cargo metadata --locked --offline --format-version 1` (root, committed tree) | ok, `LOCKED_OK` |
| `scripts/diff-gate.sh --json --base 1ca3d21bb --head HEAD` (bump + docs) | exit 0: failed 0, approved 0, findings 0 |
| Throwaway whole-range gate: base = `origin/target-0.8.5` plus the RC tip's ledger, head = RC tip then head = bump tip | failed 9085 / approved 3537 both times; the failures predate the bump (owner approvals and the sensitive-crate list at that base); only the text of three `new-dep` findings on `Cargo.toml` changed (`weftos-fusion-guard`, `weftos-sensor-health`, `weftos-dsp`, rc.2 to 0.8.5), and they fail before and after |
| Bump script on a fresh detached checkout of `1ca3d21bb` vs the bump commit | 19 of 19 files identical |
| Read-only lookups: `gh secret list` (repo and `weftos-cogs` env, names only), `gh variable list`, `gh api` environments and branch-protection, `gh release list`, crates.io API for six crates | results are in the runbook, section 1 |

## Diff-gate finding summary

By rule and path: none. The bump adds no dependency, `build.rs`, unsafe, net, process, ci-workflow or
sensitive-crate line, and edits no approvals or ledger file. Only blob-scoped rows can be affected: 725 rows
exist, 21 paths changed in this branch, and one row pins the pre-bump blob of a changed file:
`tools/weftos-seed-store/Cargo.toml` (`new-dep`, pattern `*`, blob `69fc5c9889`, present twice in the
approvals file). A re-pin row at the new blob `8cd4784f22` is in the rows file. Rows on the root `Cargo.toml`
and `crates/clawft-kernel/Cargo.toml` already pinned blobs that were not the RC tip's, so the bump changes
nothing for them. Rows are blob-scoped: after the security fixes land the lead re-runs the script on the final
tip, so the blob in the proposed row must be recomputed (`git rev-parse <tip>:tools/weftos-seed-store/Cargo.toml`).

## Owner approvals needed

1. Append the one re-pin row (rows file above) and its ledger entry, regenerated for the final tip. Only the
   owner edits `config/diff-gate-approvals.toml` and the ledger.
2. Everything in the runbook's section 5: lineage for the tag (scrubbed copy), ledger-first base and push,
   `DIFF_GATE_OWNER_APPROVED` decision, CI runner registration, the tag push, the `weftos-cogs` approval on the
   `host` job, the `master` update, the target-branch roll, the public copy refresh.
3. Whether to refresh the crate README install snippets (`= "0.8.4"`).

## Dead ends

- `dist-workspace.toml` does not exist; the cargo-dist config is `[workspace.metadata.dist]` in the root
  `Cargo.toml`, and it holds no version.
- No npm package carries the product version (`clawft-ui` is 0.0.0), so there is nothing to bump there.
- `docs/plans/rvf-adoption-improvements-2026-12-17.md` is not on the RC branch (it is untracked in the main
  checkout), so the notes cite it by name and say so.
- Whole-range diff-gate on a ledger-first base cannot be made green by an agent: its failures are the owner's
  open approvals. The useful comparison is before versus after the bump, which is what was measured.
- Using `git commit-tree` and a private index to build the throwaway base left no ref behind; the objects are
  unreferenced and will be garbage-collected.

## Not verified

- No build, test, clippy, gate, container build or `dist` run: the lead owns verification. The bump is checked
  only by `cargo metadata --locked --offline` and the diff gate.
- That `dist` builds a good release body from the `[0.8.5]` CHANGELOG section, and that an empty section
  would break the release.
- Validity of `CRATES_IO_TOKEN`, `HOMEBREW_TAP_DEPLOY_KEY` and `WEAVELOGIC_RELEASE_KEY` (names and dates only).
- That the six new crates package and verify against crates.io; `scripts/publish-crates.sh` and `cargo
  package` were not run, not even as a dry run. The publish list (46 crates) was computed with
  `cargo metadata --no-deps --offline`; no publishable crate has a git dependency, and the one dev-dependency
  on an unpublishable crate (`clawft-kernel` on `weft-licence`) is pre-existing.
- The release notes' commit counts are from `git log v0.8.5-rc.1..1ca3d21bb` and scope names, not
  hand-checked per commit. The two chain items (`0af61c72`, `8b757fb6`) are stated as in flight, as briefed;
  commit `9935af449` already carries a boot `chain.rvf` check, so the lead should confirm what the remaining
  fix is before editing that paragraph.
- Whether `weaver update` cares that the SBOM, knowledge base and browser WASM assets are uploaded after
  signing; how the docs site deploy (Vercel) is triggered.

release-prep: DONE
