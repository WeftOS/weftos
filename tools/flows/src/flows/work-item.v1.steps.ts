// Steps of work-item@1. Names and call order belong to version 1: see the note
// in work-item.v1.ts before changing them.
import { join } from 'node:path';
import { FatalError, RetryableError } from 'workflow';
import type { JobKind, JobResult, JobSpec } from '../jobs/types.js';
import type { ChainEntry } from '../lib/chain.js';
import {
  OWNER_PUBLIC_KEY_PATH, pinnedOwnerKey, verifyApproval, type ApprovalAction, type ApprovalSignal,
} from '../lib/approval.js';
import { hasPauseMark } from '../lib/card.js';
import { fillGates, loadGates } from '../lib/gates.js';
import {
  assertMergeTarget, branchSha, changedPaths, ensureWorktree, git, inspectHead,
  mergeIntoTarget, protectedTouched, readFromBranch, type MergeResult,
} from '../lib/git.js';
import { agentPrompt } from '../lib/prompts.js';
import type { RunRecord, RunSeed } from '../lib/runs.js';
import { exec } from '../lib/exec.js';
import { isRefused, Refused } from '../refuse.js';
import { removeCiLane } from '../jobs/ci-gates.js';
import { getContext } from './context.js';

/** A refusal will not change on retry. */
async function fatal<T>(work: () => Promise<T>): Promise<T> {
  try {
    return await work();
  } catch (error) {
    if (isRefused(error)) throw new FatalError(`${error.code}: ${error.message}`);
    throw error;
  }
}

/** The daemon may be restarting: wait for it rather than give up at once. */
async function record(entry: ChainEntry): Promise<void> {
  try {
    await getContext().chain.record(entry);
  } catch (error) {
    throw new RetryableError(String(error), { retryAfter: '30s' });
  }
}

/** Card comments are for people: one line. `status <card>` has the rest. */
function brief(text: string): string {
  return text.split('\n')[0]!.slice(0, 240);
}

function lane(runId: string): string {
  return `flow-${runId.slice(-12).toLowerCase().replace(/[^a-z0-9]/g, '')}`;
}

export async function recordRun(runId: string, seed: RunSeed): Promise<void> {
  'use step';
  getContext().runs.add({ ...seed, runId, phase: 'started' });
}

export async function beginRun(runId: string): Promise<void> {
  'use step';
  const { runs, board } = getContext();
  const run = runs.require(runId);
  await runs.once(runId, 'chain-start', () =>
    record({
      kind: 'flow.run.start',
      entries: [
        `run=${runId}`,
        `card=${run.cardId}`,
        `flow=${run.flow}`,
        `target=${run.targetBranch}`,
        run.goal.kind === 'goal' ? `goal=${run.goal.goalId}` : `goal-override=${run.goal.reason}`,
      ],
    }),
  );
  const { goal } = run;
  if (goal.kind === 'override') {
    await runs.once(runId, 'override-note', () =>
      board.note(run.cardId, `Flow run started without a goal. Override reason: ${goal.reason}`),
    );
  }
}
beginRun.maxRetries = 20;

export async function claimCard(runId: string): Promise<void> {
  'use step';
  const { runs, board } = getContext();
  const run = runs.require(runId);
  runs.patch(runId, { phase: 'claim' });
  await fatal(() =>
    runs.once(runId, 'claim', async () => {
      // An earlier try of this step may have claimed it and died before saying so.
      if (runs.require(runId).marks?.includes('claiming') && (await board.show(run.cardId)).status === 'in_progress') return;
      await runs.once(runId, 'claiming', async () => {});
      try {
        await board.claim(run.cardId);
      } catch (error) {
        // Someone else holds it: retrying could mistake their claim for ours.
        if (String(error).includes('not_claimable')) throw new FatalError(`${run.cardRef} is not claimable: ${String(error)}`);
        throw error;
      }
    }),
  );
}

export async function prepareWorktree(runId: string): Promise<void> {
  'use step';
  const { runs, config } = getContext();
  await fatal(async () => {
    const run = runs.require(runId);
    assertMergeTarget(run.targetBranch);
    const baseSha = run.baseSha ?? (await branchSha(config.repo, run.targetBranch));
    const slug = `${run.cardRef.toLowerCase().replace(/[^a-z0-9-]/g, '-').slice(0, 40)}-${lane(runId).slice(-6)}`;
    const branch = `flow/${slug}`;
    const worktree = join(config.worktreesDir, `flow-${slug}`);
    runs.patch(runId, { baseSha, branch, worktree, phase: 'worktree' });
    await ensureWorktree(config.repo, worktree, branch, baseSha);
  });
}

export async function startJob(
  runId: string,
  key: string,
  kind: JobKind,
  detail: { feedback?: string; sha?: string },
): Promise<void> {
  'use step';
  const { runs, jobs, config } = getContext();
  await fatal(async () => {
    const run = runs.require(runId);
    const spec: JobSpec = {
      key,
      runId,
      kind,
      launcher: kind === 'gates' ? config.gateLauncher : config.agentLauncher,
      cwd: run.worktree!,
      stubScript: config.stubScript,
    };
    const base = await git(run.worktree!, 'merge-base', `refs/heads/${run.targetBranch}`, 'HEAD');
    if (kind === 'gates') {
      spec.gates = fillGates((await loadGates(config.repo, run.targetBranch)).gates, base);
      spec.ci = {
        lane: lane(runId),
        sha: detail.sha!,
        scriptsDir: config.ciScriptsDir,
        host: config.ciHost,
        seedLane: config.ciSeedLane,
      };
    } else {
      spec.model = config.agentModel;
      spec.claudeBin = config.claudeBin;
      spec.prompt = agentPrompt({
        kind,
        cardRef: run.cardRef,
        title: run.title,
        description: run.description,
        baseSha: base,
        feedback: detail.feedback,
      });
    }
    runs.patch(runId, { phase: `${kind} ${key.split(':').pop()}`, pending: undefined });
    jobs.start(spec);
  });
}

export async function readJob(key: string): Promise<JobResult | null> {
  'use step';
  return getContext().jobs.result(key);
}

export async function expireJob(key: string): Promise<JobResult> {
  'use step';
  return getContext().jobs.stop(key, 'expired', 'the job passed its deadline and was stopped');
}

export async function inspectLane(runId: string): Promise<{ sha: string; problems: string[] }> {
  'use step';
  const { runs, config } = getContext();
  return fatal(async () => {
    const run = runs.require(runId);
    const head = await inspectHead(run.worktree!, run.targetBranch);
    const { protectedPaths } = await loadGates(config.repo, run.targetBranch);
    const problems: string[] = [];
    if (!head.clean) problems.push('the worktree has uncommitted changes');
    if (head.changed.length === 0) problems.push('the branch changes nothing');
    const touched = protectedTouched(head.changed, protectedPaths);
    if (touched.length > 0) problems.push(`these paths are not yours to change: ${touched.join(', ')}`);
    return { sha: head.sha, problems };
  });
}

export async function isPaused(runId: string): Promise<boolean> {
  'use step';
  const { runs, board } = getContext();
  const run = runs.require(runId);
  const paused = run.paused === true || hasPauseMark((await board.show(run.cardId)).description);
  if (paused) runs.patch(runId, { phase: 'paused' });
  return paused;
}

export async function awaitOwner(runId: string, reason: string): Promise<void> {
  'use step';
  const { runs, board } = getContext();
  const run = runs.require(runId);
  runs.patch(runId, { phase: 'awaiting-owner', detail: reason.slice(0, 4000) });
  await runs.once(runId, `owner-note-${brief(reason)}`, () =>
    board.note(run.cardId, `Flow waits for the owner: ${brief(reason)}. Then: weft-flows resume ${run.cardRef}`),
  );
}

export async function refreshFromTarget(runId: string): Promise<void> {
  'use step';
  const { runs } = getContext();
  await fatal(async () => {
    const run = runs.require(runId);
    // Steps run again after a restart: clear a merge the last attempt left half done.
    await exec('git', ['-C', run.worktree!, 'merge', '--abort']);
    const merged = await exec('git', ['-C', run.worktree!, 'merge', '--no-edit', `refs/heads/${run.targetBranch}`]);
    if (merged.code !== 0) {
      await exec('git', ['-C', run.worktree!, 'merge', '--abort']);
      throw new Refused('refresh-conflict', `${run.targetBranch} no longer merges into ${run.branch}`);
    }
  });
}

export async function requestApproval(runId: string, sha: string, notice: string): Promise<void> {
  'use step';
  const { runs, board } = getContext();
  const run = runs.require(runId);
  runs.patch(runId, { phase: 'awaiting-approval', pending: { sha }, detail: notice });
  await runs.once(runId, `ask-${sha}-${notice}`, () =>
    board.note(run.cardId, `Flow ${brief(notice)}: ${run.branch} at ${sha.slice(0, 12)}. Run: weft-flows approve ${run.cardRef}`),
  );
}

/** Why this signal does not approve `sha` for this run, or an empty string. */
async function signatureProblem(run: RunRecord, runId: string, sha: string, signal: ApprovalSignal): Promise<string> {
  const { config } = getContext();
  if (signal?.sha !== sha) return `signed for ${String(signal?.sha)}, not ${sha}`;
  if (run.targetBranch !== config.target) {
    return `the run names target "${run.targetBranch}", the host serves "${config.target}"`;
  }
  try {
    const committed = await readFromBranch(config.repo, config.target, OWNER_PUBLIC_KEY_PATH);
    const publicKey = pinnedOwnerKey(committed, config.ownerPin);
    const subject = { runId, cardId: run.cardId, action: signal.action, sha, target: config.target };
    return verifyApproval(publicKey, subject, signal.signature) ? '' : 'the signature does not verify';
  } catch (error) {
    return String(error);
  }
}

/** Verifies the signature against the owner's pinned key. */
export async function checkApproval(
  runId: string,
  sha: string,
  signal: ApprovalSignal,
): Promise<{ ok: true; action: ApprovalAction } | { ok: false; reason: string }> {
  'use step';
  const { runs } = getContext();
  const run = runs.require(runId);
  const reason = await signatureProblem(run, runId, sha, signal);
  await record({
    kind: 'flow.approval',
    entries: [
      `run=${runId}`,
      `card=${run.cardId}`,
      `action=${String(signal?.action)}`,
      `sha=${sha}`,
      reason ? `refused=${reason}` : `signature=${signal.signature}`,
    ],
  });
  if (reason) {
    runs.patch(runId, { lastRefusal: reason });
    return { ok: false, reason };
  }
  runs.patch(runId, { lastRefusal: undefined, pending: undefined, phase: signal.action });
  return { ok: true, action: signal.action };
}
checkApproval.maxRetries = 20;

export async function mergeLane(runId: string, sha: string, signal: ApprovalSignal): Promise<MergeResult> {
  'use step';
  const { runs, config } = getContext();
  return fatal(async () => {
    const run = runs.require(runId);
    assertMergeTarget(run.targetBranch);
    // The recorded result of checkApproval sits in a local store, so it is not proof.
    const unsigned = signal?.action === 'approve' ? await signatureProblem(run, runId, sha, signal) : 'not an approval';
    if (unsigned) return { ok: false, reason: unsigned } as const;
    if ((await git(run.worktree!, 'rev-parse', 'HEAD')) !== sha) {
      return { ok: false, reason: 'the lane branch moved after it was approved' } as const;
    }
    const { protectedPaths } = await loadGates(config.repo, run.targetBranch);
    const touched = protectedTouched(
      await changedPaths(config.repo, `refs/heads/${run.targetBranch}`, sha),
      protectedPaths,
    );
    if (touched.length > 0) return { ok: false, reason: `protected paths changed: ${touched.join(', ')}` } as const;
    return mergeIntoTarget({
      repo: config.repo,
      target: run.targetBranch,
      sha,
      message: `${run.cardRef}: ${run.title} (flow ${runId})`,
    });
  });
}

export async function endRun(
  runId: string,
  outcome: 'done' | 'failed' | 'rejected' | 'duplicate',
  detail: string,
): Promise<void> {
  'use step';
  const { runs, board, config, witnessRoot } = getContext();
  const run = runs.require(runId);
  if (run.outcome) return;
  const short = detail.slice(0, 1500);
  if (outcome === 'done') {
    await runs.once(runId, 'card-done', () =>
      board.done(run.cardId, `Flow ${run.flow} ${runId}: ${short}. Gates and review passed; owner signed. Not pushed.`),
    );
  } else if (outcome !== 'duplicate') {
    await runs.once(runId, 'end-note', () => board.note(run.cardId, `Flow run ${outcome}: ${brief(detail)}`));
    // Left claimed, no later run could take the card.
    if (runs.require(runId).marks?.includes('claim')) {
      await runs.once(runId, 'card-release', () => board.release(run.cardId));
    }
  }
  await runs.once(runId, 'chain-end', async () =>
    record({
      kind: 'flow.run.end',
      entries: [`run=${runId}`, `card=${run.cardId}`, `outcome=${outcome}`],
      hashAfter: await witnessRoot(),
    }),
  );
  if (config.gateLauncher === 'ci' && run.worktree) {
    // Cleanup only; a CI host that is down must not hold the run open.
    await removeCiLane(config.ciHost, lane(runId)).catch((error) => console.warn(String(error)));
  }
  runs.patch(runId, { outcome, detail: short, phase: outcome, pending: undefined });
}
endRun.maxRetries = 20;
