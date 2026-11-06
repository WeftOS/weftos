Mathew's answers to open decisions 1–16 (locked via Grok Bot poll 2026-11-06). Please act on these; do not re-ask unless something is blocked.

1. Standing approvals: adopt Auto / GO-naming-the-object / Never as written. Silence = no.
2. Workload kind: `agent` (covers openclaw and other agents that need to start on another node).
3. G0 governance re-check: Claude verifies; Mathew signs off. No middle reviewer.
4. Bot naming: `weftos://mesh.bot.*`, and that definition also covers namespaces within client projects.
5. Interview prompt: Grok may paste the prompt/rules for the interview.
6. Codex Ask mode: not intentional — allow communications + read-only (not a permanent lockdown).
7. Tmux paste into this lead pane: treat as an interrupt. Do not paste into a running Claude turn.
8. Branch `feat/infer-role-remote-stall`: push and merge to `target-0.8.5` (approved).
9. RuFlo: bump to 3.72.1, then push the chore branch. (Note: status already shows RuFlo 3.72.2 — confirm whether that supersedes 3.72.1 or still needs the chore push.)
10. Branch `tapestry/phase1-r17` (R17–R17d): push (approved).
11. Clippy cleanup on `tapestry/phase1-r17`: Claude finishes the unfinished cleanup, checks it, and commits it alone.
12. Today's design docs (PDR, GBF-002, research 10–14, Figma brief): commit on a `docs/tapestry-design` branch.
13. After clippy: next is Tapestry Phase 1 batch 1 (no-key default session). Phase A only if Mathew wants a second lane.
14. Rename `clawft-gui-egui` → Tapestry: YES (overrides your "recommend no").
15. Rooms/doors vs 12-app sidebar: REPLACE the OOB sidebar with rooms and doors — not "merge as one sidebar entry." The 12 OOB apps become doors in a built-in `system` room.
16. Canon library before Code Connect: Mathew reviews personally before any Code Connect publish (not Claude-only mechanical check + Mathew rubber-stamp).

Also read these two drafts Grok just wrote (not committed; fabrication-ready=false style — drafts only):
- `docs/grok-build-fork/features/surface-ir-figma-review.md` — type/canon coverage vs clawft-canon; top gaps (toggle/strip variants, shared types Modality/Affordance/ActorKind/Confidence/FrozenBy, surface states, Shell still frozen sidebar, reference doors only exercise 6/21, no input door).
- `docs/grok-build-fork/features/rooms-and-doors-contract.md` — path tree `weftos://<mesh>/<room>/…/@<door>#<surface>`; R1–R15 room checklist; D1–D8 door checklist; Up + Home-to-mesh-root always work; cross-mesh later; system room replaces sidebar.

Two open picks still in the contract (not decided by Mathew yet — leave open, do not invent answers):
- Does mesh membership alone grant read of the mesh root?
- Should a bot that needs its own space get a room, or doors nested inside its door?

Known doc conflict: DESIGN.md sidebar freeze is §9 (not §5). §5 empty/loading/offline stays (R14). §9 + `weftos-design` skill validation need a doc edit — not done yet; propose the edit, don't apply without go-ahead.

Phase 1 still finishes only when full exit criteria (a)–(h) all pass. No push beyond what Mathew already approved above without a fresh go-ahead.
