# `weftos-workflow-rvf`

A **true live Vercel Durable Workflow SDK v5 `World`** backed directly by **RuVector / RVF (`.rvf` Cognitive Container)** — unlocking native RVF superpowers **live during execution** with **zero Postgres and zero SQLite**:

- **Live Copy-on-Write Workflow Branching (`RvfStore::branch()`)**: Fork a running or hook-suspended workflow mid-execution into a COW child `.rvf` container (`isCowChild: true`, `lineageDepth: 1`). Both parent and child diverge independently with shared immutable base vector clusters and independent SHAKE-256 witness chains.
- **3 Live Vector Search Engines inside the `.rvf` Container**: Every run, step, hook, and error is embedded live (384-dim `weftos-hash-v1`, zero external API keys) and queryable via:
  - `hnsw` — native RVF HNSW index
  - `rabitq` — 1-bit RaBitQ quantized vector search
  - `diskann` — `ruvector-diskann` Vamana graph index

  At small sizes these are exact scans, not index searches: `rvf-runtime` uses HNSW only from 1,024 vectors, RaBitQ rescores at least 640 candidates (so every vector below that), and DiskANN scans exactly below 2 vectors.
- **Live Cryptographic Provenance (`rvf-crypto` SHAKE-256 Witness Chain + Optional Ed25519)**: Every event, stream chunk, stream close and branch extends a SHAKE-256 hash-linked witness chain inside the `.rvf` container. Verification (`world.rvf.verify()` or `weftos-workflow-rvf live-verify`) re-hashes every record against the chain, checks the state digest, the vectors and the signature. Without a signature this detects damage and partial edits, not a rewrite of the whole file by someone who recomputes every hash; sign the store and pass `--expected-pubkey-hex` to rule that out.
- **Full Vercel Durable Workflow SDK v5.13.2 Contract Compliance**: Spec 9 single-orchestrator runs with atomic 1-based event slots (`evnt_{slot:026}`), in-band writer fence (`InBandSupersededError` HTTP 412), hook retention & conflict handling, binary `Uint8Array` null-byte fidelity, streaming (`get`/`getChunks`/`getInfo`), sleep timers, parallel `Promise.all`, and `resolveData: 'skip-step-inputs'`. Passes **20/20** applicable tests on the official `@workflow/world-testing` contract suite with zero database server.
- **No payload encryption yet**: payloads are stored in plaintext (`EncryptionEnvelope::Plaintext`). The enum has a `PqMlKem768Aes256Gcm` variant reserved for later; nothing encrypts with it, so this crate offers no post-quantum (or any) confidentiality.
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
│  • Queue (in memory; rebuilt from the event log at start())        │
│  • Streamer (live ReadableStream + getChunks + getInfo)            │
│  • world.rvf.{ search, branch, verify, stats }                     │
└───────────────────────────────┬────────────────────────────────────┘
                                │ Loopback JSON/HTTP, bearer token
                                │ (auto-spawned single-writer daemon
                                │ + owner-only discovery file)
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

### Restarts

The queue is memory-only, so timers, idempotency keys and undelivered messages are lost when the Node process exits. Stored runs, events, hooks and streams are not. `world.start()` puts every pending and running run back on the queue, and the Workflow SDK replays each from its event log. Call `start()` in the process that serves the flow route.

- Delivery is at least once. A step that was running when the process died runs again and uses one of its retries, so make step effects idempotent. A step with `maxRetries = 0` is not run again; it fails.
- By default the SDK runs ahead of up to 10 unsaved step results, so a kill can also repeat steps that had finished. The window is wide on macOS, where saving is slow. Set `WORKFLOW_RUN_AHEAD_DEPTH=0` and `WORKFLOW_OPTIMISTIC_INLINE_START=0` when steps have effects that should not repeat.
- One process per store recovers. A second process that calls `start()` while the first is alive skips recovery, and does not take over if the first dies later.
- A process that only reads or signals runs can set `recoverActiveRuns: false` (or `WORKFLOW_RVF_RECOVER_ACTIVE_RUNS=0`).
- A delivery that cannot reach its handler is retried up to 256 times over a few hours, then logged and dropped until the next `start()`.
- Only a restart of the Node process recovers. If the store server dies while the Node process lives, restart the Node process.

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

Without `rvfPath` or `WORKFLOW_RVF_PATH` the world is `world.rvf` in `WORKFLOW_RVF_DATA_DIR`, else `./.workflow-data`.

---

## Rust CLI

```bash
# Serve a live `.rvf` World over loopback HTTP
weftos-workflow-rvf serve --rvf ./world.rvf --listen 127.0.0.1:0

# Copy-on-Write branch a live `.rvf` World (the child is a new file in the same directory)
weftos-workflow-rvf live-branch --parent ./world.rvf --child ./world-branch.rvf

# Semantic search offline with HNSW, 1-bit RaBitQ, or DiskANN Vamana
weftos-workflow-rvf live-query ./world.rvf --text "gpu thermal throttle" --engine diskann --top-k 5

# Cryptographically verify the SHAKE-256 witness chain offline
weftos-workflow-rvf live-verify ./world.rvf

# Inspect COW lineage, vector counts, DiskANN status, and witness height
weftos-workflow-rvf live-stats ./world.rvf
```

### Server access and signing

- `serve` binds loopback addresses only.
- Every request needs `Authorization: Bearer <token>` and a `Host` naming the bound address. The token is new for each server process and is written to `<rvf>.server.json` with mode 0600 (on Windows the file inherits the directory's permissions). The TypeScript client reads it from there; for `serverUrl`, pass `serverToken` or `WORKFLOW_RVF_SERVER_TOKEN`.
- Pass the signing seed as `WORKFLOW_RVF_SIGNING_KEY_HEX`, not on the command line. Once a world is signed, changing it requires the same key.

### Limits

- A write is refused when serialized state plus witness chain would exceed 64 MiB.
- Each write stores the whole state again. Once the file passes 32 MiB and four times its last compacted size, the superseded copies are compacted away. A COW child is never compacted, so it keeps growing with every write.
- If compacting fails, the write that triggered it is kept and later writes are refused until the store server restarts.
- An in-band write is recorded at the `occurredAt` it was sent with. The SDK continues from such a write before it lands, and re-runs the step if the stored time differs.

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

`scripts/build.sh workflow-rvf` (from the repository root) builds, lints and tests the crate and both packages. The parts:

```bash
# 1. Rust live RVF World + COW branching + HNSW/RaBitQ/DiskANN + archive roundtrip
#    (the Postgres round trip returns early unless WORKFLOW_POSTGRES_URL is set)
cargo test

# 2. Official Vercel @workflow/world-testing contract suite (20 passed, 10 skipped by the suite for this kind of world; zero Postgres)
#    + Live RVF superpowers suite (COW workflow fork, 3-engine search, reopen)
#    + kill tests (SIGKILL a flow host mid-run and check the run completes once)
cd packages/world-rvf && npm test

# 3. Postgres bridge package: needs a running ruvector-postgres (docker compose up -d),
#    WORKFLOW_POSTGRES_URL, and the @workflow/world-postgres migrations applied
export WORKFLOW_POSTGRES_URL=postgres://workflow:workflow@127.0.0.1:5439/workflow
cd packages/world-ruvector-pg && npm ci && npx --no-install bootstrap && npm test
```

## RVF 0.5.x Safety Rails Implemented

- **Independent `rvf-crypto` SHAKE-256 Witness Chain**: Computes and verifies real SHAKE-256 hash-linked entries directly (avoiding upstream `rvf-runtime 0.5.6` U1 weak fold).
- **Explicit COW Metadata Inheritance**: Copies live workflow state and extended COW witness chains into child `.rvf` file metadata on `branch()` (guardrail for U4).
- **Content-Addressed Immutable COW Bases (`.rvf-bases/`)**: Snapshots an immutable base keyed by the parent file id and SHAKE-256 witness root so the live parent `.rvf` can keep mutating freely while any number of speculative COW children share base vector clusters with zero `ParentHashMismatch`.
- **Depth-1 COW Branch Cap**: Enforces `lineage_depth < 1` cleanly until upstream depth-2 COW branching (U5a) lands, and never invokes `compact()` on COW children.

## License

MIT — see [LICENSE](./LICENSE).
