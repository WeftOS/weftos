import { existsSync } from 'node:fs';
import { Refused } from '../refuse.js';
import { exec, must } from './exec.js';

export async function git(cwd: string, ...args: string[]): Promise<string> {
  return (await must('git', ['-C', cwd, ...args])).trim();
}

/** A flow merges into a named branch that is never master or main. */
export function assertMergeTarget(branch: string): void {
  if (!/^[A-Za-z0-9][A-Za-z0-9._/-]*$/.test(branch) || branch.includes('..')) {
    throw new Refused('bad-target', `not a branch name: ${branch}`);
  }
  if (/^(refs\/(heads|remotes\/[^/]+)\/)?(master|main|HEAD)$/i.test(branch) || branch.startsWith('refs/')) {
    throw new Refused('protected-target', `a flow never merges into ${branch}`);
  }
}

export async function branchSha(repo: string, branch: string): Promise<string> {
  const result = await exec('git', ['-C', repo, 'rev-parse', '-q', '--verify', `refs/heads/${branch}^{commit}`]);
  if (result.code !== 0) throw new Refused('no-branch', `no local branch ${branch} in ${repo}`);
  return result.stdout.trim();
}

export async function isAncestor(repo: string, ancestor: string, of: string): Promise<boolean> {
  const result = await exec('git', ['-C', repo, 'merge-base', '--is-ancestor', ancestor, of]);
  if (result.code > 1) throw new Error(`git merge-base failed: ${result.stderr.trim()}`);
  return result.code === 0;
}

/** Creates the lane worktree, or returns it if an earlier delivery already did. */
export async function ensureWorktree(repo: string, dir: string, branch: string, baseSha: string): Promise<void> {
  if (existsSync(dir)) {
    const current = await git(dir, 'rev-parse', '--abbrev-ref', 'HEAD');
    if (current !== branch) throw new Refused('worktree-taken', `${dir} is on ${current}, not ${branch}`);
    return;
  }
  const exists = await exec('git', ['-C', repo, 'rev-parse', '-q', '--verify', `refs/heads/${branch}`]);
  if (exists.code === 0) await git(repo, 'worktree', 'add', dir, branch);
  else await git(repo, 'worktree', 'add', '-b', branch, dir, baseSha);
}

export interface HeadReport {
  sha: string;
  clean: boolean;
  /** Paths the lane changed since it left the target branch. */
  changed: string[];
}

export async function inspectHead(worktree: string, target: string): Promise<HeadReport> {
  const sha = await git(worktree, 'rev-parse', 'HEAD');
  const clean = (await git(worktree, 'status', '--porcelain')) === '';
  const changed = await changedPaths(worktree, `refs/heads/${target}`, sha);
  return { sha, clean, changed };
}

export async function changedPaths(repo: string, base: string, head: string): Promise<string[]> {
  // --no-renames lists both sides, so a protected file cannot be moved away unseen.
  const out = await must('git', ['-C', repo, 'diff', '--name-only', '--no-renames', '-z', `${base}...${head}`]);
  return out.split('\0').filter(Boolean);
}

export function protectedTouched(changed: string[], protectedPaths: string[]): string[] {
  return changed.filter((path) => {
    const lower = path.toLowerCase();
    return protectedPaths.some((rule) => {
      const want = rule.toLowerCase();
      return want.endsWith('/') ? lower.startsWith(want) : lower === want;
    });
  });
}

/** Reads a file as committed on a branch, never from any working tree. */
export async function readFromBranch(repo: string, branch: string, path: string): Promise<string> {
  const result = await exec('git', ['-C', repo, 'show', `refs/heads/${branch}:${path}`]);
  if (result.code !== 0) throw new Refused('not-on-target', `${path} is not committed on ${branch}`);
  return result.stdout;
}

async function worktreeOf(repo: string, branch: string): Promise<string | null> {
  const listing = await must('git', ['-C', repo, 'worktree', 'list', '--porcelain', '-z']);
  let dir = '';
  for (const field of listing.split('\0')) {
    if (field.startsWith('worktree ')) dir = field.slice('worktree '.length);
    else if (field === `branch refs/heads/${branch}`) return dir;
  }
  return null;
}

export type MergeResult = { ok: true; commit: string } | { ok: false; reason: string };

/**
 * Merges the approved commit into the target branch. Where the branch is checked
 * out, it merges there and only if no tracked file is modified; otherwise it
 * builds the merge commit and moves the ref with a compare-and-swap.
 */
export async function mergeIntoTarget(options: {
  repo: string;
  target: string;
  sha: string;
  message: string;
}): Promise<MergeResult> {
  const { repo, target, sha, message } = options;
  assertMergeTarget(target);
  if (!/^[0-9a-f]{40}$/.test(sha)) throw new Refused('bad-sha', 'not a full commit SHA');
  const before = await branchSha(repo, target);
  if (await isAncestor(repo, sha, before)) return { ok: true, commit: before };

  const checkout = await worktreeOf(repo, target);
  if (checkout !== null) {
    if ((await git(checkout, 'status', '--porcelain', '--untracked-files=no')) !== '') {
      return { ok: false, reason: `${target} is checked out at ${checkout} with uncommitted changes` };
    }
    const merged = await exec('git', ['-C', checkout, 'merge', '--no-ff', '-m', message, sha]);
    if (merged.code !== 0) {
      await exec('git', ['-C', checkout, 'merge', '--abort']);
      return { ok: false, reason: `merge failed: ${(merged.stdout + merged.stderr).trim().slice(-600)}` };
    }
    return { ok: true, commit: await branchSha(repo, target) };
  }

  const tree = await exec('git', ['-C', repo, 'merge-tree', '--write-tree', before, sha]);
  if (tree.code !== 0) {
    return { ok: false, reason: `merge conflict: ${tree.stdout.trim().slice(-600)}` };
  }
  const treeId = tree.stdout.split('\n')[0]!.trim();
  const commit = await git(repo, 'commit-tree', treeId, '-p', before, '-p', sha, '-m', message);
  await git(repo, 'update-ref', `refs/heads/${target}`, commit, before);
  return { ok: true, commit };
}
