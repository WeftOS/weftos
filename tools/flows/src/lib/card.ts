import { Refused } from '../refuse.js';

export interface Card {
  id: string;
  /** Short key used in branch names and commit subjects. */
  ref: string;
  title: string;
  description: string;
  status: string;
  goalId: string | null;
}

export interface FlowRef {
  name: string;
  version: number;
}

export interface GoalOverride {
  reason: string;
}

export type GoalDecision = { kind: 'goal'; goalId: string } | { kind: 'override'; reason: string };

/** Reads the card's single `Flow: <name>@<version>` line. */
export function parseFlowLine(description: string): FlowRef {
  const lines = description.split(/\r?\n/).filter((line) => /^\s*Flow\s*:/i.test(line));
  if (lines.length === 0) throw new Refused('no-flow-line', 'the card has no "Flow: <name>@<version>" line');
  if (lines.length > 1) throw new Refused('ambiguous-flow-line', 'the card has more than one "Flow:" line');
  const match = /^Flow: ([a-z][a-z0-9-]*)@([1-9][0-9]*)\s*$/.exec(lines[0]!);
  if (!match) throw new Refused('bad-flow-line', `not "Flow: <name>@<version>": ${lines[0]}`);
  return { name: match[1]!, version: Number(match[2]) };
}

/** A human can pause a run from the dashboard with a `Flow-Pause: yes` line. */
export function hasPauseMark(description: string): boolean {
  return /^Flow-Pause: yes\s*$/m.test(description);
}

/** The one place the goal rule is decided (ADR-137 D2). */
export function decideGoal(card: Pick<Card, 'goalId' | 'ref'>, override?: GoalOverride): GoalDecision {
  if (override !== undefined) {
    if (card.goalId) {
      throw new Refused('override-with-goal', `${card.ref} already has a goal; do not pass an override`);
    }
    const reason = typeof override.reason === 'string' ? override.reason.trim() : '';
    if (reason.length === 0) throw new Refused('no-override-reason', 'a goal override needs a reason');
    return { kind: 'override', reason: reason.slice(0, 500) };
  }
  if (card.goalId) return { kind: 'goal', goalId: card.goalId };
  throw new Refused('no-goal', `${card.ref} has no goal: link one, or override with a reason`);
}
