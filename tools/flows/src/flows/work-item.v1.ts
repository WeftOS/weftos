// work-item@1 (ADR-137 D4). The SDK replays this function against the run's
// event log: do not change it while runs of version 1 are open. Add
// work-item.v2.ts and work-item.v2.steps.ts instead.
import { createHook, getWorkflowMetadata, sleep } from 'workflow';
import type { ApprovalSignal } from '../lib/approval.js';
import type { JobKind, JobResult } from '../jobs/types.js';
import type { RunSeed } from '../lib/runs.js';
import * as steps from './work-item.v1.steps.js';

export interface WorkItemInput {
  seed: RunSeed;
  jobDeadlineMs: number;
}

export type WorkItemOutcome = 'done' | 'failed' | 'rejected' | 'duplicate';

const MAX_FIXES = 3;

export async function workItemV1(input: WorkItemInput): Promise<{ outcome: WorkItemOutcome }> {
  'use workflow';
  const { workflowRunId: runId } = getWorkflowMetadata();
  await steps.recordRun(runId, input.seed);

  // One open run per card: the token is held until the run ends.
  const claim = createHook({ token: `card:${input.seed.cardId}` });
  // world-rvf records a conflict without the owner's run id, and the SDK then
  // throws from getConflict() instead of returning the owner.
  const taken = await claim.getConflict().then(
    (owner) => owner !== null,
    (error: Error) => {
      if (error.name !== 'HookConflictError') throw error;
      return true;
    },
  );
  if (taken) {
    await steps.endRun(runId, 'duplicate', 'another run holds this card');
    return { outcome: 'duplicate' };
  }
  // Nudges: resume after a pause, or after an owner commit the gates wait for.
  const control = createHook<{ nudge: true }>({ token: `control:${runId}` });
  const approvals = createHook<ApprovalSignal>({ token: `approval:${runId}` });
  await approvals.getConflict();

  const pauseGate = async () => {
    while (await steps.isPaused(runId)) await control;
  };

  const job = async (kind: JobKind, label: string, detail: { feedback?: string; sha?: string }): Promise<JobResult> => {
    await pauseGate();
    const key = `${runId}:${kind}:${label}`;
    const finished = createHook<{ key: string }>({ token: `job:${key}` });
    await finished.getConflict();
    await steps.startJob(runId, key, kind, detail);
    const deadline = sleep(input.jobDeadlineMs).then(() => 'deadline' as const);
    for (;;) {
      const woke = await Promise.race([finished.then(() => 'signal' as const), deadline]);
      // The signal only wakes the run; the result is read from the job table.
      const result = woke === 'deadline' ? await steps.expireJob(key) : await steps.readJob(key);
      if (result) {
        finished.dispose();
        return result;
      }
    }
  };

  /** Commit checks, gates, then review. An empty list means accepted. */
  const verify = async (label: string): Promise<{ sha: string; problems: string[]; ownerOnly: boolean }> => {
    const head = await steps.inspectLane(runId);
    if (head.problems.length > 0) return { sha: head.sha, problems: head.problems, ownerOnly: false };
    // A gate or review run that broke says nothing about the change: it never
    // costs a fix attempt. The owner looks, then resumes.
    const ran = async (kind: 'gates' | 'review'): Promise<JobResult> => {
      for (let retry = 0; ; retry++) {
        const result = await job(kind, retry === 0 ? label : `${label}-retry${retry}`, { sha: head.sha });
        if (result.status === 'done') return result;
        await steps.awaitOwner(runId, `the ${kind} run ${result.status}: ${result.summary}`);
        await control;
      }
    };
    const gates = await ran('gates');
    if (!gates.ok) {
      const failed = (gates.gates ?? []).filter((gate) => !gate.ok);
      return {
        sha: head.sha,
        problems: [gates.summary || 'a gate failed'],
        ownerOnly: failed.length > 0 && failed.every((gate) => gate.ownerApproval),
      };
    }
    const review = await ran('review');
    const problems = review.ok ? [] : [`review: ${review.summary}`];
    return { sha: head.sha, problems, ownerOnly: false };
  };

  try {
    await steps.beginRun(runId);
    await steps.claimCard(runId);
    await steps.prepareWorktree(runId);

    const work = async (attempt: number, feedback: string) => {
      const done = await job(attempt === 0 ? 'build' : 'fix', `${attempt}`, { feedback });
      return done.ok
        ? await verify(`${attempt}`)
        : { sha: '', problems: [`agent job ${done.status}: ${done.summary}`], ownerOnly: false };
    };

    let checked = await work(0, '');
    let attempt = 0;
    let round = 0;
    while (checked.problems.length > 0) {
      // ADR-137 D7: a failure only an owner approval entry can clear goes to
      // the owner at once. An agent asked to fix it would work around the gate.
      if (checked.ownerOnly) {
        await steps.awaitOwner(runId, `the diff gate needs an owner approval commit: ${checked.problems.join(' ')}`);
        await control;
        await steps.refreshFromTarget(runId);
        checked = await verify(`owner-${round++}`);
      } else if (attempt < MAX_FIXES) {
        attempt++;
        checked = await work(attempt, checked.problems.join('\n\n'));
      } else break;
    }
    if (checked.problems.length > 0) {
      await steps.endRun(runId, 'failed', checked.problems.join('\n\n'));
      return { outcome: 'failed' };
    }

    let notice = 'ready for approval';
    for (;;) {
      await steps.requestApproval(runId, checked.sha, notice);
      const signal = await approvals;
      const verdict = await steps.checkApproval(runId, checked.sha, signal);
      if (!verdict.ok) continue;
      if (verdict.action === 'reject') {
        await steps.endRun(runId, 'rejected', `the owner rejected ${checked.sha}`);
        return { outcome: 'rejected' };
      }
      await pauseGate();
      const merged = await steps.mergeLane(runId, checked.sha, signal);
      if (merged.ok) {
        await steps.endRun(runId, 'done', `merged ${checked.sha} as ${merged.commit}`);
        return { outcome: 'done' };
      }
      notice = `merge blocked, approve again when clear: ${merged.reason}`;
    }
  } catch (error) {
    await steps.endRun(runId, 'failed', String(error));
    throw error;
  }
}
