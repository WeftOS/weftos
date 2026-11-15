//! Seed-store client library: the pieces the WeftOS seed drive (ADR-131) shares with the seed store
//! (ADR-130). Content-addressed blob packs, the GCS object client with create-only and
//! generation compare-and-set writes, layered-tree manifests and heads, the verified join, and the
//! signer-pinning verifier (`sc::Ver`, ADR-131 policy A) with Ed25519 and Ed25519 + ML-DSA-65 dual signatures.
pub mod blobs;
#[cfg(unix)]
pub mod client;
pub mod common;
pub mod fsx;
pub mod gcs;
pub mod gcsflow;
pub mod head;
pub mod import;
pub mod metacache;
pub mod pq;
#[cfg(unix)]
pub mod ring;
pub mod s3;
pub mod sc;
