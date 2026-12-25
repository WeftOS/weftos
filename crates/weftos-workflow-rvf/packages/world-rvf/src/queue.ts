import {
  type MessageId,
  type Queue,
  type QueueHandler,
  type QueueOptions,
  type QueuePayload,
  type QueuePrefix,
  type ValidQueueName,
  WORKFLOW_FLOW_ROUTE,
  parseQueueName,
  singleOrchestratorRunIdOf,
} from '@workflow/world';
import { monotonicFactory } from 'ulid';
import { deserializeQueueMessage, serializeQueueMessage } from './codec.js';

export interface RvfQueueOptions {
  baseUrl?: string;
  deploymentId?: string;
}

const nextUlid = monotonicFactory();
const MAX_TIMEOUT_SECONDS = 3600;
/** Failed deliveries after which a message is given up (world-local's cap). */
const MAX_FAILED_DELIVERIES = 256;
/** Failed deliveries retried quickly before the delay grows past 5 s. */
const QUICK_RETRIES = 32;

/** Delay before the retry that follows the `failures`-th failed delivery. */
export function retryDelayMs(failures: number): number {
  if (failures <= QUICK_RETRIES) return Math.min(5_000, 200 * 2 ** (failures - 1));
  return Math.min(60_000, 5_000 * 2 ** (failures - QUICK_RETRIES));
}

function isInvoke(message: QueuePayload): boolean {
  return (
    typeof message === 'object' &&
    message !== null &&
    'invoke' in message &&
    (message as Record<string, unknown>).invoke === true
  );
}

/** One message and how far its delivery has got. */
interface Envelope {
  queueName: ValidQueueName;
  message: QueuePayload;
  messageId: MessageId;
  createdAtIso: string;
  attempt: number;
  deliveryCount: number;
  failures: number;
}

function createRunGate() {
  const tails = new Map<string, Promise<void>>();
  return {
    async acquire(key: string): Promise<() => void> {
      const prev = tails.get(key) ?? Promise.resolve();
      let release!: () => void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      const tail = prev.then(() => held);
      tails.set(key, tail);
      await prev;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        release();
        if (tails.get(key) === tail) {
          tails.delete(key);
        }
      };
    },
  };
}

export function createRvfQueue(options: RvfQueueOptions = {}): Queue & { close(): Promise<void> } {
  const deploymentId = options.deploymentId ?? 'dpl_weftos_rvf@0.2.0';
  const directHandlers = new Map<QueuePrefix, (req: Request) => Promise<Response>>();
  const customRoutes = new Map<QueuePrefix, string>();
  const idempotencyCache = new Map<string, { messageId: MessageId; expiresAt: number }>();
  const activeTimers = new Set<ReturnType<typeof setTimeout>>();
  const inFlight = new Set<Promise<unknown>>();
  const runGate = createRunGate();
  let closed = false;

  const resolveBaseUrl = (): string => {
    if (options.baseUrl) return options.baseUrl.replace(/\/+$/, '');
    if (process.env.WORKFLOW_RVF_BASE_URL) {
      return process.env.WORKFLOW_RVF_BASE_URL.replace(/\/+$/, '');
    }
    const port = process.env.PORT || '3000';
    return `http://127.0.0.1:${port}`;
  };

  const resolvePrefix = (queueName: ValidQueueName): QueuePrefix => {
    const parsed = parseQueueName(queueName);
    return parsed.prefix;
  };

  const scheduleTimer = (ms: number, fn: () => void) => {
    if (closed) return;
    const t = setTimeout(() => {
      activeTimers.delete(t);
      if (!closed) fn();
    }, Math.max(0, ms));
    t.unref?.();
    activeTimers.add(t);
  };

  /** Sends one delivery. Rejects if the handler could not be reached. */
  const send = async (envelope: Envelope): Promise<{ response: Response; text: string }> => {
    const { queueName, message, messageId, createdAtIso, attempt, deliveryCount } = envelope;
    const prefix = resolvePrefix(queueName);
    const bodyBuf = serializeQueueMessage(message);
    const headers: Record<string, string> = {
      'content-type': 'application/json',
      'x-vqs-queue-name': queueName,
      'x-vqs-message-id': messageId,
      'x-vqs-message-attempt': String(attempt),
      'x-vqs-message-delivery-count': String(deliveryCount),
      'x-vqs-message-created-at': createdAtIso,
      'x-workflow-rvf-invocation-started-at': String(Date.now()),
    };

    const directHandler = directHandlers.get(prefix);
    const routePath = customRoutes.get(prefix) ?? WORKFLOW_FLOW_ROUTE;
    const targetUrl = `${resolveBaseUrl()}${routePath.startsWith('/') ? routePath : `/${routePath}`}`;
    const init = { method: 'POST', headers, body: new Uint8Array(bodyBuf) };
    const response = directHandler
      ? await directHandler(new Request(targetUrl, init))
      : await fetch(targetUrl, init);
    return { response, text: await response.text() };
  };

  const parseBody = (text: string): Record<string, unknown> | null => {
    try {
      return text ? (JSON.parse(text) as Record<string, unknown>) : null;
    } catch {
      return null;
    }
  };

  /** Delivers a message, scheduling whatever delivery has to follow. */
  const deliver = async (envelope: Envelope): Promise<void> => {
    if (closed) return;

    let outcome: { response: Response; text: string } | undefined;
    let failure = '';
    try {
      outcome = await send(envelope);
    } catch (err) {
      // Typically the app's server is not listening yet: recovery at start()
      // can run before it is.
      failure = String(err);
    }

    if (outcome?.response.ok) {
      const parsed = parseBody(outcome.text);
      // `{ timeoutSeconds: n }` asks for a redelivery; 0 is a handoff, which
      // does not count as an attempt.
      if (parsed && typeof parsed.timeoutSeconds === 'number' && Number.isFinite(parsed.timeoutSeconds)) {
        const delaySec = Math.min(Math.max(0, parsed.timeoutSeconds), MAX_TIMEOUT_SECONDS);
        later(delaySec * 1000, {
          ...envelope,
          attempt: delaySec === 0 ? envelope.attempt : envelope.attempt + 1,
          deliveryCount: envelope.deliveryCount + 1,
          failures: 0,
        });
      }
      return;
    }

    const failures = envelope.failures + 1;
    if (failures >= MAX_FAILED_DELIVERIES) {
      console.error(
        `[world-rvf] giving up on ${envelope.messageId} (${envelope.queueName}) after ${failures} failed deliveries; ` +
          `its run stays as it is until the next start(). Last error: ${failure || outcome?.text}`
      );
      return;
    }
    later(retryDelayMs(failures), {
      ...envelope,
      // A delivery that never reached the handler is not one of its attempts.
      attempt: outcome ? envelope.attempt + 1 : envelope.attempt,
      deliveryCount: outcome ? envelope.deliveryCount + 1 : envelope.deliveryCount,
      failures,
    });
  };

  const dispatch = (envelope: Envelope): void => {
    const p: Promise<void> = deliver(envelope)
      .catch((err) => console.error(`[world-rvf] delivery of ${envelope.messageId} failed: ${String(err)}`))
      .finally(() => inFlight.delete(p));
    inFlight.add(p);
  };

  const later = (ms: number, envelope: Envelope): void => {
    scheduleTimer(ms, () => dispatch(envelope));
  };

  const queue: Queue['queue'] = async (
    queueName: ValidQueueName,
    message: QueuePayload,
    opts?: QueueOptions
  ) => {
    const now = Date.now();
    // Prune expired idempotency entries occasionally
    if (idempotencyCache.size > 2048) {
      for (const [k, v] of idempotencyCache) {
        if (v.expiresAt <= now) idempotencyCache.delete(k);
      }
    }

    if (opts?.idempotencyKey) {
      const existing = idempotencyCache.get(opts.idempotencyKey);
      if (existing && existing.expiresAt > now) {
        return { messageId: existing.messageId };
      }
    }

    const messageId = `msg_${nextUlid()}` as MessageId;
    if (opts?.idempotencyKey) {
      // Dedupe for 10 minutes (exceeds QUEUE_MIN_STEP_KEY_DEDUPE_WINDOW_MS)
      idempotencyCache.set(opts.idempotencyKey, {
        messageId,
        expiresAt: now + 10 * 60_000,
      });
    }

    const createdAtIso = new Date(now).toISOString();
    const delayMs =
      typeof opts?.delaySeconds === 'number' && opts.delaySeconds > 0
        ? Math.min(opts.delaySeconds, MAX_TIMEOUT_SECONDS) * 1000
        : 0;

    const envelope: Envelope = {
      queueName,
      message,
      messageId,
      createdAtIso,
      attempt: 1,
      deliveryCount: 1,
      failures: 0,
    };

    // Invoke messages wait synchronously for the response
    if (isInvoke(message)) {
      let result: unknown;
      if (!closed) {
        const { response, text } = await send(envelope);
        if (response.ok) result = parseBody(text)?.result;
      }
      return { messageId, result } as { messageId: MessageId };
    }

    // On the next macrotask at the earliest, so the caller receives the
    // messageId before the handler runs.
    later(delayMs, envelope);

    return { messageId };
  };

  const createQueueHandler: Queue['createQueueHandler'] = (
    prefix: QueuePrefix,
    handler: QueueHandler
  ) => {
    return async (req: Request): Promise<Response> => {
      const queueName = req.headers.get('x-vqs-queue-name') as ValidQueueName | null;
      const messageId = req.headers.get('x-vqs-message-id') as MessageId | null;
      const attemptRaw = req.headers.get('x-vqs-message-attempt');
      const deliveryCountRaw = req.headers.get('x-vqs-message-delivery-count');
      const createdAtRaw = req.headers.get('x-vqs-message-created-at');
      const invocationStartedAtRaw = req.headers.get('x-workflow-rvf-invocation-started-at');

      if (!queueName || !messageId || !attemptRaw) {
        return Response.json({ error: 'Missing required queue headers' }, { status: 400 });
      }
      if (!queueName.startsWith(prefix)) {
        return Response.json(
          { error: 'Unhandled queue', detail: `Expected prefix "${prefix}", got "${queueName}"` },
          { status: 400 }
        );
      }

      const attempt = Number.parseInt(attemptRaw, 10) || 1;
      const deliveryCount = deliveryCountRaw ? Number.parseInt(deliveryCountRaw, 10) || attempt : attempt;
      const createdAt = createdAtRaw ? new Date(createdAtRaw) : undefined;
      const invocationStartedAt = invocationStartedAtRaw
        ? Number.parseInt(invocationStartedAtRaw, 10)
        : undefined;

      const text = await req.text();
      if (!text) {
        return Response.json({ error: 'Missing request body' }, { status: 400 });
      }

      let body: QueuePayload;
      try {
        body = deserializeQueueMessage(text) as QueuePayload;
      } catch (err) {
        return Response.json({ error: `Invalid JSON body: ${String(err)}` }, { status: 400 });
      }

      const orchestratorRunId = singleOrchestratorRunIdOf(body);
      const release =
        orchestratorRunId !== undefined
          ? await runGate.acquire(`${prefix}${orchestratorRunId}`)
          : undefined;

      try {
        const result = await handler(body, {
          attempt,
          deliveryCount,
          ...(createdAt && !Number.isNaN(createdAt.getTime()) ? { createdAt } : {}),
          ...(invocationStartedAt !== undefined && Number.isFinite(invocationStartedAt)
            ? { invocationStartedAt }
            : {}),
          queueName,
          messageId,
        });

        if (isInvoke(body)) {
          return Response.json({ result });
        }

        if (
          typeof result === 'object' &&
          result !== null &&
          'timeoutSeconds' in result &&
          typeof (result as { timeoutSeconds: unknown }).timeoutSeconds === 'number'
        ) {
          return Response.json({
            timeoutSeconds: Math.min(
              (result as { timeoutSeconds: number }).timeoutSeconds,
              MAX_TIMEOUT_SECONDS
            ),
          });
        }

        return Response.json({ ok: true });
      } catch (err) {
        return Response.json({ error: String(err) }, { status: 500 });
      } finally {
        release?.();
      }
    };
  };

  return {
    queueAuthMode: 'skip',
    getDeploymentId: async () => deploymentId,
    queue,
    createQueueHandler,
    registerHandler(prefix: QueuePrefix, handler: (req: Request) => Promise<Response>) {
      directHandlers.set(prefix, handler);
    },
    registerRoute(prefix: QueuePrefix, path: string) {
      customRoutes.set(prefix, path);
    },
    async close() {
      closed = true;
      for (const t of activeTimers) {
        clearTimeout(t);
      }
      activeTimers.clear();
      if (inFlight.size > 0) {
        await Promise.race([
          Promise.allSettled([...inFlight]),
          new Promise<void>((res) => {
            const t = setTimeout(res, 1_500);
            t.unref?.();
          }),
        ]);
      }
    },
  };
}
