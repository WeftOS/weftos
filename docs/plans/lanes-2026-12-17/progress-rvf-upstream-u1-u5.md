# Progress: rvf-upstream-u1-u5

Date: 2026-12-17. Branch `lane/rvf-upstream-u1-u5`, cut from RC tip `1ca3d21bb`
(to be rebased onto the 0.8.5 tag later). Board card
`cae2e992-c568-462b-b77d-28e4d19f6975` (the lead handles the board; this lane
did not touch it).

Scope held: documentation plus one standalone repro. No WeftOS crate source
changed. Upstream was read-only throughout: no push, PR, issue, comment,
reaction or star anywhere.

## Outcome

| # | Deliverable | Result | Commit |
|---|---|---|---|
| 1 | `docs/research/ruvector-u1-u5-status-2026-12.md`: live status of #1287-#1290, crates.io versions, impact on WeftOS pins | done | `452a32049` |
| 2 | `docs/research/ruvector-u5-repro/`: standalone cargo project (own `[workspace]`) reproducing U5a, U5b, U5c with a U2 control, run on the CI host only | done; all three defects reproduced, one claim not (see below) | `7d9b17b7c` |
| 3 | `docs/plans/rvf-workaround-retirement-matrix.md`: U1-U5 to release, files, gate | done | `97569ff8a` |
| 4 | this report | done | the commit that adds this file |

No `Co-Authored-By` trailer on any of the commits.

## Key findings

- Upstream (read live 2026-12-17): #1287 (U1) is open and conflicting, last
  touched 2026-11-12. #1288 (U2) merged 2026-11-05. #1289 and #1290 are issues
  (not PRs), open, awaiting the author since 2026-11-09. #1444 (merged
  2026-11-09) landed multi-parent Stage 1, `merge()` provenance and
  single-store custom segments. No U5 issue exists upstream.
- crates.io: `rvf-runtime` latest is 0.5.6 (2026-11-12). It differs from the
  locked 0.5.5 only in `qr_seed.rs` and fixes none of U1-U5. `rvf-types 0.3.1`,
  `rvf-crypto 0.3.1`, `rvf-wire 0.2.0` are current; none yanked.
- WeftOS builds `rvf-runtime` with `std` only, so `ed25519` is off workspace
  wide and `create_signed` fails closed. U5b has no effect until that feature is
  enabled.
- Repro on `rvf-runtime 0.5.5` (0.5.6 also 4 of 4 tests pass):
  - U5a: depth-1 branch recall 12 of 12; depth-2 child filter has 4 members,
    0 base ids, recall 4 of 12 (ANN and exact), and reopening the depth-2
    child returns `Err(Code(InvalidMetadata))`.
  - U5b: parent opens `Strict`; the branched child has no signed root page and
    its `Strict` open fails with `Security(UnsignedManifest)`.
  - U5c: with 90,000 records, the first 10-record commit on a branched child
    grew the file by 5,779,968 B versus 20,096 B for the second and 2,816 B for
    a root-store control. The plan's claimed first-commit time of about
    380-450 ms was NOT reproduced (commits were about 75-160 ms everywhere);
    the byte amplification was.
  - U2 control: sparse ids `1<<40`, `(1<<50)+7`, `u64::MAX-42` branch, filter
    holds all three, recall 3 of 3, reopen 3 of 3.
- The one workaround that can retire now is the U2 `MembershipInvalid`
  fallback in `crates/clawft-cow-memory/src/node.rs` (and the test at
  `tests/native_branch.rs:72`). That is a WeftOS source change outside this
  lane, so it is recommended only. Retiring the depth-1 cap needs both U5a and
  a bounded or iterative COW read (the ~80-checkpoint stack overflow noted in
  the `node.rs` comment).

## Commands run and results

Upstream and registry reads (read-only):

| Command (shape) | Result |
|---|---|
| `gh pr view 1287 / 1288 --repo ruvnet/RuVector` and `gh issue view 1289 / 1290` | #1287 OPEN, CONFLICTING; #1288 MERGED; #1289, #1290 are issues, OPEN |
| `gh pr view 1289` and `gh pr view 1290` | not pull requests (they are issues); see Dead ends |
| `gh api` GET on commits, PR lists and comments for `ruvnet/RuVector` | main HEAD `36563ffdc` (2026-11-24); no commit under `crates/rvf` after 2026-11-12; open PR #1559 touches `store.rs` |
| crates.io GET and `cargo search` for `rvf-runtime`, `rvf-types`, `rvf-crypto`, `rvf-wire` | latest 0.5.6, 0.3.1, 0.3.1, 0.2.0 |
| two keyword searches of upstream issues and PRs for the U5 defects | no match |
| sparse read-only clone of `crates/rvf` to a path outside the repo tree | main source compared to 0.5.5 and 0.5.6 tarballs |

WeftOS side (Mac, metadata only):

| Command | Result |
|---|---|
| `cargo tree --locked --offline --workspace --all-features -e features -i rvf-runtime` | only feature `std` is on |
| `cargo generate-lockfile` in the repro dir | lockfile written (Mac); CI used `--locked` |
| `cargo fmt --check` in the repro dir | clean |

CI host runs (lane name `rvf-up`; repro run only there, never on the Mac):

| Job | Result |
|---|---|
| `repro1`, `repro1b` | exit 126: overlayfs `input/output error` (see Dead ends) |
| `repro1c` | exit 0: first real output |
| `repro2` | exit 0: `cargo run --release` and `cargo test`; numbers above |
| `repro3-056` | exit 0: temp copy pinned to `=0.5.6`; 4 passed |
| `final1` | exit 0 on the committed tree: `cargo clippy --all-targets -D warnings` clean; `cargo test --locked` 4 passed; `cargo run --release` output as above |

The CI-tested tree is identical to the committed repro: tree hash
`6bc29dc4fd56e1813c73f3e782bea6505f01ffe9` (the history was recommitted once to
fold a doc timing edit; the tree did not change).

Diff gate on the lane range (`bash scripts/diff-gate.sh --json --base 1ca3d21bb
--head HEAD`, stderr discarded): exit 1. Exactly four FAIL findings, all rule
`new-dep`, all in `docs/research/ruvector-u5-repro/Cargo.toml` lines 15-18
(`rvf-runtime`, `rvf-types`, `ed25519-dalek`, `tempfile`). No other findings.
The same run on the head before this report was added gave the same four.
The repro is outside the root workspace and ships no code to WeftOS, but the
gate still needs rows (below). Not applied.

Cleanup: the lane's CI job directory was removed from the CI host at the end
(`rm -rf ~/ci-jobs/rvf-up`, which also removed its target dir).

## Owner approvals needed

1. Diff gate `new-dep` rows for the repro `Cargo.toml`. NOT applied: only the
   owner edits `config/diff-gate-approvals.toml`. Without them the gate fails
   on this branch. Proposed rows (the file format is path plus pattern, not
   blob-scoped):

   ```toml
   [[approval]]
   rule        = "new-dep"
   path        = "docs/research/ruvector-u5-repro/Cargo.toml"
   pattern     = 'rvf-(runtime|types)[[:space:]]*='
   reason      = "standalone U5 repro, pinned to the versions in the WeftOS lock; own [workspace], not built by the root workspace"
   approved_by = "owner"

   [[approval]]
   rule        = "new-dep"
   path        = "docs/research/ruvector-u5-repro/Cargo.toml"
   pattern     = '(ed25519-dalek|tempfile)[[:space:]]*='
   reason      = "standalone U5 repro dev support (signing for case b, temp dirs); own [workspace]"
   approved_by = "owner"
   ```

   Alternative: keep the repro out of the merge (drop commit 2) and merge only
   the three docs.
2. Recommendations only, none taken (upstream actions need the owner's
   explicit go and text):
   - File a U5 issue upstream for U5a, U5b, U5c, with the corrected timing
     claim (bytes reproduce, the 380-450 ms claim does not).
   - Decide on #1287: rebase and the maintainer sign-off on `CowMapHeader`
     v2; note the collision risk with open PR #1559 in `store.rs`.
   - Answer the open design questions on #1289 and #1290 (Stage 3, Q5, Q3, Q2).
3. A WeftOS source change in a lane allowed to make it: retire the U2
   `MembershipInvalid` fallback and rewrite `native_branch.rs:72`.
4. Enabling `rvf-runtime` feature `ed25519` in WeftOS (for signed COW trees)
   would be a `Cargo.toml` change through the diff gate; not proposed here.

## Dead ends

- The first two CI runs (`repro1`, `repro1b`) failed with exit 126 and
  "Cannot mount volatile when upperdir has an unseen error. Sync upperdir fs to
  clear state". `sync -f /` did not clear it because container storage is on a
  separate data filesystem. `sync -f` on that filesystem (the first call
  returned EIO, consuming the error; the second succeeded) cleared it and a
  relaunch worked. Other lanes' jobs were failing with 126 at the same time.
- `gh pr view 1289` and `gh pr view 1290` do not work; those numbers are
  issues, not PRs. Use `gh issue view`.
- Two keyword searches found no upstream U5 issue, so there is nothing to link
  the repro to.
- The plan's first-commit time claim did not reproduce. One 5.2 s outlier
  appeared in a control run and was not investigated.
- `ci-push.sh` of the first bundle (about 720 MB) ran over the two-minute call
  budget and was moved to the background; later pushes were incremental.

## Not verified

- Anything past crates.io 0.5.6 and upstream main `36563ffdc` as of the read
  date; no release number for the fixes (0.5.7 or 0.6.0 are placeholders).
- Whether `sparse_ids.rs` exists in 0.5.1 (confirmed from 0.5.2).
- How commit time scales with record count (one size, 90,000 records, plus a
  20,000-record test).
- Depth 3 and 5 branch recall, the 5-parent merge and the 1000-overwrite
  scenarios from the swarm plan; design items D1-D6.
- The ~80-checkpoint stack overflow in `node.rs` (read from a code comment, not
  reproduced).
- Whether a hash collision case for U1 can be built (not attempted).
- The repro was not run on the Mac, by design; the committed `Cargo.lock` was
  generated on the Mac without building and used with `--locked` on CI.
- The edge registry redeploy and Lane 1 (`rvf-cow-compose`) state: Lane 1 has
  no commits at this tip, so `CompactionBlockedUntilU1`, `compose.rs` and
  `tests/upstream_u1_u5_gates.rs` do not exist and could not be checked.

rvf-upstream-u1-u5: DONE
