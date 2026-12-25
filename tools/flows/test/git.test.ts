import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { assertMergedCode } from '../src/host/guard.js';
import { fillGates, loadGates } from '../src/lib/gates.js';
import { assertMergeTarget, mergeIntoTarget, protectedTouched, readFromBranch } from '../src/lib/git.js';
import { commitFile, git, makeRepo, remove, scratch, TARGET } from './helpers.js';

let dir: string;
let repo: string;

function laneCommit(path: string, content: string): string {
  git(repo, 'checkout', '-q', '-b', 'flow/lane', TARGET);
  const sha = commitFile(repo, path, content, 'lane work');
  git(repo, 'checkout', '-q', 'master');
  return sha;
}

beforeEach(() => {
  dir = scratch();
  repo = makeRepo(dir).repo;
});
afterEach(() => remove(dir));

describe('the merge target', () => {
  test.each(['master', 'main', 'refs/heads/master', 'HEAD', 'MASTER', '-x', 'a..b', ''])('refuses %j', (branch) => {
    expect(() => assertMergeTarget(branch)).toThrow();
  });

  test('a merge into master is refused and master does not move', async () => {
    const sha = laneCommit('feature.txt', 'x');
    const before = git(repo, 'rev-parse', 'master');
    await expect(mergeIntoTarget({ repo, target: 'master', sha, message: 'm' })).rejects.toMatchObject({
      code: 'protected-target',
    });
    expect(git(repo, 'rev-parse', 'master')).toBe(before);
  });

  test('merges a branch that is not checked out, and only once', async () => {
    const sha = laneCommit('feature.txt', 'x');
    const merged = await mergeIntoTarget({ repo, target: TARGET, sha, message: 'card: merge' });
    expect(merged.ok).toBe(true);
    expect(git(repo, 'log', '-1', '--format=%s', TARGET)).toBe('card: merge');
    expect(await mergeIntoTarget({ repo, target: TARGET, sha, message: 'again' })).toEqual(merged);
  });

  test('leaves a checked-out target with uncommitted changes alone', async () => {
    const sha = laneCommit('feature.txt', 'x');
    git(repo, 'checkout', '-q', TARGET);
    writeFileSync(join(repo, 'README'), 'being edited\n');
    const before = git(repo, 'rev-parse', TARGET);
    const merged = await mergeIntoTarget({ repo, target: TARGET, sha, message: 'm' });
    expect(merged).toMatchObject({ ok: false, reason: expect.stringContaining('uncommitted') });
    expect(git(repo, 'rev-parse', TARGET)).toBe(before);
    git(repo, 'checkout', '-q', 'README');
    expect((await mergeIntoTarget({ repo, target: TARGET, sha, message: 'm' })).ok).toBe(true);
    expect(git(repo, 'status', '--porcelain')).toBe('');
  });

  test('reports a conflict without moving the branch', async () => {
    const sha = laneCommit('README', 'lane\n');
    git(repo, 'checkout', '-q', TARGET);
    const before = commitFile(repo, 'README', 'target\n', 'moved');
    git(repo, 'checkout', '-q', 'master');
    const merged = await mergeIntoTarget({ repo, target: TARGET, sha, message: 'm' });
    expect(merged).toMatchObject({ ok: false, reason: expect.stringContaining('conflict') });
    expect(git(repo, 'rev-parse', TARGET)).toBe(before);
  });
});

describe('what a lane may not decide', () => {
  test('protected paths are matched whatever their case', () => {
    const rules = ['tools/flows/', 'config/diff-gate-approvals.toml'];
    expect(protectedTouched(['src/a', 'Tools/Flows/x', 'config/diff-gate-approvals.toml'], rules)).toEqual([
      'Tools/Flows/x',
      'config/diff-gate-approvals.toml',
    ]);
    expect(protectedTouched(['config/other.toml'], rules)).toEqual([]);
  });

  test('gates and the key come from the target branch, not the working tree', async () => {
    writeFileSync(join(repo, 'untracked'), '');
    expect((await loadGates(repo, TARGET)).gates.map((g) => g.name)).toEqual(['test']);
    await expect(loadGates(repo, 'master')).rejects.toMatchObject({ code: 'not-on-target' });
    await expect(readFromBranch(repo, 'master', 'tools/flows/owner-approval.pub')).rejects.toMatchObject({
      code: 'not-on-target',
    });
  });

  test('a gate command gets only a real commit id', () => {
    expect(fillGates([{ name: 'a', command: 'x {base}' }], 'c'.repeat(40))[0]!.command).toBe(`x ${'c'.repeat(40)}`);
    expect(() => fillGates([], '; echo injected')).toThrow(/SHA/);
  });
});

describe('flows run from merged code', () => {
  test('accepts merged, clean code and refuses the rest', async () => {
    const code = join(repo, 'tools/flows');
    git(repo, 'checkout', '-q', TARGET);
    await expect(assertMergedCode(code, join(dir, 'wt'), TARGET)).resolves.toBeUndefined();
    await expect(assertMergedCode(code, repo, TARGET)).rejects.toMatchObject({ code: 'lane-code' });
    writeFileSync(join(code, 'gates.json'), '{}');
    await expect(assertMergedCode(code, join(dir, 'wt'), TARGET)).rejects.toMatchObject({ code: 'unmerged-code' });
    git(repo, 'checkout', '-q', 'tools/flows/gates.json');
    git(repo, 'checkout', '-q', '-b', 'flow/lane');
    commitFile(repo, 'tools/flows/extra', 'x', 'unmerged');
    await expect(assertMergedCode(code, join(dir, 'wt'), TARGET)).rejects.toMatchObject({ code: 'unmerged-code' });
  });
});
