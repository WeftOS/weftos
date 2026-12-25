import { afterEach, describe, expect, test } from 'vitest';
import { createWorld } from '../dist/index.js';
import { retryDelayMs } from '../dist/queue.js';

const ENV = 'WORKFLOW_RVF_RECOVER_ACTIVE_RUNS';

afterEach(() => {
  delete process.env[ENV];
});

describe('recovery settings', () => {
  test.each(['yes', 'off', '2'])('%s is refused rather than guessed at', (raw) => {
    process.env[ENV] = raw;
    expect(() => createWorld({ rvfPath: 'unused.rvf' })).toThrow(ENV);
  });

  test.each(['', '0', '1', 'true', 'FALSE'])('%j is accepted', (raw) => {
    process.env[ENV] = raw;
    expect(() => createWorld({ rvfPath: 'unused.rvf' })).not.toThrow();
  });

  test('retries stay quick at first and are capped', () => {
    expect(retryDelayMs(1)).toBe(200);
    expect(retryDelayMs(32)).toBe(5_000);
    expect(retryDelayMs(33)).toBe(10_000);
    expect(retryDelayMs(255)).toBe(60_000);
  });
});
