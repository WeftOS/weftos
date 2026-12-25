import { setTimeout as delay } from 'node:timers/promises';
import type { Settings } from '../config.js';
import { submit, takeResponse, type HostRequest, type HostResponse } from '../host/inbox.js';
import { hostPid } from '../host/lock.js';
import { ScriptBoard, type Board } from '../lib/board.js';
import { decideGoal, parseFlowLine, type Card, type GoalOverride } from '../lib/card.js';
import { Refused } from '../refuse.js';
import type { Terminal } from './io.js';

/** Sends a request to the host. With no host it is kept, and delivered on start. */
export async function send(
  settings: Settings,
  terminal: Terminal,
  request: HostRequest,
  timeoutMs = 60_000,
): Promise<HostResponse | null> {
  const id = submit(settings.stateDir, request);
  if (hostPid(settings.stateDir) === null) {
    terminal.print('no flow host is running: the request is queued and delivered when it starts');
    return null;
  }
  for (const end = Date.now() + timeoutMs; Date.now() < end; await delay(100)) {
    const response = takeResponse(settings.stateDir, id);
    if (response) return response;
  }
  throw new Refused('host-silent', 'the flow host did not answer in time; check `status`');
}

export function report(terminal: Terminal, response: HostResponse | null): void {
  if (response && !response.ok) throw new Refused(response.code, response.message);
  if (response) terminal.print(response.message);
}

/** With no goal on a terminal: pick one, which links the card, or override. */
async function chooseGoal(board: Board, card: Card, terminal: Terminal): Promise<{ card: Card; override?: GoalOverride }> {
  if (!terminal.interactive) {
    throw new Refused(
      'no-goal',
      `${card.ref} has no goal. Link one, or pass --override-goal --reason "<why>" (no terminal to ask)`,
    );
  }
  const goals = (await board.goals()).filter((goal) => !['done', 'archived', 'cancelled'].includes(goal.status));
  terminal.print(`${card.ref} has no goal.`);
  goals.forEach((goal, i) => terminal.print(`  ${i + 1}. ${goal.title} [${goal.status}]`));
  terminal.print('  o. start without a goal (override, with a reason)');
  const answer = (await terminal.ask('Choice: ')).trim().toLowerCase();
  if (answer === 'o') return { card, override: { reason: (await terminal.ask('Reason: ')).trim() } };
  const goal = goals[Number(answer) - 1];
  if (!/^[0-9]+$/.test(answer) || !goal) throw new Refused('no-goal', 'no goal chosen; nothing started');
  await board.link(card.id, goal.id);
  terminal.print(`linked ${card.ref} to "${goal.title}"`);
  return { card: { ...card, goalId: goal.id } };
}

export async function startCommand(
  settings: Settings,
  terminal: Terminal,
  ref: string,
  flags: { overrideGoal?: boolean; reason?: string },
): Promise<void> {
  if (flags.overrideGoal === true && flags.reason === undefined) {
    throw new Refused('no-override-reason', '--override-goal needs --reason');
  }
  if (flags.reason !== undefined && flags.overrideGoal !== true) {
    throw new Refused('bad-arguments', '--reason only goes with --override-goal');
  }
  if (hostPid(settings.stateDir) === null) {
    throw new Refused('no-host', 'no flow host is running: start one with `weft-flows serve --target <branch>`');
  }
  const board = new ScriptBoard(settings.boardScript);
  let card = await board.show(ref);
  // Refuse a card that cannot run before asking anything or linking it.
  parseFlowLine(card.description);
  let override = flags.overrideGoal ? { reason: flags.reason! } : undefined;
  if (!card.goalId && !override) ({ card, override } = await chooseGoal(board, card, terminal));
  decideGoal(card, override);
  report(terminal, await send(settings, terminal, { type: 'start', card: card.id, override }, 120_000));
}
