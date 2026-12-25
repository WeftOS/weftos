# Sprint: durable flows, then weaver-flow

Date: 2026-12-25 (revision 4). Status: **draft.** The model is agreed and written up in
`docs/adr/adr-137-durable-flows-on-rvf-world.md`. No board cards, no code changes yet.

## 1. Goal

First, a board card goes end to end as a `work-item` flow and survives `kill -9`. Then a research question goes end to
end as a `weaver-flow` run in the same card frame: fetch sources, analyse each, synthesise claims that quote their
sources, check them mechanically, write a receipt, and propose graph updates as a dry run.

## 2. What the history says

| When | Attempt | Outcome |
|---|---|---|
| Jul-Aug 2025 | Role agents plus a rules MCP server | No evidence it ran |
| Oct 2025 | Obsidian vault and Weaver TypeScript service | Ran; commands failed, graph stayed disconnected |
| Oct 2025 | Perceive, reason, remember, act loop | Wired, no evidence it ran |
| Oct 2025 | workflow.dev automation and cultivation | Graph analysis ran; workflows mostly failed |
| Oct-Dec 2025 | Research by prompted agents, by hand | **Worked**, once through to merged code |
| Dec 2025-Jan 2026 | `knowledge-graph-agent` package | Ran on real repos; found gaps, filled none |
| Jan 2026 | `research-agent` loop | Mostly stubs |
| Mar 2026 | Rust `WeaverEngine` | Reviewed as done; only tests construct it |
| Oct 2026 | Weave research design, then the symposium | Design only |

No recorded statement says why weave-nn was dropped. No program so far has gone from a question to verified findings.
The Oct 2025 workflow.dev attempt is the closest to this design; its failures are a test list for this one. Notes are
private, in `~/weftos-research/weave-history/`.

## 3. Rules taken from the failures

1. **Done means reached in the running system.** Unit tests alone passed two engines that never ran.
2. **One metric, one definition, computed by code.** Estimated, claimed and measured values are different types.
3. **Confidence comes from evidence or stays empty.**
4. **Generated content is marked generated** until reviewed, and kept apart from evidence.
5. **Empty, templated and test records are rejected** before they count.
6. **Cultivation is a dry run first**, with a way back.
7. **Never target orphan or edge counts** without sampling link precision. 0% orphans once sat beside 3,117 broken
   links.
8. **The actor cannot edit its checker** or grant itself capability.

## 4. What to build on

| Piece | State |
|---|---|
| RVF World, PR #43 | Open. Live World, no database server. Gaps in ADR-137 |
| Board cards and goals (`scripts/dashboard-board.mjs`) | Wired; cards link to goals |
| Chain, signed approvals, agent lane | Wired |
| Conversation graph from real turns, real embedder | Live, off by default (`clawft-service-agent/src/session_tier.rs`) |
| Causal graph, HNSW, cross-references, coherence loop | Live, lost on restart. Persistence code exists, not wired |
| Vault cultivation ported from weave-nn | `clawft-graphify/src/vault/`; suggest, approve, apply not called |
| Topology schemas, validation, drift diff | `clawft-graphify`, usable as the ontology contract |
| Conversation budgets | Code exists, daemon never applies it |
| Symposium outputs O1-O16, research UI branch | Design and fixtures; about 130 defaults unreviewed |
| `weaver ecc` | Mostly hollow: `search` returns nothing, `causal` and `crossrefs` ignore their argument |

## 5. Work packages

WP0 to WP2 are done by hand, because the flow cannot manage its own repair until restarts work.

**WP0. Bring in the World**
- Owner: diff-gate approval, then merge PR #43.
- Add the crate and its two packages to `scripts/build.sh`; run its tests on weftos-ci.

**WP1. Make it safe to rely on**
- Re-queue open runs, waits and retries at start.
- An access check on the store's server.
- Make a state change one atomic write; measure file growth.
- The ADR-137 kill tests.

**WP2. The card frame and `work-item@1`**
- Flow host in `tools/flows/`; `Flow:` line and goal-or-override at start; one open run per card.
- Job table, job hook and deadline; signed approval; chain records.
- First real card: `weft cron add`, which sends fields the daemon does not accept.

From here the remaining work runs as cards on the flow.

**WP3. `goal@1`**
- Start a goal's cards in dependency order; park on owner decisions; pause mark.

**WP4. Records**
- Topic, Source, Claim, Question and Decision in `weftos-store` with chain pointers. One writer. Schema check on write.
- Rebuild the causal graph and index from records after restart.

**WP5. `research@1` (`weaver-flow`)**
- Adopt is a signed approval in the same frame, with a nearest-neighbour check so the topic is distinct.
- Ports the hand process: fetch, analyse each source, compare, synthesise, list open questions.
- One source adapter (arXiv) with snapshots.
- A claim's quote must be present in its snapshot, or the claim is rejected.
- Graph updates come out as a diff. Token budgets and stop rules for repeats and no progress.

**Separate, not scheduled.** Moving `weaver` operator commands under `weft` (add, never remove).

## 6. Acceptance

**After WP2**, on weftos-ci with a stub lane:
1. A card with no `Flow:` line is refused. A card with no goal prompts for one, or needs an explicit override and reason.
2. `kill -9` while a job runs, then restart: the run finishes with one job per step.
3. A run sleeping across a restart wakes once, not early.
4. A forged or unsigned approval does nothing. A signed one for another commit does nothing.
5. A failing gate goes to the fix loop and stops after three tries.
6. No run pushes, tags, or writes the approvals file.

**After WP5**, with a stub model and recorded source responses:
1. An unadopted topic makes zero model calls.
2. A claim whose quote is not in its source never reaches the graph.
3. A tiny token cap ends the run halted on budget.
4. The receipt verifies, and `chain.verify` passes.
5. The graph diff applies and reverses cleanly; the graph rebuilds to the same content after a restart.

Then one live run on a real question, read by the owner.

## 7. Later sprints

| Theme | Items |
|---|---|
| Growth and scoring | Novelty, depletion, value; Cardano bids checked against outcomes; gates G2-G10 |
| Cultivation | Orphans, relinking, scored link suggestions; consolidation; topics from gaps, bridges and missing links |
| Maturity | Stability tiers, deprecate rather than delete, flag dependents when a document changes |
| Inquiry | Hypotheses with pre-declared criteria and verdicts; cheap screening; cited-source following |
| Learning | Failure memory, estimate against actual, calibration, cross-project transfer |
| Human signal | Ratings and reasons, answerable multiple-choice questions, time-scrubber graph view |
| Surfaces | Librarian MCP, research UI merge, passkey signing, read-only external interface |
| Lanes and data | Claude, Codex, Grok and local lanes; privacy boundary per client; per-operation model and spend |

## 8. Still open

| # | Question | Proposed default |
|---|---|---|
| O1 | Release line | After 0.8.7, own target branch |
| O2 | How the owner signs an approval | Ed25519 key with a passphrase; passkey later |
| O3 | Graph changes without asking | Additive and reversible: yes. Merges and deletes: wait |
| O4 | Open research questions | Answerable any time, never block |
| O5 | `WeaverEngine` | Keep its git and file pollers, delete the rest |
| O6 | Move `weaver` commands to `weft` | Not in this sprint |

## 9. Risks and gaps

- PR #43 has been read in parts, not run or reviewed in full. A Rust review belongs before merge.
- At-least-once execution: a crash can re-run a step.
- One model endpoint: a step cannot pick its own model yet.
- The research UI and the symposium outputs are not on any remote.
- The history review did not read every file, and the October 31 call transcript was not found.

## 10. Proposed board cards

`rvf-world-merge`, `rvf-world-build`, `rvf-world-requeue`, `rvf-world-access`, `rvf-world-atomic`, `flow-kill-rig`,
`flow-card-frame`, `flow-work-item`, `weft-cron-fix`, `flow-goal`, `weaver-records`, `weaver-research-flow`.
