import { Pool } from 'pg';
import type { Queue, World } from '@workflow/world';
import {
  createWorld as createPostgresWorld,
  type PostgresWorldOptions,
} from '@workflow/world-postgres';
import {
  RuvectorWorkflowIndexer,
  type CausalEdgeRecord,
  type RvfExportRecord,
  type TraceRecordKind,
  type TraceSearchHit,
  type TraceSearchOptions,
} from './indexer.js';
import {
  DEFAULT_EMBEDDING_DIM,
  LOCAL_HASH_EMBEDDER_ID,
  LocalHashEmbedder,
  type TextEmbedder,
  computeLocalHashEmbedding,
  detectRuvectorEmbedder,
  formatRuvectorLiteral,
} from './embedder.js';
import { WORKFLOW_RV_SCHEMA_SQL, ensureRuvectorSchema } from './schema.js';

export {
  DEFAULT_EMBEDDING_DIM,
  LOCAL_HASH_EMBEDDER_ID,
  LocalHashEmbedder,
  RuvectorWorkflowIndexer,
  WORKFLOW_RV_SCHEMA_SQL,
  computeLocalHashEmbedding,
  detectRuvectorEmbedder,
  ensureRuvectorSchema,
  formatRuvectorLiteral,
};

export type {
  CausalEdgeRecord,
  RvfExportRecord,
  TextEmbedder,
  TraceRecordKind,
  TraceSearchHit,
  TraceSearchOptions,
};

export type RuvectorWorldOptions = PostgresWorldOptions & {
  /**
   * Automatically index completed/failed/cancelled runs into `workflow_rv.trace_embeddings`.
   * Defaults to `true` (or `WORKFLOW_RUVECTOR_AUTO_INDEX !== '0'`).
   */
  autoIndex?: boolean;
  /**
   * Optional custom text embedder. Defaults to auto-detecting in-DB `ruvector_embed`
   * and falling back to the deterministic 384-dim `LocalHashEmbedder`.
   */
  embedder?: TextEmbedder;
  /**
   * Optional hook invoked whenever a workflow run reaches a terminal state
   * (`completed`, `failed`, or `cancelled`), useful for triggering `.rvf` sealing.
   */
  onTerminalRun?: (runId: string, eventType: string) => void | Promise<void>;
};

export type RuvectorWorld = World &
  Required<Pick<Queue, 'registerHandler' | 'registerRoute'>> & {
    start(): Promise<void>;
    ruvector: RuvectorWorkflowIndexer;
  };

const TERMINAL_EVENT_TYPES = new Set([
  'run_completed',
  'run_failed',
  'run_cancelled',
]);

function resolveConnectionString(options?: PostgresWorldOptions): string {
  if (options && 'connectionString' in options && options.connectionString) {
    return options.connectionString;
  }
  return (
    process.env.WORKFLOW_POSTGRES_URL ??
    process.env.DATABASE_URL ??
    'postgres://world:world@localhost:5432/world'
  );
}

/**
 * Creates a Vercel Workflow SDK v5 `World` backed by `ruvector-postgres`
 * (`@workflow/world-postgres` + `workflow_rv` HNSW trace indexer).
 *
 * Drop-in compatible with `WORKFLOW_TARGET_WORLD="@weftos/world-ruvector-pg"`.
 */
export function createWorld(options?: RuvectorWorldOptions): RuvectorWorld {
  const {
    autoIndex = process.env.WORKFLOW_RUVECTOR_AUTO_INDEX !== '0',
    embedder,
    onTerminalRun,
    ...pgOptions
  } = options ?? {};

  const baseWorld = createPostgresWorld(pgOptions as PostgresWorldOptions);

  const ownsAuxPool = !(pgOptions && 'pool' in pgOptions && pgOptions.pool);
  const auxPool =
    pgOptions && 'pool' in pgOptions && pgOptions.pool
      ? pgOptions.pool
      : new Pool({
          connectionString: resolveConnectionString(pgOptions as PostgresWorldOptions),
          max: 4,
        });

  const indexer = new RuvectorWorkflowIndexer(auxPool, { embedder });
  const pendingTasks = new Set<Promise<void>>();

  const trackBackground = (task: Promise<void>) => {
    pendingTasks.add(task);
    task.finally(() => pendingTasks.delete(task));
  };

  const baseEvents = baseWorld.events;
  const wrappedEvents = new Proxy(baseEvents, {
    get(target, prop, receiver) {
      if (prop === 'create') {
        return async (
          runId: string | null,
          data: { eventType: string; [key: string]: unknown },
          params?: unknown,
        ) => {
          const result = await (target.create as Function)(runId, data, params);
          const resolvedRunId = runId ?? result?.run?.runId ?? result?.event?.runId;
          if (resolvedRunId && TERMINAL_EVENT_TYPES.has(data.eventType)) {
            if (autoIndex) {
              trackBackground(
                indexer.indexRun(resolvedRunId).then(
                  () => undefined,
                  () => undefined,
                ),
              );
            }
            if (onTerminalRun) {
              trackBackground(
                Promise.resolve(onTerminalRun(resolvedRunId, data.eventType)).catch(
                  () => undefined,
                ),
              );
            }
          }
          return result;
        };
      }
      const value = Reflect.get(target, prop, receiver);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });

  const wrappedWorld = new Proxy(baseWorld as unknown as RuvectorWorld, {
    get(target, prop, receiver) {
      if (prop === 'ruvector') return indexer;
      if (prop === 'events') return wrappedEvents;
      if (prop === 'start') {
        return async () => {
          await indexer.ensureReady();
          await baseWorld.start();
        };
      }
      if (prop === 'close') {
        return async () => {
          await Promise.allSettled([...pendingTasks]);
          if (baseWorld.close) {
            await baseWorld.close();
          }
          if (ownsAuxPool) {
            await auxPool.end();
          }
        };
      }
      const value = Reflect.get(target, prop, receiver);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });

  return wrappedWorld;
}

export default createWorld;
