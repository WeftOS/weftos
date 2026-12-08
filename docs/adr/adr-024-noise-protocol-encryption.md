# ADR-024: Noise Protocol (snow) for All Inter-Node Encryption

**Date**: 2026-04-03
**Status**: Accepted — partially implemented
**Updated**: 2026-12-07. Noise on by default with an explicit plaintext opt-out; see "Implementation status (2026-12-07, card 464631e6)". Earlier: 2026-12-04, status audited against the code; see "Implementation status (2026-12-04)" below.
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
- The hybrid ML-KEM-768 post-quantum key exchange (K6.4b) runs inside the Noise-encrypted channel, not alongside it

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
