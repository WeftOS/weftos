# `weftos-workflow-rvf`

A **true live Vercel Durable Workflow SDK v5 `World`** backed directly by **RuVector / RVF (`.rvf` Cognitive Container)** — unlocking native RVF superpowers **live during execution** with **zero Postgres and zero SQLite**:

- **Live Copy-on-Write Workflow Branching (`RvfStore::branch()`)**: Fork a running or hook-suspended workflow mid-execution into a COW child `.rvf` container (`isCowChild: true`, `lineageDepth: 1`). Both parent and child diverge independently with shared immutable base vector clusters and independent SHAKE-256 witness chains.
- **3 Live Vector Search Engines inside the `.rvf` Container**: Every run, step, hook, and error is embedded live (384-dim `weftos-hash-v1`, zero external API keys) and queryable via:
  - `hnsw` — native RVF HNSW index
  - `rabitq` — 1-bit RaBitQ quantized vector search
  - `diskann` — `ruvector-diskann` Vamana graph index
- **Live Cryptographic Provenance (`rvf-crypto` SHAKE-256 Witness Chain + Optional Ed25519)**: Every live workflow mutation extends a real SHAKE-256 hash-linked witness chain inside the `.rvf` container, verifiable online (`world.rvf.verify()`) or offline (`weftos-workflow-rvf live-verify`).
- **Full Vercel Durable Workflow SDK v5.13.2 Contract Compliance**: Spec 9 single-orchestrator runs with atomic 1-based event slots (`evnt_{slot:026}`), in-band writer fence (`InBandSupersededError` HTTP 412), hook retention & conflict handling, binary `Uint8Array` null-byte fidelity, streaming (`get`/`getChunks`/`getInfo`), sleep timers, parallel `Promise.all`, and `resolveData: 'skip-step-inputs'`. Passes **20/20** applicable tests on the official `@workflow/world-testing` contract suite with zero database server.
- **Post-Quantum Ready Encryption Hook**: Payloads are stored in plaintext today (`EncryptionEnvelope::Plaintext`), with an explicit extension enum (`EncryptionEnvelope::PqMlKem768Aes256Gcm`) reserved for future post-quantum encryption.
- **Optional `ruvector-postgres` Bridge Included**: For teams already running Postgres, `packages/world-ruvector-pg` (`@weftos/world-ruvector-pg`) and the CLI's `migrate`/`export`/`watch`/`hydrate` commands are also included in this repo.

MIT Licensed — standalone crate & packages in the WeftOS ecosystem.

---

## Architecture

```
┌────────────────────────────────────────────────────────────────────┐
│  Vercel Durable Workflow App (Node.js / TypeScript)                │
│  WORKFLOW_TARGET_WORLD=@weftos/world-rvf                           │
│                                                                    │
│  • Storage (runs / events / steps / hooks) + In-Band Fence (412)   │
│  • Queue (timers, idempotency, handoff, per-run serialization)     │
│  • Streamer (live ReadableStream + getChunks + getInfo)            │
│  • world.rvf.{ search, branch, verify, stats }                     │
└───────────────────────────────┬────────────────────────────────────┘
                                │ Loopback JSON/HTTP (auto-spawned
                                │ single-writer daemon + discovery)
                                ▼
┌────────────────────────────────────────────────────────────────────┐
│  weftos-workflow-rvf serve --rvf ./world.rvf  (Rust / axum)        │
│                                                                    │
│  • LiveRvfWorld backed directly by `rvf-runtime::RvfStore`         │
│  • Live `ruvector-diskann` Vamana graph + RVF HNSW + 1-bit RaBitQ  │
│  • Content-addressed immutable COW checkpoints (`.rvf-bases/`)     │
│  • Live `rvf-crypto` SHAKE-256 witness chain + optional Ed25519    │
└───────────────────────────────┬────────────────────────────────────┘
                                │
                                ▼
                    Single Portable `.rvf` File
```

---

## Quick Start (`@weftos/world-rvf` — Zero Postgres)

### 1. Build the Rust Live RVF Engine

```bash
cargo build --release
```

### 2. Build & Use `@weftos/world-rvf`

```bash
cd packages/world-rvf
npm install
npm run build
```

Point any Vercel Workflow SDK v5 app at the live `.rvf` World:

```ts
import { createWorld } from '@weftos/world-rvf';

const world = createWorld({
  rvfPath: './data/workflows.rvf',
});
await world.start();

// 1. Live 3-engine semantic search across active & completed workflows
const diskannHits = await world.rvf.search('stripe card velocity fraud anomaly', {
  engine: 'diskann', // 'hnsw' | 'rabitq' | 'diskann'
  topK: 5,
  recordKind: 'step',
});

// 2. Live Copy-on-Write branch mid-workflow (e.g. while suspended on a hook!)
const branch = await world.rvf.branch('./data/workflows-speculative.rvf');
console.log(branch.isCowChild, branch.lineageDepth, branch.inheritedRuns);

// Open the COW child as an independent World and resume with an alternate decision
const childWorld = createWorld({ rvfPath: './data/workflows-speculative.rvf' });

// 3. Live SHAKE-256 witness verification & container telemetry
const proof = await world.rvf.verify();
const stats = await world.rvf.stats();
```

Or via environment variables with standard Vercel Workflow discovery:

```bash
export WORKFLOW_TARGET_WORLD="@weftos/world-rvf"
export WORKFLOW_RVF_PATH="./data/workflows.rvf"
```

---

## Rust CLI

```bash
# Serve a live `.rvf` World over loopback HTTP
weftos-workflow-rvf serve --rvf ./world.rvf --listen 127.0.0.1:0

# Copy-on-Write branch a live `.rvf` World
weftos-workflow-rvf live-branch --parent ./world.rvf --child ./world-branch.rvf

# Semantic search offline with HNSW, 1-bit RaBitQ, or DiskANN Vamana
weftos-workflow-rvf live-query ./world.rvf --text "gpu thermal throttle" --engine diskann --top-k 5

# Cryptographically verify the SHAKE-256 witness chain offline
weftos-workflow-rvf live-verify ./world.rvf

# Inspect COW lineage, vector counts, DiskANN status, and witness height
weftos-workflow-rvf live-stats ./world.rvf
```

### Optional `ruvector-postgres` Bridge CLI

```bash
weftos-workflow-rvf migrate --database-url "$WORKFLOW_POSTGRES_URL"
weftos-workflow-rvf export  --database-url "$WORKFLOW_POSTGRES_URL" --run-id wrun_... --out ./run.rvf
weftos-workflow-rvf watch   --database-url "$WORKFLOW_POSTGRES_URL" --out-dir ./archives
weftos-workflow-rvf verify  ./run.rvf
weftos-workflow-rvf query   ./run.rvf --text "payment timeout" --top-k 5
weftos-workflow-rvf hydrate ./run.rvf --database-url "$TARGET_POSTGRES_URL"
```

---

## Verification & Test Suites

```bash
# 1. Rust live RVF World + COW branching + HNSW/RaBitQ/DiskANN + archive roundtrip
cargo test

# 2. Official Vercel @workflow/world-testing contract suite (20/20 passed, zero Postgres)
#    + Live RVF superpowers suite (COW workflow fork, 3-engine search, crash recovery)
cd packages/world-rvf && npm test
```

## RVF 0.5.x Safety Rails Implemented

- **Independent `rvf-crypto` SHAKE-256 Witness Chain**: Computes and verifies real SHAKE-256 hash-linked entries directly (avoiding upstream `rvf-runtime 0.5.6` U1 weak fold).
- **Explicit COW Metadata Inheritance**: Copies live workflow state and extended COW witness chains into child `.rvf` file metadata on `branch()` (guardrail for U4).
- **Content-Addressed Immutable COW Bases (`.rvf-bases/`)**: Snapshots an immutable base keyed by the SHAKE-256 witness root so the live parent `.rvf` can keep mutating freely while any number of speculative COW children share base vector clusters with zero `ParentHashMismatch`.
- **Depth-1 COW Branch Cap**: Enforces `lineage_depth < 1` cleanly until upstream depth-2 COW branching (U5a) lands, and never invokes `compact()` on COW children.

## License

MIT — see [LICENSE](./LICENSE).
