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
const MAX_DELIVERY_ATTEMPTS = 5;
const MAX_TIMEOUT_SECONDS = 3600;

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

  const deliver = async (
    queueName: ValidQueueName,
    message: QueuePayload,
    messageId: MessageId,
    createdAtIso: string,
    attempt: number,
    deliveryCount: number
  ): Promise<unknown> => {
    if (closed) return undefined;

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

    let response: Response;
    if (directHandler) {
      const req = new Request(targetUrl, {
        method: 'POST',
        headers,
        body: new Uint8Array(bodyBuf),
      });
      response = await directHandler(req);
    } else {
      response = await fetch(targetUrl, {
        method: 'POST',
        headers,
        body: new Uint8Array(bodyBuf),
      });
    }

    const text = await response.text();
    let parsed: Record<string, unknown> | null = null;
    try {
      parsed = text ? (JSON.parse(text) as Record<string, unknown>) : null;
    } catch {
      parsed = null;
    }

    if (response.ok) {
      // invoke: true returns `{ result }`
      if (
        typeof message === 'object' &&
        message !== null &&
        'invoke' in message &&
        (message as Record<string, unknown>).invoke === true
      ) {
        return parsed?.result;
      }

      // Check for `{ timeoutSeconds: n }` redelivery / handoff
      if (parsed && typeof parsed.timeoutSeconds === 'number' && Number.isFinite(parsed.timeoutSeconds)) {
        const delaySec = Math.min(Math.max(0, parsed.timeoutSeconds), MAX_TIMEOUT_SECONDS);
        const isHandoff = delaySec === 0;
        const nextAttempt = isHandoff ? attempt : attempt + 1;
        const nextDeliveryCount = deliveryCount + 1;

        if (!closed) {
          scheduleTimer(delaySec * 1000, () => {
            const p = deliver(
              queueName,
              message,
              messageId,
              createdAtIso,
              nextAttempt,
              nextDeliveryCount
            )
              .catch(() => {})
              .finally(() => inFlight.delete(p));
            inFlight.add(p);
          });
        }
      }
      return undefined;
    }

    // Retry on transient 5xx failures
    if (response.status >= 500 && attempt < MAX_DELIVERY_ATTEMPTS && !closed) {
      const backoffMs = Math.min(5_000, 200 * 2 ** (attempt - 1));
      scheduleTimer(backoffMs, () => {
        const p = deliver(
          queueName,
          message,
          messageId,
          createdAtIso,
          attempt + 1,
          deliveryCount + 1
        )
          .catch(() => {})
          .finally(() => inFlight.delete(p));
        inFlight.add(p);
      });
    }
    return undefined;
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

    // Invoke messages wait synchronously for the response
    if (
      typeof message === 'object' &&
      message !== null &&
      'invoke' in message &&
      (message as Record<string, unknown>).invoke === true
    ) {
      const result = await deliver(queueName, message, messageId, createdAtIso, 1, 1);
      return { messageId, result } as { messageId: MessageId };
    }

    const launch = () => {
      const p = deliver(queueName, message, messageId, createdAtIso, 1, 1)
        .catch(() => {})
        .finally(() => inFlight.delete(p));
      inFlight.add(p);
    };

    if (delayMs > 0) {
      scheduleTimer(delayMs, launch);
    } else {
      // Queue asynchronously on next macrotask so caller receives messageId before handler executes
      scheduleTimer(0, launch);
    }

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

        if (
          typeof body === 'object' &&
          body !== null &&
          'invoke' in body &&
          (body as Record<string, unknown>).invoke === true
        ) {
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
