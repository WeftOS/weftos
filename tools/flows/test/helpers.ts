import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:net';
import { dirname, join, resolve } from 'node:path';
import type { Settings } from '../src/config.js';
import { generateOwnerKey } from '../src/lib/approval.js';

export const FLOWS_DIR = resolve(import.meta.dirname, '..');
// Point this at a fast local disk when the checkout is on a slow one: every store
// write is a full sync. Keep the path short, the tests put Unix sockets under it.
const SCRATCH = process.env.FLOWS_TEST_SCRATCH ?? join(FLOWS_DIR, '.scratch');
mkdirSync(SCRATCH, { recursive: true });

// Git must never climb out of a throwaway repository into the lane's own, and
// must not read the developer's configuration.
Object.assign(process.env, {
  GIT_CEILING_DIRECTORIES: realpathSync(SCRATCH),
  GIT_CONFIG_GLOBAL: '/dev/null',
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_AUTHOR_NAME: 'Flow Test',
  GIT_AUTHOR_EMAIL: 'flow-test@example.invalid',
  GIT_COMMITTER_NAME: 'Flow Test',
  GIT_COMMITTER_EMAIL: 'flow-test@example.invalid',
});

export const PASSPHRASE = 'throwaway-passphrase';
export const TARGET = 'target-test';
export const CARD_ID = '11111111-2222-4333-8444-555555555555';
export const GOAL_ID = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';

export function scratch(): string {
  const dir = join(SCRATCH, randomBytes(3).toString('hex'));
  mkdirSync(dir, { recursive: true });
  return dir;
}

export function remove(dir: string): void {
  if (dir.startsWith(`${SCRATCH}/`)) rmSync(dir, { recursive: true, force: true });
}

export function git(cwd: string, ...args: string[]): string {
  return execFileSync('git', ['-C', cwd, ...args], { encoding: 'utf8' }).trim();
}

export function commitFile(repo: string, path: string, content: string, message: string): string {
  mkdirSync(dirname(join(repo, path)), { recursive: true });
  writeFileSync(join(repo, path), content);
  git(repo, 'add', path);
  git(repo, 'commit', '-q', '-m', message);
  return git(repo, 'rev-parse', 'HEAD');
}

/** A repository with a target branch carrying gates.json and a throwaway public key. */
export function makeRepo(dir: string): { repo: string; privatePem: string } {
  const repo = join(dir, 'repo');
  mkdirSync(repo);
  execFileSync('git', ['init', '-q', '-b', 'master', repo]);
  if (git(repo, 'rev-parse', '--show-toplevel') !== realpathSync(repo)) throw new Error('not a throwaway repository');
  const { privatePem, publicPem } = generateOwnerKey(PASSPHRASE);
  commitFile(repo, 'README', 'test\n', 'initial');
  git(repo, 'checkout', '-q', '-b', TARGET);
  commitFile(
    repo,
    'tools/flows/gates.json',
    JSON.stringify({ gates: [{ name: 'test', command: 'true {base}' }], protectedPaths: ['tools/flows/', 'config/diff-gate-approvals.toml'] }),
    'gates',
  );
  commitFile(repo, 'tools/flows/owner-approval.pub', publicPem, 'owner key');
  git(repo, 'checkout', '-q', 'master');
  // The owner's pin, outside the repository.
  writeFileSync(join(dir, 'owner.pub'), publicPem);
  return { repo, privatePem };
}

export interface StubCard {
  description?: string;
  goal_id?: string | null;
  status?: string;
}

export function makeBoard(dir: string, card: StubCard = {}): { file: string; read: () => BoardState } {
  const file = join(dir, 'board.json');
  writeFileSync(
    file,
    JSON.stringify({
      goals: [{ id: GOAL_ID, title: 'Flows work', status: 'active' }],
      writes: [],
      cards: [
        {
          id: CARD_ID,
          source_id: 'harness:demo-card',
          title: 'Demo card',
          description: 'Do the demo thing.\nFlow: work-item@1',
          goal_id: GOAL_ID,
          status: 'todo',
          ...card,
        },
      ],
    }),
  );
  process.env.STUB_BOARD_FILE = file;
  return { file, read: () => JSON.parse(readFileSync(file, 'utf8')) as BoardState };
}

export interface BoardState {
  cards: { goal_id: string | null; status: string }[];
  writes: [string, string, string][];
}

export interface ChainRecord {
  kind: string;
  entries: string[];
  hash_after: string;
}

/** Answers `chain.append` on a throwaway socket, as the daemon would. */
export const PROJECT_ID = '01TESTPR0JECT0000000000000';

export async function fakeDaemon(dir: string): Promise<{ socket: string; records: ChainRecord[]; server: Server }> {
  const socket = join(dir, 'd.sock');
  const records: ChainRecord[] = [];
  const server = createServer((connection) => {
    let text = '';
    connection.on('data', (chunk) => {
      text += chunk.toString();
      if (!text.includes('\n')) return;
      const request = JSON.parse(text.split('\n')[0]!);
      // As the real daemon: outside a project only the session journal may append.
      const ok = request.method === 'chain.append' && request.project === PROJECT_ID;
      if (ok) records.push(request.params.record);
      connection.end(`${JSON.stringify(ok ? { ok } : { ok, error: 'not in a project' })}\n`);
    });
  });
  await new Promise<void>((done) => server.listen(socket, done));
  return { socket, records, server };
}

export function stubFiles(dir: string, scenario: object): { jobs: () => { key: string; kind: string }[] } {
  const log = join(dir, 'stub.log');
  const file = join(dir, 'scenario.json');
  writeFileSync(file, JSON.stringify(scenario));
  writeFileSync(log, '');
  process.env.STUB_SCENARIO = file;
  process.env.STUB_LOG = log;
  return {
    jobs: () =>
      readFileSync(log, 'utf8')
        .split('\n')
        .filter(Boolean)
        .map((line) => JSON.parse(line)),
  };
}

export const STUB_LANE = join(FLOWS_DIR, 'test/fixtures/stub-lane.mjs');

export function testSettings(dir: string, repo: string, daemonSocket: string, extra: Partial<Settings> = {}): Settings {
  return {
    codeDir: FLOWS_DIR,
    repo,
    stateDir: join(dir, 'state'),
    worktreesDir: join(dir, 'wt'),
    boardScript: join(FLOWS_DIR, 'test/fixtures/stub-board.mjs'),
    daemonSocket,
    projectId: PROJECT_ID,
    ciScriptsDir: join(dir, 'no-ci'),
    ciHost: 'nobody@invalid',
    jobDeadlineMs: 60_000,
    agentModel: 'sonnet',
    claudeBin: join(dir, 'no-claude'),
    ownerKey: join(dir, 'owner.key'),
    ownerPin: join(dir, 'owner.pub'),
    // Tests that open no World pass `rvfBinary: undefined`.
    rvfBinary: 'rvfBinary' in extra ? extra.rvfBinary : rvfBinary(),
    ...extra,
  };
}

/** The runtime tests need the real store server; a missing one is a failure, not a skip. */
export function rvfBinary(): string {
  const path =
    process.env.WORKFLOW_RVF_BINARY ??
    resolve(FLOWS_DIR, '../../crates/weftos-workflow-rvf/target/release/weftos-workflow-rvf');
  if (!existsSync(path)) throw new Error(`no World binary at ${path}: build it or set WORKFLOW_RVF_BINARY`);
  return path;
}

export async function until<T>(what: string, probe: () => T | undefined | false, ms = 45_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = probe();
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((done) => setTimeout(done, 100));
  }
}
