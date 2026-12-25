import { describe, expect, test } from 'vitest';
import { decideGoal, hasPauseMark, parseFlowLine } from '../src/lib/card.js';
import { GOAL_ID } from './helpers.js';

const code = (fn: () => unknown) => {
  try {
    fn();
  } catch (error) {
    return (error as { code?: string }).code;
  }
  return 'no refusal';
};

describe('the Flow line', () => {
  test('is read from the description', () => {
    expect(parseFlowLine('text\nFlow: work-item@1\nmore')).toEqual({ name: 'work-item', version: 1 });
  });

  test.each([
    ['no line', 'nothing here', 'no-flow-line'],
    ['no version', 'Flow: work-item', 'bad-flow-line'],
    ['version zero', 'Flow: work-item@0', 'bad-flow-line'],
    ['two lines', 'Flow: work-item@1\nFlow: goal@1', 'ambiguous-flow-line'],
  ])('refuses %s', (_name, description, reason) => {
    expect(code(() => parseFlowLine(description))).toBe(reason);
  });

  test('a pause mark is its own line', () => {
    expect(hasPauseMark('a\nFlow-Pause: yes\n')).toBe(true);
    expect(hasPauseMark('about Flow-Pause: yes inline')).toBe(false);
  });
});

describe('the goal rule', () => {
  test('a card with a goal runs', () => {
    expect(decideGoal({ ref: 'c', goalId: GOAL_ID })).toEqual({ kind: 'goal', goalId: GOAL_ID });
  });

  test('a card without a goal is refused', () => {
    expect(code(() => decideGoal({ ref: 'c', goalId: null }))).toBe('no-goal');
  });

  test('an override needs a reason', () => {
    expect(decideGoal({ ref: 'c', goalId: null }, { reason: ' spike ' })).toEqual({ kind: 'override', reason: 'spike' });
    expect(code(() => decideGoal({ ref: 'c', goalId: null }, { reason: '  ' }))).toBe('no-override-reason');
  });

  test('an override on a card with a goal is refused', () => {
    expect(code(() => decideGoal({ ref: 'c', goalId: GOAL_ID }, { reason: 'x' }))).toBe('override-with-goal');
  });
});
