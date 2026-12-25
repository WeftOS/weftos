import type { Pool } from 'pg';
import {
  type TextEmbedder,
  detectRuvectorEmbedder,
  formatRuvectorLiteral,
} from './embedder.js';
import { ensureRuvectorSchema } from './schema.js';

export type TraceRecordKind =
  | 'run_summary'
  | 'step_output'
  | 'step_error'
  | 'hook_payload';

export interface TraceSearchOptions {
  limit?: number;
  workflowName?: string;
  recordKind?: TraceRecordKind;
  status?: string;
}

export interface TraceSearchHit {
  id: number;
  runId: string;
  stepId: string;
  workflowName: string;
  recordKind: TraceRecordKind;
  status: string;
  contentText: string;
  embedderId: string;
  distance: number;
  similarity: number;
  metadata: Record<string, unknown>;
  createdAt: Date;
}

export interface CausalEdgeRecord {
  srcRunId: string;
  srcStepId: string;
  dstRunId: string;
  dstStepId: string;
  edgeType: string;
  weight: number;
  metadata: Record<string, unknown>;
}

export interface RvfExportRecord {
  exportId: string;
  runId: string;
  rvfPath: string;
  witnessRootHex: string;
  encryptionMode: string;
  eventCount: number;
  stepCount: number;
  vectorCount: number;
  sealedAt: Date;
}

function summarizeValue(value: unknown, maxLen = 1024): string {
  if (value === null || value === undefined) return '';
  if (typeof value === 'string') return value.slice(0, maxLen);
  if (value instanceof Uint8Array || Buffer.isBuffer(value)) {
    return `[binary:${value.byteLength}B]`;
  }
  try {
    return JSON.stringify(value).slice(0, maxLen);
  } catch {
    return String(value).slice(0, maxLen);
  }
}

export class RuvectorWorkflowIndexer {
  private readonly pool: Pool;
  private embedderPromise?: Promise<TextEmbedder>;
  private schemaReady?: Promise<void>;
  private readonly customEmbedder?: TextEmbedder;

  constructor(pool: Pool, options?: { embedder?: TextEmbedder }) {
    this.pool = pool;
    this.customEmbedder = options?.embedder;
  }

  async ensureReady(): Promise<void> {
    if (!this.schemaReady) {
      this.schemaReady = ensureRuvectorSchema(this.pool);
    }
    await this.schemaReady;
  }

  async getEmbedder(): Promise<TextEmbedder> {
    if (this.customEmbedder) return this.customEmbedder;
    if (!this.embedderPromise) {
      this.embedderPromise = detectRuvectorEmbedder(this.pool);
    }
    return this.embedderPromise;
  }

  async upsertTraceEmbedding(params: {
    runId: string;
    stepId?: string;
    workflowName: string;
    recordKind: TraceRecordKind;
    status: string;
    contentText: string;
    metadata?: Record<string, unknown>;
  }): Promise<void> {
    await this.ensureReady();
    const embedder = await this.getEmbedder();
    const vector = await embedder.embed(params.contentText);
    const vectorLiteral = formatRuvectorLiteral(vector);

    await this.pool.query(
      `INSERT INTO workflow_rv.trace_embeddings (
         run_id, step_id, workflow_name, record_kind, status,
         content_text, embedder_id, embedding, metadata, updated_at
       )
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8::ruvector, $9::jsonb, now())
       ON CONFLICT (run_id, step_id, record_kind)
       DO UPDATE SET
         workflow_name = EXCLUDED.workflow_name,
         status        = EXCLUDED.status,
         content_text  = EXCLUDED.content_text,
         embedder_id   = EXCLUDED.embedder_id,
         embedding     = EXCLUDED.embedding,
         metadata      = EXCLUDED.metadata,
         updated_at    = now()`,
      [
        params.runId,
        params.stepId ?? '',
        params.workflowName,
        params.recordKind,
        params.status,
        params.contentText,
        embedder.id,
        vectorLiteral,
        JSON.stringify(params.metadata ?? {}),
      ],
    );
  }

  async addCausalEdge(edge: Omit<CausalEdgeRecord, 'weight' | 'metadata'> & {
    weight?: number;
    metadata?: Record<string, unknown>;
  }): Promise<void> {
    await this.ensureReady();
    await this.pool.query(
      `INSERT INTO workflow_rv.causal_edges (
         src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type, weight, metadata
       )
       VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb)
       ON CONFLICT (src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type)
       DO UPDATE SET weight = EXCLUDED.weight, metadata = EXCLUDED.metadata`,
      [
        edge.srcRunId,
        edge.srcStepId,
        edge.dstRunId,
        edge.dstStepId,
        edge.edgeType,
        edge.weight ?? 1.0,
        JSON.stringify(edge.metadata ?? {}),
      ],
    );
  }

  /**
   * Indexes a workflow run and all of its steps + step causal sequence edges
   * directly from `workflow.workflow_runs` and `workflow.workflow_steps`.
   */
  async indexRun(runId: string): Promise<{ indexedVectors: number; indexedEdges: number }> {
    await this.ensureReady();

    const runRes = await this.pool.query<{
      id: string;
      name: string;
      status: string;
      input: unknown;
      output: unknown;
      error: string | null;
      error_code: string | null;
      attributes: Record<string, unknown> | null;
      deployment_id: string;
      created_at: Date;
      completed_at: Date | null;
    }>(
      `SELECT id, name, status::text AS status, input, output, error, error_code,
              attributes, deployment_id, created_at, completed_at
       FROM workflow.workflow_runs
       WHERE id = $1`,
      [runId],
    );

    if (runRes.rows.length === 0) {
      return { indexedVectors: 0, indexedEdges: 0 };
    }

    const run = runRes.rows[0];
    let indexedVectors = 0;
    let indexedEdges = 0;

    const runSummaryText = [
      `workflow=${run.name}`,
      `status=${run.status}`,
      run.input ? `input=${summarizeValue(run.input, 512)}` : '',
      run.output ? `output=${summarizeValue(run.output, 512)}` : '',
      run.error ? `error=${run.error.slice(0, 512)}` : '',
      run.error_code ? `error_code=${run.error_code}` : '',
      run.attributes && Object.keys(run.attributes).length > 0
        ? `attributes=${summarizeValue(run.attributes, 256)}`
        : '',
    ]
      .filter(Boolean)
      .join(' | ');

    await this.upsertTraceEmbedding({
      runId: run.id,
      workflowName: run.name,
      recordKind: 'run_summary',
      status: run.status,
      contentText: runSummaryText,
      metadata: {
        deploymentId: run.deployment_id,
        errorCode: run.error_code,
        attributes: run.attributes ?? {},
      },
    });
    indexedVectors++;

    const stepsRes = await this.pool.query<{
      step_id: string;
      step_name: string;
      status: string;
      input: unknown;
      output: unknown;
      error: string | null;
      attempt: number;
      created_at: Date;
    }>(
      `SELECT step_id, step_name, status::text AS status, input, output, error, attempt, created_at
       FROM workflow.workflow_steps
       WHERE run_id = $1
       ORDER BY created_at ASC, step_id ASC`,
      [runId],
    );

    let prevStepId: string | null = null;
    for (const step of stepsRes.rows) {
      const isFailure = step.status === 'failed' || Boolean(step.error);
      const stepText = [
        `workflow=${run.name}`,
        `step=${step.step_name}`,
        `status=${step.status}`,
        `attempt=${step.attempt}`,
        step.input ? `input=${summarizeValue(step.input, 512)}` : '',
        step.output ? `output=${summarizeValue(step.output, 512)}` : '',
        step.error ? `error=${step.error.slice(0, 512)}` : '',
      ]
        .filter(Boolean)
        .join(' | ');

      await this.upsertTraceEmbedding({
        runId: run.id,
        stepId: step.step_id,
        workflowName: run.name,
        recordKind: isFailure ? 'step_error' : 'step_output',
        status: step.status,
        contentText: stepText,
        metadata: {
          stepName: step.step_name,
          attempt: step.attempt,
        },
      });
      indexedVectors++;

      if (prevStepId !== null) {
        await this.addCausalEdge({
          srcRunId: run.id,
          srcStepId: prevStepId,
          dstRunId: run.id,
          dstStepId: step.step_id,
          edgeType: 'step_sequence',
          weight: 1.0,
          metadata: { workflowName: run.name },
        });
        indexedEdges++;
      }
      prevStepId = step.step_id;
    }

    return { indexedVectors, indexedEdges };
  }

  async searchTraces(queryText: string, options?: TraceSearchOptions): Promise<TraceSearchHit[]> {
    await this.ensureReady();
    const embedder = await this.getEmbedder();
    const queryVec = await embedder.embed(queryText);
    const vecLiteral = formatRuvectorLiteral(queryVec);
    const limit = Math.max(1, Math.min(options?.limit ?? 10, 100));

    const where: string[] = [];
    const params: unknown[] = [vecLiteral];

    if (options?.workflowName) {
      params.push(options.workflowName);
      where.push(`workflow_name = $${params.length}`);
    }
    if (options?.recordKind) {
      params.push(options.recordKind);
      where.push(`record_kind = $${params.length}`);
    }
    if (options?.status) {
      params.push(options.status);
      where.push(`status = $${params.length}`);
    }

    params.push(limit);
    const whereClause = where.length > 0 ? `WHERE ${where.join(' AND ')}` : '';

    const res = await this.pool.query<{
      id: string;
      run_id: string;
      step_id: string;
      workflow_name: string;
      record_kind: TraceRecordKind;
      status: string;
      content_text: string;
      embedder_id: string;
      distance: number;
      metadata: Record<string, unknown>;
      created_at: Date;
    }>(
      `SELECT id, run_id, step_id, workflow_name, record_kind, status,
              content_text, embedder_id,
              (embedding <=> $1::ruvector) AS distance,
              metadata, created_at
       FROM workflow_rv.trace_embeddings
       ${whereClause}
       ORDER BY embedding <=> $1::ruvector ASC
       LIMIT $${params.length}`,
      params,
    );

    return res.rows.map((row) => ({
      id: Number(row.id),
      runId: row.run_id,
      stepId: row.step_id,
      workflowName: row.workflow_name,
      recordKind: row.record_kind,
      status: row.status,
      contentText: row.content_text,
      embedderId: row.embedder_id,
      distance: Number(row.distance),
      similarity: 1 - Number(row.distance),
      metadata: row.metadata ?? {},
      createdAt: row.created_at,
    }));
  }

  async searchFailures(queryText: string, limit = 10): Promise<TraceSearchHit[]> {
    return this.searchTraces(queryText, { recordKind: 'step_error', limit });
  }

  async getCausalLineage(runId: string): Promise<CausalEdgeRecord[]> {
    await this.ensureReady();
    const res = await this.pool.query<{
      src_run_id: string;
      src_step_id: string;
      dst_run_id: string;
      dst_step_id: string;
      edge_type: string;
      weight: number;
      metadata: Record<string, unknown>;
    }>(
      `SELECT src_run_id, src_step_id, dst_run_id, dst_step_id, edge_type, weight, metadata
       FROM workflow_rv.causal_edges
       WHERE src_run_id = $1 OR dst_run_id = $1
       ORDER BY id ASC`,
      [runId],
    );

    return res.rows.map((r) => ({
      srcRunId: r.src_run_id,
      srcStepId: r.src_step_id,
      dstRunId: r.dst_run_id,
      dstStepId: r.dst_step_id,
      edgeType: r.edge_type,
      weight: Number(r.weight),
      metadata: r.metadata ?? {},
    }));
  }

  async getExports(runId: string): Promise<RvfExportRecord[]> {
    await this.ensureReady();
    const res = await this.pool.query<{
      export_id: string;
      run_id: string;
      rvf_path: string;
      witness_root: Buffer;
      encryption_mode: string;
      event_count: number;
      step_count: number;
      vector_count: number;
      sealed_at: Date;
    }>(
      `SELECT export_id, run_id, rvf_path, witness_root, encryption_mode,
              event_count, step_count, vector_count, sealed_at
       FROM workflow_rv.rvf_exports
       WHERE run_id = $1
       ORDER BY sealed_at DESC`,
      [runId],
    );

    return res.rows.map((r) => ({
      exportId: r.export_id,
      runId: r.run_id,
      rvfPath: r.rvf_path,
      witnessRootHex: r.witness_root.toString('hex'),
      encryptionMode: r.encryption_mode,
      eventCount: Number(r.event_count),
      stepCount: Number(r.step_count),
      vectorCount: Number(r.vector_count),
      sealedAt: r.sealed_at,
    }));
  }
}
