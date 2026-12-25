import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import type { Terminal } from '../src/cli/io.js';
import { startCommand } from '../src/cli/start.js';
import type { Settings } from '../src/config.js';
import { pendingRequests, respond, type HostRequest } from '../src/host/inbox.js';
import { CARD_ID, GOAL_ID, makeBoard, remove, scratch, testSettings, type StubCard } from './helpers.js';

let dir: string;
let settings: Settings;
let sent: HostRequest[];
let timer: NodeJS.Timeout;

beforeEach(() => {
  dir = scratch();
  settings = testSettings(dir, dir, join(dir, 'd.sock'), { rvfBinary: undefined });
  mkdirSync(settings.stateDir, { recursive: true });
  // Stand in for a running host: a live lock and a loop that answers requests.
  writeFileSync(join(settings.stateDir, 'host.lock'), JSON.stringify({ pid: process.pid }));
  sent = [];
  timer = setInterval(() => {
    for (const { id, request } of pendingRequests(settings.stateDir)) {
      sent.push(request);
      respond(settings.stateDir, id, { ok: true, message: 'started' });
    }
  }, 50);
});
afterEach(() => {
  clearInterval(timer);
  remove(dir);
});

function terminal(interactive: boolean, answers: string[] = []): Terminal {
  return { interactive, print: () => {}, ask: async () => answers.shift() ?? '', askSecret: async () => '' };
}

const run = (card: StubCard, t: Terminal, flags: Parameters<typeof startCommand>[3] = {}) => {
  const board = makeBoard(dir, card);
  return { board, done: startCommand(settings, t, 'demo-card', flags) };
};

describe('start and the goal rule', () => {
  test('a card with a goal starts without questions', async () => {
    const { board, done } = run({}, terminal(false));
    await done;
    expect(sent).toEqual([{ type: 'start', card: CARD_ID }]);
    expect(board.read().writes).toEqual([]);
  });

  test('without a goal on a terminal, picking one links the card', async () => {
    const { board, done } = run({ goal_id: null }, terminal(true, ['1']));
    await done;
    expect(board.read().writes).toEqual([['link', 'harness:demo-card', GOAL_ID]]);
    expect(sent).toHaveLength(1);
  });

  test('without a goal on a terminal, an override carries its reason', async () => {
    const { board, done } = run({ goal_id: null }, terminal(true, ['o', 'urgent fix']));
    await done;
    expect(board.read().writes).toEqual([]);
    expect(sent).toEqual([{ type: 'start', card: CARD_ID, override: { reason: 'urgent fix' } }]);
  });

  test.each([
    ['no terminal and no override', false, [], {}, 'no-goal'],
    ['an override without a reason', false, [], { overrideGoal: true }, 'no-override-reason'],
    ['a reason without the override', false, [], { reason: 'x' }, 'bad-arguments'],
    ['an empty reason', false, [], { overrideGoal: true, reason: ' ' }, 'no-override-reason'],
    ['an empty answer at the prompt', true, [''], {}, 'no-goal'],
    ['an empty reason at the prompt', true, ['o', ''], {}, 'no-override-reason'],
  ] as const)('refuses %s and sends nothing', async (_name, tty, answers, flags, code) => {
    const { board, done } = run({ goal_id: null }, terminal(tty, [...answers]), flags);
    await expect(done).rejects.toMatchObject({ code });
    expect(sent).toEqual([]);
    expect(board.read().writes).toEqual([]);
  });

  test('without a terminal, explicit override and reason are accepted', async () => {
    const { done } = run({ goal_id: null }, terminal(false), { overrideGoal: true, reason: 'spike' });
    await done;
    expect(sent).toEqual([{ type: 'start', card: CARD_ID, override: { reason: 'spike' } }]);
  });

  test('a card without a Flow line is refused before anything is linked', async () => {
    const { board, done } = run({ goal_id: null, description: 'no flow' }, terminal(true, ['1']));
    await expect(done).rejects.toMatchObject({ code: 'no-flow-line' });
    expect(board.read().writes).toEqual([]);
  });
});
