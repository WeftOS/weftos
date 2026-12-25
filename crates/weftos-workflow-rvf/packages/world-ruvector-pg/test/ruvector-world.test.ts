import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { Client, Pool } from 'pg';
import {
  DEFAULT_EMBEDDING_DIM,
  computeLocalHashEmbedding,
  createWorld,
  type RuvectorWorld,
} from '../dist/index.js';

const PG_URL =
  process.env.WORKFLOW_POSTGRES_URL ??
  'postgres://workflow:workflow@127.0.0.1:5439/workflow';

describe('@weftos/world-ruvector-pg', () => {
  let world: RuvectorWorld;
  let pool: Pool;
  const terminalNotifications: Array<{ runId: string; eventType: string }> = [];

  beforeAll(async () => {
    pool = new Pool({ connectionString: PG_URL, max: 4 });
    world = createWorld({
      connectionString: PG_URL,
      skipWorkers: true,
      onTerminalRun: (runId, eventType) => {
        terminalNotifications.push({ runId, eventType });
      },
    });
    await world.ruvector.ensureReady();
  });

  afterAll(async () => {
    await world.close?.();
    await pool.end();
  });

  it('produces deterministic L2-normalized 384-dim embeddings with semantic separation', () => {
    const a = computeLocalHashEmbedding('stripe payment card declined error');
    const b = computeLocalHashEmbedding('stripe payment card declined error');
    const near = computeLocalHashEmbedding('stripe card declined failure');
    const far = computeLocalHashEmbedding('kubernetes pod scheduled gpu cluster');

    expect(a.length).toBe(DEFAULT_EMBEDDING_DIM);
    expect(Array.from(a)).toEqual(Array.from(b));

    const dot = (x: Float32Array, y: Float32Array) => {
      let s = 0;
      for (let i = 0; i < x.length; i++) s += x[i] * y[i];
      return s;
    };

    expect(Math.abs(dot(a, b) - 1.0)).toBeLessThan(1e-5);
    expect(dot(a, near)).toBeGreaterThan(dot(a, far) + 0.25);
  });

  it('indexes workflow traces and recalls failures via ruvector HNSW cosine distance', async () => {
    const prefix = `wrun_rvtest_${Date.now()}`;
    const billingRun = `${prefix}_billing`;
    const k8sRun = `${prefix}_k8s`;

    await world.ruvector.upsertTraceEmbedding({
      runId: billingRun,
      stepId: 'step_stripe_1',
      workflowName: 'billing_pipeline',
      recordKind: 'step_error',
      status: 'failed',
      contentText: 'stripe payment charge card_declined insufficient_funds error',
      metadata: { provider: 'stripe' },
    });

    await world.ruvector.upsertTraceEmbedding({
      runId: k8sRun,
      stepId: 'step_deploy_1',
      workflowName: 'infra_deploy',
      recordKind: 'step_output',
      status: 'completed',
      contentText: 'kubernetes helm rollout cluster gpu node ready',
      metadata: { cluster: 'us-east' },
    });

    await world.ruvector.addCausalEdge({
      srcRunId: billingRun,
      srcStepId: 'step_stripe_1',
      dstRunId: billingRun,
      dstStepId: 'step_retry_2',
      edgeType: 'retried_from',
    });

    const failureHits = await world.ruvector.searchFailures(
      'stripe card declined insufficient funds',
      5,
    );
    expect(failureHits.length).toBeGreaterThan(0);
    expect(failureHits[0].runId).toBe(billingRun);
    expect(failureHits[0].recordKind).toBe('step_error');

    const lineage = await world.ruvector.getCausalLineage(billingRun);
    expect(lineage.some((e) => e.edgeType === 'retried_from')).toBe(true);

    // Clean up test rows
    await pool.query(`DELETE FROM workflow_rv.trace_embeddings WHERE run_id IN ($1, $2)`, [
      billingRun,
      k8sRun,
    ]);
    await pool.query(`DELETE FROM workflow_rv.causal_edges WHERE src_run_id = $1`, [billingRun]);
  });

  it('fires Postgres LISTEN workflow_rv_terminal_run and allows retention purge without FK conflict', async () => {
    const runId = `wrun_notify_${Date.now()}`;
    const listener = new Client({ connectionString: PG_URL });
    await listener.connect();
    await listener.query('LISTEN workflow_rv_terminal_run');

    const notifiedPromise = new Promise<string>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('timed out waiting for NOTIFY')), 5000);
      listener.on('notification', (msg) => {
        if (msg.channel === 'workflow_rv_terminal_run' && msg.payload === runId) {
          clearTimeout(timer);
          resolve(msg.payload);
        }
      });
    });

    // Insert a pending run, index it into workflow_rv, transition to completed, then purge it
    await pool.query(
      `INSERT INTO workflow.workflow_runs (
         id, deployment_id, status, name, attributes, created_at, updated_at, wake_pending
       )
       VALUES ($1, 'postgres', 'pending'::workflow.status, 'retention_smoke', '{}'::jsonb, now(), now(), false)`,
      [runId],
    );

    await world.ruvector.indexRun(runId);

    await pool.query(
      `UPDATE workflow.workflow_runs
       SET status = 'completed'::workflow.status, completed_at = now(), updated_at = now()
       WHERE id = $1`,
      [runId],
    );

    const notifiedRunId = await notifiedPromise;
    expect(notifiedRunId).toBe(runId);

    // Retention purge safety: deleting from workflow.workflow_runs MUST NOT fail due to workflow_rv FK
    const del = await pool.query(`DELETE FROM workflow.workflow_runs WHERE id = $1`, [runId]);
    expect(del.rowCount).toBe(1);

    // Clean up workflow_rv test row and listener
    await pool.query(`DELETE FROM workflow_rv.trace_embeddings WHERE run_id = $1`, [runId]);
    await listener.end();
  });
});
