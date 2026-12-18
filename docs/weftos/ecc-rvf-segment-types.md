# ECC RVF segment types (WEFT-508)

**Status:** Step 2 (opt-in dual-write and prefer-read) landed for the causal-graph snapshot only, 2026-12-17. Every other segment type is still definitions plus round-trip tests.  
**Code:** `clawft_kernel::ecc_segment`, `clawft_kernel::persistence` (feature `ecc`)

## Why

Upstream `rvf-types::SegmentType` covers vector/index/federation codes through `0x36`. ECC structures (`CausalEdge`, impulses, calibration profiles, spectral checkpoints) were only conceptual at the segment layer, so persistence stayed ad-hoc JSON / ExoChain events.

## Domain block

WeftOS allocates **`0x50`–`0x5F`** for ECC payloads (avoids rvf-types and research CTX reservations `0x40`–`0x42`).

| Byte | Variant | Payload |
|------|---------|---------|
| `0x50` | `CausalEdge` | Causal edge record |
| `0x51` | `CausalNode` | Causal node record |
| `0x52` | `Impulse` | Impulse / ephemeral causal event |
| `0x53` | `CalibrationProfile` | Calibration / Democritus profile |
| `0x54` | `CrossRef` | Cross-tree reference |
| `0x55` | `SpectralCheckpoint` | λ₂ / eigenvalue snapshot |
| `0x56` | `CausalGraphSnap` | Whole-graph snapshot envelope |

Wire framing (WeftOS helper, not full RVF header):

```text
[type:u8][codec:u8=0x01 JSON][payload...]
```

Encode/decode: `encode_ecc_segment` / `decode_ecc_segment` / `segment_to_wire` / `segment_from_wire`.

## Migration plan

1. **Step 1 (shipped, WEFT-508):** type table + codec helpers; ExoChain / JSON authoritative.  
2. **Step 2 (shipped for `CausalGraphSnap` only, 0.8.6):** opt-in dual-write and prefer-read, below.  
3. **Step 3 (not started):** the remaining types (`CausalEdge`, `Impulse`, ...) and the chain events themselves still write only the legacy forms.  
4. **Deprecate (not started):** after one release of dual-write in the field, new data need not write legacy-only forms.

No on-disk format is deleted or changed by Step 2. Existing deployments write exactly the same files as before unless a caller opts in.

## Step 2: causal-graph snapshot (`0x56`)

`persistence::save_causal_graph_with(config, graph, CausalGraphWrite::JsonAndEccSegment)` (and `save_all_with`) write the legacy `causal_graph.json` first, then `causal_graph.ecc` next to it. `save_causal_graph` / `save_all` keep writing JSON only. `load_causal_graph` always applies the read rules; they only matter once a segment file exists.

File format (`causal_graph.ecc`), built by `ecc_segment::causal_graph_to_rvf_bytes`:

```text
"WEFTECC1" | wire_len:u64 LE | fnv1a64(wire):u64 LE | wire
wire = [0x56][0x01 JSON][legacy snapshot JSON]
```

The payload is byte-for-byte the JSON the legacy file holds, so both forms describe the same snapshot. FNV-1a catches accidental corruption (flipped or truncated bytes that would still parse as JSON); it is not a signature.

Write rules:

- JSON is authoritative and written first; its error is returned as before.
- The segment is staged in a sibling temp file, synced and renamed, so a failed save leaves any previous segment intact and no partial file.
- A failed segment write is logged (`tracing::warn`) and does not fail the call: the JSON is already on disk.

Read rules (`load_causal_graph`):

1. Segment valid and not older than the JSON file: use the segment.
2. Segment missing, corrupt, unreadable, or older than the JSON file (for example after a later JSON-only save): use the JSON.
3. JSON corrupt but an older valid segment exists: return the segment rather than an error.
4. No JSON and a corrupt segment: error (lost state is not "empty"). Neither file: empty graph, as before.

Known limits:

- Freshness is the file modification time. A filesystem with very coarse timestamps can serve a segment written in the same tick as a later JSON-only save, and a clock set backwards can invert the order. The window is the previous save only; the stale copy is always a complete earlier snapshot.
- A crash between the JSON write and the segment rename leaves the previous segment, which rule 2 then ignores as older.
- Dual-write has no caller yet: as the note in `persistence.rs` says, nothing outside that module calls `save_all` / `load_all` at this commit. Wiring boot and shutdown is separate work (and `boot.rs` is owned by another lane).

## Tests

- `crates/clawft-kernel/src/ecc_segment.rs`: type table, envelope round-trip, every-prefix truncation, flipped byte, bad magic, trailing bytes, hostile declared lengths (`u64::MAX`, `u32::MAX + 1`), wrong segment kind, atomic file save/load, failed save cleanup.
- `crates/clawft-kernel/src/persistence.rs`: default JSON-only, dual-write round-trip, prefer-segment, stale-segment, missing/corrupt segment fallback, corrupt-JSON recovery, both corrupt, failed segment write keeps the JSON.
