# Readiness: w2/hub-land (2026-11-15), card f578103a

**Ask: reply "merge hub"** to merge `w2/hub-land` into local `target-0.8.5`. The merge stays local, with no push. It needs the six diff-gate rows below first (owner action).

| | |
|---|---|
| Base | `origin/target-0.8.5` 1c870239e |
| Source | `feat/computer-hub-service` (b89d7ba2a), 233 commits behind target at the start; rebased linearly, 9 commits plus this note |
| Diff gate | **REJECTED without rows**: 8 `net` + 16 `new-dep`. With the six D1 rows appended in a scratch copy the gate returns **OK**. |
| Unlanded dependencies | None. The hub does not use feat/weave-wire-crate; its wire types come from the pinned `xai-tool-protocol` git rev 30302eb1 (WeftOS/grok-build). |

## What is in it
- `workload_kind/computer.rs` + `computer_tests.rs`: the computer workload kind beside CogKind/ProjectKind. `migratable()` is false. The manifest names a desktop, host_kind and capabilities.
- `clawft-weave`: `workload_computer.rs`, `workload_place_rpc.rs` (place accepts a computer manifest, rejects bad bodies), `rpc_ext.rs`, `scope_gate.rs`, and `computer_hub_svc.rs`, the in-daemon hub behind the off-by-default `computer-hub` feature.
- `crates/weft-computer-hub` (own workspace, excluded in root Cargo.toml): hub library and binary, passkeys, relay, loopback and refusal tests.
- ADR GBF-003 and `docs/tapestry-hub/weft-hub.md`.

## Conflicts resolved
- `crates/clawft-weave/Cargo.toml`: target added `onnx-embeddings` and `tract-embeddings` in the same spot as `computer-hub`. Kept both.
- `Cargo.lock`: took target's lock and regenerated with `cargo metadata` (adds weft-computer-hub, xai-tool-protocol, xai-tool-types, typeshare, schemars and friends). `cargo metadata --locked` passes.
- A second rebase onto target (three new commits, card a134bcf7) had no conflicts.
- **Dropped on purpose:** branch commit 2f3c744d8, which edits `config/diff-gate-approvals.toml`. Agents do not write that file. Its rows are in the proposal below.

## Tests (PG, rustup 1.95, fresh tree on this tip, targeted)
| Suite | Result |
|---|---|
| clawft-kernel `workload_kind` | 31 / 0 |
| clawft-weave `--features computer-hub` `computer` | 14 / 0 (first run SIGTERMed by an outside kill; rerun green) |
| clawft-weave `--features computer-hub` `workload_place` | 21 / 0 |
| weft-computer-hub (unit, loopback, refusals) | 21 + 3 + 6 / 0 |
| clippy -D warnings: clawft-kernel, clawft-weave (computer-hub), weft-computer-hub all targets | clean |

## Gaps
- Acceptance check 3 (health judged by hub heartbeat): `computer.rs:245` declares a heartbeat HealthSpec, but no test names it. Not added, to keep the branch as approved. Say if you want one.
- The in-daemon hub runs only with `--features computer-hub` and a `computer-hub/hub.toml`; no default build enables it.

## Rows needed (owner)
Six rows, verbatim in `/Volumes/ai-models/research/weftos-agent-notes/scratch/mathew-proposal-20261115-hub-land-rows.md`: new-dep xai-tool-protocol git pin, new-dep hub standard deps, new-dep weave optional dep, and three `net` rows (hub src, hub tests, daemon svc). They are the rows the branch carried (D1, 2026-11-09).

**Reply "merge hub"** after adding the rows.

## Update 2026-11-15 ~10:35 ET (lead)
- The six owner-approved rows (D1, re-confirmed 10:09) are now committed on this branch as 14e495663.
- Gate vs origin 1c870239e: 24 findings approved; the only FAIL is `approvals-change`, which is owner-only. Your "merge hub" covers it.
- Open, as noted above: acceptance check 3 (health judged by hub heartbeat) has no named test. Say if you want one before the merge.
