// ADR-137 kill tests: the flow host runs as its own process and is killed with
// SIGKILL, then started again on the same store.
import { spawn, type ChildProcess } from 'node:child_process';
import { join } from 'node:path';
import { afterEach, describe, expect, test } from 'vitest';
import { submit } from '../src/host/inbox.js';
import { signApproval } from '../src/lib/approval.js';
import { RunRegistry } from '../src/lib/runs.js';
import {
  CARD_ID, fakeDaemon, FLOWS_DIR, git, makeBoard, makeRepo, PASSPHRASE, remove, rvfBinary, scratch,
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
      { env: childEnv, stdio: ['ignore', 'pipe', 'pipe'] },
    );
    host.stdout!.on('data', (chunk) => (output += chunk));
    host.stderr!.on('data', (chunk) => (output += chunk));
    await until('the host', () => output.includes('flow host ready'));
  };
  const stopHost = async (signal: 'SIGKILL' | 'SIGTERM') => {
    const child = host!;
    if (child.exitCode !== null || child.signalCode !== null) return;
    const gone = new Promise((done) => child.once('exit', done));
    child.kill(signal);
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
    until(what, () => (run()?.phase === what || run()?.outcome === what ? run() : undefined), 60_000).catch((error) => {
      throw new Error(`${error.message}; run=${JSON.stringify(run())}; host=${output}`);
    });
  const approve = () => {
    const record = run()!;
    const sha = record.pending!.sha;
    const signature = signApproval(privatePem, PASSPHRASE, { runId: record.runId, cardId: CARD_ID, action: 'approve', sha });
    submit(stateDir, { type: 'approval', card: CARD_ID, signal: { action: 'approve', sha, signature } });
  };
  const start = () => submit(stateDir, { type: 'start', card: CARD_ID });
  return { repo, board, daemon, startHost, stopHost, start, run, phase, approve, stub };
}

describe('the flow host killed with SIGKILL', () => {
  test('while a job runs: the run finishes with one job per step', async () => {
    const r = await rig({ sleepMs: { build: 4_000 } });
    await r.startHost();
    r.start();
    await until('the build', () => r.stub.jobs().length === 1);
    await r.stopHost('SIGKILL');
    await sleep(500);
    await r.startHost();
    await r.phase('awaiting-approval');
    r.approve();
    await r.phase('done');
    const keys = r.stub.jobs().map((job) => job.key);
    expect(r.stub.jobs().map((job) => job.kind)).toEqual(['build', 'gates', 'review']);
    expect(new Set(keys).size).toBe(keys.length);
    expect(git(r.repo, 'show', `${TARGET}:feature.txt`)).toBe('attempt 0');
    expect(r.board.read().writes.filter((w) => w[0] === 'done')).toHaveLength(1);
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
