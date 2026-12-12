# RC integration gate rows, DRAFT for the owner (2026-12-12)

Branch `w2/rc-integration` (from `target-0.8.5` at `60642c3ab`; merges `w2/leader-workload-kind` and `w2/project-only-view`, which carries `w2/owner-calls`; plus a cherry-pick of the ADR-122 section 15 text). Nothing below is in the approvals file by me. The 33 leader rows and the 8 owner-calls rows you approved earlier are present (the merge conflict in the approvals file was resolved by keeping both sides' rows, no row added or changed); these 17 are the rows that later edits and the merge made necessary, because each file's blob changed after approval. The old rows for these paths stay in the file and are harmless.

Gate run: `scripts/diff-gate.sh --base 60642c3ab` on the merged tree. The findings that still lack a current-blob row are only the ones below. No unsafe, ffi, new-dependency, build-script or ci-workflow finding. The one `net` finding (`leader_probe.rs:15`) is unchanged and already has its row.

## Rows: rule `sensitive-crate`, `pattern = "*"`, blob = `git rev-parse w2/rc-integration:<path>`

| Path | Findings | Blob | Why it needs a new row |
|---|---|---|---|
| `crates/clawft-kernel/src/workload_runtime/leader.rs` | 433 | `cdc6c395e8b4fea1203df69650afdcbe8bd9d61a` | leader kind, review fixes, adoption (L-15) |
| `crates/clawft-kernel/src/workload_runtime/leader_admit.rs` | 99 | `4ecf0247d8467b4f5d6b5ad332e0d905a2ec1303` | leader admission, review fixes |
| `crates/clawft-kernel/src/workload_runtime/leader_adopt.rs` | 293 | `8ae6417454d0917f3124fc8587f433142e842753` | new: verified adoption of a surviving leader (L-15) |
| `crates/clawft-kernel/src/workload_runtime/leader_proc.rs` | 126 | `eb370cdf065f7e788d89041363510eb9d36cc8bb` | process facts for adoption |
| `crates/clawft-kernel/src/workload_runtime/mod.rs` | 21 | `20ccce0e7cc2088f3c5bd012c6e91a16474bbb70` | module wiring |
| `crates/clawft-kernel/src/workload_runtime/supervise.rs` | 1 | `e30d523aff9c5274023e31a681002a5dee7f87ff` | one word: `signal_group` made pub(super) |
| `crates/clawft-kernel/src/workload_runtime/tests_leader_adopt.rs` | 353 | `b3a372ff22efb72a71966d97a4c77b98b1144ab5` | new: adoption tests that start real orphan processes (test only) |
| `crates/clawft-weave/src/commands/store_view_args.rs` | 6 | `8237cba9be1f26cbfb39eeac54ac3cc47c4d901d` | `--project-only` flags |
| `crates/clawft-weave/src/daemon.rs` | 14 | `b8318052647d3408c10eb10569ff78ac757b99a2` | merged: leader kind plus owner calls plus shutdown budget (L-12) |
| `crates/clawft-weave/src/lib.rs` | 5 | `a81cc20d4f45caa57e75d6c88135cbd75cc688cb` | merged: leader kind plus owner calls |
| `crates/clawft-weave/src/store_view.rs` | 56 | `da664e2083266303a0bb5ae012b3f1eafc1d2535` | store.view open reply carries form and warnings; project-only |
| `crates/clawft-weave/src/workload_leader.rs` | 336 | `9a73171bd05f21f01764e8c0ccfa6544dd4d54e8` | leader RPC and shutdown budget (L-12) |
| `crates/weftos-store/src/drive/view.rs` | 10 | `0f201b59f790d9b75c376636665f3c87276b7a2f` | project-only view |
| `crates/weftos-store/src/drive/view/spec.rs` | 63 | `63cf3411c27c04607c5b16b5d9c6a69ae0ad50fe` | project-only form and strict validation |
| `crates/weftos-store/src/drive/view/tests_project_only.rs` | 207 | `97a31eb48335c98ef6d32f9cfe4f24ee99a3e356` | new: project-only tests (test only) |
| `crates/weftos-store/src/drive/view/tree.rs` | 6 | `a288bfc1606ce041635d1d4061a02640a3106411` | project-only bind list |

## Rows: rule `process` (test only), path `crates/clawft-kernel/src/workload_runtime/tests_leader_adopt.rs`, blob `b3a372ff22efb72a71966d97a4c77b98b1144ab5`

1. pattern `use std::os::unix::process::CommandExt;`
2. pattern `use std::process::{Child, Command, Stdio};`
3. pattern `let mut cmd = Command::new(&self.python);` (starts the stand-in orphan leader the adoption tests need; the file is test-only)

Reason text for all rows: "tapestry-leader adoption (L-15), shutdown budget (L-12) and project-only scoped view: reviewed file version; owner approval 2026-12-12". `approved_by = "owner"`.

## State of the build
No `Cargo.toml`, `Cargo.lock` or `build.rs` change anywhere in the RC delta. The diff gate in CI needs the repository variable `DIFF_GATE_OWNER_APPROVED` for the push; I never set it. Targeted tests ran on weftos-ci for each branch before the merge (kernel `leader` 75, weave `workload_leader` 12, weftos-store view 51, weave `store_view` and `store_error` 30). The merged tree has not been built yet.
