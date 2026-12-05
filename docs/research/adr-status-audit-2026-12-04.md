# ADR status audit, 2026-12-04

The owner asked for every ADR to be compared with the code because the status lines were stale.
For example, ADR-064 (cross-node sync) still read Proposed from July, and ADR-108 said its install
path had "not run between two real machines". Six read-only lanes each covered about 22 ADRs on
`target-0.8.5` at `0a4443c90`. The workspace version is 0.8.5-rc.2; the latest tag is
`v0.8.5-rc.1`. Board card: `b8b5e04e`.

## Result

- **Checked:** 131 ADRs, ADR-001 to ADR-132 (ADR-123 is reserved and has no file).
- **Edited:** 77 ADRs. Each got a new Status value where it was wrong, an `Updated: 2026-12-04`
  line, and an `## Implementation status (2026-12-04)` section citing paths, symbols and commits.
  No Context, Decision or Consequences text was rewritten.
- **New statuses** (README index rows changed: 76, including the new ADR-132 row):

  | New status | Count |
  |---|---|
  | Accepted — partially implemented | 35 |
  | Accepted — implemented | 19 |
  | Proposed — partially implemented (3 of them still marked "Candidate") | 17 |
  | Superseded by egui shell (ADR-003, 004, 006, 016) | 4 |
  | Proposed — implemented (ADR-132; acceptance is the owner's call) | 1 |

  ADR-129 also moved from Proposed to Accepted — implemented. It was accepted on 2026-11-02, but
  the index still said Proposed.
- **ADR-064** kept its status (Proposed) and gained an Updated line and an Implementation status
  section.
- **README:** ADR-132 was missing from the index; it now has a row, and the Release category lists it.
  `PROPOSED.md` now names ADR-132 as the highest number.
- **Rule held:** no Proposed ADR was promoted to Accepted. Acceptance stays with the owner.

## The three questions that started this

### ADR-064: cross-node substrate sync
**Still Proposed, and correctly so.** Substrate state does not sync between nodes, and it has not run
between two machines. The ADR is blocked on ADR-063, whose signed envelope is not built. Other state
that has started syncing since July (now recorded in ADR-064):

- **Chain catch-up** (`mesh_runtime.rs:1415-1520`): linear, and not dispatched on any mesh frame.
- **Resource-tree Merkle diff** (`tree_manager.rs:1360-1499`): only in-process tests use it.
- **Live on the mesh:**
  - ADR-106 licence catch-up;
  - ADR-099 revocation replay;
  - governance rule gossip.
- **ADR-126 store:** hub-and-spoke shared storage, not peer anti-entropy.

### ADR-108: project workspaces across machines
**Now "Accepted — partially implemented".** The "not yet run between two real machines" sentence
was replaced.

- **Shipped:** P1/P2 in v0.8.3; P2b/P3a/P3b in v0.8.4.
- **Ran on real hosts:**
  - P1 workspace registration from the MacBook.
  - One complete mesh pairing: Ventuno Q with the primary server's hub, 2026-10-23, rc.14.
  - One half-applied pairing: aepod-xpc with the Shasta daemon, 2026-10-11.
- **Never succeeded between two real machines:** a full `weaver project add weftos://…` install.
  - The first attempt found a non-git project root and fetched nothing (fixed in `f353b8080`).
  - No successful run is recorded since that fix.
- **Not built:** P4 (`setup.toml`).
- **Pairing path:** pairing goes only through the dashboard heartbeat; there is no mesh-native
  pair request.

### ADR-126: mesh object store gate
**Now "Accepted — partially implemented".** Of the eight §4a gate items:

| Gate item | Met? |
|---|---|
| 3, 4, 6 | Yes |
| 8 (writer fence) | Yes, but only on unsigned local builds |
| 1 (run against PG's RustFS) | No |
| 2 (Windows) | No |
| 5 (two cross-machine failure drills) | No |
| 7 (ADR-131 D1 landed, D2 run) | No |

**Release impact:** the writer fence (`759ccad5a`) is on `origin/target-0.8.5` but not in the
`v0.8.5-rc.1` tag. No client project should get a write key until a signed rc.2 exists.

## Drift the code contradicts (fixes needed, not just status)

| Finding | ADRs | Card |
|---|---|---|
| Noise is off by default (`config/kernel.rs:1121`), so the default TCP mesh is plaintext. QUIC skips certificate verification (`mesh_quic.rs:46`), relying on Noise. `append_signed` (`chain.rs:1897`) verifies no signature on replicated events. Admission `enforce` was off on the Mac and aepod-xpc (2026-11-16). | 024, 026, 028, 089, 103 | `464631e6` |
| `weft tools deny/allow` and `weft skills install` call RPCs no daemon serves, then write local config. That is the bypass ADR-021 forbids, and nothing is chained. `cron.add` writes no chain event. Restarts use a raw `append`. | 020, 021, 022 | `14c44b6f` |
| MCP `window_*` intents are dropped (`mcp_server.rs:293`). Voice has its own `WindowIntent` type. The xAI voice feature is in no shipped binary. | 073, 074, 075 | `97524945` |
| The code never used libp2p; it has an in-house DHT and mDNS, neither wired into discovery. This contradicts ADR-027 and its 2026-07-31 confirmation. | 027 | needs an owner decision: amend or supersede |
| "QUIC primary", but the default transport is TCP. | 026 | covered by `464631e6` |
| SWIM indirect probes, the LWW process table, the hash ring and the `ServiceApi` adapters are compiled but used only in tests. | 035, 039, 040 | none yet |
| The chain hashes JSON, not canonical CBOR; ML-DSA signs checkpoints only, not every event. | 028, 030 | needs an owner decision |
| Graphify dedup uses label edit distance and rewrites the graph destructively; ADR-082 calls it "HNSW, done", which contradicts ADR-085's policy. | 082, 085 | none yet |
| `/api/health` deliberately leaves out upstream MCP servers, which contradicts ADR-102 D1. | 102 | needs an owner decision |
| ADR-099 §3 still says placement is unimplemented; it is built and has run Mac→Pi 5. | 099 | doc only |
| ADR-113 and ADR-127 both cover CI on our own hosts, and ADR-127 never mentions ADR-113. | 113, 127 | needs an owner decision |
| `eml-core` and `clawft-treecalc` are version 0.1.0, edition 2021 and publishable, outside lockstep. | 001, 037 | none yet |

## Owner decisions surfaced

1. Acceptance of ADR-132 (implemented, shipped in rc.1, still Proposed).
2. ADR-027 (libp2p) and ADR-030 (CBOR): amend to match the code, or change the code.
3. The secure default for mesh transport (card `464631e6`).
4. ADR-113 versus ADR-127: supersede or narrow.
5. ADR-102 D1: amend the ADR or add the MCP fields.

## Method and limits

- **Lanes:** six read-only lanes (Sonnet), with ranges 001–022, 023–044, 045–066, 067–088,
  089–110 and 111–132.
- **Evidence sources:** codegraph, ripgrep, `git log -S`, and receipts in `docs/plans`,
  `docs/research` and the handoffs.
- **No builds, tests, ssh or git changes.** Live-host state is as of the newest receipts, not
  re-checked.
- **Lead checks:** the lead re-checked the security claims (Noise and transport defaults, QUIC
  verifier), the missing `tools.*`/`skills.install` handlers, the undispatched ChainSync/TreeSync
  frames, and that `759ccad5a` is not in rc.1.
- **Branch-only work** (for example `w2/adr131-*`, `w2/8g-*`) is not counted as built.
