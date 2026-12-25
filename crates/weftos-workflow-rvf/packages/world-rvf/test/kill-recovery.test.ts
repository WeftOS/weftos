/**
 * Real process kills. Each test SIGKILLs a flow host part-way through a run,
 * starts a new one and checks the caller gets one result.
 *
 * Steps are at least once: the step in flight at the kill runs again.
 */
import { type ChildProcess, execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { afterEach, describe, expect, test } from 'vitest';

const HOST = resolve(import.meta.dirname, 'kill', 'host.mjs');
const WORLD = resolve(import.meta.dirname, '..', 'dist', 'index.js');
const PACKAGE = resolve(import.meta.dirname, '..');

interface HostCase {
  name: string;
  what?: 'group' | 'host';
  env: Record<string, string>;
  restart?: Record<string, string>;
}

interface Event {
  type: string;
  id?: string;
  at: string;
  resumeAt?: string;
}

const hosts: ChildProcess[] = [];
const dirs: string[] = [];

function newDir(): string {
  const dir = mkdtempSync(join(tmpdir(), 'wrvf-kill-'));
  dirs.push(dir);
  return dir;
}

function hostEnv(dir: string, extra: Record<string, string>): NodeJS.ProcessEnv {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    // The store server to run is the caller's choice; every other setting is per test.
    if (key.startsWith('WORKFLOW_') && key !== 'WORKFLOW_RVF_BINARY') delete env[key];
  }
  delete env.PORT;
  return { ...env, WORKFLOW_TARGET_WORLD: WORLD, WORKFLOW_RVF_PATH: join(dir, 'world.rvf'),
    // Save each step before the next starts, so a finished step never runs twice.
    WORKFLOW_RUN_AHEAD_DEPTH: '0', WORKFLOW_OPTIMISTIC_INLINE_START: '0', ...extra };
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function daemonPid(dir: string): number | undefined {
  const path = join(dir, 'world.rvf.server.json');
  return existsSync(path) ? (JSON.parse(readFileSync(path, 'utf8')) as { pid: number }).pid : undefined;
}

async function until<T>(what: string, probe: () => T | Promise<T>, ms = 45_000): Promise<NonNullable<T>> {
  const deadline = Date.now() + ms;
  let last: unknown;
  while (Date.now() < deadline) {
    try {
      const value = await probe();
      if (value) return value as NonNullable<T>;
    } catch (err) {
      last = err;
    }
    await delay(100);
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${String(last)}` : ''}`);
}

async function startHost(dir: string, extra: Record<string, string> = {}) {
  const child = spawn(process.execPath, [HOST], {
    cwd: PACKAGE,
    env: hostEnv(dir, extra),
    stdio: ['ignore', 'pipe', 'pipe'],
    // Its own process group, so the whole host, daemon included, can be killed.
    detached: true,
  });
  hosts.push(child);
  let output = '';
  child.stderr!.on('data', (chunk) => (output += chunk));
  const lines = createInterface({ input: child.stdout! });
  const port = await new Promise<number>((done, fail) => {
    lines.on('line', (line) => {
      output += `${line}\n`;
      if (line.startsWith('{"ready"')) done((JSON.parse(line) as { port: number }).port);
    });
    child.once('exit', (code) => fail(new Error(`host exited ${code}: ${output}`)));
  });

  const call = async <T>(path: string, body?: unknown): Promise<T> => {
    const res = await fetch(`http://127.0.0.1:${port}${path}`, {
      method: body === undefined ? 'GET' : 'POST',
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!res.ok) throw new Error(`${path}: ${res.status} ${await res.text()}\n${output}`);
    return (await res.json()) as T;
  };

  return {
    child,
    output: () => output,
    start: async (name: string, ...args: unknown[]) =>
      (await call<{ runId: string }>('/start', { name, args })).runId,
    resume: (token: string, payload: unknown) => call(`/hooks/${encodeURIComponent(token)}`, payload),
    status: async (runId: string) => (await call<{ status: string }>(`/runs/${runId}`)).status,
    events: (runId: string) => call<Event[]>(`/events/${runId}`),
    result: async (runId: string): Promise<unknown> => {
      await until(`${runId} to complete`, async () => {
        const { status } = await call<{ status: string }>(`/runs/${runId}`);
        if (status === 'failed' || status === 'cancelled') throw new Error(`run ${status}\n${output}`);
        return status === 'completed';
      });
      return (await call<{ value: unknown }>(`/result/${runId}`)).value;
    },
  };
}

/** SIGKILL the host and its daemon, or the host alone, leaving the daemon. */
async function kill(dir: string, child: ChildProcess, what: 'group' | 'host'): Promise<void> {
  const daemon = daemonPid(dir);
  expect(daemon, 'daemon pid').toBeDefined();
  const exited = new Promise((done) => child.once('exit', done));
  process.kill(what === 'group' ? -child.pid! : child.pid!, 'SIGKILL');
  await exited;
  if (what === 'group') await until('the daemon to die', () => !alive(daemon!));
  else expect(alive(daemon!), 'daemon survives a host-only kill').toBe(true);
}

/** Acts on the store from a short-lived process while no host is up. */
function whileDown(dir: string, ...args: string[]): string {
  return execFileSync(process.execPath, [HOST, ...args], {
    cwd: PACKAGE,
    env: hostEnv(dir, {}),
    encoding: 'utf8',
  }).trim();
}

const effects = (dir: string): string[] => {
  const path = join(dir, 'effects.log');
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n') : [];
};
const ran = (dir: string, name: string) => effects(dir).filter((line) => line === name).length;
const release = (dir: string) => writeFileSync(join(dir, 'release'), '');
const count = (events: Event[], type: string) => events.filter((e) => e.type === type).length;

afterEach(async () => {
  for (const child of hosts.splice(0)) {
    if (child.exitCode === null && child.signalCode === null) {
      try {
        process.kill(-child.pid!, 'SIGKILL');
      } catch {
        // already gone
      }
    }
  }
  for (const dir of dirs.splice(0)) {
    // A daemon that outlived its host.
    const daemon = daemonPid(dir);
    if (daemon !== undefined && alive(daemon)) process.kill(daemon, 'SIGKILL');
    rmSync(dir, { recursive: true, force: true });
  }
});

describe('a killed flow host', { timeout: 120_000 }, () => {
  test.each<HostCase>([
    { name: 'with its store server', what: 'group' as const, env: {} },
    { name: 'leaving its store server running', what: 'host' as const, env: {} },
    { name: 'on a spec 8 run', what: 'group' as const, env: { WORKFLOW_SPEC_VERSION: '8' } },
    {
      name: 'before the new host is listening',
      what: 'group' as const,
      env: {},
      restart: { HOST_START_BEFORE_LISTEN: '1' },
    },
  ])('mid-step, $name: the run completes once', async ({ what = 'group', env, restart }) => {
    const dir = newDir();
    const first = await startHost(dir, env);
    const runId = await first.start('midStep', dir);
    await until('the step to be in flight', () => ran(dir, 'b:start') === 1);
    await kill(dir, first.child, what);
    release(dir);

    const second = await startHost(dir, { ...env, ...restart });
    expect(await second.result(runId)).toEqual(['a', 'b', 'c']);
    expect(effects(dir)).toEqual(['a', 'b:start', 'b:start', 'b:done', 'c']);
    const events = await second.events(runId);
    expect(count(events, 'run_completed')).toBe(1);
    expect(count(events, 'step_completed')).toBe(3);
  });

  test('with run-ahead on, a kill still gives one result', async () => {
    const dir = newDir();
    const env = { WORKFLOW_RUN_AHEAD_DEPTH: '10', WORKFLOW_OPTIMISTIC_INLINE_START: '1' };
    const first = await startHost(dir, env);
    const runId = await first.start('midStep', dir);
    await until('the step to be in flight', () => ran(dir, 'b:start') === 1);
    await kill(dir, first.child, 'group');
    release(dir);

    const second = await startHost(dir, env);
    expect(await second.result(runId)).toEqual(['a', 'b', 'c']);
    // A step whose result was not yet saved may run again.
    expect(ran(dir, 'a')).toBeGreaterThanOrEqual(1);
    expect(count(await second.events(runId), 'run_completed')).toBe(1);
  });

  test.each<HostCase>([
    { name: 'inline', env: {} },
    { name: 'from their own messages', env: { WORKFLOW_MAX_INLINE_STEPS: '0' } },
  ])('with parallel steps $name: only the unfinished one runs again', async ({ env }) => {
    const dir = newDir();
    const first = await startHost(dir, env);
    const runId = await first.start('parallelSteps', dir);
    await until('one step in flight and two done', async () => {
      return ran(dir, 'p2:start') === 1 && count(await first.events(runId), 'step_completed') === 2;
    });
    await kill(dir, first.child, 'group');
    release(dir);

    const second = await startHost(dir, env);
    expect(await second.result(runId)).toEqual(['p1', 'p2', 'p3', 'z']);
    for (const once of ['p1', 'p3', 'p2:done', 'z']) expect(ran(dir, once), once).toBe(1);
    expect(ran(dir, 'p2:start')).toBe(2);
    expect(count(await second.events(runId), 'run_completed')).toBe(1);
  });

  test.each([
    { name: 'the deadline is still ahead', downFor: 0 },
    { name: 'the deadline passes while it is down', downFor: 11_000 },
  ])('during a sleep, $name: wakes once and not early', async ({ downFor }) => {
    const dir = newDir();
    const first = await startHost(dir);
    const runId = await first.start('sleeper', dir, 10_000);
    await until('the sleep to start', async () => count(await first.events(runId), 'wait_created') === 1);
    await kill(dir, first.child, 'group');
    await delay(downFor);

    const second = await startHost(dir);
    expect(await second.result(runId)).toBe('woke');
    expect(effects(dir)).toEqual(['before', 'after']);
    const events = await second.events(runId);
    const created = events.find((e) => e.type === 'wait_created')!;
    const completed = events.filter((e) => e.type === 'wait_completed');
    expect(completed).toHaveLength(1);
    expect(Date.parse(completed[0].at)).toBeGreaterThanOrEqual(Date.parse(created.resumeAt!));
    expect(count(events, 'run_completed')).toBe(1);
  });

  test.each([
    { name: 'resumed after the restart', whileItIsDown: false },
    { name: 'resumed while no host is up', whileItIsDown: true },
  ])('during a hook wait, $name: completes once', async ({ whileItIsDown }) => {
    const dir = newDir();
    const token = 'kill-hook';
    const first = await startHost(dir);
    const runId = await first.start('hooked', dir, token);
    await until('the hook to exist', async () => count(await first.events(runId), 'hook_created') === 1);
    await kill(dir, first.child, 'group');
    if (whileItIsDown) whileDown(dir, 'resume', token, JSON.stringify({ answer: 'yes' }));

    const second = await startHost(dir);
    if (!whileItIsDown) await second.resume(token, { answer: 'yes' });
    expect(await second.result(runId)).toBe('yes');
    expect(effects(dir)).toEqual(['before', 'after:yes']);
    const events = await second.events(runId);
    expect(count(events, 'hook_received')).toBe(1);
    expect(count(events, 'run_completed')).toBe(1);
  });

  test('waiting to retry a step: retries after the restart, not early', async () => {
    const dir = newDir();
    const first = await startHost(dir);
    const runId = await first.start('retrying', dir);
    await until('the retry to be scheduled', async () => count(await first.events(runId), 'step_retrying') === 1);
    await kill(dir, first.child, 'group');

    const second = await startHost(dir);
    expect(await second.result(runId)).toBe('second try');
    expect(effects(dir)).toEqual(['flaky:try', 'flaky:try']);
    const events = await second.events(runId);
    const retrying = events.find((e) => e.type === 'step_retrying')!;
    const retried = events.filter((e) => e.type === 'step_started').at(-1)!;
    // retryAfter is 8 s after the failure.
    expect(Date.parse(retried.at) - Date.parse(retrying.at)).toBeGreaterThanOrEqual(7_000);
    expect(count(events, 'run_completed')).toBe(1);
  });

  test('with a run whose first message was never delivered: it still runs', async () => {
    const dir = newDir();
    const runId = whileDown(dir, 'start', 'midStep', JSON.stringify([dir]));
    release(dir);
    const host = await startHost(dir);
    expect(await host.result(runId)).toEqual(['a', 'b', 'c']);
    expect(effects(dir)).toEqual(['a', 'b:start', 'b:done', 'c']);
  });

  test('mid-step in a step that allows no retries: the body is not run again', async () => {
    const dir = newDir();
    const first = await startHost(dir);
    const runId = await first.start('noRetries', dir);
    await until('the step to be in flight', () => ran(dir, 'once:start') === 1);
    await kill(dir, first.child, 'group');
    release(dir);

    const second = await startHost(dir);
    expect(await second.result(runId)).toMatch(/^failed: /);
    expect(effects(dir)).toEqual(['once:start']);
    expect(count(await second.events(runId), 'run_completed')).toBe(1);
  });

  // The control for the cases above: a step body repeats only because of a kill.
  test.each([
    { name: 'sequential', workflow: 'midStep', effects: ['a', 'b:start', 'b:done', 'c'], steps: 3 },
    { name: 'parallel', workflow: 'parallelSteps', effects: undefined, steps: 4 },
  ])('with no kill, $name step bodies run once each', async ({ workflow, effects: expected, steps }) => {
    const dir = newDir();
    const host = await startHost(dir);
    const runId = await host.start(workflow, dir);
    await until('the gated step to be in flight', () => effects(dir).some((line) => line.endsWith(':start')));
    release(dir);

    await host.result(runId);
    if (expected) expect(effects(dir)).toEqual(expected);
    expect(effects(dir)).toHaveLength(new Set(effects(dir)).size);
    expect(count(await host.events(runId), 'step_started')).toBe(steps);
  });

  test('with recovery turned off, the run stays where it was', async () => {
    const dir = newDir();
    const first = await startHost(dir);
    const runId = await first.start('midStep', dir);
    await until('the step to be in flight', () => ran(dir, 'b:start') === 1);
    await kill(dir, first.child, 'group');
    release(dir);

    const second = await startHost(dir, { WORKFLOW_RVF_RECOVER_ACTIVE_RUNS: '0' });
    await delay(4_000);
    expect(await second.status(runId)).toBe('running');
    expect(ran(dir, 'b:start')).toBe(1);
  });

  test('a second process starting the World does not recover a live host’s runs', async () => {
    const dir = newDir();
    const first = await startHost(dir);
    const runId = await first.start('midStep', dir);
    await until('the step to be in flight', () => ran(dir, 'b:start') === 1);

    const second = await startHost(dir);
    await delay(3_000);
    expect(second.output()).toContain('another live process hosts');
    expect(ran(dir, 'b:start')).toBe(1);
    release(dir);
    expect(await first.result(runId)).toEqual(['a', 'b', 'c']);
    expect(effects(dir)).toEqual(['a', 'b:start', 'b:done', 'c']);
  });
});
