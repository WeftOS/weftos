import { readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { createWorld, type RvfWorld } from '@weftos/world-rvf';
import { HookNotFoundError } from '@workflow/errors';
import { getRun, resumeHook, start } from 'workflow/api';
import { setWorld } from 'workflow/runtime';
import type { Settings } from '../config.js';
import { setContext, type FlowContext } from '../flows/context.js';
import { removeCiLane } from '../jobs/ci-gates.js';
import { JobTable } from '../jobs/table.js';
import type { LauncherName } from '../jobs/types.js';
import { ScriptBoard, type Board } from '../lib/board.js';
import { decideGoal, parseFlowLine, type GoalOverride } from '../lib/card.js';
import { DaemonChain, type Chain } from '../lib/chain.js';
import { loadFlows, parseFlowId, type Flows } from '../lib/flows.js';
import { assertMergeTarget, branchSha } from '../lib/git.js';
import { RunRegistry, type RunRecord, type RunSeed } from '../lib/runs.js';
import { isRefused, Refused } from '../refuse.js';
import { holdDeliveries } from './gate.js';
import { assertMergedCode } from './guard.js';
import { pendingRequests, respond, type HostRequest } from './inbox.js';
import { acquireHostLock } from './lock.js';

export interface HostOptions {
  settings: Settings;
  target: string;
  agentLauncher?: LauncherName;
  stubScript?: string;
  allowUnmergedCode?: boolean;
  log?: (line: string) => void;
}

const FLOW_QUEUE_PREFIX = '__wkf_workflow_';

export class FlowHost {
  private closed = false;
  private loop: Promise<void> = Promise.resolve();
  private reconciledAt = 0;

  private constructor(
    private readonly options: HostOptions,
    private readonly world: RvfWorld,
    private readonly board: Board,
    private readonly chain: Chain,
    private readonly runs: RunRegistry,
    private readonly jobs: JobTable,
    private readonly flows: Flows,
    private readonly release: () => void,
  ) {}

  static async open(options: HostOptions): Promise<FlowHost> {
    const { settings, target } = options;
    assertMergeTarget(target);
    const agentLauncher = options.agentLauncher ?? 'claude';
    if (agentLauncher === 'stub' && !options.stubScript) {
      throw new Refused('no-stub', 'the stub launcher needs --stub <script>');
    }
    if (agentLauncher === 'claude' && (!settings.ciScriptsDir || !settings.ciHost)) {
      throw new Refused('no-ci', 'gate jobs need WEFT_FLOWS_CI_DIR and WEFT_FLOWS_CI_HOST');
    }
    if (!settings.projectId) {
      throw new Refused('no-project', 'no .weftos/project.toml id in the main checkout; set WEFT_FLOWS_PROJECT_ID');
    }
    await branchSha(settings.repo, target);
    if (!options.allowUnmergedCode) await assertMergedCode(settings.codeDir, settings.worktreesDir, target);
    const release = acquireHostLock(settings.stateDir);
    let opened: RvfWorld | undefined;
    try {
      const rvfPath = join(settings.stateDir, 'flows.rvf');
      await stopOrphanStore(rvfPath);
      // Save each step's result before the next step starts. With the SDK's run-ahead
      // on, a kill repeats steps that had already finished (claim, note, merge).
      process.env.WORKFLOW_RUN_AHEAD_DEPTH = '0';
      process.env.WORKFLOW_OPTIMISTIC_INLINE_START = '0';
      // Explicit, so no environment setting can turn the host's recovery off.
      const world = createWorld({ rvfPath, binaryPath: settings.rvfBinary, recoverActiveRuns: true });
      opened = world;
      setWorld(world);
      const board = new ScriptBoard(settings.boardScript);
      const chain = new DaemonChain(settings.daemonSocket, settings.projectId);
      const runs = new RunRegistry(join(settings.stateDir, 'runs.json'));
      const jobs = new JobTable(join(settings.stateDir, 'jobs'), join(settings.codeDir, 'dist/jobs/runner.js'));
      const context: FlowContext = {
        config: {
          target,
          ownerPin: settings.ownerPin,
          repo: settings.repo,
          worktreesDir: settings.worktreesDir,
          agentLauncher,
          gateLauncher: agentLauncher === 'stub' ? 'stub' : 'ci',
          agentModel: settings.agentModel,
          claudeBin: settings.claudeBin,
          stubScript: options.stubScript,
          ciScriptsDir: settings.ciScriptsDir,
          ciHost: settings.ciHost,
          ciSeedLane: settings.ciSeedLane,
        },
        board,
        chain,
        runs,
        jobs,
        witnessRoot: async () => (await world.rvf.stats()).witnessRootHex,
      };
      setContext(context);
      const bundle = join(settings.codeDir, '.well-known/workflow/v1/flow.mjs');
      const { POST } = (await import(pathToFileURL(bundle).href)) as { POST: (r: Request) => Promise<Response> };
      const host = new FlowHost(options, world, board, chain, runs, jobs, loadFlows(settings.codeDir), release);
      // Handed to the queue directly: the flow route is never served over HTTP.
      world.registerHandler!(
        FLOW_QUEUE_PREFIX,
        holdDeliveries(POST, (runId) => {
          const run = runs.get(runId);
          return run !== undefined && host.held(run);
        }),
      );
      for (const run of runs.all().filter((r) => !r.outcome && host.held(r))) {
        host.log(`held ${run.cardRef} (${run.runId}): ${run.flow} changed since it started`);
      }
      // Re-queues every open run, so the route above must be in place first.
      await world.start();
      host.loop = host.run();
      return host;
    } catch (error) {
      await opened?.close().catch(() => {});
      release();
      throw error;
    }
  }

  private log(line: string): void {
    (this.options.log ?? console.log)(line);
  }

  /** A run whose flow source changed is held: replaying it could diverge. */
  private held(run: RunRecord): boolean {
    try {
      return this.flows(parseFlowId(run.flow)).digest !== run.flowDigest;
    } catch {
      return true; // The version is gone.
    }
  }

  private async run(): Promise<void> {
    while (!this.closed) {
      let pause = 200;
      try {
        await this.tick();
      } catch (error) {
        this.log(`host tick failed: ${String(error)}`);
        pause = 5_000;
      }
      await delay(pause);
    }
  }

  private async tick(): Promise<void> {
    const { stateDir } = this.options.settings;
    for (const { id, request } of pendingRequests(stateDir)) {
      try {
        const message = await this.handle(request);
        respond(stateDir, id, { ok: true, message });
      } catch (error) {
        const code = isRefused(error) ? error.code : 'error';
        respond(stateDir, id, { ok: false, code, message: error instanceof Error ? error.message : String(error) });
        this.log(`${request.type} ${request.card} refused: ${String(error)}`);
      }
    }
    this.jobs.sweep();
    await this.signalFinishedJobs();
    if (Date.now() - this.reconciledAt > 2_000) {
      this.reconciledAt = Date.now();
      await this.reconcile();
    }
  }

  /** A job that finished before its hook was ready is signalled again. */
  private async signalFinishedJobs(): Promise<void> {
    for (const spec of this.jobs.unacked()) {
      const run = this.runs.get(spec.runId);
      if (!run || run.outcome) this.jobs.ack(spec.key);
      else if (!this.held(run)) {
        try {
          await resumeHook(`job:${spec.key}`, { key: spec.key });
          this.jobs.ack(spec.key);
        } catch (error) {
          if (!HookNotFoundError.is(error)) this.log(`could not signal ${spec.key}: ${String(error)}`);
        }
      }
    }
  }

  /** Closes records of runs that ended without reaching their end step. */
  private async reconcile(): Promise<void> {
    // The World does not replace a store server that dies under a live host.
    await this.world.rvf.stats().catch((error) => {
      throw new Error(`the store server is not answering, restart the flow host: ${String(error)}`);
    });
    // No agent outlives its run, even one started as the run was cancelled.
    for (const spec of this.jobs.list()) {
      if (this.runs.get(spec.runId)?.outcome && !this.jobs.result(spec.key)) {
        this.jobs.stop(spec.key, 'cancelled', 'the run has ended');
      }
    }
    for (const run of this.runs.all().filter((r) => !r.outcome)) {
      const status = await getRun(run.runId).status;
      if (status !== 'failed' && status !== 'cancelled') continue;
      if (this.runs.require(run.runId).outcome) continue;
      await this.finish(run, status, `the run ${status} without finishing its end step`);
    }
  }

  private async finish(run: RunRecord, outcome: 'failed' | 'cancelled', detail: string): Promise<void> {
    await this.chain.record({
      kind: 'flow.run.end',
      entries: [`run=${run.runId}`, `card=${run.cardId}`, `outcome=${outcome}`],
      hashAfter: (await this.world.rvf.stats()).witnessRootHex,
    });
    this.runs.patch(run.runId, { outcome, detail, phase: outcome, pending: undefined });
    await this.board.note(run.cardId, `Flow run ${outcome}: ${detail.slice(0, 240)}`).catch((e) => this.log(String(e)));
    if (this.runs.require(run.runId).marks?.includes('claim')) {
      await this.board.release(run.cardId).catch((e) => this.log(String(e)));
    }
  }

  private openRun(card: string): RunRecord {
    const run = this.runs.latest(card);
    if (!run || run.outcome) throw new Refused('no-open-run', `${card} has no open run`);
    return run;
  }

  private async handle(request: HostRequest): Promise<string> {
    if (request.type === 'start') return this.start(request.card, request.override);
    const run = this.openRun(request.card);
    if (request.type === 'cancel') return this.cancel(run);
    if (request.type === 'pause') {
      this.runs.patch(run.runId, { paused: true });
      return `${run.cardRef} will pause before its next job`;
    }
    if (this.held(run)) throw new Refused('held', `${run.flow} changed since this run started`);
    if (request.type === 'resume') {
      const waiting = run.paused === true || run.phase === 'paused' || run.phase === 'awaiting-owner';
      if (!waiting) throw new Refused('not-waiting', `${run.cardRef} is not paused or waiting for the owner`);
      this.runs.patch(run.runId, { paused: false });
      if (run.phase === 'paused' || run.phase === 'awaiting-owner') {
        await resumeHook(`control:${run.runId}`, { nudge: true });
      }
      return `${run.cardRef} resumed`;
    }
    if (request.type === 'approval') {
      if (run.phase !== 'awaiting-approval') {
        throw new Refused('not-awaiting', `${run.cardRef} is not waiting for an approval`);
      }
      await resumeHook(`approval:${run.runId}`, request.signal);
      return `signature delivered to ${run.cardRef}; the flow verifies it`;
    }
    throw new Refused('bad-request', 'unknown request');
  }

  private async start(cardRef: string, override?: GoalOverride): Promise<string> {
    const { settings, target } = this.options;
    const card = await this.board.show(cardRef);
    if (card.status === 'done') throw new Refused('card-done', `${card.ref} is already done`);
    const flow = this.flows(parseFlowLine(card.description));
    const goal = decideGoal(card, override);
    const open = this.runs.openFor(card.id);
    if (open) throw new Refused('run-open', `${card.ref} already has an open run (${open.runId})`);
    if (card.status !== 'todo') {
      throw new Refused(
        'card-busy',
        `${card.ref} is ${card.status}; free it first: node scripts/dashboard-board.mjs move ${card.id} todo`,
      );
    }
    await this.chain.check();
    const seed: RunSeed = {
      cardId: card.id,
      cardRef: card.ref,
      title: card.title,
      description: card.description,
      flow: flow.id,
      flowDigest: flow.digest,
      targetBranch: target,
      goal,
      startedAt: new Date().toISOString(),
    };
    const run = await start({ workflowId: flow.workflowId }, [{ seed, jobDeadlineMs: settings.jobDeadlineMs }]);
    this.runs.add({ ...seed, runId: run.runId, phase: 'started' });
    return `started ${flow.id} for ${card.ref}: ${run.runId}`;
  }

  private async cancel(run: RunRecord): Promise<string> {
    await getRun(run.runId).cancel();
    for (const spec of this.jobs.list().filter((s) => s.runId === run.runId)) {
      this.jobs.stop(spec.key, 'cancelled', 'the run was cancelled');
      if (spec.ci) await removeCiLane(spec.ci.host, spec.ci.lane).catch((e) => this.log(String(e)));
    }
    await this.finish(run, 'cancelled', 'cancelled from the command line');
    return `cancelled ${run.cardRef} (${run.runId})`;
  }

  /** Stops the loop and the store. Detached jobs keep running. */
  async close(): Promise<void> {
    this.closed = true;
    await this.loop;
    await this.world.close();
    setContext(undefined);
    setWorld(undefined);
    this.release();
  }
}

/** A killed host leaves its store server running; this host replaces it. */
async function stopOrphanStore(rvfPath: string): Promise<void> {
  const discovery = `${rvfPath}.server.json`;
  let found: { url?: string; token?: string };
  try {
    found = JSON.parse(readFileSync(discovery, 'utf8'));
  } catch {
    return;
  }
  if (!found.url?.startsWith('http://127.0.0.1:') || !found.token) return;
  const headers = { authorization: `Bearer ${found.token}` };
  try {
    await fetch(`${found.url}/v1/shutdown`, { method: 'POST', headers, signal: AbortSignal.timeout(2_000) });
    for (let i = 0; i < 50; i++) {
      await fetch(`${found.url}/v1/health`, { headers, signal: AbortSignal.timeout(500) });
      await delay(100);
    }
  } catch {
    // Not reachable: gone.
  }
  try {
    unlinkSync(discovery);
  } catch {
    // The server removed it.
  }
}
