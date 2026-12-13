# ADR-024: Noise Protocol (snow) for All Inter-Node Encryption

**Date**: 2026-04-03
**Status**: Accepted — partially implemented
**Updated**: 2026-12-13. The ML-KEM-768 stand-in is removed and a real hybrid suite replaces it (`Noise_XXpsk3_25519_ChaChaPoly_SHA256` + ML-KEM-768 psk), off by default behind `kernel.mesh.noise_pq`; see "Amendment: hybrid post-quantum suite (2026-12-13)". 2026-12-07: Noise on by default with an explicit plaintext opt-out; see "Implementation status (2026-12-07, card 464631e6)". Earlier: 2026-12-04, status audited against the code; see "Implementation status (2026-12-04)" below.
**Deciders**: K5 Symposium Security Panel (D3), Mesh Architecture Panel (M3)
**Depends-On**: ADR-025 (Ed25519 Node Identity)

## Context

WeftOS K6 introduces a transport-agnostic encrypted mesh network connecting Cloud, Edge, Browser, WASI, and Embedded nodes. The encryption layer must work identically over every transport (QUIC, WebSocket, WebRTC, BLE, LoRa) without depending on transport-native encryption (e.g., TLS). The options evaluated were TLS 1.3, DTLS, and the Noise Protocol Framework. TLS requires X.509 certificates, a PKI or CA, and certificate revocation lists -- infrastructure WeftOS deliberately avoids because the trust root is `governance.genesis`, not a certificate hierarchy. DTLS has the same PKI dependency. The Noise Protocol Framework provides authenticated key exchange with forward secrecy, mutual authentication, and no certificates.

## Decision

All inter-node traffic uses the Noise Protocol via the `snow 0.9` crate. Two handshake patterns are employed:

- **XX pattern** for first contact between nodes that have never communicated. Both sides transmit their static (Ed25519-derived Curve25519) public keys during the handshake. This provides mutual authentication, forward secrecy, and identity hiding (static keys are encrypted after the first message). Cost: 1.5 RTT.

- **IK pattern** for reconnection to known peers whose static public key was cached from a previous XX handshake or obtained via DHT lookup. The initiator encrypts to the responder's known key in the first message. Cost: 1 RTT.

The Noise parameter strings are:

```rust
// First contact (XX)
"Noise_XX_25519_ChaChaPoly_BLAKE2b"

// Known peer reconnection (IK)
"Noise_IK_25519_ChaChaPoly_BLAKE2b"
```

| Component | Choice | Rationale |
|-----------|--------|-----------|
| DH | X25519 (via `x25519-dalek 2.0`) | Fast, small keys (32 bytes), widely audited |
| Cipher | ChaChaPoly | AEAD, constant-time, no AES-NI dependency (critical for ARM/WASI) |
| Hash | BLAKE2b | Fast, 256-bit security, aligns with BLAKE3 migration path (ADR-043) |

The Noise layer wraps the raw `MeshStream` returned by any `MeshTransport` implementation. After the handshake completes, all subsequent bytes on the stream are authenticated and encrypted. The `mesh_noise.rs` module in `clawft-kernel` implements the handshake state machine and encrypted framing.

Browser nodes run WASM-compiled `snow` for Noise handshakes over WebSocket, since browsers cannot use transport-native QUIC encryption directly.

## Consequences

### Positive
- Transport-agnostic encryption: every transport adapter (QUIC, WebSocket, WebRTC, BLE) uses the identical Noise-based encryption layer, eliminating per-transport security audits
- No PKI, no X.509 certificates, no CRL infrastructure to operate
- Forward secrecy via ephemeral keys: compromising a node's long-term key does not expose past sessions
- Mutual authentication: both parties prove identity during the handshake, preventing MITM without a CA
- IK pattern provides 1-RTT reconnection for known peers, reducing latency for steady-state mesh traffic
- Proven in production: `snow` is the same library used by WireGuard and libp2p

### Negative
- Browser nodes cannot use native browser TLS; they must run WASM-compiled `snow` over WebSocket, adding ~100KB to the WASM bundle
- No integration with enterprise PKI or certificate-based infrastructure (intentional, but limits deployment in environments that mandate X.509)
- First-contact (XX) handshake is vulnerable to MITM if the attacker controls the discovery layer; mitigated by verifying `genesis_hash` in the WeftOS handshake layer above Noise
- Noise nonce-based encryption requires tracking message counters per session; counter reset requires a new handshake

### Neutral
- ChaChaPoly removes any dependency on AES-NI hardware, making performance consistent across x86, ARM, and WASM targets
- BLAKE2b as the Noise hash function is distinct from the SHAKE-256 used by ExoChain (coexistence documented in ADR-043)
- The hybrid ML-KEM-768 post-quantum key exchange runs inside the Noise handshake as the psk of an XXpsk3 suite (amended 2026-12-13; the K6.4b plan of a separate step inside the encrypted channel was never built for real)

## Implementation status (2026-12-04)

- Real Noise via `snow` 0.10 landed in `e11a42227` (2026-04-17): `NoiseChannel::initiate` / `respond` in `crates/clawft-kernel/src/mesh_noise.rs`, used by the mesh listener and seed dialer (`mesh_serve.rs:476`, `mesh_serve.rs:998`), `workload_ctl/transport.rs` and `cog_ingest/owner.rs`.
- The pattern string is `Noise_XX_25519_ChaChaPoly_SHA256` (`mesh_noise.rs:139`), not the `BLAKE2b` variant in the Decision. IK is never performed: `NoisePattern::IK` exists, but the handshake always builds XX and boot always selects XX (`boot.rs:736`).
- Noise is off by default (`kernel.mesh.noise`, default `false`, `crates/clawft-types/src/config/kernel.rs:959`). Without it, peers get a plaintext `PassthroughChannel`. `admission = "enforce"` refuses plaintext peers.
- The Noise static key is random per boot, or read from `noise_key_path`. It is not derived from the node's Ed25519 identity. Identity is bound by the signed `AdmitHello` over the handshake hash instead (`mesh_admit.rs`, P3-K1).
- The hybrid ML-KEM-768 upgrade is a stub (`mesh_noise.rs:516-520`). No browser or WASM Noise path exists.

## Implementation status (2026-12-07, card 464631e6)

Branch `w2/sec-transport`, not yet merged to `target-0.8.5`. Status stays "Accepted — partially implemented".

- Noise is on by default: `kernel.mesh.noise` and the mesh service's `noise` default to `true`
  (`crates/clawft-types/src/config/kernel.rs`, `crates/clawft-mesh-service/src/config.rs`).
- A plaintext mesh is an explicit opt-out: `noise = false` boots only with
  `allow_plaintext = true` (`MeshConfig::transport_security`); `noise = false` alone fails boot.
  The opt-out logs a `PLAINTEXT MESH` error at boot, adds a warn boot event, and shows in
  `kernel.status` (`mesh_security`, printed by `weaver kernel status`) and in the mesh service
  status and health bodies.
- Certified leaves (WLF1, `clawft-edge-pad-idf`) use the separate signed leaf listener and are
  unaffected. Plaintext peers of the main port (older nodes, the no_std `clawft-edge-pad` spike)
  need the opt-out.
- Unchanged and still open: XX only (IK never runs), the Noise static key is per boot unless
  `noise_key_path` is set, the ML-KEM-768 upgrade is a stub. The side listeners of
  `workload_host_serve` and `cog_ingest_serve` keep their own `noise` flag, which already
  defaulted to on.

## Amendment: hybrid post-quantum suite (2026-12-13, cards 262cfa0c and 0901c6c3)

Branch `lane/hard-pq`, not yet merged. Status stays "Accepted — partially implemented".

**Removed.** `KemUpgradeProtocol::execute` derived its "ML-KEM-768" secret as
SHA-256 of a constant and the peer's public key, which anyone can compute. It had
no callers and never touched the Noise keys. It and `HybridKeyExchange` are gone;
`WeftHandshake.kem_supported` stays on the wire for older nodes, is always sent
`false`, and `negotiate_kem` never selects a KEM. A release-source test fails if
the stand-in comes back.

**Added: the hybrid suite** (`crates/clawft-kernel/src/mesh_pq.rs`,
`NoiseChannel::initiate`/`respond` in `mesh_noise.rs`):

```text
Noise_XXpsk3_25519_ChaChaPoly_SHA256
-> e,               payload "WPQ\x01" || ek    (fresh ML-KEM-768 key pair per handshake)
<- e, ee, s, es,    payload "WPQ\x01" || ct    (encrypted; ct = Encaps(ek))
-> s, se, psk       psk = HKDF-SHA256(salt = "weftos/mesh-noise/xxpsk3-mlkem768/v1",
                                      ikm = ss, info = SHA-256(ek) || SHA-256(ct))
```

- Noise mixes the psk into the chaining key (`MixKeyAndHash`), so the transport keys
  depend on X25519 *and* ML-KEM-768. A recorded session is safe unless both are
  broken. `ek` and `ct` are handshake payloads, so they are in the handshake hash
  that the signed `AdmitHello` covers, and they are bound into the psk.
- This deviates from the card's sketch (`HKDF(handshake_hash, noise_export || ss)`
  after the handshake): `snow` exposes no exporter or chaining key, and re-keying
  from public values plus `ss` alone would drop the classical half. The psk route
  is Noise's own mechanism for mixing an external secret and needs no extra round
  trip.
- Crate: RustCrypto `ml-kem` `=0.3.8` (pure Rust, no build script, exact pin; the
  version Bot Link's `link-crypto` uses). Needs owner diff-gate rows.
- Tests (`mesh_pq_tests.rs`): two NIST ACVP ML-KEM-768 encapsulation vectors; a
  known answer for the psk combiner computed independently (Python `hmac`); psk
  binds `ss`, `ek` and `ct`; with every X25519 key fixed, a different ML-KEM
  secret changes the first transport ciphertext, using the same `responder_psk` /
  `initiator_psk` helpers `NoiseChannel::{respond,initiate}` call (so a change to
  the production psk path changes that test too); a wrong psk fails message three;
  hybrid-to-hybrid and hybrid-to-classical-policy sessions over TCP report
  `is_post_quantum()`; `required` refuses a classical dial; a hybrid dial answered
  by an old classical responder (or an attacker who strips the offer) fails at
  message two instead of falling back.

**Policy and cutover** (`kernel.mesh.noise_pq`, `MeshNoisePq`):

| Mode | Dials with | Answers |
|---|---|---|
| `classical` (default) | XX | XX and hybrid |
| `hybrid` | hybrid, never retried as XX | XX and hybrid |
| `required` | hybrid | hybrid only |

1. Ship this build with the default everywhere: every node now answers the hybrid
   suite, and nothing changes on the wire.
2. When every node of a mesh runs it, set `noise_pq = "hybrid"`.
3. Then `required`, so a classical dial (an attacker stripping the offer to force
   a classical session) is refused.

**Which listeners the policy reaches** (review fix, 2026-12-13). `noise_pq` is one
policy for every Noise listener and dialer of a node:

| Surface | Where the policy comes from | `required` also fails closed when |
|---|---|---|
| Main mesh listener and seed dials | `kernel.mesh.noise_pq` (`boot.rs`) | `noise = false` (`MeshConfig::transport_security` refuses it) |
| cog-store owner listener and its dials to remote owners | `kernel.mesh.noise_pq`, via `cog_ingest_serve::start_on_bus` | `store_owner.noise = false`, or a remote route with `noise: false` |
| workload-host listener and the placement connector | `kernel.mesh.noise_pq`, via `workload_place_rpc` | `noise: false` in `workload-host.json` |
| Machine mesh service listener and seed dials | `noise_pq` in `mesh.toml` | `noise = false` (config validation) |

The policy for the cog-store and workload-host surfaces is read from the kernel's
mesh config, so one setting covers a daemon. The mesh service is a separate process
with its own `mesh.toml`: set `noise_pq` there too. A listener that cannot take the
policy because it carries no Noise (`noise = false`) is a boot error under
`required`, never a silent plaintext listener. `mem://` links are in-process and
carry no network traffic.

**Not done yet.** No per-peer "post-quantum seen" pin (a responder in `hybrid`
mode still accepts a classical dial from a peer that used the hybrid suite
before); IK still never runs; the Noise static key is
still not separate from the boot key file. The mesh e2e between two daemons in
`hybrid` mode is not run yet.
