# Post-quantum exposure audit (2026-12)

Board card `eca45193`. Read-only review of `target-0.8.5` on 2026-12-05,
done under the owner rule of the same date: "Review everything for post-quant as we work. If we are missing things, and counting on pre-quant crypto, then we need to make cards for those."

Method: ripgrep over `crates/`, `tools/`, `scripts/`, `.github/workflows/`,
`Cargo.toml` and `Cargo.lock`; reading the trust-bearing modules; the ADRs
(028, 063, 129); and the ADR audit `docs/research/adr-status-audit-2026-12-04.md`.
Threat classes:

- **HNDL** (harvest now, decrypt later): confidentiality. Traffic recorded today can be read once a cryptographically relevant quantum computer (CRQC) exists.
- **Forge-later**: once a CRQC exists, an attacker derives an Ed25519 private key from its *public* key. Nothing needs to have been recorded first. This matters most for long-lived keys pinned into shipped binaries or peer files.
- **Low**: short-lived and re-keyed.

## Ground truth in one paragraph

Real ML-DSA-65 (`weftos-pq-sign`, ADR-129) is used in exactly four places:
- ExoChain RVF checkpoints (`clawft-kernel/src/chain_pq.rs`);
- the ADR-126 release-store manifest (`weftos-release/src/manifest.rs`);
- the Wasm project-kernel chain (`clawft-wasm/src/project_kernel/storage.rs`);
- `weaver release` signing (`clawft-weave/src/commands/release_cmd.rs`).

Every other signature in the tree is Ed25519 only: node identity, admission, pairing, MeshId, licences, grants, revocations, rotation, governance policy, capability claims, cog repo, `weaver update` and edge leaves. That is about 70 non-test verify sites.

There is no ML-KEM anywhere. `Cargo.lock` has no `ml-kem` and no `aws-lc-rs`, and rustls 0.23.46 is built on `ring` only. No peer learns another node's ML-DSA public key: `RegisteredNode` (`node_registry.rs:94`) and `AdmitHello` (`mesh_admit.rs:46`) carry an Ed25519 key only.

## Summary table

| # | Finding | Where | Class | Tracked? | Pri |
|---|---|---|---|---|---|
| F1 | No node, user or mesh identity has a bound ML-DSA key; registries, AdmitHello and pairing carry Ed25519 only | `node_registry.rs:94-99`, `mesh_admit.rs:46-69`, `mesh_pair.rs:1-20` | Forge-later | No. **Blocks ADR-063 E5** | P1 |
| F2 | Mesh session key exchange is X25519 only; the "hybrid KEM" code is a simulation with no production caller | `mesh_noise.rs:119,140,196`; fake KEM `mesh_noise.rs:516-534` | HNDL | Default-on Noise is `464631e6`; the hybrid KEM is not tracked | P1 |
| F3 | All outbound TLS (reqwest, tokio-tungstenite, lettre/irc, quinn) uses rustls+ring: no X25519MLKEM768 | `Cargo.toml:224,253,379`; `Cargo.lock:8425-8437`; `mesh_quic.rs:38` | HNDL | No | P1 |
| F4 | `weaver update` trusts one pinned Ed25519 release key; the dual-signed ADR-126 manifest is not on the update path | `update_signature.rs:38-47`; `scripts/release/sign-release.sh:86` | Forge-later (trust root) | No | P1 |
| F5 | Cog repository (COG-008) signing: pinned Ed25519 `WEAVELOGIC_PUBKEY_HEX` | `cog-repo` @ `643b89f` (`weftos-cogs`), `cog-sources/src/install.rs:235` | Forge-later (trust root) | No | P1 |
| F6 | Key rotation (node and user) is Ed25519→Ed25519, so a CRQC can forge a rotation record from a public key; there is no PQ cutover rule for identities | `key_rotation.rs:1-13`, `user_key_rotation.rs:1-19` | Forge-later | No | P1 |
| F7 | Long-lived signed records are Ed25519 only: licence envelopes and grants, MeshId `mesh.json`, CrossMeshGrant, parent governance policy, revocation notices, capability claims, project certs, nested boot | `weft-licence-wire/src/lib.rs:197-254`, `grant.rs:135`, `mesh_genesis.rs`, `store_account.rs:207-216`, `governance_push.rs`, `parent_policy.rs:174`, `mesh_swarm_revoke.rs`, `capability_claim.rs`, `clawft-types/src/project/cert.rs:231,335`, `nested_boot.rs:45-75` | Forge-later | No | P2 |
| F8 | `DualSignature::verify` returns `Valid` with no PQ check when the PQ half is absent, the suite is legacy or no VK is given; `suite` is not inside the signed bytes | `weftos-pq-sign/src/dual.rs:165-196`, `:89-93` (`#[serde(default)]` → legacy) | Forge-later (downgrade) | E2 must use `is_post_quantum()` (amendment 4); nothing enforces it at the API | P2 |
| F9 | The daemon loads `chain.rvf` without verifying either signature; it only checks that footers are *present* | `chain.rs:2574-2600` (`load_from_rvf`), boot at `boot.rs:1134` | Integrity (classical and PQ) | No (`append_signed` is in `464631e6`) | P2 |
| F10 | `ChainManager::dual_sign` / `verify_dual_signature` / `DualSigningConfig` exist but have no non-test caller; no chain *event* is signed | `chain.rs:3019-3060` | Not built (wired) | Audit 2026-12-04 noted it | P3 |
| F11 | 64-bit key fingerprints (`ed25519:<16 hex>`) used as the operator's confirmation of a grant key and as pairing fingerprints | `weft-licence-wire/src/lib.rs:276-279`, `licence_rpc.rs:162-180`, `mesh_pair.rs:6-11`, `cog-sources/src/install.rs:107` | Second-preimage (2^64 classical, worse with Grover) | No | P2 |
| F12 | Leaf link (ESP32 edge-pad: display, touch, push-to-talk) is signed but not encrypted | `mesh_leaf.rs`, `weftos-leaf-types/src/link.rs`, `clawft-edge-pad-idf/src/mesh.rs:1-20` | HNDL (plaintext, worse than classical) | No | P2 |
| F13 | Edge publishes stay Ed25519 only (ADR-063 amendment 5), and daemon re-sealing launders a forged edge publish into a PQ-signed envelope | ADR-063 §Dual signing, amendment 5; `clawft-edge-pad-idf/src/mesh.rs:98-107` | Forge-later | ADR-063 says "a board card"; not yet staged | P3 |
| F14 | Node id = SHA-256(pk)[..16] (128 bits) | `node_id.rs:18-27`, `weftos-node-core/src/identity.rs:42`, `clawft-android-edge/src/identity.rs:42`, `weftos-leaf-types/src/link.rs:30-35`, `clawft-mesh-local/src/cert.rs:31` | Hash truncation | No | P3 |
| F15 | External classical dependencies: tailnet (WireGuard), GitHub Sigstore build attestations, the Vercel dashboard TLS endpoint, GitHub/crates.io fetches | `release.yml:224`; `dashboard_cfg.rs:7`; tailnet hub per `pg-primary-node` | HNDL / Forge-later (external) | No | P3 |
| F16 | The Noise static key is the Ed25519 seed file reused as an X25519 key (cross-algorithm key reuse) | `nested_boot.rs:109`, `boot.rs:716-738` | Hygiene (classical) | No | P3 |

## Findings by threat class

### HNDL (confidentiality)

**F2. Mesh key exchange is X25519 only, and the "hybrid" code is fake.**
- `NoiseChannel` uses `Noise_XX_25519_ChaChaPoly_SHA256` (`mesh_noise.rs:140,196`). snow 0.10.0 (`Cargo.lock:9274`) offers only the pre-standard Kyber1024 `hfs` extension, not FIPS 203 ML-KEM.
- `KemUpgradeProtocol::execute` (`mesh_noise.rs:516-534`) "derives" the PQ secret as `SHA-256("ml-kem-768-simulated" || remote public key)`. That value is public, yet the code sets `pq_active: true`. Its only callers are tests, and every production `WeftHandshake` sends `kem_supported: false` (`mesh_tcp.rs:283,325`, `mesh_quic.rs:441,475`, `mesh_listener.rs:210`). So it is harmless today, but it is a trap: wiring it as written would report PQ protection that does not exist.
- What crosses the mesh with a long shelf life:
  - project source over `project.fetch` and `git-remote-weftos` (`project_fetch_*.rs`, `bin/git-remote-weftos.rs`);
  - chain sync;
  - substrate data;
  - licence records.
- With Noise off (the default, `clawft-types/src/config/kernel.rs:1121`) all of this is plaintext. Card `464631e6` tracks that, and from a PQ point of view it is the most urgent item: no quantum computer is needed. With Noise on, it is X25519 only.
- Fix: a real hybrid. After the XX handshake, run ML-KEM-768 encapsulation (RustCrypto `ml-kem`) inside the Noise channel, bound to the handshake hash. Derive new traffic keys as `HKDF-SHA256(salt = handshake_hash, ikm = noise_export || mlkem_ss)` and switch both directions to them before any application frame. Refuse to fall back to classical when both peers advertise KEM. Delete the simulated KEM. `ml-kem` is a new dependency, so it needs owner diff-gate approval.

**F3. Outbound TLS has no PQ key exchange.**
- The workspace pins rustls with `["std", "ring", "tls12"]` (`Cargo.toml:379`). reqwest uses `rustls-tls` (`Cargo.toml:224`) and tokio-tungstenite uses `rustls-tls-webpki-roots` (`Cargo.toml:253`).
- `Cargo.lock` has no `aws-lc-rs` or `aws-lc-sys`, and rustls 0.23.46 depends only on `ring` (`Cargo.lock:8425-8437`). ring has no ML-KEM, so the client never offers X25519MLKEM768, even to servers that accept it.
- Harvestable traffic:
  - LLM prompts and completions, and API keys in their headers (`clawft-service-llm`, `clawft-core` LLM client);
  - dashboard reports (`dashboard_report.rs`);
  - channel traffic (`clawft-channels`).
- Bearer tokens are rotated (`dashboard_token.rs`), so that part is Low; prompt content is not.
- QUIC (`mesh_quic.rs:38,46`) installs the ring provider and skips certificate verification. If QUIC is selected with Noise off, the link is X25519-only and unauthenticated. Card `464631e6` covers the transport defaults.
- Fix: move the rustls provider to aws-lc-rs. In rustls 0.23 the hybrid X25519MLKEM768 group comes with that provider; confirm against the 0.23.46 docs during the card. Install it process-wide in place of `ring::default_provider()`. aws-lc-sys is C with a build script, so it needs owner approval and a cross-build check: musl, armv7 for cog0, and wasm, where the browser does TLS anyway.
- Status 2026-12-20 (card ad937cd5, lane 086-pq, not yet owner-approved): the workspace rustls and quinn now use aws-lc-rs (`prefer-post-quantum`); `weaver` and `weft` install it as the process default first thing in `main`, so reqwest, tokio-tungstenite and lettre offer X25519MLKEM768; the QUIC mesh, Seed pinning and IRC configs name it explicitly (`clawft-kernel/src/tls_provider.rs`). reqwest keeps its ring fallback for processes that never install a default (no panic, no PQ). Verified: in-memory handshake and a live probe of pq.cloudflareresearch.com negotiate X25519MLKEM768 on macOS. Cross-builds (musl, armv7, aarch64, Windows) and the owner diff-gate rows are open.

**F12. Leaf link plaintext.** ADR-103 leaf frames (`WLF1 || CBOR SignedPublish`) are Ed25519-signed and journaled, but they are not encrypted (`clawft-edge-pad-idf/src/mesh.rs:1-20`). Neither `mesh_leaf.rs` nor `weftos-leaf-types/src/link.rs` has encryption; the only "plaintext" hit is about acknowledgments. Push-to-talk audio and display content travel in the clear over Wi-Fi, so anyone who has the WPA2 passphrase can read them. This is a classical gap, not a quantum one, but whatever fix is chosen should be PQ from day one. Fix: ML-KEM-768 encapsulation to the parent's KEM key at leaf session start, then XChaCha20-Poly1305 per frame. ML-KEM on ESP32 is cheap compared with ML-DSA; see the edge section.

**Low (HNDL).**
- Edge STS credentials are capped at 15 minutes (`weftos-edge-creds/src/lib.rs:12-14`).
- Dashboard node tokens are rotated.
- Harvesting either is of little use later.

### Forge-later (signatures)

**F1. No PQ identity. This is the root finding, and it blocks ADR-063 E5.**
- Every identity is one Ed25519 key:
  - node: `node_registry.rs:96-98`;
  - admission: `AdmitHello.pubkey`, `mesh_admit.rs:53-54`, verified with `verify_strict` at `:263`;
  - pairing: `mesh_pair.rs` writes `workload-peers.json` with `peer_ed25519` only;
  - mesh genesis: `MeshId::derive(owner user public key, nonce)`, `mesh_genesis.rs:7-12`.
- The node's ML-DSA-65 key exists only as a local file beside the chain key (`chain_pq.rs:147-158`, `boot.rs:1234`). It is never advertised, pinned or registered.
- Consequences:
  - No peer can check another daemon's ML-DSA signature against a *trusted* key. ADR-063 amendment 2 resolves keys from the registry, and the registry has no ML-DSA field, so E5 ("cross-node accepted only when the PQ half verified") has no VK to verify with.
  - Any after-the-fact distribution of the ML-DSA key under an Ed25519 signature is itself forgeable by a CRQC. The binding has to be pinned *before* a CRQC exists: at admission or pairing time, or by deriving the id from both keys.
- Fix:
  - add `mldsa65_vk` to `AdmitHello`, inside the signed bytes and signed with both keys;
  - add it to `RegisteredNode`, `workload-peers.json` and `mesh.json`;
  - pin it on first admission or pairing (TOFU, alongside the Ed25519 key);
  - treat a later change as a rotation event (F6);
  - define a hybrid node id `SHA-256(ed_pk || mldsa_vk)` at 32 bytes for new identities (see F14).

**F4. `weaver update` release trust root is Ed25519 only.**
- `WEFTOS_RELEASE_PUBKEY_HEX` is compiled in (`update_signature.rs:38`) and verified with `Verifier::verify` over `weftos-release-v1\n || weftos-release.json`.
- CI signs with `openssl pkeyutl` Ed25519 (`scripts/release/sign-release.sh:86`, `release.yml:397-405`).
- A CRQC derives the seed from the published key and signs a malicious update that every deployed `weaver` accepts. The only runtime defence is the operator revocation list, which then blocks all updates.
- The dual-signed ADR-126 manifest (`weftos-release/src/manifest.rs:177-201`, which requires `is_post_quantum()`) is not on the `weaver update` path (`update_release.rs:40` uses `update_signature`).
- Deployed binaries cannot be fixed after the fact, so a verifier that pins *both* keys has to ship years ahead. That makes this the most time-sensitive forge-later item.
- Fix:
  - add an ML-DSA-65 release key (seed in the protected environment next to `WEAVELOGIC_RELEASE_KEY`);
  - sign `weftos-release.json` with `DualSignature` (`weftos-release-v2` domain);
  - pin both public keys in the binary;
  - require `is_post_quantum()` once the release that ships the pin is out, with a cutover rule so that a v2-capable binary refuses an Ed25519-only release.

**F5. Cog repository key (COG-008).**
- `cog-repo` (git dep at `Cargo.toml:465`, rev `643b89f`) pins `WEAVELOGIC_PUBKEY_HEX`. `cog-sources/src/install.rs:235` verifies Ed25519 only, with provenance `trust: "ed25519-signed"`.
- The risk is the same as F4, for installable code.
- The fix lands in the public `weftos-cogs` repo and then as a pin bump here.

**F6. Rotation is the escape hatch, and it is classical.**
- `key_rotation.rs` (WEFT-107) and `user_key_rotation.rs` (ADR-103 A13) are "dual-signed" with the old and the new **Ed25519** keys.
- Under a CRQC, an attacker who holds only the old public key forges the handover to their own key. `UserKeyHistory::accepts` also takes a retired key "for material dated at or before its rotation point", so a CRQC can backdate material under a retired key it has derived.
- Fix: a one-time PQ-cutover rotation record per identity, signed by both the Ed25519 key and the new ML-DSA key and chained, after which an Ed25519-only rotation for that identity is a `Downgrade`. Reuse the checkpoint cutover pattern in `chain_pq.rs:19-31`.

**F7. Long-lived signed records (bulk migration).**
- All of these use classical `verify_strict` with no PQ half:
  - licence envelopes (`SignedEnvelope`, `weft-licence-wire/src/lib.rs:197-254`);
  - checkout grants (`grant.rs:135`);
  - MeshId records;
  - `CrossMeshGrant` (`store_account.rs:215`, `sig: [u8; 64]`);
  - parent governance policy (`governance_push.rs`, `parent_policy.rs:174`);
  - revocation notices (`mesh_swarm_revoke.rs`);
  - capability claims (`capability_claim.rs`);
  - project certificates and anchors (`clawft-types/src/project/cert.rs:231,335`, `anchor_record.rs`);
  - nested boot contracts (`nested_boot.rs:69`).
- Licences and MeshIds are long-lived. Grants and claims are short-lived, but the *keys* behind them are not, so they inherit F1.
- Fix: once F1 gives every signer an ML-DSA key, move each record kind to `DualSignature` under its own FIPS 204 context, and require `is_post_quantum()` for signers past their cutover. This is one card per surface family, not per file.

**F8. `Verdict::is_valid()` is a downgrade footgun.**
- `DualSignature::verify` (`dual.rs:165-196`) returns `Valid(Absent)` when `ml_dsa65` is `None`, and `Valid(NotChecked)` when no VK is passed.
- `suite` comes from serde with `#[serde(default)]` = legacy (`dual.rs:89-93`) and is not covered by either signature, so flipping it to legacy yields `Valid(LegacyPlaceholder)`.
- A CRQC attacker therefore only has to produce an Ed25519 signature and drop the PQ half.
- Checkpoints are safe because the suite tag sits inside the Ed25519-signed CBOR and the cutover rule applies (`chain_pq.rs:226-262`). The release manifest is safe because it requires `is_post_quantum()` (`manifest.rs:201`). Every future consumer, ADR-063 E2/E5 first, has to remember to do the same.
- Fix:
  - add `DualSignature::verify_pq_required(...) -> Result<(), RejectReason>`, which refuses Absent, NotChecked and LegacyPlaceholder;
  - include the suite tag in the signed message for v2 (`ctx || suite || msg`) so it cannot be swapped;
  - mark `is_valid()` as "classical only" in rustdoc.

### Integrity and "built but not wired"

**F9. Checkpoint signatures are written but never verified on daemon load.**
- `load_from_rvf` (`chain.rs:2574-2600`) sets `has_signature` and `has_dual_signature` from `decode_signature_footer(...).is_ok()` and passes the presence flag to `check_cutover`. It never calls `verify_segment` or `ml_key.verify`.
- `verify_rvf_dual_signature` (`chain.rs:2978`) has no non-test caller. The boot path (`boot.rs:1134`) calls `load_from_rvf` only.
- So any writer of `chain.rvf` can add events with junk footers, and `verify_integrity` passes because SHAKE-256 links can be recomputed. The next save then re-signs the forged history with both real keys, laundering it.
- The project kernel does verify (`clawft-wasm/src/project_kernel/storage.rs:118-127`); the daemon does not.
- Fix: in boot, after loading, call `verify_rvf_dual_signature(path, ed_vk, ml_vk)` with the node's own keys, and refuse to boot unless it is `Valid(Verified)` past the cutover. The JSON fallback rule stays as it is.

**F10. `dual_sign` is unused.** `ChainManager::dual_sign` (`chain.rs:3019`) and `verify_dual_signature` (`:3042`) have only test callers. Chain *events* carry no signature, so ADR-028's per-event dual signing is not built. Replicated events are hash-linked only, and `append_signed` checks no signature (`chain.rs:1897`; card `464631e6`). This is folded into the F1/F7 cards and gets no separate card.

### Hashing

- **F11, 64-bit fingerprints (P2).**
  - `key_id` = `"ed25519:" + sha256_hex(pk)[..16]` (`weft-licence-wire/src/lib.rs:276-279`). The operator confirms a Seed's grant key by this fingerprint at `workload.node.bind` (`licence_rpc.rs:162-180`). The pairing "fingerprint" is likewise 16 hex (`mesh_pair.rs:6-11`), and so is the cog signer key id (`cog-sources/src/install.rs:107`).
  - Second-preimage resistance is what matters here: an attacker needs a key whose fingerprint equals the victim's. That costs 2^64 classically, which is already within reach of large GPU budgets, and Grover in principle brings it to about 2^32 sequential steps.
  - Where the full key is also compared (`verify_grant_signature` at `grant.rs:139`, `cert_check` in `clawft-wasm/.../identity.rs:39-45`, `nested_boot.rs:62-69`), the short id is only a label and not a gap. The gap is wherever a *human* confirms identity by these 16 hex digits.
  - Fix: show and compare at least 32 bytes (or a 256-bit word or emoji encoding). Keep the 16-hex form for display only.
- **F14, 128-bit node ids (P3).**
  - `SHA-256(pk)[..16]`. Wherever an id is checked, `AdmitHello::verify` (`mesh_admit.rs:248`) recomputes it from the presented key.
  - A second preimage costs 2^128 classically and about 2^64 with Grover, which is acceptable today.
  - Collisions (2^64 birthday) only let an attacker collide two of their *own* keys.
  - The hybrid identity in F1 changes the id input anyway, so widen to 32 bytes then.
- **`n-<blake3(pk)[0..3]>` (24 bits).** Named in ADR-063 §Neutral (line 206) from JOURNALED-NODE-ESP32. No code uses it: `weftos-store/src/name.rs:101` uses the full node id, and `required_path_prefix` is `substrate/{node_id}/` (`node_registry.rs:345`). If E4's compact edge form ever uses it as an author id, a second preimage takes 2^24 work on a laptop. E4 must key the registry by the full 32-hex node id.

### Edge firmware

- Edge-pad (std, `clawft-edge-pad-idf/src/mesh.rs:98-123`) signs with an Ed25519 leaf key (`LEAF_SEED` provisioned at build time). It verifies a parent-signed leaf certificate and journals signed publishes in NVS.
- The no_std `clawft-edge-pad` keeps an unsigned path behind the `legacy-unsigned-mesh-bringup` feature (`main.rs:25-29,413-461`). It is off by default; keep it out of release builds.
- Neither firmware has ML-DSA or ML-KEM.
- **Plausibility of ML-DSA on an ESP32-S3 (evidence, not our code):**
  - [NeuraiProject/mldsa-esp32](https://github.com/NeuraiProject/mldsa-esp32), built on mldsa-native, measured on an ESP32-S3 and supporting ML-DSA-44/65/87: keygen and verify about 11–33 ms, sign about 70–170 ms on average with a long rejection-sampling tail, 9–22 KB of heap, about 3 KB of stack.
  - [esp32-pqc-bench](https://github.com/ankushachwani/esp32-pqc-bench) (PQClean reference, ESP32): ML-DSA-65 sign 93 ± 52 ms, verify 38 ms, **78 KiB of stack**, because PQClean keeps the whole matrix on the stack.
  - [arXiv 2603.19340](https://arxiv.org/pdf/2603.19340) (RP2040 Cortex-M0+) gives similar orders of magnitude.
  - Conclusion: one ML-DSA-65 signature per session or epoch is plausible on an S3 with PSRAM; one per `pcm_chunk` is not, which matches ADR-063. The footprint of the RustCrypto `ml-dsa` 0.1 crate under no_std esp-hal on Xtensa is **unknown**; it needs a measurement spike. ML-KEM-768 is much cheaper than ML-DSA signing and is the better primitive for the edge.

## ADR-063 E1–E5: what they cover and where they leave gaps

Covered, so not carded here:
- daemon-authored envelopes are dual-signed, local and cross-node (amendment 5);
- cross-node acceptance requires a verified PQ half (amendment 4);
- registry-resolved keys (amendment 2);
- replay protection (amendment 3).

Gaps:

1. **E5 has no trusted ML-DSA key to verify against** (F1). Amendment 2 resolves `author` through the node registry, and `RegisteredNode` holds Ed25519 only. E5 should not be marked done until `pq-identity-binding` lands, or E5 must absorb it. This is the one thing that **should change E1–E5 sequencing**.
2. **E2/E5 must use a PQ-required verify API** (F8), not `is_valid()`, and must bind the suite into the signed bytes. Put this in the E1 crate API so callers cannot get it wrong.
3. **The per-author "may be Ed25519-only" flag is itself trust-critical.** Amendment 5 admits Ed25519-only envelopes from a "registered constrained edge identity". That flag has to be set only by an authenticated, PQ-bound registration (admission or pairing). Otherwise a CRQC attacker registers or claims an edge identity to get the classical path.
4. **Re-sealing launders edge forgeries** (F13). A daemon re-sealing a CRQC-forged edge publish produces a valid PQ envelope. The staged edge card proposes per-session ML-DSA or ML-KEM on the leaf.
5. **E4 author ids** must be the full 32-hex node id, never `n-<6 hex>`.
6. Nothing in E1–E5 encrypts. Envelopes protect integrity only, so substrate confidentiality across nodes still depends on F2.

## Not a gap

- **At-rest encryption is symmetric only.**
  - `weftos-vault`: XChaCha20-Poly1305 with 256-bit keys, Argon2id and HKDF-SHA256 (`seal.rs:5-6`, `passcode_kdf.rs:3`, `hkdf_keys.rs:3`, `wrap.rs:11-35`).
  - `secret_seal.rs`: XChaCha20-Poly1305, in-process key.
  - No public-key wrapping exists anywhere (only `mesh_noise.rs` mentions X25519), so nothing at rest falls to Shor. Grover leaves 256-bit keys at about 128-bit strength.
  - The recovery code's `SHA-256(key)[0..2]` (`recovery.rs:1-2`) is a typo checksum, not a security identifier.
- **Chain hash links** are SHAKE-256 at 32 bytes; **MeshId** is a full SHA-256 at 32 bytes (`weft-licence-wire/src/lib.rs:164-175`; the `Debug` impl truncates to 12 hex for display only). The **artifact and blob hashes** are BLAKE3 at 32 bytes (`licence/relay.rs:432`, `workload_runtime/seed_ops.rs:115`, `weftos-cogbus/src/blob.rs:357`). All of these are fine against Grover.
- **ADR-126 release-store manifest**: a dual signature with `is_post_quantum()` required (`weftos-release/src/manifest.rs:177-201`). This is correct, and it is the pattern to copy.
- **RVF checkpoint suite and cutover**: the suite tag sits inside the Ed25519-signed bytes, and the cutover rule plus the node cutover record refuse downgrades (`chain_pq.rs:19-31,121-144,226-262`). It is sound as a design; F9 is about the daemon not *calling* the verifier.
- **Short ids used as names, not as security identifiers**:
  - `cogbus_ingest.rs:64` (`i-<16 hex>`);
  - `nested_supervisor.rs:79,115` (directory names);
  - `container_cmd.rs:418` (image tag);
  - `glance_store.rs:225` (UUID slice).
  None of them grants anything. The truncated licence `token:` hash at `licence_checkout_rpc.rs:321` is a log label.
- **`AdmitHello` replay/MITM**: it is bound to the Noise handshake hash and the Noise static (`mesh_admit.rs:150-176`), and session auth is short-lived. Its only PQ exposure is the long-term key (F1), not the per-session signature.
- **STS edge credentials and dashboard tokens**: short-lived or rotated (Low).

## Staged cards

The lead creates these. Each card names its source, which is this file plus the cited lines.

### `pq-identity-binding`: bind an ML-DSA-65 key to every node, user and mesh identity (P1)

Every identity is Ed25519 only (F1). Add an ML-DSA-65 verifying key to `AdmitHello` (signed by both keys), `RegisteredNode`, `workload-peers.json`, `mesh.json` and project/user certs. Pin it at first admission or pairing, alongside the Ed25519 key. Define the hybrid node id `SHA-256(ed_pk || mldsa_vk)` at 32 bytes for new identities, keep the old ids readable, and write the change up as an identity ADR (the one ADR-063 defers).

Acceptance criteria:
- a peer's ML-DSA VK is available from the registry for every admitted daemon;
- a changed VK without a rotation record is refused;
- tests cover the pin, a mismatch and an upgrade from an Ed25519-only peer.

Done when ADR-063 E5 can resolve a trusted ML-DSA key for a remote daemon in an e2e test.

### `pq-identity-rotation-cutover`: a PQ cutover rule for node and user key rotation (P1)

Rotation is Ed25519→Ed25519 (`key_rotation.rs`, `user_key_rotation.rs`), so a CRQC can forge a handover (F6). Add a one-time cutover rotation record per identity, signed by Ed25519 and ML-DSA and chained. After it, an Ed25519-only rotation or record for that identity is `RejectReason::Downgrade`, and `UserKeyHistory::accepts` stops taking retired-key material dated after the cutover unless it is dual-signed.

Acceptance criteria:
- tests for an Ed25519-only rotation after cutover (refused), a dual rotation (accepted) and backdated retired-key material (refused).

Done when it is merged with tests and the ADR-103 A13 text is amended.

### `pq-mesh-hybrid-kem`: real ML-KEM-768 hybrid on the Noise mesh channel (P1)

Noise XX is X25519 only, and `KemUpgradeProtocol::execute` (`mesh_noise.rs:516-534`) is a simulation that reports `pq_active: true` (F2).

Work:
- delete the simulation;
- after the handshake, run ML-KEM-768 bound to the handshake hash;
- re-key both directions with `HKDF(handshake_hash, noise_export || ss)` before any application frame;
- advertise `kem_supported: true`, with no classical fallback when both sides support KEM.

This needs owner diff-gate approval for `ml-kem`. It depends on `464631e6` (Noise on by default).

Acceptance criteria:
- a wire test shows traffic keys change with the KEM secret;
- a peer that drops KEM after advertising it is refused;
- there is a KAT for the combiner.

Done when the mesh e2e runs PQ-hybrid between two daemons.

### `pq-tls-mlkem-provider`: offer X25519MLKEM768 on all outbound TLS (P1)

rustls 0.23.46 is built on `ring` (`Cargo.toml:379`, `Cargo.lock:8425-8437`), so reqwest, tungstenite, lettre/irc and quinn never offer a PQ group (F3).

Work:
- switch the process-wide provider to aws-lc-rs with the hybrid group preferred (confirm against the rustls 0.23.46 docs);
- replace the `ring::default_provider()` calls (`mesh_quic.rs:38,49`);
- verify the cross-builds: musl, armv7 for cog0, aarch64, Windows.

Needs owner diff-gate approval (C dependency with a build script).

Acceptance criteria:
- a test handshake against a PQ-capable endpoint negotiates X25519MLKEM768 (log the negotiated group);
- all release targets build.

Done when the release build ships with the PQ group.

### `pq-release-dual-sign`: dual-sign `weaver update` releases and pin both keys (P1)

`weaver update` trusts one pinned Ed25519 key (`update_signature.rs:38-47`, `sign-release.sh:86`) (F4).

Work:
- add an ML-DSA-65 release key to the protected environment;
- sign `weftos-release.json` with `DualSignature` under a v2 domain;
- pin both public keys;
- after the pinning release ships, refuse Ed25519-only releases.

Do not commit the seed; the owner holds it.

Acceptance criteria:
- update tests cover a v2-signed release (accepted), a release with the PQ half stripped (refused once past cutover) and a wrong ML-DSA key (refused).

Done when a tagged release is dual-signed and verified by the shipped `weaver`.

### `pq-cog-repo-dual-sign`: dual-sign COG-008 cog repository entries (P1)

`cog-repo` and `cog-sources` (repo `weftos-cogs`, pinned at `643b89f`) verify Ed25519 only against `WEAVELOGIC_PUBKEY_HEX` (F5). Add an ML-DSA-65 cog key, a dual signature on repository entries and both pins, then bump the `cog-repo` rev here.

Acceptance criteria:
- install refuses a stripped PQ half after the cutover;
- provenance reports `ed25519+ml-dsa-65`.

Done when a cog installs on a test node with a verified PQ signature.

### `pq-signed-records-migration`: move long-lived signed records to DualSignature (P2)

Depends on `pq-identity-binding` (F7). Migrate each record family to `DualSignature` with a per-kind FIPS 204 context, requiring PQ past the signer's cutover:
- licence `SignedEnvelope` and checkout grants;
- MeshId `mesh.json`;
- `CrossMeshGrant`;
- parent governance policy;
- revocation notices;
- capability claims;
- project certificates and anchors;
- nested boot contracts.

Old records stay readable and are flagged legacy.

Acceptance criteria:
- each family has accept, strip-PQ and wrong-PQ-key tests.

Done when no non-test `verify_strict` remains on these record types without a PQ path. Check with grep in CI.

### `pq-dualsig-require-api`: a PQ-required verify API and a suite bound into the signature (P2)

`DualSignature::verify` reports `Valid` for an absent, unchecked or legacy PQ half, and `suite` is unsigned (`dual.rs:89-93,165-196`) (F8).

Work:
- add `verify_pq_required() -> Result<(), RejectReason>`;
- for v2, sign `ctx || suite_tag || msg`;
- document `is_valid()` as classical-only.

ADR-063 E1/E2 must use the new API.

Acceptance criteria:
- tests show suite flip, stripped half and missing VK are all rejected by the new API.

Done when it is merged and E2 calls it.

### `pq-chain-verify-on-boot`: verify checkpoint signatures when the daemon loads `chain.rvf` (P2)

`load_from_rvf` checks only that footers are present (`chain.rs:2574-2600`), and `verify_rvf_dual_signature` has no production caller (F9). In boot (`boot.rs:1134`), verify with the node's own Ed25519 and ML-DSA keys. Past the cutover, refuse to boot unless the result is `Valid(Verified)`.

Acceptance criteria:
- a test with a tampered event plus junk footers is refused at boot;
- a legitimate file loads.

Done when it is merged with tests.

### `pq-fingerprint-width`: no 64-bit fingerprints for human key confirmation (P2)

`key_id` is 16 hex (`weft-licence-wire/src/lib.rs:276-279`) and is used as `grant_fingerprint` at bind (`licence_rpc.rs:162-180`) and as the pairing fingerprint (`mesh_pair.rs:6-11`). A second preimage costs 2^64 classically (F11). Confirm with at least 256 bits (full hex or a word encoding), and keep the short form for display.

Acceptance criteria:
- bind and pair refuse a 16-hex-only confirmation;
- operator docs are updated.

Done when it is merged with tests.

### `pq-leaf-link-encryption`: encrypt the ESP32 leaf link with ML-KEM-768 (P2)

ADR-103 leaf frames are signed but plaintext (F12). Encapsulate to the parent's ML-KEM key at session start and use XChaCha20-Poly1305 per frame. Start with a spike that measures ML-KEM-768 and the `ml-dsa` crate's stack and heap on the ESP32-S3 no_std (esp-hal) build, because published C numbers show 78 KiB of stack for PQClean ML-DSA-65.

Acceptance criteria:
- a captured leaf session shows no plaintext;
- the measured S3 footprint is recorded in `docs/`.

Done when the edge-pad runs an encrypted session on hardware.

### `pq-edge-publish-attestation`: close the classical edge hop that ADR-063 re-sealing inherits (P3)

ADR-063 amendment 5 leaves edge publishes Ed25519 only, and re-sealing launders a CRQC-forged edge publish (F13). Design a per-session or per-epoch ML-DSA-65 attestation from the leaf (one signature per boot, about 100 ms measured on the S3), with per-publish MAC under a key agreed by ML-KEM. Make the registry's "edge may be Ed25519-only" flag settable only through PQ-bound registration.

Acceptance criteria:
- the design records in the identity ADR;
- a spike measurement exists.

Done when the ADR is accepted.

### `pq-external-deps-register`: register the classical external dependencies and watch them (P3)

List and track:
- tailnet WireGuard (Curve25519; the mesh hub rides it, so it is the only encryption when Noise is off);
- GitHub Sigstore build provenance (`release.yml:224`, ECDSA P-256);
- the Vercel dashboard TLS endpoint;
- GitHub and crates.io fetches.

Record each vendor's PQ status and a re-check date. For the tailnet, evaluate the WireGuard PSK or Rosenpass for the hub links.

Done when the register exists in `docs/security/` with an owner and a re-check date.

Not carded separately:
- F10 is covered by `pq-signed-records-migration` and `464631e6`;
- F14 is covered by `pq-identity-binding`;
- F16 (Noise static key = Ed25519 seed reused as X25519) is classical hygiene. Generate a separate Noise key in `pq-mesh-hybrid-kem`.
