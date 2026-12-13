# Progress: HARD-GENERAL (2026-12-13)

Branch `lane/hard-general` at 293b6b927 (from w2/rc-integration).

**Nothing was run and nothing was changed.** `cargo test` and any shell with variables or backgrounding were refused for approval in this non-interactive session, so no test results exist. I did not claim or `done` any board ticket; the board tool was not reached either. Every row below is from reading code and `git log` only.

| Ticket | Outcome | Evidence (read only, not run) |
|---|---|---|
| a134bcf7 XOR secrets | Appears already fixed in HEAD | `fb18e1d1f`, `037a98a55`, `25c9d40aa` are ancestors. `config_service.rs` and `auth_service.rs` use `SecretSeal` (XChaCha20-Poly1305); no `xor_encrypt` in `crates/`; tests `no_keyed_xor_left_in_*` exist. Not run. |
| 4366dc71 Teams JWT | Appears already fixed in HEAD | `dd884c0cb` and `32f1ff8d4`: `crates/clawft-channels/src/teams/jwt.rs` has a JWKS verifier; `channel.rs` tests cover missing auth, unverifiable tokens, serviceUrl binding. The listed cases (wrong aud/iss, expired, alg none, HS256) were not checked one by one. Not run. |
| 9f8f872e governance.check quota | Appears already fixed in HEAD | `b9c57e690`, `7516be783`, `4ae8add82`; test `rpc_governance_check_quota_is_not_spendable_by_another_caller` in `governance_check_rpc.rs`. Not run. |
| 10a2eb4a slot aliasing, token_id log, zeroize | Appears already fixed in HEAD | `439931aa6`, `610acc206`: `slot()` in `config_service.rs` rejects `/`; `auth_service.rs` logs `token_fp` fingerprint instead of the token id. Items (4) wording and (6) orphaned `tools_extended.rs` not checked. Not run. |
| 02301ad0 Vault V1 | Not reviewed | `crates/weftos-vault` exists; branches `w2/vault-v1`, `w2/vault-kdf-floor` exist. Acceptance (moved blob, wrong passcode, rollback, log grep, argon2 gate row) not checked. |
| 8ad4150a ADR-126 S1 | Not reviewed | `crates/weftos-store` exists. Needs the owner decision on RustFS after ADR-131 per the ticket; not checked. |
| 7d9e8642 agent.install direct insert | Not reviewed | Fix would live in `/Users/mathewbeane/dev/weftos-dashboard` (SQL migration plus test). No worktree made. |

## Owner approvals needed
- None identified, since nothing was changed.
- Running targeted tests in this session needs a pre-approved cargo/test command.

## Dead ends
- `cargo test`, `env VAR=... cargo test`, `sh script`, and `nohup ... &` were all refused for approval. Commands containing `$PWD` or `export` were also refused.

## Not verified
- All test outcomes (kernel config/auth/seal, weave governance_check, channels teams).
- The board state; no `claim`, `note` or `done` was issued.
- Whether the `review` tickets above meet their acceptance. They look implemented, but "done" needs the failing-first and passing test runs.
- The three unreviewed tickets.

HARD-GENERAL: PARTIAL (could not run cargo tests or the board tool in this session; four tickets look already fixed in HEAD but are unverified, three not reviewed)
