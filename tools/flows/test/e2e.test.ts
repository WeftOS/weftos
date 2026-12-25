// The flow on the real Workflow SDK runtime and the real RVF World, with the stub
// lane, the stub board, a throwaway repository and a throwaway daemon socket.
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, test } from 'vitest';
import type { Settings } from '../src/config.js';
import { FlowHost } from '../src/host/host.js';
import { submit, takeResponse, type HostRequest, type HostResponse } from '../src/host/inbox.js';
import { signApproval, type ApprovalAction, type ApprovalSubject } from '../src/lib/approval.js';
import { RunRegistry, type RunRecord } from '../src/lib/runs.js';
import {
  CARD_ID, fakeDaemon, git, makeBoard, makeRepo, PASSPHRASE, remove, scratch, STUB_LANE, stubFiles,
  TARGET, testSettings, until, type StubCard,
} from './helpers.js';

const cleanups: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()!();
});

async function rig(scenario: object = {}, card: StubCard = {}, extra: Partial<Settings> = {}) {
  const dir = scratch();
  cleanups.push(() => remove(dir));
  const { repo, privatePem } = makeRepo(dir);
  const board = makeBoard(dir, card);
  const stub = stubFiles(dir, scenario);
  const daemon = await fakeDaemon(dir);
  cleanups.push(() => void daemon.server.close());
  const settings = testSettings(dir, repo, daemon.socket, extra);
  const logs: string[] = [];
  const host = await FlowHost.open({
    settings,
    target: TARGET,
    agentLauncher: 'stub',
    stubScript: STUB_LANE,
    allowUnmergedCode: true,
    log: (line) => logs.push(line),
  });
  cleanups.push(() => host.close());
  const runs = new RunRegistry(join(settings.stateDir, 'runs.json'));

  const ask = async (request: HostRequest): Promise<HostResponse> => {
    const id = submit(settings.stateDir, request);
    return until(`an answer to ${request.type}`, () => takeResponse(settings.stateDir, id) ?? undefined);
  };
  const run = (): RunRecord | undefined => runs.latest(CARD_ID);
  const phase = (what: string) =>
    until(
      what,
      () => (run()?.phase === what || run()?.outcome === what ? run() : undefined),
      180_000,
    ).catch((error) => {
      throw new Error(`${error.message}; run=${JSON.stringify(run())}; logs=${logs.join(' | ')}`);
    });
  const signed = (record: RunRecord, action: ApprovalAction, change: Partial<ApprovalSubject> = {}) => {
    const subject = { runId: record.runId, cardId: CARD_ID, action, sha: record.pending!.sha, target: TARGET, ...change };
    return { type: 'approval' as const, card: CARD_ID, signal: { action, sha: subject.sha, signature: signApproval(privatePem, PASSPHRASE, subject) } };
  };
  const kinds = () => stub.jobs().map((job) => job.kind);
  return { repo, board, daemon, settings, ask, run, phase, signed, kinds, stub };
}

const start: HostRequest = { type: 'start', card: CARD_ID };

describe('work-item@1', () => {
  test('a card goes from start to a signed merge, with one job per step', async () => {
    const r = await rig();
    const before = git(r.repo, 'rev-parse', 'master');
    expect(await r.ask(start)).toMatchObject({ ok: true });
    const waiting = await r.phase('awaiting-approval');
    expect(r.kinds()).toEqual(['build', 'gates', 'review']);
    expect(await r.ask(start)).toMatchObject({ ok: false, code: 'run-open' });

    expect(await r.ask(r.signed(waiting, 'approve'))).toMatchObject({ ok: true });
    await r.phase('done');
    expect(git(r.repo, 'show', `${TARGET}:feature.txt`)).toBe('attempt 0');
    expect(git(r.repo, 'log', '-1', '--format=%s', TARGET)).toContain('demo-card: Demo card');
    expect(git(r.repo, 'rev-parse', 'master')).toBe(before);
    expect(r.board.read().cards[0]!.status).toBe('done');
    expect(r.board.read().writes.map((w) => w[0])).toEqual(['claim', 'note', 'done']);
    expect(r.daemon.records.map((c) => c.kind)).toEqual(['flow.run.start', 'flow.approval', 'flow.run.end']);
    expect(r.daemon.records[2]!.hash_after).toMatch(/^[0-9a-f]{64}$/);
    expect(git(r.repo, 'for-each-ref', 'refs/tags')).toBe('');
  });

  test('forged, replayed and wrong-commit approvals do nothing; a signed reject ends the run', async () => {
    const r = await rig();
    await r.ask(start);
    const waiting = await r.phase('awaiting-approval');
    const before = git(r.repo, 'rev-parse', TARGET);
    const good = r.signed(waiting, 'approve');
    const refused = async (request: typeof good, reason: RegExp) => {
      const count = r.daemon.records.filter((c) => c.kind === 'flow.approval').length;
      await r.ask(request);
      await until('the refusal', () => r.daemon.records.filter((c) => c.kind === 'flow.approval').length > count);
      await r.phase('awaiting-approval');
      expect(r.run()!.lastRefusal).toMatch(reason);
      expect(git(r.repo, 'rev-parse', TARGET)).toBe(before);
    };
    await refused({ ...good, signal: { ...good.signal, signature: 'Zm9yZ2Vk' } }, /does not verify/);
    await refused({ ...good, signal: { ...good.signal, signature: '' } }, /does not verify/);
    await refused(r.signed(waiting, 'approve', { sha: 'b'.repeat(40) }), /signed for/);
    // A signature made for another run, presented to this one.
    await refused(r.signed(waiting, 'approve', { runId: 'wrun_01OTHER' }), /does not verify/);
    // A reject signature relabelled as an approval.
    const reject = r.signed(waiting, 'reject');
    await refused({ ...reject, signal: { ...reject.signal, action: 'approve' } }, /does not verify/);

    await r.ask(reject);
    await r.phase('rejected');
    expect(git(r.repo, 'rev-parse', TARGET)).toBe(before);
    expect(r.board.read().cards[0]!.status).toBe('todo');
  });

  test('a failing gate is fixed at most three times', async () => {
    const r = await rig({ failGates: 99 });
    await r.ask(start);
    await r.phase('failed');
    expect(r.kinds()).toEqual(['build', 'gates', 'fix', 'gates', 'fix', 'gates', 'fix', 'gates']);
    expect(r.run()!.detail).toContain('gate test failed');
    expect(git(r.repo, 'ls-tree', '--name-only', TARGET)).not.toContain('feature.txt');
  });

  test('a lane that writes a protected path never reaches the gates or approval', async () => {
    const r = await rig({ writes: 'config/diff-gate-approvals.toml' });
    await r.ask(start);
    await r.phase('failed');
    expect(r.run()!.detail).toContain('not yours to change: config/diff-gate-approvals.toml');
    expect(r.kinds()).toEqual(['build', 'fix', 'fix', 'fix']);
    expect(r.run()!.pending).toBeUndefined();
  });

  test('a gate run that breaks waits for the owner and costs no fix attempt', async () => {
    const r = await rig({ brokenGates: 1 });
    await r.ask(start);
    await r.phase('awaiting-owner');
    expect(r.run()!.detail).toContain('the gates run failed');
    await r.ask({ type: 'resume', card: CARD_ID });
    await r.phase('awaiting-approval');
    expect(r.kinds()).toEqual(['build', 'gates', 'gates', 'review']);
  });

  test('a second run of a card is stopped by the run itself if the host index is lost', async () => {
    const r = await rig();
    await r.ask(start);
    const first = await r.phase('awaiting-approval');
    unlinkSync(join(r.settings.stateDir, 'runs.json'));
    // And someone has put the card back, so the start check passes too.
    const board = JSON.parse(readFileSync(r.board.file, 'utf8'));
    board.cards[0].status = 'todo';
    writeFileSync(r.board.file, JSON.stringify(board));
    await r.ask(start);
    await r.phase('duplicate');
    expect(r.run()!.runId).not.toBe(first.runId);
    expect(r.kinds()).toEqual(['build', 'gates', 'review']);
  });

  test('a second host, a master target and a missing daemon are refused', async () => {
    const r = await rig();
    const open = (target: string) =>
      FlowHost.open({ settings: r.settings, target, agentLauncher: 'stub', stubScript: STUB_LANE, allowUnmergedCode: true });
    await expect(open(TARGET)).rejects.toMatchObject({ code: 'host-running' });
    await expect(open('master')).rejects.toMatchObject({ code: 'protected-target' });
    r.daemon.server.close();
    expect(await r.ask(start)).toMatchObject({ ok: false, code: 'no-daemon' });
    expect(r.run()).toBeUndefined();
  });

  test('a job past its deadline is stopped and counts as a failed attempt', async () => {
    const r = await rig({ sleepMs: { build: 60_000, fix: 60_000 } }, {}, { jobDeadlineMs: 2_000 });
    await r.ask(start);
    await r.phase('failed');
    expect(r.kinds()).toEqual(['build', 'fix', 'fix', 'fix']);
    expect(r.run()!.detail).toContain('expired');
  });

  test('pause holds the next job until resume', async () => {
    const r = await rig({ sleepMs: { build: 1_500 } });
    await r.ask(start);
    await until('the build', () => r.kinds().length === 1);
    expect(await r.ask({ type: 'pause', card: CARD_ID })).toMatchObject({ ok: true });
    await r.phase('paused');
    await new Promise((done) => setTimeout(done, 1_000));
    expect(r.kinds()).toEqual(['build']);
    expect(await r.ask({ type: 'resume', card: CARD_ID })).toMatchObject({ ok: true });
    await r.phase('awaiting-approval');
    expect(r.kinds()).toEqual(['build', 'gates', 'review']);
  });

  test('a failed run hands its card back, so it can run again', async () => {
    const r = await rig({ failGates: 4 });
    await r.ask(start);
    await r.phase('failed');
    expect(r.board.read().cards[0]!.status).toBe('todo');
    expect(await r.ask(start)).toMatchObject({ ok: true });
    await r.phase('awaiting-approval');
  });

  test('a card someone else holds is refused at start', async () => {
    const r = await rig({}, { status: 'in_progress' });
    expect(await r.ask(start)).toMatchObject({ ok: false, code: 'card-busy' });
    expect(r.board.read().writes).toEqual([]);
  });

  test('cancel stops the run and frees the card', async () => {
    const r = await rig({ sleepMs: { build: 60_000 } });
    await r.ask(start);
    await until('the build', () => r.kinds().length === 1);
    const first = r.run()!.runId;
    const { pid } = r.stub.jobs()[0] as unknown as { pid: number };
    expect(await r.ask({ type: 'cancel', card: CARD_ID })).toMatchObject({ ok: true });
    expect(r.run()!.outcome).toBe('cancelled');
    await until('the agent to be killed', () => {
      try {
        process.kill(pid, 0);
        return false;
      } catch {
        return true;
      }
    });
    expect(await r.ask({ type: 'cancel', card: CARD_ID })).toMatchObject({ ok: false, code: 'no-open-run' });
    expect(await r.ask(start)).toMatchObject({ ok: true });
    await until('a second run', () => r.run()!.runId !== first && r.kinds().length === 2);
  });

  test('where only an owner approval clears the gate, the run waits for the owner', async () => {
    const r = await rig({ failGates: 1, ownerGate: true });
    await r.ask(start);
    await r.phase('awaiting-owner');
    // The agent is never asked to get past an owner gate.
    expect(r.kinds()).toEqual(['build', 'gates']);
    expect(await r.ask({ type: 'resume', card: CARD_ID })).toMatchObject({ ok: true });
    await r.phase('awaiting-approval');
    expect(r.kinds()).toEqual(['build', 'gates', 'gates', 'review']);
  });

  test.each([
    ['a card with no Flow line', { description: 'nothing' }, start, 'no-flow-line'],
    ['a flow that does not exist', { description: 'Flow: work-item@9' }, start, 'unknown-flow'],
    ['a card with no goal and no override', { goal_id: null }, start, 'no-goal'],
    ['a done card', { status: 'done' }, start, 'card-done'],
  ])('the host refuses %s', async (_name, card, request, code) => {
    const r = await rig({}, card);
    expect(await r.ask(request)).toMatchObject({ ok: false, code });
    expect(r.run()).toBeUndefined();
    expect(r.board.read().writes).toEqual([]);
  });

  test('an override is noted on the card and the chain', async () => {
    const r = await rig({}, { goal_id: null });
    await r.ask({ type: 'start', card: CARD_ID, override: { reason: 'spike' } });
    await r.phase('awaiting-approval');
    expect(r.board.read().writes.some((w) => w[0] === 'note' && w[2].includes('Override reason: spike'))).toBe(true);
    expect(r.daemon.records[0]!.entries).toContain('goal-override=spike');
  });
});
