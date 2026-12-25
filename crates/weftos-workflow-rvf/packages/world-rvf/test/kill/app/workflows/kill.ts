/** Workflows the kill tests crash in the middle of. */
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { createHook, RetryableError, sleep } from 'workflow';

/** Records that a step body ran this far. The test reads it back. */
function note(dir: string, line: string): void {
  appendFileSync(join(dir, 'effects.log'), `${line}\n`);
}

async function effect(dir: string, name: string): Promise<string> {
  'use step';
  note(dir, name);
  return name;
}

/** Stays in flight until the test creates `<dir>/release`. */
async function gated(dir: string, name: string): Promise<string> {
  'use step';
  note(dir, `${name}:start`);
  while (!existsSync(join(dir, 'release'))) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  note(dir, `${name}:done`);
  return name;
}

async function gatedNoRetry(dir: string): Promise<string> {
  'use step';
  note(dir, 'once:start');
  while (!existsSync(join(dir, 'release'))) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  note(dir, 'once:done');
  return 'once';
}
gatedNoRetry.maxRetries = 0;

async function flaky(dir: string): Promise<string> {
  'use step';
  note(dir, 'flaky:try');
  const tries = readFileSync(join(dir, 'effects.log'), 'utf8').split('flaky:try').length - 1;
  if (tries === 1) throw new RetryableError('not yet', { retryAfter: 8_000 });
  return 'second try';
}

export async function midStep(dir: string) {
  'use workflow';
  const a = await effect(dir, 'a');
  const b = await gated(dir, 'b');
  const c = await effect(dir, 'c');
  return [a, b, c];
}

export async function parallelSteps(dir: string) {
  'use workflow';
  const first = await Promise.all([effect(dir, 'p1'), gated(dir, 'p2'), effect(dir, 'p3')]);
  const last = await effect(dir, 'z');
  return [...first, last];
}

export async function sleeper(dir: string, duration: number) {
  'use workflow';
  await effect(dir, 'before');
  await sleep(duration);
  await effect(dir, 'after');
  return 'woke';
}

export async function hooked(dir: string, token: string) {
  'use workflow';
  await effect(dir, 'before');
  const hook = createHook<{ answer: string }>({ token });
  const { answer } = await hook;
  await effect(dir, `after:${answer}`);
  return answer;
}

export async function retrying(dir: string) {
  'use workflow';
  return await flaky(dir);
}

export async function noRetries(dir: string) {
  'use workflow';
  try {
    return await gatedNoRetry(dir);
  } catch (error) {
    return `failed: ${(error as Error).message}`;
  }
}
