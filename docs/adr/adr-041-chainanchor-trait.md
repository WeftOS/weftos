# ADR-041: Chain-Agnostic Blockchain Anchoring via ChainAnchor Trait

**Date**: 2026-04-03
**Status**: Accepted — partially implemented
**Updated**: 2026-12-04. Status audited against the code; see "Implementation status (2026-12-04)" below.
**Deciders**: K2 Symposium (D12), K-phases K4 scope (C7)

## Context

WeftOS maintains a tamper-evident ExoChain audit trail with hash-linked, Ed25519-signed events. For external auditability -- proving to a third party that a chain existed at a certain time without trusting the WeftOS operator -- the chain's head hash needs to be anchored in an external, independently verifiable ledger (a public blockchain, a timestamping service, or a consortium chain).

The K2 Symposium (Q12) debated whether to commit to a specific blockchain (Ethereum, Solana) or to define an abstraction. The panel observed that blockchain ecosystems change rapidly: gas costs fluctuate, new L2s emerge, and different deployments have different regulatory requirements. Committing to a single chain would limit deployment flexibility.

The design follows the same trait-first pattern used throughout WeftOS (e.g., `MeshTransport`, `DiscoveryBackend`, `EncryptedChannel`): define the trait surface now, implement the simplest binding first to prove the interface, then let users choose their backend.

## Decision

Define a `ChainAnchor` trait with three async methods:

```rust
pub trait ChainAnchor: Send + Sync {
    fn anchor(&self, hash: &[u8; 32], metadata: &AnchorMeta)
        -> Result<AnchorReceipt, AnchorError>;
    fn verify(&self, receipt: &AnchorReceipt)
        -> Result<AnchorStatus, AnchorError>;
    fn status(&self, receipt: &AnchorReceipt)
        -> Result<AnchorStatus, AnchorError>;
}
```

The first implementation is either a local mock (for testing) or OpenTimestamps (for a real but low-cost anchoring backend). Ethereum, Solana, and consortium chain backends implement the same trait later. `AnchorReceipt` is an opaque proof blob that the anchoring backend can verify. `AnchorMeta` carries optional metadata (chain_id, event_count, timestamp range) for the anchor.

The trait is chain-agnostic by design: the WeftOS kernel never references a specific blockchain. Backend selection is a deployment configuration choice.

## Consequences

### Positive
- Users can choose their anchoring backend without kernel changes
- The trait shape is minimal (3 methods), reducing the implementation burden for new backends
- OpenTimestamps as the first backend avoids gas costs and blockchain dependencies during development
- The `anchor(hash, metadata)` signature accepts any 32-byte hash, making it agnostic to the hash algorithm (SHAKE-256 today, BLAKE3 after K6 migration)
- Multiple backends can be active simultaneously (e.g., anchor to both Ethereum and OpenTimestamps for defense in depth)

### Negative
- The trait shape is a contract that all future backends must satisfy; changing it after multiple implementations exist is costly
- `AnchorReceipt` must be serializable and storable as a chain event, adding storage overhead
- The `verify()` method may require network access to the external chain, introducing latency and availability dependencies
- OpenTimestamps verification requires access to the Bitcoin blockchain (or a calendar server), which may not be available in air-gapped deployments

### Neutral
- The trait is K4 scope and not yet implemented in the codebase; this ADR documents the accepted design that will guide implementation
- The `status()` method (separate from `verify()`) allows checking anchoring progress for backends with confirmation delays (e.g., Bitcoin block confirmations)

## Implementation status (2026-12-04)

- The trait is implemented, contrary to the Neutral note above. `ChainAnchor` (`crates/clawft-kernel/src/chain.rs:3134`) is a synchronous trait: `anchor(hash)`, `verify(receipt) -> bool` and `backend_name()`. It has no `status()` and no `AnchorMeta`.
- Backends: `MockAnchor` (`chain.rs:3146`), `FileLedgerAnchor` and `ExternalLedgerAnchor` (`crates/clawft-kernel/src/chain_anchor.rs:231`, `:348`; `48e34b5f5`, WEFT-137), and `ParentAnchor`, which anchors a project kernel's chain to the user daemon (`chain_anchor_parent.rs:453`; `3852846fe`, ADR-103 A7).
- `AnchoringController` applies the frequency policy from `kernel.chain.external_anchor` (`ChainExternalAnchorConfig`, `crates/clawft-types/src/config/kernel.rs:1317`). The default backend is `none`.
- No public-ledger backend exists. `ExternalLedgerAnchor` writes an intent log; its network submission is deferred, and there is no OpenTimestamps, Ethereum or other chain backend.
