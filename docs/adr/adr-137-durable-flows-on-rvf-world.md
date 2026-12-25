# ADR-137: Durable flows on the RVF World, one card frame for many flows

**Date**: 2026-12-25
**Status**: Accepted (2026-12-25, owner: "ok lets build this thing and try it", "convert to accepted"), with D2 amended to
allow a card without a goal by override.
**Updated**: 2026-12-25 (accepted; D2 goal override; D6 signing confirmed by the owner; review fixes noted;
D6 hardened after the release signing review).
**Implementation**: on `feat/dev-flows` (not pushed), on top of PR #43 and its review fixes (`0e4024d38`). `work-item@1` merged
its first real card (`weft-cron-add-params`, `604d2c54c`) on 2026-12-25 after the owner signed it. `goal@1` and `research@1`
are not built.
**Supersedes**: ADR-135 (`weftos-flow`), which lives on the unmerged branch `feat/weftos-flow-mvp`.
**Depends-On**: ADR-022 (state changes on ExoChain).
**Prior decisions**: the recorded decision history was unavailable when this was written, so it was not checked.

## Context

WeftOS development and the research pipeline (`weaver-flow`) both need work that waits for days, survives restarts and
stops for a human.

ADR-135 chose its own engine that reads definitions as data. It rejected a Rust backend under the Vercel Workflow SDK
because of the build cost (about 9 weeks) and because the framework would stay. PR #43 has since built that backend: a
live World on RVF with no database server. The build cost is paid and keeping the framework is accepted.

## Decision

### D1. Engine

WeftOS flows run on the Vercel Workflow SDK with `@weftos/world-rvf`. The optional Postgres bridge in PR #43 is not
used here. The control panel stays on `world-postgres`; moving it is a separate decision.

### D2. One card frame

- Every run belongs to one board card, and through it to the card's goal. A start for a card with no goal asks: pick a
  goal (which links the card) or override with a reason. The override is noted on the card and the chain record. Without
  a terminal to ask, the start is refused unless the override and its reason are given explicitly.
- The card names its flow with a `Flow: <name>@<version>` line in its description. A card without one is not run.
- A card has at most one open run.
- The frame is the same for every flow: claim the card, run jobs, wait for approvals, report back to the card.

### D3. Who holds what

| Place | Holds | Written by |
|---|---|---|
| Dashboard board | What the work is, its goal and status | `scripts/dashboard-board.mjs`; flows write through it |
| Flow store (`.rvf`) | Where each run is: steps, waits, retries | The World only |
| Git | The code | Lanes on their own branches |
| WeftOS chain | Run start, approval decisions, run end with the store's witness root | Daemon |

### D4. Flows

| Flow | Does |
|---|---|
| `work-item@1` | claim → worktree → lane builds → gate on weftos-ci → review → fix (3 tries at most) → owner approval → merge to the target branch → card done |
| `goal@1` | Starts `work-item` runs for a goal's cards in dependency order; parks on owner decisions |
| `research@1` (`weaver-flow`) | adopt → fetch → analyse → synthesise → check → receipt → propose graph changes |

A `work-item` run that ends without merging hands its card back to `todo`.

### D5. Agent jobs are waits

A step starts the job and returns. The flow then waits on a hook raced against a deadline. The job table is on disk,
keyed on an idempotency key, so a retried step cannot start a second agent. A job that finishes before its hook exists
retries the signal.

### D6. Approvals are signed

Resuming a hook is not an approval, because anything on the machine can reach the store's server. An approval is an
Ed25519 signature over run id, card id, action, commit SHA and target branch. It is checked twice: when the signal
arrives, and again inside the merge step, because a recorded step result sits in a local store and is not proof. The
target must be the host's `--target`. The public key on the target branch must equal the copy the owner pins outside the
repository (`~/.config/weftos/flow-owner.pub`, written by `keygen`), so a commit cannot swap it. Signing must need a
human action (passphrase, keychain prompt or hardware key), because lanes run as the same user.

Lane agents run with Claude Code's OS sandbox on. Permission rules match command text only: `git log --output=<path>`
passed them and wrote files outside the worktree until the sandbox was added (tested 2026-12-25).

**What approval does not protect against:** any other process running as the owner. It can edit the flow host's built
code, the pinned key, the run records or the git refs directly. A signature also does not expire: it stays valid for the
same run, commit and target. Anything on the machine can still resume a hook or give a goal override.

### D7. What no flow does

Push, tag or publish; write `config/diff-gate-approvals.toml`; commit to `master`; edit its own checker. Where the gate
needs an approval entry, the flow waits for the owner's commit. Flows run from merged code, never from a lane's
worktree.

### D8. Changing a flow

The SDK replays a workflow function against the run's event log, so the steps of a version with open runs are not
changed. Add `@2` and keep `@1` until its runs end. The RVF queue reports one fixed deployment id, so the World does not
separate versions for us.

### D9. Pause

ADR-135 found the SDK has no pause (checked at 5.9.2; recheck at 5.13.2). Before starting each job, a flow checks a
pause mark on the card and, if set, waits on a hook.

### D10. One host

One flow host process and one store per project. An RVF store takes one writer.

## Before a flow manages real work

Found by reading PR #43. `0e4024d38` and `272ead174` address all four; tested on Linux (weftos-ci) and macOS, not with a
power loss.

1. **Restart.** Met. `start()` re-queues open runs, waits and retries, in the process holding the store's host lock.
   Steps run at least once: the step in flight at a kill runs again, except with `maxRetries = 0`, where the run sees it
   as failed. The SDK can also run ahead of unsaved results, which repeats finished steps (seen on macOS), so the flow
   host turns run-ahead off. Idempotency keys are still in memory only. If only the store server dies, restart the host.
2. **Access.** Met. Loopback only, bearer token and `Host` check on every route, discovery file 0600. Any process of the
   same user can read the token, so D6's signed approvals are still needed.
3. **Writes.** Met. The head record is the single commit point, and the store now compacts (it reached 2.48 GB at 300
   runs before, 34 MB after). Copy-on-write children are never compacted.
4. **Build and CI.** `scripts/build.sh workflow-rvf` builds, tests and lints the crate and packages. It is not yet in
   GitHub CI, and PR #43 still needs the owner's diff-gate approvals.

## Kill tests

Carried from ADR-135. Each kills the flow host or the store server, restarts, and checks that every run ends exactly
once and each job's effect happens once: during a step; during a sleep; with a step queued; during an approval wait,
with the signal sent while down; with a deadline passing while down; on a duplicate signal; with a torn store tail; and
between starting a job and recording it.

## Consequences

- Given up: adding a workflow without a deploy (ADR-135's main goal). One flow that reads definitions as data can bring
  it back later.
- Given up: built-in pause, stub and held steps.
- Added: a Node process beside the Rust daemon.
- Gained: the same SDK as the control panel, and copy-on-write branching of a live run.
- The store's search uses a word-and-fragment hash (`weftos-hash-v1`), not meaning. `weaver-flow` must not treat it as
  semantic search.

## Open items

- Where flows live. Proposed: `tools/flows/`, with `dev/` and `weaver/`.
- Which lane launcher a job uses first.
