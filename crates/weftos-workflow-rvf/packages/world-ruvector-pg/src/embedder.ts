import type { Pool } from 'pg';

export const DEFAULT_EMBEDDING_DIM = 384;
export const LOCAL_HASH_EMBEDDER_ID = 'weftos-hash-v1';

export interface TextEmbedder {
  readonly id: string;
  readonly dim: number;
  embed(text: string): Promise<Float32Array>;
}

/**
 * FNV-1a 64-bit hash using BigInt, matching the Rust crate `weftos-workflow-rvf`
 * byte-for-byte so online Postgres HNSW queries and offline `.rvf` queries share
 * the exact same vector space.
 */
function fnv1a64(bytes: Uint8Array, seed = 0xcbf29ce484222325n): bigint {
  let hash = seed;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < bytes.length; i++) {
    hash ^= BigInt(bytes[i]);
    hash = (hash * prime) & mask;
  }
  return hash;
}

const textEncoder = new TextEncoder();

/**
 * Deterministic, zero-dependency, API-key-free 384-dim feature-hashed embedder
 * combining word tokens (weight 2.0) and character 3-grams (weight 1.0) with
 * signed random projections and L2 normalization.
 *
 * Byte-for-byte identical to `LocalHashEmbedder` in `src/embedder.rs`.
 */
export function computeLocalHashEmbedding(
  text: string,
  dim: number = DEFAULT_EMBEDDING_DIM,
): Float32Array {
  const vec = new Float32Array(dim);
  const normalized = text.toLowerCase().trim();
  if (normalized.length === 0) {
    return vec;
  }

  const tokens = normalized.split(/[^a-z0-9_.:/-]+/).filter((t) => t.length > 0);
  const dimBig = BigInt(dim);

  const accumulate = (feature: string, weight: number) => {
    const bytes = textEncoder.encode(feature);
    const h1 = fnv1a64(bytes, 0xcbf29ce484222325n);
    const h2 = fnv1a64(bytes, 0x84222325cbf29ce4n);
    const idx1 = Number(h1 % dimBig);
    const sign1 = ((h1 >> 63n) & 1n) === 0n ? 1.0 : -1.0;
    const idx2 = Number(h2 % dimBig);
    const sign2 = ((h2 >> 63n) & 1n) === 0n ? 1.0 : -1.0;
    vec[idx1] += sign1 * weight;
    vec[idx2] += sign2 * weight * 0.5;
  };

  for (const tok of tokens) {
    accumulate(`w:${tok}`, 2.0);
    if (tok.length >= 3) {
      for (let i = 0; i <= tok.length - 3; i++) {
        accumulate(`g:${tok.slice(i, i + 3)}`, 1.0);
      }
    }
  }

  let normSq = 0;
  for (let i = 0; i < dim; i++) {
    normSq += vec[i] * vec[i];
  }
  if (normSq > 0) {
    const invNorm = 1.0 / Math.sqrt(normSq);
    for (let i = 0; i < dim; i++) {
      vec[i] *= invNorm;
    }
  }
  return vec;
}

export class LocalHashEmbedder implements TextEmbedder {
  readonly id = LOCAL_HASH_EMBEDDER_ID;
  readonly dim: number;

  constructor(dim: number = DEFAULT_EMBEDDING_DIM) {
    this.dim = dim;
  }

  async embed(text: string): Promise<Float32Array> {
    return computeLocalHashEmbedding(text, this.dim);
  }
}

/**
 * Formats a vector as a `ruvector` text literal: `[0.123456,-0.234567,...]`.
 */
export function formatRuvectorLiteral(vec: Float32Array | number[]): string {
  const parts: string[] = new Array(vec.length);
  for (let i = 0; i < vec.length; i++) {
    const v = vec[i];
    parts[i] = Number.isFinite(v) ? String(v) : '0';
  }
  return `[${parts.join(',')}]`;
}

/**
 * Detects whether the connected `ruvector-postgres` instance has in-DB
 * `ruvector_embed` (compiled with `--features embeddings` / fastembed) enabled.
 * Falls back cleanly to `LocalHashEmbedder` on the standard `ruvnet/ruvector-postgres:latest` image.
 */
export async function detectRuvectorEmbedder(
  pool: Pool,
  options?: { model?: string; dim?: number },
): Promise<TextEmbedder> {
  const dim = options?.dim ?? DEFAULT_EMBEDDING_DIM;
  const model = options?.model ?? 'BAAI/bge-small-en-v1.5';

  try {
    const res = await pool.query<{ proname: string; nargs: number }>(
      `SELECT proname, pronargs AS nargs
       FROM pg_proc
       WHERE proname = 'ruvector_embed'
       ORDER BY pronargs DESC
       LIMIT 1`,
    );

    if (res.rows.length > 0) {
      const nargs = Number(res.rows[0].nargs);
      return {
        id: `ruvector-pg-fastembed:${model}`,
        dim,
        async embed(text: string): Promise<Float32Array> {
          const query =
            nargs >= 2
              ? `SELECT ruvector_embed($1::text, $2::text)::real[] AS vec`
              : `SELECT ruvector_embed($1::text)::real[] AS vec`;
          const params = nargs >= 2 ? [model, text] : [text];
          const emb = await pool.query<{ vec: number[] }>(query, params);
          const arr = emb.rows[0]?.vec;
          if (!arr || arr.length === 0) {
            return computeLocalHashEmbedding(text, dim);
          }
          return Float32Array.from(arr);
        },
      };
    }
  } catch {
    // Fall back to deterministic local embedder.
  }

  return new LocalHashEmbedder(dim);
}
