import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { git } from './lib/git.js';
import { Refused } from './refuse.js';

export interface Settings {
  /** The `tools/flows` directory the running code comes from. */
  codeDir: string;
  /** The checkout whose branches and worktrees the flows act on. */
  repo: string;
  stateDir: string;
  worktreesDir: string;
  boardScript: string;
  daemonSocket: string;
  /** The registered WeftOS project the daemon files chain records under. */
  projectId?: string;
  ciScriptsDir: string;
  ciHost: string;
  ciSeedLane?: string;
  jobDeadlineMs: number;
  agentModel: string;
  claudeBin: string;
  ownerKey: string;
  /** The owner's public key, pinned outside the repository. */
  ownerPin: string;
  rvfBinary?: string;
}

export const CODE_DIR = resolve(dirname(fileURLToPath(import.meta.url)), '..');

function positive(value: string | undefined, fallback: number, name: string): number {
  if (value === undefined) return fallback;
  const n = Number(value);
  if (!Number.isFinite(n) || n <= 0) throw new Refused('bad-setting', `${name} must be a positive number`);
  return n;
}

/** The `id` of the project manifest, or nothing if the checkout has none. */
export function readProjectId(checkout: string): string | undefined {
  let text: string;
  try {
    text = readFileSync(join(checkout, '.weftos', 'project.toml'), 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw error;
  }
  return /^id\s*=\s*"([0-9A-Z]{26})"/m.exec(text)?.[1];
}

export async function loadSettings(env: NodeJS.ProcessEnv, repoFlag?: string): Promise<Settings> {
  const codeDir = CODE_DIR;
  const repo = resolve(repoFlag ?? env.WEFT_FLOWS_REPO ?? (await git(codeDir, 'rev-parse', '--show-toplevel')));
  // Every worktree of a repository shares this directory: one host and store per project.
  const common = resolve(repo, await git(repo, 'rev-parse', '--git-common-dir'));
  const project = `${basename(dirname(common))}-${createHash('sha256').update(common).digest('hex').slice(0, 8)}`;
  const stateDir = resolve(env.WEFT_FLOWS_STATE_DIR ?? join(homedir(), '.weftos', 'flows', project));
  return {
    codeDir,
    repo,
    stateDir,
    worktreesDir: resolve(env.WEFT_FLOWS_WORKTREES ?? join(stateDir, 'worktrees')),
    boardScript: resolve(env.WEFT_FLOWS_BOARD_SCRIPT ?? join(codeDir, '../../scripts/dashboard-board.mjs')),
    daemonSocket:
      env.WEFT_FLOWS_DAEMON_SOCKET ??
      join(env.WEFTOS_RUNTIME_DIR ?? join(homedir(), '.weftos', 'run'), 'kernel.sock'),
    // The manifest is untracked, so it is in the main checkout and not in worktrees.
    projectId: env.WEFT_FLOWS_PROJECT_ID ?? readProjectId(dirname(common)),
    ciScriptsDir: env.WEFT_FLOWS_CI_DIR ?? '',
    ciHost: env.WEFT_FLOWS_CI_HOST ?? '',
    ciSeedLane: env.WEFT_FLOWS_CI_SEED,
    jobDeadlineMs: positive(env.WEFT_FLOWS_JOB_DEADLINE_MIN, 90, 'WEFT_FLOWS_JOB_DEADLINE_MIN') * 60_000,
    agentModel: env.WEFT_FLOWS_MODEL ?? 'sonnet',
    claudeBin: env.WEFT_FLOWS_CLAUDE ?? 'claude',
    ownerKey: resolve(env.WEFT_FLOWS_OWNER_KEY ?? join(homedir(), '.config', 'weftos', 'flow-owner.key')),
    ownerPin: resolve(env.WEFT_FLOWS_OWNER_PIN ?? join(homedir(), '.config', 'weftos', 'flow-owner.pub')),
    rvfBinary: env.WORKFLOW_RVF_BINARY,
  };
}
