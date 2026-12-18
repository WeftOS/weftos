# ADR-128 T1.1 to T1.4: lane notes (2026-12-17)

Scope: `crates/clawft-cow-memory`, branch `lane/rvf-cow-compose`. These are the
findings that are not obvious from the code.

## rvf-runtime 0.5.5 (locked) facts

- Per-record metadata upserts merge field by field. A field that is absent
  from a new record keeps its old value, so "no text" has to be written as an
  explicit `DeleteField`. `Null` clears too, with the same effect.
- Re-ingesting an id clears its deletion mark in that store.
- `iter_vectors()` covers one node's own slab only.
- `RvfStore::open_readonly` takes no writer lock.
- Above 1,024 vectors a store query uses HNSW and is approximate. The
  composition is exact relative to each store's `query`.
- `branch()` already accepts sparse ids. Upstream U2 is live in the locked
  version, so the derive fallback in `MemoryNode::child_of` is a retirement
  candidate (the dense-id comment there is out of date).
- A depth-2 native branch still loses grandparent vectors (U5 is present).
  `tests/upstream_u1_u5_gates.rs` pins this with a tripwire that fails when
  upstream fixes it, with a message to retire the chain walk.

## SHAKE-256

No dependency in the tree exposes real SHAKE-256 (the `rvf-runtime` helper
named `simple_shake256_256` is an XOR fold). `src/shake.rs` is a small
Keccak-f[1600] sponge (rate 136, domain byte 0x1f, 32-byte output), checked
against NIST and Python `hashlib.shake_256` known answers and streaming-split
tests. The alternative is `sha3 = { workspace = true }`, a one-file swap that
is a dependency change for the owner. Throughput is about 40 MB/s (T4 spike).

## Names

- Sealed layer name: SHAKE256(`weft-layer-v1\0` || file bytes).
- View name: SHAKE256(`weftos.composed-view.v1\0` || layer count (u64 LE) ||
  each layer name, top first || tip base hash). The tip base hash covers the
  durable tip nodes (base and inherited): live vectors (id, f32 bits, text,
  sorted tags) and tombstones. It does not contain any path, so the name is
  identical in three different directories and processes.

## Query exactness

Union by id, topmost layer shadows, a tombstone hides everything below.
Order is (distance, layer top first, id). Each layer is asked for `m`
candidates, starting at `max(4k, 8)` and doubling. The result is settled when
the k-th distance is strictly below every truncated layer's frontier, or all
layers were fully read. The tip pool is made complete up front, so a query
costs O(tip) plus the widening on sealed layers.

## Pre-existing bugs found and fixed by the reference-model property test

1. `promote` replayed re-ingested ids into `base` without clearing
   `base.tombstones`: delete, promote, re-ingest, promote lost the id.
2. A manifest-restored checkpoint had an empty edit log, so `promote` after a
   reopen discarded the checkpointed vectors.

## Left alone, noted

- Reopening a forked lineage resolves inherited node file names against the
  fork's own directory (pre-existing).
- Working-node edits that are not checkpointed are not durable.
- Checkpoint ids are reissued after a reopen.
- The tip-to-layer-stack binding is not persisted.
- There is no exporter that flattens a lineage into a sealed layer.
- The strict `<` frontier test cannot be shown to bite: the engine breaks
  distance ties by id, so `<=` gives the same answers. It stays as a guard.
