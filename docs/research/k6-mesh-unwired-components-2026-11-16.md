# K6 mesh components with no daemon caller: decision table

Card 64634cdf. Re-verified 2026-11-16 against `0992ade32` (local `target-0.8.5`).
Line numbers are on branch `w2/card-64634cdf` (after the status blocks were added).

Method: `grep -rnw --include='*.rs' <symbol> crates/`, then drop the defining
module, `/tests/` dirs, `lib.rs` and `weftos/src/lib.rs` re-exports, and
`#[cfg(test)]` code. "Caller" means non-test code outside the defining module.
Result for every row: the October finding still holds; nothing has been wired since.

Existing convention reused: the `# Status (WEFT-151 audit)` block with
**Orphan / Disposition / Wiring schedule** in `mesh_dedup.rs`, `mesh_listener.rs`,
`mesh_bootstrap.rs` and `mesh_log.rs`. New blocks are titled
`# Status (card 64634cdf audit, 2026-11-16)` and lead with **EXPERIMENTAL**.
`#[deprecated]` is not used (clippy `-D warnings`, WEFT-671).

This lane changed doc comments and docs only. No code was wired or removed.

## Decision table

| Component | Defined at | Non-test caller | Unit tests | ADR claiming it | Docs claim live? | Recommendation |
|---|---|---|---|---|---|---|
| `MdnsDiscovery` | `mesh_mdns.rs:56` | none (only `lib.rs` re-export) | 7 | none | `discovery.mdx` already says not started (correct); `k6-development-notes.md` listed it as delivered | **Keep experimental.** Needs an ADR for multicast scope and a `DiscoveryCoordinator` boot call site; seeds + pairing cover discovery today. |
| `KademliaDiscovery` | `mesh_kad.rs:265` | none. (`KademliaTable` at `:158` IS live: `MeshRuntime` builds it in `DiscoveryState`, `mesh_runtime.rs:194,419`) | 27 | none | `discovery.mdx` correct | **Keep experimental.** No DHT wire frame exists in `mesh_framing`, so wiring is a protocol design job, not a call-site change. |
| `DistributedProcessTable` | `mesh_process.rs:353` | none | 20 (module) | ADR-040 (Accepted); ADR-039 says dead-peer detection cascades into it; ADR-099 lists it as scaffolding "referenced by no other crate" | `clustering.mdx` correct. ADR-039/040 and `k6-development-notes.md` read as live | **Keep experimental.** ADR-099 placement uses the governed `workload_ctl` plane and `ClusterServiceRegistry`, so nothing needs a gossiped process table now. |
| `CrdtGossipState` | `mesh_process.rs:237` | none | (in module) | ADR-040 | same | **Keep experimental**, tied to the process table above. |
| `ConsistentHashRing` | `mesh_process.rs:37` | none | (in module) | ADR-040; listed in ADR-099 as scaffolding | same | **Remove (owner call).** PID-to-node hashing conflicts with ADR-099's governed, capability-scored placement; no plan uses it. Left in place in this lane. |
| `detect_chain_fork` (+ `ChainForkStatus`, `SyncStateDigest`, `sync_strategy`, `SyncFrame`) | `mesh_chain.rs:96` | none. `ChainSyncRequest/Response` have builders in `mesh_runtime.rs:1382+` but those are called only from `mesh_runtime.rs` tests | 16 | ADR-022 (mandatory audit) is adjacent; no ADR for chain replication | `clustering.mdx` correct; `k6-development-notes.md` read as live | **Wire (needs a new ADR first).** Fork detection is a safety signal for ExoChain. Call site: a `FrameType::ChainSync` sink registered on `MeshRuntime` (`set_frame_sink`, as `cogbus_mesh.rs:187` does for topics), invoking `handle_chain_sync_outcome` and `detect_chain_fork`. Until the ADR exists: experimental. |
| `compare_tree_roots`, `TreeSyncAction`, `MerkleProof` | `mesh_tree.rs:129`, `:79` | none. `TreeManager::tree_sync_response_from_diff` (`tree_manager.rs:1499`) builds the response type but its only call is its own test (`:2603`) | 10 | none | `clustering.mdx` correct | **Keep experimental**; wire with a `FrameType::TreeSync` sink under its own ADR. |
| `ServiceResolutionCache` (+ `RegistryQueryService`, `CircuitState`, found in the same module) | `mesh_service.rs:88`, `:206` | none | 24 | ADR-035 (ServiceApi layering) is the pattern it cites | `mesh-networking.mdx` correct | **Keep experimental.** Cross-node lookup goes through `ClusterServiceRegistry` (`mesh_service_adv.rs`) instead; revisit if a remote-resolve call is needed. |
| Frame `ChainSync` 0x03, `TreeSync` 0x04 | `mesh_framing.rs:47` | no frame is built or sunk anywhere | round-trip tests | ADR-031 (wire format) | `k6-development-notes.md` | **Follow their components** (wire with chain/tree sync, otherwise reserved). |
| Frame `ServiceAdvert` 0x05, `ProcessAdvert` 0x06 | `mesh_framing.rs` | none | round-trip tests | ADR-040 (process) | same | **Keep reserved/experimental.** |
| Frame `Heartbeat` 0x07 | `mesh_framing.rs:55` | none: liveness uses `mesh_liveness` ping/pong, not this frame | round-trip tests | ADR-039 | `clustering.mdx` correct | **Keep reserved, never send.** Removing the variant would free byte 0x07 and risk wire reuse; remove only on an owner decision. |
| Frame `JoinRequest` 0x08, `JoinResponse` 0x09 | `mesh_framing.rs:57` | none; the `mesh_listener.rs` structs of the same name are never serialised into these frames | round-trip tests | none | `mesh_listener.rs` WEFT-151 block already says so | **Keep reserved.** Admission is done by pairing and the Noise handshake. |

## Docs and ADRs touched

- ADR-039 and ADR-040: Status line qualified and an `Updated` note added.
- `docs/weftos/k6-development-notes.md`: "Implementation Complete" qualified with an `Updated` note.
- Left unchanged because already correct: `clustering.mdx`, `discovery.mdx`,
  `mesh-networking.mdx`, ADR-099 (its "referenced by no other crate" row still holds).
- Not edited (historical planning, not user-facing): `.planning/sparc/weftos/0.1/07-phase-K6-mesh-framework.md`,
  `.planning/sparc/weftos/12-networking-and-pairing.md`, `docs/weftos/sparc/k6-cluster-networking.md`.
  They describe the K6 design; the Updated note in `k6-development-notes.md` covers the gap.

## Owner calls needed

1. Remove `ConsistentHashRing` (recommended)?
2. Approve a chain-replication ADR so `detect_chain_fork` can be wired?
3. Retire `FrameType::Heartbeat` / `JoinRequest` / `JoinResponse` or keep reserved (recommended: reserved)?

## Not done

- No test pinning "no daemon caller": the codebase has no existing pattern for it, so none was added.
- Not established: whether out-of-tree consumers (`~/dev` forks, cogs repo) call these symbols; only `crates/` was searched.
