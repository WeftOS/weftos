import { readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, test } from 'vitest';
import type { Terminal } from '../src/cli/io.js';
import { main } from '../src/cli/main.js';
import { keygenCommand, signCommand } from '../src/cli/owner.js';
import { setContext, type FlowContext } from '../src/flows/context.js';
import { mergeLane } from '../src/flows/work-item.v1.steps.js';
import { generateOwnerKey, pinnedOwnerKey, signApproval, verifyApproval, type ApprovalSubject } from '../src/lib/approval.js';
import { CARD_ID, makeRepo, PASSPHRASE, remove, scratch, TARGET, testSettings } from './helpers.js';

const subject: ApprovalSubject = { runId: 'wrun_01A', cardId: CARD_ID, action: 'approve', sha: 'a'.repeat(40), target: 'target-test' };

function terminal(interactive: boolean, answers: string[] = []): Terminal & { lines: string[] } {
  const lines: string[] = [];
  return {
    interactive,
    lines,
    print: (line) => lines.push(line),
    ask: async () => answers.shift() ?? '',
    askSecret: async () => answers.shift() ?? '',
  };
}

describe('signatures', () => {
  const owner = generateOwnerKey(PASSPHRASE);
  const signature = signApproval(owner.privatePem, PASSPHRASE, subject);

  test('a good one verifies', () => {
    expect(verifyApproval(owner.publicPem, subject, signature)).toBe(true);
  });

  test.each([
    ['another run (a replay)', { runId: 'wrun_01B' }],
    ['another card', { cardId: '99999999-2222-4333-8444-555555555555' }],
    ['another action', { action: 'reject' as const }],
    ['another commit', { sha: 'b'.repeat(40) }],
    ['another target branch', { target: 'target-other' }],
  ])('does not verify for %s', (_name, change) => {
    expect(verifyApproval(owner.publicPem, { ...subject, ...change }, signature)).toBe(false);
  });

  test('an unsigned or forged one does not verify', () => {
    expect(verifyApproval(owner.publicPem, subject, '')).toBe(false);
    const other = generateOwnerKey(PASSPHRASE);
    expect(verifyApproval(owner.publicPem, subject, signApproval(other.privatePem, PASSPHRASE, subject))).toBe(false);
  });

  test('the key needs its passphrase and a real one', () => {
    expect(() => signApproval(owner.privatePem, 'wrong-passphrase', subject)).toThrow(/passphrase/);
    expect(() => generateOwnerKey('short')).toThrow(/at least 8/);
    expect(owner.privatePem).toContain('ENCRYPTED PRIVATE KEY');
  });

  test('fields cannot smuggle in other lines', () => {
    expect(() => signApproval(owner.privatePem, PASSPHRASE, { ...subject, runId: 'wrun_1\nx' })).toThrow(/run id/);
  });
});

describe('keygen and approve', () => {
  const dir = scratch();
  let settings: ReturnType<typeof testSettings>;
  beforeAll(() => {
    const { repo } = makeRepo(dir);
    settings = testSettings(dir, repo, join(dir, 'd.sock'), { rvfBinary: undefined });
  });
  afterAll(() => remove(dir));

  test('keygen writes an encrypted 0600 key outside the repository', async () => {
    const out = join(dir, 'keys/owner.key');
    const t = terminal(true, [PASSPHRASE, PASSPHRASE]);
    await keygenCommand(settings, t, out);
    expect(statSync(out).mode & 0o777).toBe(0o600);
    expect(readFileSync(out, 'utf8')).toContain('ENCRYPTED PRIVATE KEY');
    expect(t.lines.join('\n')).toContain('BEGIN PUBLIC KEY');
    expect(readFileSync(join(dir, 'keys/owner.pub'), 'utf8')).toContain('BEGIN PUBLIC KEY');
    await expect(keygenCommand(settings, terminal(true, [PASSPHRASE, PASSPHRASE]), out)).rejects.toMatchObject({
      code: 'key-exists',
    });
  });

  test('keygen refuses a path inside the repository and mismatched passphrases', async () => {
    await expect(keygenCommand(settings, terminal(true), join(settings.repo, 'owner.key'))).rejects.toMatchObject({
      code: 'key-in-repo',
    });
    await expect(
      keygenCommand(settings, terminal(true, [PASSPHRASE, 'other-passphrase']), join(dir, 'k2')),
    ).rejects.toMatchObject({ code: 'passphrase-mismatch' });
  });

  test('approve, reject and keygen refuse without a terminal', async () => {
    await expect(signCommand(settings, terminal(false), 'approve', 'demo-card')).rejects.toMatchObject({ code: 'no-terminal' });
    await expect(signCommand(settings, terminal(false), 'reject', 'demo-card')).rejects.toMatchObject({ code: 'no-terminal' });
    await expect(keygenCommand(settings, terminal(false), join(dir, 'k3'))).rejects.toMatchObject({ code: 'no-terminal' });
  });

  test('the command line refuses unknown commands and stray flags', async () => {
    const bad = [['launch'], ['status', '--target', 'x'], ['approve'], ['start', 'a', 'b'], ['pause', 'c', '--bogus']];
    for (const argv of bad) {
      expect(await main(argv, terminal(false)), argv.join(' ')).not.toBe(0);
    }
  });
});

describe('what the merge step trusts', () => {
  const dir = scratch();
  const { repo, privatePem } = makeRepo(dir);
  const sha = 'c'.repeat(40);
  const pin = join(dir, 'owner.pub');
  const good: ApprovalSubject = { runId: 'wrun_01A', cardId: CARD_ID, action: 'approve', sha, target: TARGET };
  const merge = (subject: ApprovalSubject, key = privatePem, targetBranch = TARGET) => {
    const run = { cardId: CARD_ID, targetBranch, worktree: repo };
    setContext({ config: { repo, target: TARGET, ownerPin: pin }, runs: { require: () => run } } as unknown as FlowContext);
    return mergeLane('wrun_01A', sha, { action: subject.action, sha, signature: signApproval(key, PASSPHRASE, subject) });
  };
  afterAll(() => {
    setContext(undefined);
    remove(dir);
  });

  test('it verifies the signature itself', async () => {
    const other = generateOwnerKey(PASSPHRASE);
    await expect(merge(good, other.privatePem)).resolves.toMatchObject({ ok: false, reason: 'the signature does not verify' });
    await expect(merge({ ...good, action: 'reject' })).resolves.toMatchObject({ ok: false, reason: 'not an approval' });
    await expect(merge({ ...good, target: 'other' })).resolves.toMatchObject({ ok: false, reason: 'the signature does not verify' });
  });

  test('a run record cannot move the target', async () => {
    const moved = await merge(good, privatePem, 'target-moved');
    expect(moved).toMatchObject({ ok: false });
    expect(JSON.stringify(moved)).toContain('the host serves');
  });

  test('the committed key must be the pinned one', () => {
    const owner = generateOwnerKey(PASSPHRASE);
    expect(() => pinnedOwnerKey(owner.publicPem, pin)).toThrow(/not the key pinned/);
    expect(() => pinnedOwnerKey(owner.publicPem, join(dir, 'absent.pub'))).toThrow(/no pinned owner key/);
    writeFileSync(join(dir, 'mine.pub'), owner.publicPem);
    expect(pinnedOwnerKey(`${owner.publicPem}\n`, join(dir, 'mine.pub'))).toBe(owner.publicPem);
  });
});
