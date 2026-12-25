import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import type { Settings } from '../config.js';
import { generateOwnerKey, OWNER_PUBLIC_KEY_PATH, signApproval, type ApprovalAction } from '../lib/approval.js';
import { exec } from '../lib/exec.js';
import { git } from '../lib/git.js';
import { RunRegistry } from '../lib/runs.js';
import { Refused } from '../refuse.js';
import type { Terminal } from './io.js';
import { report, send } from './start.js';

/** Commit subjects and titles are agent-written: no terminal control codes. */
const printable = (text: string) => text.replace(/[^\P{Cc}\n\t]/gu, '?');

function needTerminal(terminal: Terminal, command: string): void {
  if (!terminal.interactive) {
    throw new Refused('no-terminal', `${command} needs a person at a terminal`);
  }
}

async function insideProject(settings: Settings, path: string): Promise<boolean> {
  if (!relative(settings.worktreesDir, path).startsWith('..')) return true;
  let dir = dirname(path);
  while (!existsSync(dir)) dir = dirname(dir);
  const commonOf = async (at: string) => {
    const found = await exec('git', ['-C', at, 'rev-parse', '--git-common-dir']);
    return found.code === 0 ? resolve(at, found.stdout.trim()) : null;
  };
  return (await commonOf(dir)) === (await commonOf(settings.repo));
}

export async function keygenCommand(settings: Settings, terminal: Terminal, out?: string): Promise<void> {
  needTerminal(terminal, 'keygen');
  const path = resolve(out ?? settings.ownerKey);
  if (await insideProject(settings, path)) {
    throw new Refused('key-in-repo', `the private key must be outside the repository: ${path}`);
  }
  if (existsSync(path)) throw new Refused('key-exists', `${path} exists; it is not overwritten`);
  const pin = `${path.replace(/\.key$/, '')}.pub`;
  if (existsSync(pin)) throw new Refused('key-exists', `${pin} exists; it is not overwritten`);
  const passphrase = await terminal.askSecret('Passphrase (8 characters or more): ');
  if ((await terminal.askSecret('Again: ')) !== passphrase) {
    throw new Refused('passphrase-mismatch', 'the passphrases differ; nothing written');
  }
  const { privatePem, publicPem } = generateOwnerKey(passphrase);
  mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
  writeFileSync(path, privatePem, { mode: 0o600, flag: 'wx' });
  chmodSync(path, 0o600);
  writeFileSync(pin, publicPem, { mode: 0o644, flag: 'wx' });
  terminal.print(`private key: ${path}`);
  terminal.print(`pinned public key: ${pin}`);
  terminal.print(`Commit this public key on the target branch as ${join(OWNER_PUBLIC_KEY_PATH)}:\n\n${publicPem}`);
}

export async function signCommand(
  settings: Settings,
  terminal: Terminal,
  action: ApprovalAction,
  card: string,
  keyFlag?: string,
): Promise<void> {
  needTerminal(terminal, action);
  const run = new RunRegistry(join(settings.stateDir, 'runs.json')).latest(card);
  if (!run || run.outcome) throw new Refused('no-open-run', `${card} has no open run`);
  if (run.phase !== 'awaiting-approval' || !run.pending) {
    throw new Refused('not-awaiting', `${run.cardRef} is in phase "${run.phase}", not waiting for approval`);
  }
  const { sha } = run.pending;
  const range = `refs/heads/${run.targetBranch}...${sha}`;
  terminal.print(printable(`card    ${run.cardRef}: ${run.title}\nrun     ${run.runId}\ntarget  ${run.targetBranch}`));
  terminal.print(`commit  ${sha}`);
  if (run.lastRefusal) terminal.print(printable(`the last signature was refused: ${run.lastRefusal}`));
  terminal.print(printable(await git(settings.repo, 'log', '--oneline', `refs/heads/${run.targetBranch}..${sha}`)));
  terminal.print(printable(await git(settings.repo, 'diff', '--stat', range)));
  const keyPath = resolve(keyFlag ?? settings.ownerKey);
  if (!existsSync(keyPath)) throw new Refused('no-owner-key', `no owner key at ${keyPath} (see keygen)`);
  if ((await terminal.ask(`Type "${action}" to sign: `)).trim() !== action) {
    throw new Refused('not-confirmed', 'nothing signed');
  }
  const passphrase = await terminal.askSecret('Passphrase: ');
  const subject = { runId: run.runId, cardId: run.cardId, action, sha, target: run.targetBranch };
  const signature = signApproval(readFileSync(keyPath, 'utf8'), passphrase, subject);
  report(terminal, await send(settings, terminal, { type: 'approval', card: run.cardId, signal: { action, sha, signature } }));
}
