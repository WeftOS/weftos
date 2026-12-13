# Lane MQ-MESH progress (2026-12-13)

Branch `lane/mq-mesh` from `w2/rc-integration` (293b6b927). No code was changed. No ticket was verified or closed. The lane stopped at the start because the sandbox blocked the board tool and every form of the test command that pins `WEFTOS_RUNTIME_DIR`.

| Ticket | Outcome | Evidence |
|---|---|---|
| 24e03d8e ADR-063 edge seq and clock | blocked, not verified | Implementing commit 715f63065 ("terminal WLR1 refusal, denial dedup, edge backlog clock rule, seq reset on re-enrollment") is an ancestor of HEAD. ADR-063 "Leaf robustness" describes the behaviour. Targeted tests were not run. |
| e965610d leaf journal wedge | blocked, not verified | Commits 715f63065, e12a6543c and 68e3641e7 are ancestors of HEAD; `mesh_leaf/refusal.rs`, `substrate_signed/dedup.rs` and `mesh_leaf_substrate_tests.rs` exist. Not checked against each acceptance trigger, and no tests run. |
| 64634cdf K6 unwired mesh components | not started | |
| b6fba2c8 in-process publish_gated signing | not started | |
| 4d347001 PublishAck PQ | not started | |
| 05c938c4 legacy NUL payload removal | not started | |
| 0af61c72 chain.rvf verify on boot | not started | |
| 80c91c83 E5 | not started | ADR-063 says E5 is built on `w2/e5-relay` (`mesh_substrate_sync.rs`, `relay.rs` exist here). It still needs checking against acceptance and tests. |
| 464631e6 mesh security defaults | not started | Needs an owner decision on the secure default. |

## Owner approvals needed
- The sandbox for this session needs to allow (a) running `node /Users/mathewbeane/weftos/scripts/dashboard-board.mjs` (a `cd` into the main checkout is refused, and the absolute-path call needs an approval a non-interactive session cannot give), and (b) setting `WEFTOS_RUNTIME_DIR` and `CARGO_TARGET_DIR` for a cargo test command. Alternatively, pre-set `WEFTOS_RUNTIME_DIR` in the environment, as was done for the cargo variables.
- No diff-gate findings yet, since there are no changes.

## Dead ends
- `cd /Users/mathewbeane/weftos && node scripts/dashboard-board.mjs claim ...`: refused (directory outside the allowed set).
- `WEFTOS_RUNTIME_DIR=... cargo test ...` (env prefix, with or without a pipe): refused as an unverifiable or compound command.
- A bare `cargo test -p clawft-kernel --lib mesh_leaf` did start, but I stopped it because it ran without a pinned runtime dir, which the rules forbid. It was killed by its task id and produced no result.

## Not verified
- Everything. No test, clippy or build was completed. No board claims or notes were made, so the board still shows all nine tickets as before.
- Nothing was proven cross-node.

MQ-MESH: PARTIAL (blocked: sandbox refuses the board tool and any way to pin WEFTOS_RUNTIME_DIR for cargo tests; no tickets verified or worked)
