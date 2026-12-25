import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { exec, must } from '../lib/exec.js';
import type { GateOutcome, JobResult, JobSpec } from './types.js';

const LANE = /^[a-z0-9][a-z0-9-]{0,60}$/;

function ssh(host: string, command: string) {
  return exec('ssh', ['-o', 'BatchMode=yes', host, command], { timeoutMs: 600_000 });
}

/** Removes a lane's source and target directories on the CI host. */
export async function removeCiLane(host: string, lane: string): Promise<void> {
  if (!LANE.test(lane)) throw new Error(`not a CI lane name: ${lane}`);
  const result = await ssh(host, `rm -rf ~/ci-jobs/${lane}`);
  if (result.code !== 0) throw new Error(`could not delete CI lane ${lane}: ${result.stderr.trim()}`);
}

/**
 * Runs each gate as its own weftos-ci job through the ci-push, ci-run and
 * ci-wait scripts, and reads each job's own exit status.
 */
export async function runGates(spec: JobSpec): Promise<JobResult> {
  const { ci, gates } = spec;
  if (!ci || !gates || gates.length === 0) throw new Error('a gate job needs a CI lane and at least one gate');
  if (!LANE.test(ci.lane)) throw new Error(`not a CI lane name: ${ci.lane}`);
  const script = (name: string, args: string[]) => must('/bin/zsh', [join(ci.scriptsDir, name), ...args]);

  if (ci.seedLane) {
    // Clone an existing lane first so ci-push sends only the new commits.
    if (!LANE.test(ci.seedLane)) throw new Error(`not a CI lane name: ${ci.seedLane}`);
    const src = `~/ci-jobs/${ci.lane}/src`;
    const seeded = await ssh(ci.host, `[ -d ${src}/.git ] || git clone -q --no-checkout ~/ci-jobs/${ci.seedLane}/src ${src}`);
    // Without the seed the push still works; it just sends the whole history.
    if (seeded.code !== 0) console.warn(`CI seed from ${ci.seedLane} failed: ${seeded.stderr.trim()}`);
  }
  await script('ci-push.sh', [ci.lane, spec.cwd, ci.sha]);

  const outcomes: GateOutcome[] = [];
  const attempt = spec.key.split(':').pop()!.replace(/[^A-Za-z0-9-]/g, '-');
  for (const gate of gates) {
    const job = `${attempt}-${gate.name}`.replace(/[^A-Za-z0-9-]/g, '-');
    await script('ci-run.sh', [ci.lane, job, 'weftos', gate.command]);
    const output = await script('ci-wait.sh', [ci.lane, job]);
    // The first line is the job's status file; the rest is a log tail.
    const ok = output.split('\n')[0]!.trim() === 'exit 0';
    let tail = output.slice(-3000);
    try {
      tail = readFileSync(join(ci.scriptsDir, 'logs', ci.lane, `${job}.log`), 'utf8').slice(-3000);
    } catch {
      // The wait output already carries a short tail.
    }
    outcomes.push({ name: gate.name, ok, ownerApproval: gate.ownerApproval === true, tail: ok ? '' : tail });
    // Nothing is compiled on a diff the gate rejected.
    if (!ok && gate.ownerApproval) break;
  }
  const failed = outcomes.filter((gate) => !gate.ok);
  return {
    status: 'done',
    ok: failed.length === 0 && outcomes.length === gates.length,
    summary: failed.map((gate) => `gate ${gate.name} failed:\n${gate.tail}`).join('\n\n').slice(0, 8000),
    gates: outcomes,
  };
}
