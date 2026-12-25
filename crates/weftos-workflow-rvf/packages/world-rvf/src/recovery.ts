/**
 * Puts a restarted host's open runs back on the queue.
 *
 * The queue is memory-only, so a restart loses every start, step, retry, wake
 * and timer message. The event log is what survives: the Workflow SDK replays
 * it, so delivering a run again is safe (delivery is at least once).
 */
import { EntityConflictError } from '@workflow/errors';
import {
  type Event,
  reenqueueActiveRuns,
  SPEC_VERSION_SINGLE_ORCHESTRATOR,
  type Storage,
  type World,
} from '@workflow/world';

type RecoveryStorage = Pick<Storage, 'runs' | 'events'>;

/** When this module loaded: no earlier step start can belong to this process. */
const BOOTED_AT = Date.now();

const ENV_RECOVER = 'WORKFLOW_RVF_RECOVER_ACTIVE_RUNS';

/**
 * Whether `start()` should recover, from the option or the environment.
 * Defaults to true.
 *
 * @throws if the environment variable holds something other than a boolean.
 */
export function resolveRecoverActiveRuns(option?: boolean): boolean {
  if (option !== undefined) return option;
  const raw = process.env[ENV_RECOVER]?.trim().toLowerCase();
  if (raw === undefined || raw === '' || raw === '1' || raw === 'true') return true;
  if (raw === '0' || raw === 'false') return false;
  throw new Error(`${ENV_RECOVER} must be 0, 1, true or false, not ${JSON.stringify(raw)}`);
}

interface InlineStart {
  stepName?: string;
  startedAt: number;
}

/** Steps whose latest start is owned by a queue message and has no outcome. */
async function inlineStarts(events: Storage['events'], runId: string): Promise<Map<string, InlineStart>> {
  const open = new Map<string, InlineStart>();
  let cursor: string | undefined;
  do {
    const page = await events.list({ runId, resolveData: 'all', pagination: { sortOrder: 'asc', cursor } });
    for (const event of page.data as Event[]) {
      const id = event.correlationId;
      if (!id) continue;
      if (event.eventType === 'step_started') {
        const data = (event as { eventData?: { ownerMessageId?: unknown; stepName?: unknown } }).eventData;
        if (typeof data?.ownerMessageId === 'string') {
          open.set(id, {
            stepName: typeof data.stepName === 'string' ? data.stepName : undefined,
            startedAt: new Date(event.createdAt).getTime(),
          });
        } else {
          open.delete(id);
        }
      } else if (
        event.eventType === 'step_retrying' ||
        event.eventType === 'step_completed' ||
        event.eventType === 'step_failed'
      ) {
        open.delete(id);
      }
    }
    cursor = page.hasMore ? (page.cursor ?? undefined) : undefined;
  } while (cursor);
  return open;
}

/** The error recorded on a released attempt, in the SDK's serialized form. */
function orphanedStepError(): Uint8Array {
  const devalue = JSON.stringify([
    ['Error', 1],
    { name: 2, message: 3 },
    'Error',
    'The process running this step exited before it finished.',
  ]);
  return new TextEncoder().encode(`devl${devalue}`);
}

/**
 * Below spec 9, a step run inline belongs to its queue message until a lease
 * of about 14 minutes runs out. That message died with the old process, so
 * record the attempt as over. Spec 9 re-runs open inline steps by itself.
 */
async function releaseOrphanedSteps(storage: RecoveryStorage, runId: string): Promise<void> {
  const run = await storage.runs.get(runId, { resolveData: 'none' });
  const specVersion = run.specVersion;
  if (specVersion === undefined || specVersion >= SPEC_VERSION_SINGLE_ORCHESTRATOR) return;

  for (const [stepId, step] of await inlineStarts(storage.events, runId)) {
    if (step.startedAt >= BOOTED_AT) continue;
    try {
      await storage.events.create(runId, {
        eventType: 'step_retrying',
        specVersion,
        correlationId: stepId,
        eventData: { stepName: step.stepName, error: orphanedStepError() },
      } as never);
    } catch (err) {
      // It finished between the read and this write.
      if (!EntityConflictError.is(err)) throw err;
    }
  }
}

/**
 * Re-enqueues every pending and running run.
 *
 * Each message is marked `recovery`, which makes a spec 9 delivery re-send the
 * run's step messages and re-arm its wait timers.
 *
 * @throws if the open runs cannot be listed. A single run that cannot be
 * re-enqueued is logged and does not stop the others.
 */
export async function recoverActiveRuns(storage: RecoveryStorage, enqueue: World['queue']): Promise<void> {
  const releaseThenEnqueue: World['queue'] = async (queueName, message, opts) => {
    await releaseOrphanedSteps(storage, (message as { runId: string }).runId);
    return enqueue(queueName, message, opts);
  };
  await reenqueueActiveRuns(storage.runs, releaseThenEnqueue, 'world-rvf', undefined, {
    queueLost: true,
  });
}
