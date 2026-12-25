import { relative, resolve } from 'node:path';
import { exec } from '../lib/exec.js';
import { git } from '../lib/git.js';
import { Refused } from '../refuse.js';

/** Flows run from merged code, never from a lane's worktree (ADR-137 D7). */
export async function assertMergedCode(codeDir: string, worktreesDir: string, target: string): Promise<void> {
  const root = await git(codeDir, 'rev-parse', '--show-toplevel');
  if (!relative(resolve(worktreesDir), resolve(codeDir)).startsWith('..')) {
    throw new Refused('lane-code', 'the flow host cannot run from a flow lane worktree');
  }
  const merged = await exec('git', ['-C', root, 'merge-base', '--is-ancestor', 'HEAD', `refs/heads/${target}`]);
  if (merged.code !== 0) throw new Refused('unmerged-code', `the flow code at ${root} is not merged into ${target}`);
  if ((await git(root, 'status', '--porcelain', '--', codeDir)) !== '') {
    throw new Refused('unmerged-code', `the flow code at ${codeDir} has uncommitted changes`);
  }
}
