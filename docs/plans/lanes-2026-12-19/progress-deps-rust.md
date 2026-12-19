# Lane deps-rust progress (0.8.6, 2026-12-19)

Branch `lane/086-deps-rust`, base `target-0.8.6` (f13c8b221). Board card 47d50afd.

## Alert disposition

Open Rust Dependabot alerts at the time of the run (read-only `gh api`): #357, #368 (zip), #395, #396 (rsa).

| Alert | Package | Advisory | Disposition | Evidence |
|---|---|---|---|---|
| #368 | zip (Cargo.lock) | GHSA-m665-v7pm-7grj, vulnerable `<= 9.0.4`, patched 9.0.5 | Fixed by base | `Cargo.lock` has a single `zip` entry, 9.5.1 (used by `clawft-splatd`). No other zip version in the lock. |
| #357 | zip (Cargo.lock) | GHSA-8hxf-qr8p-62x4, vulnerable `>= 0.6.0, < 9.0.0`, patched 9.0.0 | Fixed by base | Same: 9.5.1 only. Alerts are against master's older lockfile; they close when 0.8.5 lands on master. |
| #395 | rsa (Cargo.lock) | GHSA-c38w-74pg-36hr / RUSTSEC-2023-0071 (Marvin timing), `< 0.10.0`, patched 0.10.0 | Fixed by this lane | Runtime path was `clawft-channels` (optional `teams` feature) -> `jsonwebtoken` 10 `rust_crypto` -> `rsa` 0.9.10. `rsa` 0.10.0 is a stable crates.io release (0.10.0, not yanked). `jsonwebtoken` 12.0.0 depends on `rsa ^0.10` and `p256`/`p384 ^0.14`. After the bump `rsa` 0.9.10 is gone from `Cargo.lock`; only `rsa` 0.10.0 remains. |
| #396 | rsa (crates/clawft-channels/Cargo.toml) | same | Fixed by this lane | Dev-dependency used by `teams/jwt_tests.rs` to mint throwaway RS256 keys. Moved to `rsa = "0.10"`. |

Side effect: `crypto-bigint` 0.5.5 (RUSTSEC-2026-0387, previously ignored) also left the lock, so both ignores were dropped
from `CARGO_AUDIT_IGNORES`. `ecdsa` 0.17.0 (yanked) moved to 0.17.1.

## Changes

- `crates/clawft-channels/Cargo.toml`: `jsonwebtoken` 10.3 -> 12, dev `rsa` 0.9 -> 0.10, removed the dev `rand = "0.8.7"` (its only use was the old RSA keygen call in `jwt_tests.rs`; `rand` stays in the lock for other crates).
- `crates/clawft-channels/src/teams/jwt_tests.rs`: rsa 0.10 API (`PrivateKey::generate()`, `to_be_bytes_trimmed_vartime`), `EncodingKey::from_secret` now returns `Result`. Production `teams/jwt.rs` needed no change (`decode`, `decode_header`, `Validation`, `DecodingKey`, `Algorithm` unchanged). Test keys are now 3072-bit (rsa 0.10 default).
- `Cargo.lock`: `cargo update -p jsonwebtoken -p rsa` plus `cargo update -p ecdsa@0.17.0`. Removed: rsa 0.9.10, crypto-bigint 0.5.5, num-bigint-dig, elliptic-curve 0.13, p256 0.13, ecdsa 0.16.9 and helpers. Added: crypto-primes, ed25519-dalek 3.0.0 / ed25519 3.0.0 (jsonwebtoken 12 `rust_crypto`), pkcs1 0.8.0. 150 insertions, 259 deletions.
- `scripts/build.sh`: removed the RUSTSEC-2023-0071 and RUSTSEC-2026-0387 ignores.
- `docs/security/cargo-audit-residual.md`: dated section recording the clearance.

Behaviour is unchanged: the Teams verifier still accepts RS256 only and uses public keys only.

## Verification (all with `CARGO_TARGET_DIR` on the external drive)

- `scripts/build.sh check -p clawft-channels --features teams`: pass.
- `scripts/build.sh clippy -p clawft-channels --features teams` and `... -p clawft-channels` (-D warnings): clean.
- `scripts/build.sh test -p clawft-channels --features teams --filter jwt`: 20 passed (includes valid_token_accepted, wrong_key_same_kid_rejected, alg_none_rejected, hs256_alg_confusion_rejected, expiry/skew, audience, issuer).
- `scripts/build.sh test -p clawft-channels --features teams` (whole crate): 285 passed, 0 failed.
- `scripts/build.sh audit` (with the two ignores removed): exit 0, 1215 crate dependencies scanned, 1663 advisories loaded.
- Diff gate: `scripts/diff-gate.sh --worktree --base target-0.8.6 --json` -> 0 findings. No approval rows needed (rows file notes this).
- Wasmtime family in `Cargo.lock`: `wasmtime`, `wasmtime-wasi`, `wasmtime-environ` and every `wasmtime-internal-*` at 48.0.12 (RUSTSEC-2026-0691/2/3 fix is on the base).
- Only `clawft-channels` depends on `jsonwebtoken`; no other crate enables `teams`, so no dependent crate's build graph changed beyond the lock subtree above. Dependents were not rebuilt.

## Audit residuals (no ignores, `cargo audit`)

Vulnerabilities (3, all documented ignores in `CARGO_AUDIT_IGNORES`): curve25519-dalek 4.1.3 RUSTSEC-2026-0620 (AVX-512 backend; fix only in 5.x, ed25519-dalek 2.2 needs ^4; now also ed25519-dalek 3 is in the lock via jsonwebtoken, which brings curve25519-dalek 5, but ed25519-dalek 2.2 users still pin 4); quick-xml 0.37.5 RUSTSEC-2026-0194 and -0195.
Warnings: unmaintained basic-toml, bincode 2.0.1, chrono 0.4.45, paste, unsafe-libyaml; unsound lexical-core 0.7.6. Yanked: serde, serde_core, serde_derive 1.0.229 (1.0.230 exists, not yanked). The audit script runs with `--no-yanked`, so the yanked set does not fail the gate. A lockfile-only serde bump is the remaining cheap cleanup; it touches every crate's build, so it is left for an owner decision and a full CI run.
`cargo deny check advisories` runs with no `deny.toml` in the repo and reports "advisories FAILED" for the same vulnerabilities; there is no deny config to judge against.
`RUSTSEC-2026-0221` (event-listener) ignore in `build.sh` did not appear in the no-ignore run; it may be stale and is worth checking separately.

## Not verified

- Dependent crates (clawft-cli, clawft-tools etc.) were not rebuilt; they do not enable `teams`.
- No full-workspace build or test (Mac rule). CI is authoritative.
- Dependabot alerts were not dismissed or touched. After 0.8.5/0.8.6 reaches master, #357/#368 (zip) and #395/#396 (rsa) should auto-close; if #357/#368 persist, dismiss as fixed (zip 9.5.1).

## Open decisions for the owner

- Whether to bump serde/serde_core/serde_derive 1.0.229 -> 1.0.230 (yanked) in a separate lockfile-only change.
- Whether to add a `deny.toml` so `cargo deny` is meaningful.
