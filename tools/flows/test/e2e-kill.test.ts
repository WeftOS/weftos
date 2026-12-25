// ADR-137 kill tests: the flow host runs as its own process and is killed with
// SIGKILL, then started again on the same store.
import { spawn, type ChildProcess } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, test } from 'vitest';
import { submit, takeResponse } from '../src/host/inbox.js';
import { JobTable } from '../src/jobs/table.js';
import { signApproval } from '../src/lib/approval.js';
import { RunRegistry } from '../src/lib/runs.js';
import {
  CARD_ID, PROJECT_ID, fakeDaemon, FLOWS_DIR, git, makeBoard, makeRepo, PASSPHRASE, remove, rvfBinary, scratch,
  STUB_LANE, stubFiles, TARGET, until,
} from './helpers.js';

const cleanups: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()!();
});

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

async function rig(scenario: object, env: Record<string, string> = {}) {
  const dir = scratch();
  cleanups.push(() => remove(dir));
  const { repo, privatePem } = makeRepo(dir);
  const board = makeBoard(dir);
  const stub = stubFiles(dir, scenario);
  const daemon = await fakeDaemon(dir);
  cleanups.push(() => void daemon.server.close());
  const stateDir = join(dir, 'state');
  const childEnv = {
    ...process.env,
    WEFT_FLOWS_STATE_DIR: stateDir,
    WEFT_FLOWS_WORKTREES: join(dir, 'wt'),
    WEFT_FLOWS_BOARD_SCRIPT: join(FLOWS_DIR, 'test/fixtures/stub-board.mjs'),
    WEFT_FLOWS_DAEMON_SOCKET: daemon.socket,
    WEFT_FLOWS_PROJECT_ID: PROJECT_ID,
    WEFT_FLOWS_OWNER_PIN: join(dir, 'owner.pub'),
    WORKFLOW_RVF_BINARY: rvfBinary(),
    ...env,
  };
  let host: ChildProcess | undefined;
  let output = '';
  const startHost = async () => {
    output = '';
    host = spawn(
      process.execPath,
      [join(FLOWS_DIR, 'bin/weft-flows.mjs'), 'serve', '--repo', repo, '--target', TARGET,
        '--launcher', 'stub', '--stub', STUB_LANE, '--allow-unmerged-code'],
      // Its own process group, so the host and its store server can be killed together.
      { env: childEnv, stdio: ['ignore', 'pipe', 'pipe'], detached: true },
    );
    host.stdout!.on('data', (chunk) => (output += chunk));
    host.stderr!.on('data', (chunk) => (output += chunk));
    await until('the host', () => output.includes('flow host ready'));
  };
  const stopHost = async (signal: 'SIGKILL' | 'SIGTERM', what: 'host' | 'group' = 'host') => {
    const child = host!;
    if (child.exitCode !== null || child.signalCode !== null) return;
    const gone = new Promise((done) => child.once('exit', done));
    process.kill(what === 'group' ? -child.pid! : child.pid!, signal);
    await gone;
  };
  cleanups.push(async () => {
    // A graceful stop takes the store server down with the host.
    if (host?.signalCode || host?.exitCode !== null) await startHost();
    await stopHost('SIGTERM');
  });
  const runs = new RunRegistry(join(stateDir, 'runs.json'));
  const run = () => runs.latest(CARD_ID);
  const phase = (what: string) =>
    until(what, () => (run()?.phase === what || run()?.outcome === what ? run() : undefined), 180_000).catch((error) => {
      throw new Error(`${error.message}; run=${JSON.stringify(run())}; host=${output}`);
    });
  const approve = () => {
    const record = run()!;
    const sha = record.pending!.sha;
    const signature = signApproval(privatePem, PASSPHRASE, { runId: record.runId, cardId: CARD_ID, action: 'approve', sha, target: TARGET });
    submit(stateDir, { type: 'approval', card: CARD_ID, signal: { action: 'approve', sha, signature } });
  };
  const start = () => submit(stateDir, { type: 'start', card: CARD_ID });
  const storePid = () =>
    (JSON.parse(readFileSync(join(stateDir, 'flows.rvf.server.json'), 'utf8')) as { pid: number }).pid;
  const jobs = () => new JobTable(join(stateDir, 'jobs'), join(FLOWS_DIR, 'dist/jobs/runner.js'));
  const writes = (kind: string) => board.read().writes.filter((w) => w[0] === kind);
  const chained = (kind: string) => daemon.records.filter((c) => c.kind === kind);
  return {
    repo, stateDir, runs, board, daemon, startHost, stopHost, start, run, phase, approve, stub, storePid, jobs, writes,
    chained, output: () => output,
  };
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

describe('the flow host killed with SIGKILL', () => {
  test.each([
    { name: 'the host alone', what: 'host' as const, finishWhileDown: false },
    { name: 'the host and its store server', what: 'group' as const, finishWhileDown: false },
    { name: 'the job finishing while nothing is up', what: 'group' as const, finishWhileDown: true },
  ])('during an agent wait, killing $name: one job per step', async ({ what, finishWhileDown }) => {
    // The host must recover even where the environment turns World recovery off.
    const r = await rig({ sleepMs: { build: 8_000 } }, { WORKFLOW_RVF_RECOVER_ACTIVE_RUNS: '0' });
    await r.startHost();
    r.start();
    await until('the build', () => r.stub.jobs().length === 1 && r.run()?.phase === 'build 0');
    const key = r.stub.jobs()[0]!.key;
    const store = r.storePid();
    await r.stopHost('SIGKILL', what);
    if (what === 'group') await until('the store server to die', () => !alive(store));
    else expect(alive(store)).toBe(true);
    expect(r.jobs().result(key)).toBeNull(); // the agent outlives the host
    if (finishWhileDown) await until('the job to finish', () => r.jobs().result(key));
    await r.startHost();
    await r.phase('awaiting-approval');
    r.approve();
    await r.phase('done');
    const keys = r.stub.jobs().map((job) => job.key);
    expect(r.stub.jobs().map((job) => job.kind)).toEqual(['build', 'gates', 'review']);
    expect(new Set(keys).size).toBe(keys.length);
    expect(git(r.repo, 'show', `${TARGET}:feature.txt`)).toBe('attempt 0');
    expect(git(r.repo, 'rev-list', '--merges', '--count', TARGET)).toBe('1');
    expect(r.writes('claim')).toHaveLength(1);
    expect(r.writes('done')).toHaveLength(1);
    for (const kind of ['flow.run.start', 'flow.approval', 'flow.run.end']) {
      expect(r.chained(kind), kind).toHaveLength(1);
    }
  });

  test('a run whose flow changed is not replayed, until its version is hosted again', async () => {
    const r = await rig({ sleepMs: { build: 120_000, fix: 120_000 } }, { WEFT_FLOWS_JOB_DEADLINE_MIN: '0.05' });
    await r.startHost();
    r.start();
    await until('the build', () => r.stub.jobs().length === 1 && r.run()?.phase === 'build 0');
    const { runId, flowDigest } = r.run()!;
    const key = r.stub.jobs()[0]!.key;
    await r.stopHost('SIGKILL');
    // Stands in for edited flow source: the host's digest no longer matches the run's.
    r.runs.patch(runId, { flowDigest: 'changed' });
    await r.startHost();
    expect(r.output()).toContain('held ');
    const request = submit(r.stateDir, { type: 'resume', card: CARD_ID });
    const reply = await until('the refusal', () => takeResponse(r.stateDir, request));
    expect(reply).toMatchObject({ ok: false, code: 'held' });
    await sleep(5_000); // past the deadline: a replay would expire the job
    expect(r.jobs().result(key)).toBeNull();
    expect(r.stub.jobs()).toHaveLength(1);
    expect(r.run()?.phase).toBe('build 0');

    await r.stopHost('SIGKILL');
    r.runs.patch(runId, { flowDigest });
    await r.startHost();
    await until('the deadline to apply', () => r.jobs().result(key)?.status === 'expired');
    submit(r.stateDir, { type: 'cancel', card: CARD_ID });
    await r.phase('cancelled');
  });

  test('when only the store server dies, the host says to restart it, and the restart recovers', async () => {
    const r = await rig({});
    await r.startHost();
    r.start();
    await r.phase('awaiting-approval');
    process.kill(r.storePid(), 'SIGKILL');
    await until('the warning', () => r.output().includes('restart the flow host'));
    await r.stopHost('SIGKILL');
    await r.startHost();
    r.approve();
    await r.phase('done');
    expect(r.stub.jobs()).toHaveLength(3);
  });

  test('during an approval wait, with the signature sent while it is down', async () => {
    const r = await rig({});
    await r.startHost();
    r.start();
    await r.phase('awaiting-approval');
    await r.stopHost('SIGKILL');
    r.approve();
    await r.startHost();
    await r.phase('done');
    expect(r.stub.jobs()).toHaveLength(3);
    expect(git(r.repo, 'rev-list', '--merges', '--count', TARGET)).toBe('1');
    expect(r.daemon.records.filter((c) => c.kind === 'flow.run.end')).toHaveLength(1);
  });

  test('with a deadline passing while it is down', async () => {
    const r = await rig({ sleepMs: { build: 120_000, fix: 120_000 } }, { WEFT_FLOWS_JOB_DEADLINE_MIN: '0.05' });
    await r.startHost();
    r.start();
    await until('the build', () => r.stub.jobs().length === 1);
    await r.stopHost('SIGKILL');
    await sleep(5_000);
    await r.startHost();
    await r.phase('failed');
    expect(r.stub.jobs().map((job) => job.kind)).toEqual(['build', 'fix', 'fix', 'fix']);
  });
});
