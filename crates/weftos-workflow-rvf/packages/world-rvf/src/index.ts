import { join, resolve } from 'node:path';
import {
  EntityConflictError,
  HookNotFoundError,
  InBandSupersededError,
  RunExpiredError,
  TooEarlyError,
  WorkflowRunNotFoundError,
  WorkflowWorldError,
} from '@workflow/errors';
import {
  type Event,
  type EventResult,
  type Hook,
  type PaginatedResponse,
  type Step,
  type Storage,
  type Streamer,
  type World,
  type WorldCapabilities,
  type WorkflowRun,
  mintedSpecVersion,
} from '@workflow/world';
import { decodeRvfWire, encodeRvfWire, reviveEntityDates } from './codec.js';
import { RvfDaemonClient } from './daemon.js';
import { acquireHostLock, type ReleaseHostLock } from './host-lock.js';
import { createRvfQueue } from './queue.js';
import { recoverActiveRuns, resolveRecoverActiveRuns } from './recovery.js';

export type RvfSearchEngine = 'hnsw' | 'rabitq' | 'diskann';

export interface RvfWorldOptions {
  /**
   * Path to the live `.rvf` Cognitive Container file. Defaults, in order, to
   * `$WORKFLOW_RVF_PATH`, `$WORKFLOW_RVF_DATA_DIR/world.rvf`, then
   * `./.workflow-data/world.rvf`. `WORKFLOW_LOCAL_DATA_DIR` belongs to the
   * Local World and is not read.
   */
  rvfPath?: string;
  /** Path to the compiled `weftos-workflow-rvf` Rust binary (auto-detected if omitted). */
  binaryPath?: string;
  /** Optional 64-char hex Ed25519 signing seed to attest live witness updates. */
  signingKeyHex?: string;
  /** Connect to an already-running `weftos-workflow-rvf serve` URL instead of auto-spawning. */
  serverUrl?: string;
  /** Bearer token for `serverUrl` (or `$WORKFLOW_RVF_SERVER_TOKEN`). */
  serverToken?: string;
  /** Base URL for loopback queue HTTP deliveries (defaults to `http://127.0.0.1:${PORT}`). */
  baseUrl?: string;
  /** Deployment ID reported by `getDeploymentId()`. */
  deploymentId?: string;
  /**
   * Whether `start()` re-queues pending and running runs (default `true`, or
   * `$WORKFLOW_RVF_RECOVER_ACTIVE_RUNS`). Turn it off in a process that only
   * reads or signals runs.
   */
  recoverActiveRuns?: boolean;
}

export interface RvfSearchOptions {
  /** Vector engine to query live inside the `.rvf` container: `'hnsw'` (default), `'rabitq'` (1-bit quantized), or `'diskann'` (`ruvector-diskann` Vamana graph). */
  engine?: RvfSearchEngine;
  topK?: number;
  recordKind?: string;
  status?: string;
}

export interface RvfSearchHit {
  vectorId: number;
  score: number;
  distance: number;
  engine: RvfSearchEngine;
  recordKind: string;
  runId: string;
  workflowName: string;
  status: string;
  stepId?: string;
  stepName?: string;
  snippet: string;
  createdAt: string;
}

export interface RvfCowBranchReport {
  parentPath: string;
  childPath: string;
  parentFileIdHex: string;
  childFileIdHex: string;
  lineageDepth: number;
  isCowChild: boolean;
  inheritedRuns: number;
  inheritedEvents: number;
  inheritedVectors: number;
  witnessRootHex: string;
  cowClusterCount: number;
  cowLocalClusters: number;
}

export interface RvfVerifyReport {
  verified: boolean;
  /** Whether the container carries a signature that verified. */
  signed: boolean;
  rvfPath: string;
  fileIdHex: string;
  witnessEntries: number;
  witnessRootHex: string;
  vectorCount: number;
  /** Stored vectors left behind by a failed write; never searched. */
  untrackedVectorCount: number;
  runCount: number;
  eventCount: number;
}

export interface RvfWorldStats {
  rvfPath: string;
  fileIdHex: string;
  parentIdHex: string;
  lineageDepth: number;
  isCowChild: boolean;
  cowClusterCount: number;
  cowLocalClusters: number;
  runCount: number;
  eventCount: number;
  stepCount: number;
  hookCount: number;
  streamCount: number;
  vectorCount: number;
  diskannCount: number;
  diskannBuilt: boolean;
  witnessEntries: number;
  witnessRootHex: string;
  fileSizeBytes: number;
}

export interface RvfSuperpowers {
  /** Path to the live `.rvf` Cognitive Container backing this World. */
  readonly rvfPath: string;
  /** Semantic search over live workflow runs, steps, hooks, and errors using HNSW, 1-bit RaBitQ, or DiskANN Vamana. */
  search(text: string, options?: RvfSearchOptions): Promise<RvfSearchHit[]>;
  /** Copy-on-Write branch the live `.rvf` container via `RvfStore::branch()` into a new child `.rvf` file. */
  branch(childPath: string): Promise<RvfCowBranchReport>;
  /** Cryptographically verify the live SHAKE-256 witness chain and COW/VEC integrity. */
  verify(): Promise<RvfVerifyReport>;
  /** Inspect live container stats: COW cluster sharing, DiskANN graph state, witness chain height, and file size. */
  stats(): Promise<RvfWorldStats>;
}

export type RvfWorld = World & {
  readonly rvf: RvfSuperpowers;
  start(): Promise<void>;
  close(): Promise<void>;
};

interface DaemonErrorBody {
  error?: string;
  message?: string;
  retryAfter?: number;
  seq?: number;
  seqInBand?: number;
}

function throwDaemonError(status: number, raw: unknown): never {
  const body = (raw && typeof raw === 'object' ? raw : {}) as DaemonErrorBody;
  const msg = body.message ?? `RVF daemon error (HTTP ${status})`;

  if (status === 412 || body.error === 'InBandSuperseded') {
    throw new InBandSupersededError(msg, {
      seq: body.seq,
      seqInBand: body.seqInBand,
    });
  }
  if (status === 410 || body.error === 'RunExpired') {
    throw new RunExpiredError(msg);
  }
  if (status === 425 || body.error === 'TooEarly') {
    throw new TooEarlyError(msg, { retryAfter: body.retryAfter });
  }
  if (status === 409 || body.error === 'EntityConflict') {
    throw new EntityConflictError(msg);
  }
  if (body.error === 'HookNotFound') {
    throw new HookNotFoundError(msg);
  }
  if (status === 404 || body.error === 'RunNotFound') {
    throw new WorkflowRunNotFoundError(msg);
  }
  throw new WorkflowWorldError(msg, { status });
}

function qs(params: Record<string, string | number | undefined>): string {
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined) sp.set(k, String(v));
  }
  const s = sp.toString();
  return s ? `?${s}` : '';
}

function reviveRun(raw: unknown): WorkflowRun {
  const decoded = decodeRvfWire(raw) as Record<string, unknown>;
  // Strip internal sequencer fields so strict run schema checks stay clean
  delete decoded.seq;
  delete decoded.seqInBand;
  return reviveEntityDates(decoded) as unknown as WorkflowRun;
}

function reviveStep(raw: unknown): Step {
  return reviveEntityDates(decodeRvfWire(raw)) as Step;
}

function reviveEvent(raw: unknown): Event {
  return reviveEntityDates(decodeRvfWire(raw)) as Event;
}

function reviveHook(raw: unknown): Hook {
  return reviveEntityDates(decodeRvfWire(raw)) as Hook;
}

function resolveDefaultRvfPath(explicit?: string): string {
  if (explicit) return resolve(explicit);
  if (process.env.WORKFLOW_RVF_PATH) return resolve(process.env.WORKFLOW_RVF_PATH);
  // Stable across restarts: a per-process or temp path would lose the world.
  const dataDir = process.env.WORKFLOW_RVF_DATA_DIR ?? '.workflow-data';
  return resolve(join(dataDir, 'world.rvf'));
}

export function createWorld(options: RvfWorldOptions = {}): RvfWorld {
  const rvfPath = resolveDefaultRvfPath(options.rvfPath);
  const daemon = new RvfDaemonClient({
    rvfPath,
    binaryPath: options.binaryPath,
    signingKeyHex: options.signingKeyHex,
    serverUrl: options.serverUrl,
    serverToken: options.serverToken,
  });
  const queue = createRvfQueue({
    baseUrl: options.baseUrl,
    deploymentId: options.deploymentId,
  });

  const capabilities: WorldCapabilities = {
    inBandFence: true,
    consumedThrough: true,
    maxConcurrency: true,
    hookRetention: { active: true },
  };
  const specVersion = mintedSpecVersion(process.env, { inBandFence: true });
  const recover = resolveRecoverActiveRuns(options.recoverActiveRuns);
  let started: Promise<void> | undefined;
  let releaseHost: ReleaseHostLock | null = null;

  const callJson = async <T = unknown>(
    method: 'GET' | 'POST',
    path: string,
    body?: unknown
  ): Promise<T> => {
    const res = await daemon.request<T>(method, path, body);
    if (res.status < 200 || res.status >= 300) {
      throwDaemonError(res.status, res.data);
    }
    return res.data;
  };

  const runs: Storage['runs'] = {
    async get(id: string, params?: { resolveData?: 'all' | 'none' }) {
      const data = await callJson(
        'GET',
        `/v1/runs/${encodeURIComponent(id)}${qs({ resolveData: params?.resolveData })}`
      );
      return reviveRun(data) as never;
    },
    async list(params) {
      const statusParam = Array.isArray(params?.status)
        ? params.status.join(',')
        : params?.status;
      const res = await callJson<{ data: unknown[]; cursor: string | null; hasMore: boolean }>(
        'GET',
        `/v1/runs${qs({
          workflowName: params?.workflowName,
          status: statusParam,
          cursor: params?.pagination?.cursor,
          limit: params?.pagination?.limit,
          resolveData: params?.resolveData,
        })}`
      );
      return {
        data: res.data.map(reviveRun),
        cursor: res.cursor,
        hasMore: res.hasMore,
      } as PaginatedResponse<WorkflowRun> as never;
    },
  };

  const steps: Storage['steps'] = {
    async get(runId: string, stepId: string, params?: { resolveData?: 'all' | 'none' }) {
      const data = await callJson(
        'GET',
        `/v1/runs/${encodeURIComponent(runId)}/steps/${encodeURIComponent(stepId)}${qs({
          resolveData: params?.resolveData,
        })}`
      );
      return reviveStep(data) as never;
    },
    async list(params) {
      const res = await callJson<{ data: unknown[]; cursor: string | null; hasMore: boolean }>(
        'GET',
        `/v1/runs/${encodeURIComponent(params.runId)}/steps${qs({
          resolveData: params.resolveData,
        })}`
      );
      return {
        data: res.data.map(reviveStep),
        cursor: res.cursor,
        hasMore: res.hasMore,
      } as PaginatedResponse<Step> as never;
    },
  };

  const events: Storage['events'] = {
    async create(runId: string | null, data: Record<string, unknown>, params?: Record<string, unknown>) {
      const payload = encodeRvfWire({
        runId: runId ?? undefined,
        eventType: data.eventType,
        correlationId: data.correlationId,
        eventData: data.eventData,
        specVersion: data.specVersion ?? specVersion,
        inBand: params?.inBand,
        expectedSeqInBand: params?.expectedSeqInBand,
        consumedThrough: params?.consumedThrough ?? data.consumedThrough,
        resumeId: params?.resumeId ?? (data.eventData as Record<string, unknown> | undefined)?.resumeId,
        resolveData: params?.resolveData,
        occurredAt: params?.occurredAt,
      });

      const res = await callJson<Record<string, unknown>>('POST', '/v1/events', payload);
      const out: Record<string, unknown> = {};
      if (res.event !== undefined) out.event = reviveEvent(res.event);
      if (res.run !== undefined) out.run = reviveRun(res.run);
      if (res.step !== undefined) out.step = reviveStep(res.step);
      if (res.hook !== undefined) out.hook = reviveHook(res.hook);
      if (res.wait !== undefined) out.wait = reviveEntityDates(decodeRvfWire(res.wait));
      return out as unknown as EventResult;
    },
    async get(runId: string, eventId: string) {
      const data = await callJson(
        'GET',
        `/v1/runs/${encodeURIComponent(runId)}/events/${encodeURIComponent(eventId)}`
      );
      return reviveEvent(data) as never;
    },
    async list(params) {
      const res = await callJson<{
        data: unknown[];
        cursor: string | null;
        hasMore: boolean;
        snapshot?: { seq: number; seqInBand: number };
      }>(
        'GET',
        `/v1/runs/${encodeURIComponent(params.runId)}/events${qs({
          cursor: params.pagination?.cursor,
          limit: params.pagination?.limit,
          sortOrder: params.pagination?.sortOrder,
          resolveData: params.resolveData,
        })}`
      );
      return {
        data: res.data.map(reviveEvent),
        cursor: res.cursor,
        hasMore: res.hasMore,
        ...(res.snapshot ? { snapshot: res.snapshot } : {}),
      } as never;
    },
    async listByCorrelationId(params) {
      const res = await callJson<{ data: unknown[]; cursor: string | null; hasMore: boolean }>(
        'GET',
        `/v1/events/by-correlation${qs({
          correlationId: params.correlationId,
          resolveData: params.resolveData,
        })}`
      );
      return {
        data: res.data.map(reviveEvent),
        cursor: res.cursor,
        hasMore: res.hasMore,
      } as never;
    },
  } as Storage['events'];

  const hooks: Storage['hooks'] = {
    async get(hookId: string) {
      const data = await callJson('GET', `/v1/hooks/${encodeURIComponent(hookId)}`);
      return reviveHook(data) as never;
    },
    async getByToken(token: string) {
      const data = await callJson('GET', `/v1/hooks/by-token${qs({ token })}`);
      return reviveHook(data) as never;
    },
    async list(params) {
      const res = await callJson<{ data: unknown[]; cursor: string | null; hasMore: boolean }>(
        'GET',
        `/v1/hooks${qs({ runId: params?.runId })}`
      );
      return {
        data: res.data.map(reviveHook),
        cursor: res.cursor,
        hasMore: res.hasMore,
      } as PaginatedResponse<Hook> as never;
    },
  };

  const streams: Streamer['streams'] = {
    async write(runId: string, name: string, chunk: string | Uint8Array): Promise<void> {
      const buf = typeof chunk === 'string' ? Buffer.from(chunk, 'utf8') : Buffer.from(chunk);
      await callJson('POST', '/v1/streams/write', {
        runId,
        name,
        dataB64: buf.toString('base64'),
      });
    },
    async writeMulti(runId: string, name: string, chunks: (string | Uint8Array)[]): Promise<void> {
      for (const chunk of chunks) {
        await streams.write(runId, name, chunk);
      }
    },
    async close(runId: string, name: string): Promise<void> {
      await callJson('POST', '/v1/streams/close', { runId, name });
    },
    async list(runId: string): Promise<string[]> {
      const res = await callJson<{ streams: string[] }>(
        'GET',
        `/v1/streams/list${qs({ runId })}`
      );
      return res.streams ?? [];
    },
    async get(runId: string, name: string, startIndex = 0): Promise<ReadableStream<Uint8Array>> {
      let cursor = startIndex;
      // Support negative startIndex per Streamer contract
      if (startIndex < 0) {
        const init = await callJson<{ chunks: unknown[]; closed: boolean }>(
          'GET',
          `/v1/streams/chunks${qs({ runId, name, startIndex: 0, waitMs: 0 })}`
        );
        cursor = Math.max(0, init.chunks.length + startIndex);
      }

      let cancelled = false;
      return new ReadableStream<Uint8Array>({
        async pull(controller) {
          while (!cancelled) {
            const page = await callJson<{
              chunks: { index: number; dataB64: string }[];
              closed: boolean;
            }>(
              'GET',
              `/v1/streams/chunks${qs({
                runId,
                name,
                startIndex: cursor,
                waitMs: 5_000,
              })}`
            );

            if (cancelled) return;

            if (page.chunks.length > 0) {
              for (const c of page.chunks) {
                const buf = Buffer.from(c.dataB64, 'base64');
                const arr = new Uint8Array(buf.byteLength);
                arr.set(buf);
                controller.enqueue(arr);
                cursor = c.index + 1;
              }
              if (page.closed) {
                controller.close();
              }
              return;
            }

            if (page.closed) {
              controller.close();
              return;
            }
          }
        },
        cancel() {
          cancelled = true;
        },
      });
    },
    async getChunks(runId: string, name: string, options?: { limit?: number; cursor?: string }) {
      const startIndex = options?.cursor ? Number.parseInt(options.cursor, 10) || 0 : 0;
      const limit = Math.min(Math.max(1, options?.limit ?? 100), 1000);
      const page = await callJson<{
        chunks: { index: number; dataB64: string }[];
        closed: boolean;
      }>(
        'GET',
        `/v1/streams/chunks${qs({ runId, name, startIndex, waitMs: 0 })}`
      );
      const slice = page.chunks.slice(0, limit);
      const hasMore = page.chunks.length > limit;
      const nextCursor = hasMore ? String(slice[slice.length - 1].index + 1) : null;
      return {
        data: slice.map((c) => {
          const buf = Buffer.from(c.dataB64, 'base64');
          const data = new Uint8Array(buf.byteLength);
          data.set(buf);
          return { index: c.index, data };
        }),
        cursor: nextCursor,
        hasMore,
        done: page.closed && !hasMore,
      };
    },
    async getInfo(runId: string, name: string) {
      const page = await callJson<{
        chunks: { index: number; dataB64: string }[];
        closed: boolean;
      }>(
        'GET',
        `/v1/streams/chunks${qs({ runId, name, startIndex: 0, waitMs: 0 })}`
      );
      const tailIndex = page.chunks.length > 0 ? page.chunks[page.chunks.length - 1].index : -1;
      return {
        tailIndex,
        done: page.closed,
      };
    },
  };

  const rvf: RvfSuperpowers = {
    rvfPath,
    async search(text: string, opts: RvfSearchOptions = {}): Promise<RvfSearchHit[]> {
      return await callJson<RvfSearchHit[]>('POST', '/v1/rvf/search', {
        text,
        engine: opts.engine ?? 'hnsw',
        topK: opts.topK ?? 5,
        recordKind: opts.recordKind,
        status: opts.status,
      });
    },
    async branch(childPath: string): Promise<RvfCowBranchReport> {
      return await callJson<RvfCowBranchReport>('POST', '/v1/rvf/branch', {
        childPath: resolve(childPath),
      });
    },
    async verify(): Promise<RvfVerifyReport> {
      return await callJson<RvfVerifyReport>('GET', '/v1/rvf/verify');
    },
    async stats(): Promise<RvfWorldStats> {
      return await callJson<RvfWorldStats>('GET', '/v1/rvf/stats');
    },
  };

  /** Recovers once, and only in the one process that hosts this store. */
  const startHost = async (): Promise<void> => {
    // Pre-warm the single-writer RVF daemon
    await daemon.url();
    if (!recover) return;
    releaseHost = await acquireHostLock(rvfPath);
    if (!releaseHost) {
      console.warn(`[world-rvf] another live process hosts ${rvfPath}; not recovering its runs here`);
      return;
    }
    await recoverActiveRuns({ runs, events }, queue.queue);
  };

  return {
    specVersion,
    capabilities,
    runs,
    steps,
    events,
    hooks,
    streams,
    queueAuthMode: queue.queueAuthMode,
    getDeploymentId: queue.getDeploymentId,
    queue: queue.queue,
    createQueueHandler: queue.createQueueHandler,
    registerHandler: queue.registerHandler,
    registerRoute: queue.registerRoute,
    rvf,
    start() {
      started ??= startHost().catch(async (err) => {
        started = undefined;
        await releaseHost?.();
        releaseHost = null;
        throw err;
      });
      return started;
    },
    async close() {
      // A start() still running would claim the host lock after it is released.
      await started?.catch(() => {});
      await queue.close();
      await releaseHost?.();
      releaseHost = null;
      await daemon.close();
    },
  };
}

export default createWorld;
