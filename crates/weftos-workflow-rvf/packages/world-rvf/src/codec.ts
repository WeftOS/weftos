/**
 * Binary-safe wire codecs for:
 *  1) TypeScript <-> Rust Live RVF World HTTP API (`__rvf_bytes_b64`)
 *  2) Queue HTTP transport (`__type: 'Uint8Array'` matching `@workflow/world-local`)
 *  3) Date revival for Vercel Workflow SDK v5 entities
 */

const RVF_BYTES_MARKER = '__rvf_bytes_b64';

export function encodeRvfWire(value: unknown): unknown {
  if (value === null || value === undefined) return value;
  if (value instanceof Uint8Array) {
    return { [RVF_BYTES_MARKER]: Buffer.from(value.buffer, value.byteOffset, value.byteLength).toString('base64') };
  }
  if (value instanceof Date) {
    return value.toISOString();
  }
  if (Array.isArray(value)) {
    return value.map(encodeRvfWire);
  }
  if (typeof value === 'object') {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      if (v !== undefined) {
        out[k] = encodeRvfWire(v);
      }
    }
    return out;
  }
  return value;
}

export function decodeRvfWire(value: unknown): unknown {
  if (value === null || value === undefined) return value;
  if (Array.isArray(value)) {
    return value.map(decodeRvfWire);
  }
  if (typeof value === 'object') {
    const obj = value as Record<string, unknown>;
    const keys = Object.keys(obj);
    if (keys.length === 1 && keys[0] === RVF_BYTES_MARKER && typeof obj[RVF_BYTES_MARKER] === 'string') {
      const buf = Buffer.from(obj[RVF_BYTES_MARKER], 'base64');
      // Return a pure Uint8Array (not Buffer subclass) so strict instanceof checks always pass
      const out = new Uint8Array(buf.byteLength);
      out.set(buf);
      return out;
    }
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(obj)) {
      out[k] = decodeRvfWire(v);
    }
    return out;
  }
  return value;
}

const DATE_FIELDS = new Set([
  'createdAt',
  'updatedAt',
  'startedAt',
  'completedAt',
  'retryAfter',
  'resumeAt',
  'expiredAt',
]);

export function reviveEntityDates<T>(entity: T): T {
  if (!entity || typeof entity !== 'object') return entity;
  const obj = entity as Record<string, unknown>;
  for (const field of DATE_FIELDS) {
    const v = obj[field];
    if (typeof v === 'string') {
      const parsed = new Date(v);
      if (!Number.isNaN(parsed.getTime())) {
        obj[field] = parsed;
      }
    }
  }
  // Also revive nested `resumeAt` or `retryAfter` inside `eventData`
  if (obj.eventData && typeof obj.eventData === 'object' && !Array.isArray(obj.eventData)) {
    const ed = obj.eventData as Record<string, unknown>;
    for (const field of ['resumeAt', 'retryAfter']) {
      if (typeof ed[field] === 'string') {
        const parsed = new Date(ed[field] as string);
        if (!Number.isNaN(parsed.getTime())) {
          ed[field] = parsed;
        }
      }
    }
  }
  return entity;
}

/**
 * Queue payload codec matching `@workflow/world-local`'s TypedJsonTransport
 * so `runId` stays top-level JSON and Uint8Array payloads survive HTTP POST losslessly.
 */
export function queueJsonReplacer(_key: string, value: unknown): unknown {
  if (value instanceof Uint8Array) {
    return {
      __type: 'Uint8Array',
      data: Buffer.from(value.buffer, value.byteOffset, value.byteLength).toString('base64'),
    };
  }
  // Buffer.toJSON() turns Buffer into { type: 'Buffer', data: number[] } before replacer runs
  if (
    value &&
    typeof value === 'object' &&
    (value as Record<string, unknown>).type === 'Buffer' &&
    Array.isArray((value as Record<string, unknown>).data)
  ) {
    const buf = Buffer.from((value as { data: number[] }).data);
    return {
      __type: 'Uint8Array',
      data: buf.toString('base64'),
    };
  }
  return value;
}

export function queueJsonReviver(_key: string, value: unknown): unknown {
  if (
    value &&
    typeof value === 'object' &&
    !Array.isArray(value) &&
    (value as Record<string, unknown>).__type === 'Uint8Array' &&
    typeof (value as Record<string, unknown>).data === 'string'
  ) {
    const buf = Buffer.from((value as { data: string }).data, 'base64');
    const out = new Uint8Array(buf.byteLength);
    out.set(buf);
    return out;
  }
  return value;
}

export function serializeQueueMessage(message: unknown): Buffer {
  return Buffer.from(JSON.stringify(message, queueJsonReplacer), 'utf8');
}

export function deserializeQueueMessage(text: string): unknown {
  return JSON.parse(text, queueJsonReviver);
}
