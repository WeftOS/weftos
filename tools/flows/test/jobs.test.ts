import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { agentEnv } from '../src/jobs/agent-env.js';
import { claudeArgs, parseClaudeOutput } from '../src/jobs/launchers.js';
import { JobTable } from '../src/jobs/table.js';
import type { JobSpec } from '../src/jobs/types.js';
import { FLOWS_DIR, git, makeRepo, remove, scratch, STUB_LANE, stubFiles, TARGET, until } from './helpers.js';

let dir: string;
/** The job's working directory: a lane is always a git worktree. */
let lane: string;
beforeEach(() => {
  dir = scratch();
  lane = makeRepo(dir).repo;
});
afterEach(() => remove(dir));

const spec = (cwd: string, extra: Partial<JobSpec> = {}): JobSpec => ({
  key: 'wrun_1:review:0',
  runId: 'wrun_1',
  kind: 'review',
  launcher: 'stub',
  cwd,
  stubScript: STUB_LANE,
  ...extra,
});

// The compiled runner is what runs detached.
const table = () => new JobTable(join(dir, 'jobs'), join(FLOWS_DIR, 'dist/jobs/runner.js'));
const KEY = 'wrun_1:review:0';

type Invocation = { pid: number };

describe('the job table', () => {
  test('a redelivered start never launches a second agent', async () => {
    const stub = stubFiles(dir, { sleepMs: { review: 500 } });
    const jobs = table();
    expect(jobs.start(spec(lane)).created).toBe(true);
    expect(jobs.start(spec(lane)).created).toBe(false);
    await until('the result', () => jobs.result(KEY));
    expect(jobs.start(spec(lane)).created).toBe(false);
    await new Promise((done) => setTimeout(done, 500));
    expect(stub.jobs()).toHaveLength(1);
    expect(jobs.unacked()).toHaveLength(1);
    jobs.ack(KEY);
    expect(jobs.unacked()).toHaveLength(0);
  });

  test('stopping a running job kills it and records why', async () => {
    const stub = stubFiles(dir, { sleepMs: { review: 60_000 } });
    const jobs = table();
    jobs.start(spec(lane));
    await until('the agent', () => stub.jobs().length === 1);
    const { pid } = stub.jobs()[0] as unknown as Invocation;
    expect(jobs.stop(KEY, 'expired', 'too slow')).toMatchObject({ status: 'expired', ok: false });
    await until('the agent to die', () => {
      try {
        process.kill(pid, 0);
        return false;
      } catch {
        return true;
      }
    });
  });

  test('a job whose runner died is lost, not relaunched', async () => {
    const stub = stubFiles(dir, { sleepMs: { review: 60_000 } });
    const jobs = table();
    jobs.start(spec(lane));
    await until('the agent', () => stub.jobs().length === 1);
    const agent = (stub.jobs()[0] as unknown as Invocation).pid;
    // The stub agent's parent is the detached runner, which leads its group.
    const runner = Number(execFileSync('ps', ['-p', String(agent), '-o', 'ppid=']).toString().trim());
    process.kill(-runner, 'SIGKILL');
    await until('the sweep', () => {
      jobs.sweep();
      return jobs.result(KEY);
    });
    expect(jobs.result(KEY)).toMatchObject({ status: 'lost', ok: false });
    jobs.start(spec(lane));
    expect(stub.jobs()).toHaveLength(1);
  });
});

describe('the headless agent', () => {
  test('gets an explicit allow list without push, and no permission bypass', () => {
    const args = claudeArgs(spec(dir, { kind: 'build', launcher: 'claude' }));
    const allowed = args.slice(args.indexOf('--allowed-tools') + 1, args.indexOf('--disallowed-tools'));
    expect(allowed).toContain('Bash(git commit:*)');
    expect(allowed.filter((tool) => /push|^Bash$|^Bash\(git:\*\)$|^Bash\(\*/.test(tool))).toEqual([]);
    expect(args.join(' ')).not.toContain('dangerously');
    expect(args).toContain('--restricted');
    const { sandbox } = JSON.parse(args[args.indexOf('--settings') + 1]!);
    expect(sandbox).toMatchObject({ enabled: true, failIfUnavailable: true, allowUnsandboxedCommands: false });
    expect(args[args.indexOf('--permission-mode') + 1]).toBe('dontAsk');
    expect(args.slice(args.indexOf('--disallowed-tools'))).toContain('Bash(git push:*)');
  });

  test('a reviewer cannot write', () => {
    const args = claudeArgs(spec(dir, { launcher: 'claude' }));
    const allowed = args.slice(args.indexOf('--allowed-tools') + 1, args.indexOf('--disallowed-tools'));
    expect(allowed.filter((tool) => /^(Edit|Write)|git (add|commit)/.test(tool))).toEqual([]);
    expect(args[args.indexOf('--tools') + 1]).toBe('Read,Glob,Grep,Bash');
  });

  test('git push cannot reach a remote from its environment', async () => {
    const repo = lane;
    const bare = join(dir, 'remote.git');
    execFileSync('git', ['init', '-q', '--bare', bare]);
    git(repo, 'remote', 'add', 'origin', bare);
    const env = await agentEnv(repo, { ...process.env, GH_TOKEN: 'x', WEFTOS_BOARD_TOKEN: 'y' });
    expect(env.GH_TOKEN).toBeUndefined();
    expect(env.WEFTOS_BOARD_TOKEN).toBeUndefined();
    expect(() => execFileSync('git', ['-C', repo, 'push', 'origin', TARGET], { env, stdio: 'pipe' })).toThrow();
    expect(execFileSync('git', ['-C', bare, 'for-each-ref']).toString()).toBe('');
  });

  test('an unreadable or unhappy report is a failure, never an approval', () => {
    const review = spec(dir, { launcher: 'claude' });
    const report = (body: object) => parseClaudeOutput(review, 0, JSON.stringify(body));
    expect(parseClaudeOutput(review, 1, '')).toMatchObject({ ok: false, status: 'failed' });
    expect(parseClaudeOutput(review, 0, 'not json')).toMatchObject({ ok: false, status: 'failed' });
    expect(report({ is_error: false, result: 'LGTM' })).toMatchObject({ ok: false, status: 'failed' });
    expect(report({ is_error: true, result: 'x' })).toMatchObject({ ok: false });
    expect(report({ is_error: false, structured_output: { approve: false, findings: ['a'] } })).toMatchObject({
      status: 'done',
      ok: false,
      summary: 'a',
    });
    expect(report({ is_error: false, structured_output: { approve: true, findings: [] } })).toMatchObject({
      status: 'done',
      ok: true,
    });
  });
});
