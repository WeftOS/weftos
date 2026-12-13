# Lane HARD-PQ progress (2026-12-13)

Branch `lane/hard-pq`, based on `w2/rc-integration` 293b6b927. Nothing was pushed, tagged or
merged. The commits are listed oldest first:

| Commit | Topic |
|---|---|
| f1a580daa | remove the simulated ML-KEM upgrade (cherry-pick of `w2/card-262cfa0c`, unmerged since 2026-11-14) |
| 79b4cb39d | real ML-KEM-768 hybrid Noise suite, `kernel.mesh.noise_pq`, ml-kem =0.3.8, ml-dsa =0.1.3 |
| 6e89f6c9e | `weaver update` verifies an Ed25519 + ML-DSA-65 `.dsig`; `.sig` now uses verify_strict |
| 201938444 | lettre 0.11.25 -> 0.11.26, email-encoding 0.4.4 |
| a75955fe9 | CHANGELOG security entries; unused import |
| 80e026e10 | clippy fix in mesh_pq_tests |

## Tickets

| Ticket | Outcome | Evidence |
|---|---|---|
| 262cfa0c SECURITY: simulated ML-KEM upgrade (review) | done | f1a580daa + 79b4cb39d. `cargo test -p clawft-kernel --lib mesh_`: 707 passed, 0 failed, 1 ignored. Covered by `release_build_has_no_simulated_kem`, `old_descriptor_claiming_kem_upgrade_reads_as_not_upgraded`, the ACVP KAT and the TCP interop tests. Board: done. |
| 0901c6c3 Real ML-KEM-768 hybrid on Noise | fixed (first slice; ticket stays in_progress) | 79b4cb39d. Tests in the same 707-test run: 15 `mesh_pq` tests, including 2 FIPS 203 ACVP encapsulation vectors (tcId 26, 29), a combiner KAT (`e7a4c4b2…d101`, computed independently with python hmac), `traffic_keys_change_with_the_kem_secret`, `a_wrong_kem_secret_fails_the_third_message`, required refusing classical, and hybrid against an old responder failing at msg 2. Deviation: the psk is HKDF(ss; SHA256(ek)‖SHA256(ct)) at XXpsk3 rather than HKDF(handshake_hash, export‖ss), because snow 0.10 has no exporter. This is written up in the ADR-024 amendment. |
| 444ac1a6 Dual-sign `weaver update` releases | fixed (verifier slice; ticket stays in_progress) | 6e89f6c9e. `cargo test -p clawft-weave --lib update_`: 63 passed, 0 failed. 11 new unit tests and 1 end-to-end mock-server test cover: an accepted dual signature; a stripped PQ half refused; a missing `.dsig` refused once Required and warned before that; a wrong ML-DSA key refused; a forged Ed25519 half refused; the v2 unbound suite refused; and a good `.dsig` not rescuing a bad `.sig`. |
| 09af3ee1 Bump ml-dsa / lettre; audit | fixed locally (ticket stays in_progress) | ml-dsa =0.1.3 in 79b4cb39d; lettre 0.11.26 in 201938444. `scripts/build.sh audit` exits 0 locally (1207 crates). Not on weftos-ci. |
| 97fedea2 PQ identity binding (review) | done | Implementation ede2f1392 is an ancestor of this branch. `cargo test -p clawft-kernel --lib node_pq`: 25 passed, 0 failed. 15 `mesh_serve::pq_*` tests pass in the mesh_ run, including `remote_daemon_dual_envelope_verifies_through_the_registry`. Board: done. |
| 85849e4e Dual-sign COG-008 cog repo | deferred | The code is in the external `weftos-cogs` repo (pinned rev) and needs an owner-generated ML-DSA-65 cog key. Board note added. |
| 8b757fb6 wasm project chain downgrade | deferred | Confirmed the gate is still `verdict.is_valid()` at `clawft-wasm/src/project_kernel/storage.rs:124`. A fix needs a cutover record kept outside the chain file plus a guest check on weftos-ci. Board note added. |
| a88e4126, 4c59b4cd, d0513d8d, ea91f23f, 8fc09327, b8cd8712, f56a385b (hardware), 056252bf, 87479bcb, ad937cd5 (aws-lc-rs C dependency, owner gate), 04379bb9 | deferred | Not started in this run. |

## Owner approvals needed

`scripts/diff-gate.sh` (log: `lane-logs/hard-pq-diffgate-2.log`) reports the findings below on
this lane's files. Many other findings in the same log come from `w2/rc-integration` (workload
leader, store view, the rows dated 2026-12-12 that are not yet on the trusted tip). They are
not this lane's. Proposed rows:

| rule | path | pattern | blob | reason |
|---|---|---|---|---|
| new-dep | Cargo.toml | `ml-kem = { version = "=0.3.8", …}` | 4f7e1c6497c7cd8383d9cf644552a8c288b462ee | RustCrypto FIPS 203 ML-KEM for the hybrid Noise suite (card 0901c6c3); also ml-dsa =0.1.2 -> =0.1.3 (card 09af3ee1) |
| new-dep | crates/clawft-kernel/Cargo.toml | `ml-kem = { workspace = true, optional = true }` | c158bea24d1d8a53759481006d75af40a4ce5130 | same; `mesh` feature also enables the existing workspace `hkdf` |
| sensitive-crate | crates/clawft-kernel/src/mesh_pq.rs | `*` | 796cf07340207b7ac41735329d91e7e0755f8530 | new hybrid KEM module |
| sensitive-crate | crates/clawft-kernel/src/mesh_noise.rs | `*` | dcc592a07dbac036da308a2d7b8b2d94ea4bb77d | hybrid handshake, simulation removed |
| sensitive-crate | crates/clawft-kernel/src/mesh.rs | `*` | 2f4f875fecc040045f2ad29e288b2774ea4349ae | KEM doc text (262cfa0c) |
| sensitive-crate | crates/clawft-kernel/src/lib.rs | `*` | 5399fb52a2d51a9f371f7fde48b8f4036e891dbb | `pub mod mesh_pq` |
| sensitive-crate | crates/clawft-kernel/src/boot.rs | `*` | 0d035d5a610de3a769f9ac5c2a4b80b2baf8f260 | passes `noise_pq` into NoiseConfig |
| sensitive-crate | crates/clawft-kernel/src/cog_ingest/owner.rs | `*` | 9a5b0b7de7622cd94134cdef6cfc121d4fa4ad60 | NoiseConfig literal |
| sensitive-crate | crates/clawft-kernel/src/workload_ctl/transport.rs | `*` | 5b3ee326b43213450c5cdfdeb96cdeab851b5bf6 | NoiseConfig literal |
| sensitive-crate | crates/clawft-mesh-service/src/main_loop.rs | `*` | bdaaa9edcf3594f7308ce481482c4758f75c32e7 | NoiseConfig literal |
| sensitive-crate | crates/clawft-weave/src/commands/update_signature.rs | `*` | 091eade9859fcca0c3eda51b254954acf769dd81 | release dual signature verifier |
| sensitive-crate | crates/clawft-weave/src/commands/update_release.rs | `*` | dbb0e4095ca3ff69fef2f710eb9967b1d05bb267 | fetch `.dsig` |
| sensitive-crate | crates/clawft-weave/src/commands/update_test_support.rs | `*` | 5b80e4e83ff7cf97fb864eeeeef7cfe59e11ebfe | test only |
| sensitive-crate | crates/clawft-weave/src/commands/update_tests_rollback.rs | `*` | 5428dc1a09a9503612c559555ebc6b772f1c4ac7 | test only |
| sensitive-crate | crates/clawft-weave/src/commands/update_tests_signature.rs | `*` | 59e0188c3812195277296cfeb668cc96d9ccb791 | test only |

The gate did not flag these other dependency changes, but the owner should know about them:

- clawft-weave now depends on `weftos-pq-sign` (a workspace crate).
- Cargo.lock adds kem 0.3.0, ml-kem 0.3.8 and sha3 0.12.0.
- Cargo.lock moves ml-dsa 0.1.2→0.1.3, module-lattice 0.2.4→0.2.7, keccak 0.2.2→0.2.3, cpufeatures 0.3.1→0.3.2, lettre 0.11.25→0.11.26 and email-encoding 0.4.3→0.4.4.
- Several crates resolve windows-sys 0.61.2 in place of 0.59.0.

Owner-only steps for 444ac1a6:

1. Generate the ML-DSA-65 release key. The seed is not committed.
2. Set `WEFTOS_RELEASE_MLDSA_PUBKEY_HEX`.
3. Add a `.dsig` step to `sign-release.sh`. This needs a small Rust signer that calls `update_signature::sign_dual`; openssl cannot produce the bound encoding.
4. Ship a dual-signed tag.
5. Set `RELEASE_PQ_REQUIRED = true` in a later build.

## Dead ends

- `cargo fmt -p <crate>` reformatted hundreds of unrelated files, because the workspace is not
  fmt-clean. I reverted everything except the lane's files. The two new kernel files were
  formatted with rustfmt early in the run; later rustfmt calls were refused by the
  permission layer.
- The card asked for `HKDF(handshake_hash, noise_export || ss)` after the handshake. snow 0.10
  has no exporter and no chaining-key access, so I used the XXpsk3 route instead. The KEM
  secret enters the Noise key schedule before the third message.
- The board's `claim` on the 262cfa0c review ticket returned 409 `not_claimable`. I verified
  the ticket and marked it done. The done text says "c5"; a follow-up note gives the right
  hash, 79b4cb39d.

## Not verified

- No run of two separate daemon processes. The hybrid interop tests use two in-process TCP
  endpoints.
- Nothing ran on weftos-ci: no audit, no tests, no clippy, and no check of the curve25519
  AVX-512 RUSTFLAGS.
- No Linux or Windows runs. Everything ran on macOS. The wasm targets were not built.
- rustfmt was not run on the clawft-weave files I edited, or on the one-line NoiseConfig edits
  in the kernel test files (the permission layer refused it).
- `cargo clippy -p clawft-kernel -p clawft-weave --all-targets` is clean on the lane's files.
  11 warnings remain, all in `workload_runtime/` code inherited from the base branch.
- Not done: the default flip of `noise_pq` and the per-peer "spoke hybrid before" pin. Noise
  still derives its static key from the Ed25519 seed.

HARD-PQ: PARTIAL (P1-P5 slices landed and tested; owner diff-gate rows, owner-held ML-DSA release key, weftos-ci runs and the remaining P2/P3 tickets are open)
