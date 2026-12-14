# weftos-seed-store

Client-side library for the WeftOS seed drive (ADR-131) and the GCS seed store (ADR-130).

- `gcs`: object client with create-only writes and generation compare-and-set.
- `gcsflow`: heads, manifests and the verified join of a layered tree.
- `blobs`, `ring`, `s3`: content-addressed blob packs and the local ring.
- `client`: copy-on-write file placement (APFS clone, reflink, or copy).
- `sc`: the signer-pinning verifier `Ver` (pinned fingerprint, head-state rollback protection) and manifest signing.
- `pq`: Ed25519 + ML-DSA-65 dual signatures through `weftos-pq-sign`.

Extracted from the internal seed-store mock; the integrator, server and test-scenario code is not part of this crate. Licence: MIT OR Apache-2.0.
