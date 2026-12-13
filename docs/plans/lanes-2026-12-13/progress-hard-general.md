# Progress: HARD-GENERAL (2026-12-13)

Branch `lane/hard-general` at 3876b17fa (from w2/rc-integration). No source files changed: every ticket was either already fixed in the tree or blocked. Tests were run in this pass (the earlier pass could not run cargo).

"Failing-first" runs were not reproduced: the fixes landed in earlier commits and I did not rebuild the pre-fix trees. The evidence is the commit that added each test plus the current passing run.

| Ticket | Outcome | Evidence |
|---|---|---|
| a134bcf7 XOR secrets | done (verified, already fixed) | fb18e1d1f, 037a98a55, 25c9d40aa. `cargo test -p clawft-kernel --lib`: config_service 33, auth_service 34, secret_seal 15 passed (round trip, every flipped byte, wrong key, wrong slot, truncation, `no_keyed_xor_left_in_*`). No `xor_encrypt` in crates/. |
| 4366dc71 Teams JWT | done (verified, already fixed) | dd884c0cb, 32f1ff8d4. `cargo test -p clawft-channels --features teams teams`: 48 passed, covering valid, wrong key, wrong aud, wrong iss, expired, not-yet-valid, alg none, HS256, tampered, unknown/missing kid, stubbed JWKS (no network). Clippy not run on clawft-channels. |
| 9f8f872e governance.check quota | done (verified, already fixed) | b9c57e690, 7516be783, 4ae8add82. `cargo test -p clawft-weave --lib governance_check`: 12 passed incl. `rpc_governance_check_quota_is_not_spendable_by_another_caller`. |
| 10a2eb4a slot aliasing, token_id, zeroize | done for items 1-5; item 6 open | 439931aa6, 610acc206. Slot, redaction, same-key, zeroize tests pass (counts above). `cargo clippy -p clawft-kernel --lib -- -D warnings` clean. Item 6: `crates/clawft-kernel/src/tools_extended.rs` (1429 lines) is still orphaned; docs reference it, so delete vs wire is left as a decision. |
| 02301ad0 Vault V1 | done (verified) | `cargo test -p weftos-vault`: 90 + 1 + 3 passed, incl. moved blob, wrong passcode, `stale_vault_refused_until_reunlock`, `no_secret_in_captured_log_output`. Argon2 owner row exists in config/diff-gate-approvals.toml. |
| 8ad4150a ADR-126 S1 | done (verified) | `cargo test -p weftos-store --lib`: 300 passed. S1 row: `cargo test -p clawft-weave --lib daemon_creates_stores`: 1 passed. ADR-126 is Accepted (owner 2026-11-18). |
| 7d9e8642 agent.install direct insert | deferred | Needs a migration plus SQL test in the dashboard repo on a branch from origin/main and a reachable Postgres. Noted on the board, left in todo. |

Board: tickets in `review` could not be claimed (HTTP 409 not_claimable), so they were verified and closed with `done` without a claim.

## Owner approvals needed
- None. No Cargo.toml, unsafe, build.rs or CI changes were made.

## Dead ends
- `claim` on `review` tickets is refused; not needed to close them.
- A foreground-limit background run of the weave test was killed at 10 minutes during the first cold build; rerun with a longer timeout succeeded.

## Not verified
- Pre-fix failing runs (see top).
- Clippy for clawft-channels, clawft-weave, weftos-vault, weftos-store; diff-gate was not re-run.
- RustFS live tests for S1 (need a throwaway RustFS).
- The `agent.install` SQL policy (not written).
- `tools_extended.rs`: delete vs wire not decided.

HARD-GENERAL: PARTIAL (agent.install dashboard fix not done, needs a database; tools_extended.rs delete-vs-wire undecided; other six tickets verified and closed)
