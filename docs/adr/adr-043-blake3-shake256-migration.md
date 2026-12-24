# ADR-043: BLAKE3 Forward, SHAKE-256 Present (Hash Migration Plan)

**Date**: 2026-04-03
**Status**: Accepted — partially implemented
**Updated**: 2026-12-24. `exo-dag` encodings changed; see "Implementation status (2026-12-24)" below.
2026-12-04: status audited against the code.
**Deciders**: ECC Symposium (D6, Q1 Resolution)

## Context

The WeftOS codebase uses two hash algorithms in different subsystems:

**SHAKE-256** (via `rvf-crypto`): Used by ExoChain (`chain.rs`), Resource Tree (`tree_manager.rs`), and node identity (`cluster.rs` -- `node_id()` computes `hex(SHAKE-256(pubkey)[0..16])`). Introduced as Decision 17 in K0 when the original `sha2::Sha256` was found to have a vulnerability (payload was not included in `compute_event_hash()`, allowing payload swaps). Decision 19 then unified Resource Tree to SHAKE-256 to maintain a "single-hash-family invariant."

**BLAKE3**: The original SPARC architecture documents specify BLAKE3 throughout via `exo-core`: content-addressed filesystem (doc 08), ResourceId as `Blake3Hash` (doc 13), Merkle roots via `Blake3Hasher` (doc 13), ExoChain substrate (doc 13), and DIDs as `blake3(pubkey)` (doc 08). The `exo-core` crate (BLAKE3 + HLC + domain separators) is scheduled for K6.1. BLAKE3 is already a workspace dependency used by the ECC cognitive substrate.

The ECC Symposium Q1 investigation confirmed that SHAKE-256 was a pragmatic K0 choice, not an architectural commitment. The gap analysis (`ruvector-gap-analysis.md`) explicitly documents the migration path: "K0 uses SHA-256 ChainManager with custom ChainEvent structs, not exochain's BLAKE3 + HLC + DAG. Migration path to `exo-dag::DagStore` exists for K6."

## Decision

New ECC code (CrossRefs via `crossref.rs`, `UniversalNodeId`, `CausalGraph`, `ImpulseQueue`) uses BLAKE3, aligning with the intended architecture in `exo-core`. Existing ExoChain and Resource Tree keep SHAKE-256 until the K6 migration brings everything to BLAKE3 via `exo-core`.

The single-hash-family invariant is maintained within each subsystem:
- ECC subsystem (K3c+): BLAKE3 exclusively
- ExoChain subsystem (K0-K5): SHAKE-256 exclusively
- Resource Tree subsystem (K0-K5): SHAKE-256 exclusively

Cross-references between ECC structures (BLAKE3 `UniversalNodeId`) and ExoChain events (SHAKE-256 hashes) carry both hash representations at the boundary, with the `StructureTag` enum (ExoChain=0x01, ResourceTree=0x02, CausalGraph=0x03, HnswIndex=0x04) disambiguating which hash family applies.

The K6 migration is the hard dependency for hash unification. It will replace the SHAKE-256 ChainManager with `exo-dag::DagStore` (BLAKE3 + HLC) and migrate Resource Tree hashes. This is a one-way migration requiring chain re-hashing.

## Consequences

### Positive
- New ECC code aligns with the target architecture from day one, avoiding a second migration
- BLAKE3 is faster than SHAKE-256 on all target platforms (especially significant for the cognitive tick budget)
- The single-hash-family invariant within each subsystem prevents mixed-hash confusion during development
- The `StructureTag` discriminant provides a clean mechanism for handling cross-subsystem references during the coexistence period

### Negative
- Two hash algorithms coexist in the codebase until K6, increasing cognitive load for developers
- Cross-references between ECC (BLAKE3) and ExoChain (SHAKE-256) must carry dual hashes at the boundary, adding storage overhead
- The K6 migration is a hard dependency: hash unification cannot happen incrementally, it requires a coordinated cutover
- Chain re-hashing during K6 migration breaks all existing `AnchorReceipt` references (ADR-041) that reference SHAKE-256 hashes

### Neutral
- Both `blake3` and `sha3` (SHAKE-256 via rvf-crypto) remain workspace dependencies until K6 completes
- The migration path is explicitly documented in planning artifacts, reducing the risk of it being forgotten or deprioritized
- The coexistence period is bounded: K6 is a defined milestone, not an indefinite deferral

## Implementation status (WEFT-619 / 2026-07-31)

In-tree K6 substrate stubs land as workspace crates (not third-party vendored
source — FSL/license clearance for external exo-* remains a separate check):

| Crate | Contract |
|-------|----------|
| `crates/exo-core` | `Blake3Hash`, domain-separated `blake3_hash*`, `Hlc` / `HybridLogicalClock`, `EventId` |
| `crates/exo-dag` | In-memory `DagStore` (append-only, multi-parent), `MerkleMountainRange`, `SparseMerkleTree`, `load_checkpoint` — **no postgres** |

`ChainManager` remains SHAKE-256 until the coordinated K6 cutover re-hashes the
chain. The stubs map the SPARC / ADR-043 API surface so ResourceTree and mesh
sync can depend on them incrementally.

## Implementation status (2026-12-04)

- Coexistence is implemented. ECC cross-references hash with BLAKE3 (`crates/clawft-kernel/src/crossref.rs:78`) under `StructureTag` (`crossref.rs:21`). ExoChain (`chain.rs:376`) and the resource tree (`crates/exo-resource-tree/src/tree.rs:12`) stay on SHAKE-256.
- The K6 unification has not happened. `exo-dag` (`DagStore`) is a workspace crate, but no kernel code uses it, and the chain has not been re-hashed.
- The Context's claim that node ids use SHAKE-256 is out of date: node ids use SHA-256 (ADR-103 D11, `crates/clawft-kernel/src/node_id.rs:18`).

## Implementation status (2026-12-24)

The `exo-dag` commitments are modelled in `formal/WeftGov/Merkle.lean`. The model found three claims the
code accepted and should not have, now fixed (`K6_CHAIN_SEAM_VERSION` 2):

- Mountain-range leaves are hashed as `blake3(0x00 || leaf)`; interior nodes stay `blake3(0x01 || l || r)`.
- `DagEvent` canonical bytes length-prefix `source`, `kind` and `payload` (`u64`, big-endian), after the
  clock stamp and before the fixed-width parent ids.
- `SparseMerkleTree::verify` refuses a proof whose siblings repeat the claimed key.

A K6 cutover that re-hashes the chain must start from these encodings. Limits of the proofs are in
`formal/SPEC-GAPS.md`, section "Merkle model".
