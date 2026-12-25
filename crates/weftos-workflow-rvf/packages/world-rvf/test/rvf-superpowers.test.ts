import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { afterEach, describe, expect, test } from 'vitest';
import { createWorld, type RvfWorld } from '../dist/index.js';

const tempDirs: string[] = [];
const openWorlds: RvfWorld[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

function track(world: RvfWorld): RvfWorld {
  openWorlds.push(world);
  return world;
}

afterEach(async () => {
  while (openWorlds.length > 0) {
    const w = openWorlds.pop()!;
    await w.close().catch(() => {});
  }
  while (tempDirs.length > 0) {
    const d = tempDirs.pop()!;
    rmSync(d, { recursive: true, force: true });
  }
});

describe('@weftos/world-rvf native RVF superpowers (zero Postgres, zero SQLite)', () => {
  test('live Copy-on-Write workflow branching diverges a suspended hook into two verified outcomes', async () => {
    const dir = makeTempDir('rvf-cow-fork-');
    const parentPath = join(dir, 'parent.rvf');
    const childPath = join(dir, 'child.rvf');
    const grandchildPath = join(dir, 'grandchild.rvf');

    const parent = track(createWorld({ rvfPath: parentPath }));
    await parent.start?.();

    const runId = 'wrun_cow_canary_001';
    const depId = await parent.getDeploymentId();

    // 1. Start workflow, run pre-flight check step, then pause on a human-approval hook
    await parent.events.create(runId, {
      eventType: 'run_created',
      specVersion: parent.specVersion,
      eventData: {
        deploymentId: depId,
        workflowName: 'canaryRolloutWorkflow',
        input: new TextEncoder().encode(JSON.stringify({ release: 'v0.8.7', region: 'us-east-1' })),
      },
    } as never);
    await parent.events.create(runId, {
      eventType: 'run_started',
      specVersion: parent.specVersion,
    } as never);
    await parent.events.create(runId, {
      eventType: 'step_created',
      correlationId: 'step_preflight',
      specVersion: parent.specVersion,
      eventData: { stepName: 'runCanaryHealthChecks', input: { cluster: 'prod-east' } },
    } as never);
    await parent.events.create(runId, {
      eventType: 'step_started',
      correlationId: 'step_preflight',
      specVersion: parent.specVersion,
    } as never);
    await parent.events.create(runId, {
      eventType: 'step_completed',
      correlationId: 'step_preflight',
      specVersion: parent.specVersion,
      eventData: { result: { errorRate: 0.001, p99Ms: 14 } },
    } as never);
    await parent.events.create(runId, {
      eventType: 'hook_created',
      correlationId: 'hook_release_gate',
      specVersion: parent.specVersion,
      eventData: {
        token: 'approve-canary-v0.8.7',
        metadata: { gate: 'production-promotion' },
      },
    } as never);

    // 2. Copy-on-Write branch the live RVF World mid-workflow!
    const branch = await parent.rvf.branch(childPath);
    expect(branch.isCowChild).toBe(true);
    expect(branch.lineageDepth).toBe(1);
    expect(branch.inheritedRuns).toBe(1);
    expect(branch.inheritedEvents).toBe(6);

    // 3. Resume the SAME suspended hook with Decision A in parent vs Decision B in COW child
    const child = track(createWorld({ rvfPath: childPath }));
    await child.start?.();

    const childStatsBefore = await child.rvf.stats();
    expect(childStatsBefore.isCowChild).toBe(true);
    expect(childStatsBefore.lineageDepth).toBe(1);

    // U5a safety rail: depth-2 COW branching is cleanly rejected
    await expect(child.rvf.branch(grandchildPath)).rejects.toThrow(/depth/i);

    // Parent path: APPROVE
    await parent.events.create(runId, {
      eventType: 'hook_received',
      correlationId: 'hook_release_gate',
      specVersion: parent.specVersion,
      eventData: { payload: { decision: 'APPROVE_100PCT', operator: 'alice' } },
    } as never);
    await parent.events.create(runId, {
      eventType: 'run_completed',
      specVersion: parent.specVersion,
      eventData: { output: new TextEncoder().encode('PROMOTED_TO_100PCT') },
    } as never);

    // COW Child path: ROLLBACK
    await child.events.create(runId, {
      eventType: 'hook_received',
      correlationId: 'hook_release_gate',
      specVersion: child.specVersion,
      eventData: { payload: { decision: 'ROLLBACK_CANARY', operator: 'bob' } },
    } as never);
    await child.events.create(runId, {
      eventType: 'run_completed',
      specVersion: child.specVersion,
      eventData: { output: new TextEncoder().encode('ROLLED_BACK_SAFELY') },
    } as never);

    const parentRun = await parent.runs.get(runId);
    const childRun = await child.runs.get(runId);
    expect(parentRun.status).toBe('completed');
    expect(childRun.status).toBe('completed');
    expect(new TextDecoder().decode(parentRun.output as Uint8Array)).toBe('PROMOTED_TO_100PCT');
    expect(new TextDecoder().decode(childRun.output as Uint8Array)).toBe('ROLLED_BACK_SAFELY');

    // Independent SHAKE-256 witness chains on both branches
    const parentVerify = await parent.rvf.verify();
    const childVerify = await child.rvf.verify();
    expect(parentVerify.verified).toBe(true);
    expect(childVerify.verified).toBe(true);
    expect(parentVerify.witnessRootHex).not.toBe(childVerify.witnessRootHex);
  });

  test('live 3-engine semantic search (HNSW, 1-bit RaBitQ, DiskANN Vamana) over live runs', async () => {
    const dir = makeTempDir('rvf-3engines-');
    const rvfPath = join(dir, 'search.rvf');
    const world = track(createWorld({ rvfPath }));
    await world.start?.();
    const depId = await world.getDeploymentId();

    const scenarios = [
      {
        runId: 'wrun_fraud_401',
        workflowName: 'stripeCardFraudScreening',
        stepName: 'detectCardVelocityAnomaly',
        payload: { merchant: 'eu_retail', alert: 'high_velocity_stolen_credit_card_chargeback' },
      },
      {
        runId: 'wrun_gpu_402',
        workflowName: 'cudaThermalWatchdog',
        stepName: 'throttleH100OverheatNode',
        payload: { rack: 'dc-west-09', alert: 'gpu_h100_temperature_94c_nvlink_thermal_throttle' },
      },
      {
        runId: 'wrun_payroll_403',
        workflowName: 'monthlyPayrollAchBatch',
        stepName: 'reconcileBankWireLedger',
        payload: { ledger: 'us_treasury', alert: 'ach_direct_deposit_settlement_cleared' },
      },
    ];

    for (const sc of scenarios) {
      await world.events.create(sc.runId, {
        eventType: 'run_created',
        specVersion: world.specVersion,
        eventData: { deploymentId: depId, workflowName: sc.workflowName, input: sc.payload },
      } as never);
      await world.events.create(sc.runId, {
        eventType: 'run_started',
        specVersion: world.specVersion,
      } as never);
      await world.events.create(sc.runId, {
        eventType: 'step_created',
        correlationId: `step_${sc.runId}`,
        specVersion: world.specVersion,
        eventData: { stepName: sc.stepName, input: sc.payload },
      } as never);
      await world.events.create(sc.runId, {
        eventType: 'step_started',
        correlationId: `step_${sc.runId}`,
        specVersion: world.specVersion,
      } as never);
      await world.events.create(sc.runId, {
        eventType: 'step_completed',
        correlationId: `step_${sc.runId}`,
        specVersion: world.specVersion,
        eventData: { result: sc.payload },
      } as never);
      await world.events.create(sc.runId, {
        eventType: 'run_completed',
        specVersion: world.specVersion,
        eventData: { output: sc.payload },
      } as never);
    }

    // Query ALL THREE engines live inside the `.rvf` container!
    for (const engine of ['hnsw', 'rabitq', 'diskann'] as const) {
      const hits = await world.rvf.search(
        'cudaThermalWatchdog gpu h100 temperature thermal throttle nvlink',
        { engine, topK: 3 }
      );
      expect(hits.length).toBeGreaterThan(0);
      expect(hits[0].engine).toBe(engine);
      expect(hits[0].runId).toBe('wrun_gpu_402');
    }

    // Filtered DiskANN query for step records only
    const stepHits = await world.rvf.search('stripeCardFraudScreening velocity chargeback', {
      engine: 'diskann',
      topK: 3,
      recordKind: 'step',
      status: 'completed',
    });
    expect(stepHits.length).toBeGreaterThan(0);
    expect(stepHits[0].runId).toBe('wrun_fraud_401');
    expect(stepHits[0].recordKind).toMatch(/^step/);

    const stats = await world.rvf.stats();
    expect(stats.diskannBuilt).toBe(true);
    expect(stats.vectorCount).toBeGreaterThanOrEqual(6);
  });

  test('single-file crash/restart recovery + binary null-byte fidelity + Rust CLI offline verify/query', async () => {
    const dir = makeTempDir('rvf-recovery-');
    const rvfPath = join(dir, 'durable.rvf');
    const binaryPayload = new Uint8Array([0x00, 0x41, 0x00, 0xff, 0x10, 0x00, 0x7f]);

    // Session 1: write run + stream + close completely
    const w1 = createWorld({ rvfPath });
    await w1.start?.();
    const depId = await w1.getDeploymentId();
    await w1.events.create('wrun_durable_001', {
      eventType: 'run_created',
      specVersion: w1.specVersion,
      eventData: { deploymentId: depId, workflowName: 'quantumLedgerCheckpoint', input: binaryPayload },
    } as never);
    await w1.events.create('wrun_durable_001', {
      eventType: 'run_started',
      specVersion: w1.specVersion,
    } as never);
    await w1.streams.write('wrun_durable_001', 'telemetry', new Uint8Array([1, 0, 2, 0, 3]));
    await w1.streams.close('wrun_durable_001', 'telemetry');
    await w1.events.create('wrun_durable_001', {
      eventType: 'run_completed',
      specVersion: w1.specVersion,
      eventData: { output: binaryPayload },
    } as never);
    await w1.close();

    // Session 2: reopen from ONLY the single `.rvf` file
    const w2 = track(createWorld({ rvfPath }));
    await w2.start?.();

    const recovered = await w2.runs.get('wrun_durable_001');
    expect(recovered.status).toBe('completed');
    expect(recovered.output).toBeInstanceOf(Uint8Array);
    expect(Array.from(recovered.output as Uint8Array)).toEqual(Array.from(binaryPayload));

    const streamInfo = await w2.streams.getInfo('wrun_durable_001', 'telemetry');
    expect(streamInfo.done).toBe(true);
    expect(streamInfo.tailIndex).toBe(0);

    const verify = await w2.rvf.verify();
    expect(verify.verified).toBe(true);
    expect(verify.runCount).toBe(1);
    await w2.close();

    // Session 3: inspect the exact same `.rvf` file offline with the Rust CLI!
    const bin =
      process.env.WORKFLOW_RVF_BINARY ??
      resolve(import.meta.dirname, '..', '..', '..', 'target', 'debug', 'weftos-workflow-rvf');
    const cliVerify = JSON.parse(execFileSync(bin, ['live-verify', rvfPath], { encoding: 'utf8' }));
    expect(cliVerify.verified).toBe(true);
    expect(cliVerify.runCount).toBe(1);

    const cliHits = JSON.parse(
      execFileSync(bin, ['live-query', rvfPath, '--text', 'quantumLedgerCheckpoint', '--engine', 'diskann'], {
        encoding: 'utf8',
      })
    );
    expect(cliHits.length).toBeGreaterThan(0);
    expect(cliHits[0].runId).toBe('wrun_durable_001');
  });
});
