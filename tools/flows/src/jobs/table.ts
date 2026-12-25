import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createJson, pidAlive, readJson } from '../lib/files.js';
import type { JobResult, JobSpec } from './types.js';

/** How long a written job may sit without a runner before one is started again. */
const RESPAWN_AFTER_MS = 5_000;

export interface JobLock {
  pid: number;
}

export function jobId(key: string): string {
  return createHash('sha256').update(key).digest('hex').slice(0, 24);
}

/**
 * The on-disk job table. `spec.json` records the job, `lock` admits exactly one
 * runner, `result.json` is written once, `ack` marks the flow as signalled.
 */
export class JobTable {
  constructor(
    private readonly dir: string,
    private readonly runnerPath: string,
  ) {
    // A runner that cannot start would leave every job waiting for its deadline.
    if (!existsSync(runnerPath)) throw new Error(`no job runner at ${runnerPath}: run the build`);
  }

  private path(key: string, file: string): string {
    return join(this.dir, jobId(key), file);
  }

  spec(key: string): JobSpec | null {
    return readJson<JobSpec>(this.path(key, 'spec.json'));
  }

  result(key: string): JobResult | null {
    return readJson<JobResult>(this.path(key, 'result.json'));
  }

  /** Records the job and makes sure a runner exists. Safe to deliver twice. */
  start(spec: JobSpec): { created: boolean } {
    const created = createJson(this.path(spec.key, 'spec.json'), spec);
    this.launch(spec.key);
    return { created };
  }

  /** Starting a second runner is harmless: only one can take the lock. */
  private launch(key: string): void {
    if (this.result(key) || existsSync(this.path(key, 'lock'))) return;
    const child = spawn(process.execPath, [this.runnerPath, join(this.dir, jobId(key))], {
      detached: true,
      stdio: 'ignore',
    });
    child.on('error', () => {});
    child.unref();
  }

  list(): JobSpec[] {
    if (!existsSync(this.dir)) return [];
    return readdirSync(this.dir)
      .map((id) => readJson<JobSpec>(join(this.dir, id, 'spec.json')))
      .filter((spec): spec is JobSpec => spec !== null);
  }

  /** Re-launches jobs that never got a runner, and closes those whose runner died. */
  sweep(): void {
    for (const { key } of this.list()) {
      if (this.result(key)) continue;
      const lock = readJson<JobLock>(this.path(key, 'lock'));
      if (!lock) {
        if (Date.now() - statSync(this.path(key, 'spec.json')).mtimeMs > RESPAWN_AFTER_MS) this.launch(key);
      } else if (!pidAlive(lock.pid)) {
        // It may have finished between the two reads; createJson keeps its result.
        createJson(this.path(key, 'result.json'), {
          status: 'lost',
          ok: false,
          summary: 'the job runner died without a result; no second agent is launched for this job',
        } satisfies JobResult);
      }
    }
  }

  /** Jobs with a result the flow has not been woken for. */
  unacked(): JobSpec[] {
    return this.list().filter((spec) => this.result(spec.key) && !existsSync(this.path(spec.key, 'ack')));
  }

  ack(key: string): void {
    writeFileSync(this.path(key, 'ack'), '', { mode: 0o600 });
  }

  /**
   * Ends a job that has no result yet: takes the lock if nothing has, otherwise
   * kills the runner's process group. An existing result wins.
   */
  stop(key: string, status: 'expired' | 'cancelled', why: string): JobResult {
    const done = this.result(key);
    if (done) return done;
    const lockPath = this.path(key, 'lock');
    const lock = createJson(lockPath, { pid: process.pid }) ? null : readJson<JobLock>(lockPath);
    createJson(this.path(key, 'result.json'), { status, ok: false, summary: why } satisfies JobResult);
    if (lock && lock.pid !== process.pid && isOurRunner(lock.pid, join(this.dir, jobId(key)))) {
      try {
        process.kill(-lock.pid, 'SIGTERM');
      } catch {
        // Already gone.
      }
    }
    return this.result(key)!;
  }
}

/** A pid can be reused, so signal it only if it is still running this job. */
function isOurRunner(pid: number, jobDir: string): boolean {
  if (!pidAlive(pid)) return false;
  try {
    return execFileSync('ps', ['-ww', '-p', String(pid), '-o', 'args='], { encoding: 'utf8' }).includes(jobDir);
  } catch {
    return false;
  }
}
