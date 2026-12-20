# Lane 086-pq progress: post-quantum P1 cards (2026-12-20)

Branch `lane/086-pq` (based on `lane/086-final`). Local commits only; nothing pushed.
Source: `docs/research/pq-exposure-audit-2026-12.md` (findings F3, F5, F6).

## Card 04379bb9: PQ cutover rule for node and user key rotation (F6)

Done in code, one commit. The operator verb that performs a cutover is not done.

- User key (ADR-103 A13, amended): a version-2 `RotationRecord` (`sign_pq`) carries
  `new_mldsa65_vk` inside the Ed25519-signed body, `sig_pq_new` (possession) and, after
  the first v2 record, `sig_pq_old` (by the previous ML-DSA-65 key). The first v2 record
  is the cutover. After it, a v1 record or a v2 record without a valid `sig_pq_old` is
  `RotationError::Downgrade` in `from_records`, `RotationLog::append` and `replace`.
  `UserKeyHistory::accepts` refuses retired-key material dated after the cutover;
  `accepts_dual` takes it only with a bound-suite `DualSignature` under both bound keys.
  v1 records keep their exact wire form and signatures.
- Node key (WEFT-107): optional `pq: PqHandover` on `KeyRotationPayload`; Ed25519 signs a
  v2 canonical message that includes the ML-DSA-65 key. `KeyRotationVerifier` pins the
  key at the first PQ rotation (or `trust_peer_pq`) and refuses Ed25519-only rotations
  after it (`KeyRotationError::Downgrade`).
- Files: `crates/clawft-kernel/src/{user_key_rotation,user_key_rotation_pq,user_key_rotation_pq_tests,key_rotation,key_rotation_pq,key_rotation_tests}.rs`,
  `docs/adr/adr-103-weave-topology-roles-and-instances.md`.

Verified:
- `scripts/build.sh test clawft-kernel --lib --filter key_rotation`: 26 passed (11 new).
- Mutation: removing the user downgrade arm, the cutover clause in `accepts` and the node
  downgrade arm fails 4 tests (Ed25519-only after cutover, backdated retired material,
  pinned peer, node cutover).
- `scripts/build.sh clippy clawft-kernel`: clean (all targets, -D warnings).
- `scripts/build.sh check` (workspace plus feature-set and wasm steps): clean.

Not verified / not done:
- No CLI performs a cutover (`weaver migrate user-key --rotate`, `weaver kernel
  rotate-key` still write Ed25519-only records).
- The history does not check the final `new_mldsa65_vk` against the ML-DSA-65 key the
  daemon holds.
- Certificates and anchor records are still Ed25519-only (audit F7), so after a cutover
  their retired-key copies dated past the cutover are refused until they gain a dual
  signature.

Owner decision: verifiers older than this change reject v2 records and PQ node
rotations (fail closed). When to cut an identity over is a rollout decision to take
once the fleet runs this verifier.

## Card 85849e4e: dual-sign COG-008 cog repository entries (F5)

Not started; blocked on the owner. It needs a new ML-DSA-65 cog release key generated
and held in the protected CI environment (owner-only key custody), changes pushed and
tagged in the public `WeftOS/weftos-cogs` repo (`cog-repo` `WEAVELOGIC_PUBKEY_HEX`,
`attest.rs` `verify_bytes`, `cog-sources` `install.rs` `verify_with_any`), and only then
a `cog-repo` rev bump here: a git dependency cannot point at an unpushed commit. Lane
rules forbid key generation, pushes and touching other repos. Suggested shape: dual
signature with `DualSignature::verify_pq_required` plus a cutover rule like `chain_pq`
so a stripped PQ half is refused once a repository has published dual-signed entries.

## Card ad937cd5: offer X25519MLKEM768 on all outbound TLS (F3)

Done in code, one commit; needs owner diff-gate approval (new C dependency with a build
script) and the Linux cross-builds.

- Workspace `rustls` features: `std, aws_lc_rs, prefer-post-quantum, tls12` (was `ring`);
  `quinn`: `rustls-aws-lc-rs` (was `rustls` + `ring`).
- New `clawft-kernel/src/tls_provider.rs`: `provider()` (aws-lc-rs, X25519MLKEM768
  first), `install_process_default()`, `offers_pq()`.
- `mesh_quic.rs` (both former `ring::default_provider()` calls, and the two
  `builder()` calls now name the provider and TLS 1.3), `seed_tls.rs`, the Seed transport
  test server, and the IRC dial (`clawft-channels`, `tokio-rustls` feature `aws_lc_rs`)
  use it explicitly. lettre uses `tokio1-rustls` + `webpki-roots` + `aws-lc-rs`.
- `weaver` and `weft` install aws-lc-rs as the process default first thing in `main`, so
  reqwest, tokio-tungstenite and lettre pick it up. Both crates gained a direct `rustls`
  (workspace) dependency for this.
- reqwest keeps `rustls-tls` (its ring fallback). A process that never installs a default
  still works but offers no PQ group. Switching reqwest to `*-no-provider` would make 59
  client sites panic unless every process (and test) installs a provider first; not done.
- `Cargo.lock` adds aws-lc-rs 1.20.0, aws-lc-sys 0.48.0, cmake 0.1.58, dunce 1.0.5. ring
  stays (reqwest fallback, rcgen).

Verified (macOS aarch64):
- `scripts/build.sh test clawft-kernel --lib --filter tls_provider`: 4 passed (in-memory
  handshake negotiates X25519MLKEM768; a peer without it gets X25519).
- Live probe (`--ignored`, run with `--nocapture`):
  `pq.cloudflareresearch.com: negotiated key exchange group X25519MLKEM768`.
- Mutation: provider switched back to ring fails 2 of the 4 tests.
- `--filter quic`: 7 passed; `--filter seed`: 123 passed.
- `clawft-channels --features irc,email`: `--filter irc` 39 passed, `--filter email` 46 passed.
- `scripts/build.sh clippy clawft-kernel clawft-weave clawft-cli clawft-channels` and
  `clippy clawft-channels --features irc,email`: clean.
- `scripts/build.sh check` (workspace plus feature-set and wasm steps): rc=0.
- `scripts/build.sh windows-check` (x86_64-pc-windows-gnu, cargo-dist apps, release):
  PASS, aws-lc-sys 0.48.0 compiled for the target. One dead-code warning there
  (`clawft-weave/src/native_bot_rpc.rs:33` `parse_uri`) was already in the code before this lane.

Not verified: MSVC Windows, musl, armv7 (cog0) and aarch64 Linux cross-builds (no Linux cross C
toolchain on this Mac; they need the CI or container lanes). The release build has not
been produced, so the card's done condition ("release build ships with the PQ group") is
open.

## Diff-gate rows

Drafted, not applied: `rows-pq-2026-12-20.toml` in the 086 lane-logs directory (12 rows,
blob-pinned on the card 3 commit): sensitive-crate for the 10 kernel/weave files and
`net` for the ignored live probe. `scripts/diff-gate.sh --base 796dec1bd` lists exactly
those findings.

Gate gap: the gate raised no new-dep or build-script finding for aws-lc-rs / aws-lc-sys /
cmake / dunce, because they arrive through feature changes on existing dependencies.
No row covers them, so the owner has to approve them explicitly.

## rust-review (both code cards)

No Must fix. Should fix / Consider, left for the owner or a follow-up:
- `user_key_rotation_pq.rs` `accepts_dual`: the time window and the ML-DSA-65 key come from
  two separate lookups (`any` and `find`). They agree unless a user key is reused after
  being retired, which `from_records` does not forbid.
- `key_rotation.rs` `apply_rotation`: the pinned-key read and the pin write take the lock
  separately, so two concurrent rotations for one node could race (same pattern as the
  existing `applied` map).
- `KeyRotationPayload` gained a public field (`pq`), which breaks struct literals outside
  the crate. There are none in the workspace.

## Open owner decisions

1. Card 04379bb9: when to cut identities over (old verifiers fail closed on v2 records).
2. Card 85849e4e: ML-DSA-65 cog key generation and custody; weftos-cogs push and tag.
3. Card ad937cd5: approve aws-lc-rs / aws-lc-sys (C, build script, cmake build dep);
   accept reqwest's ring fallback for processes that never install a default, or switch
   reqwest to `*-no-provider` with an install in every process.
