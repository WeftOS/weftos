import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createTestSuite } from '@workflow/world-testing';
import { afterAll } from 'vitest';

// A throwaway store per test run, so one run never sees another's records.
const dataDir = mkdtempSync(join(tmpdir(), 'world-rvf-contract-'));
process.env.WORKFLOW_RVF_DATA_DIR = dataDir;

// The suite stops its app servers by signal, so they never close their store
// servers. Stop the ones named in this run's discovery files.
function stopStoreServers(): void {
  for (const name of readdirSync(dataDir, { recursive: true, encoding: 'utf8' })) {
    if (!name.endsWith('.server.json')) continue;
    const { pid } = JSON.parse(readFileSync(join(dataDir, name), 'utf8')) as { pid: number };
    try {
      process.kill(pid, 'SIGTERM');
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error;
    }
  }
}

afterAll(() => {
  stopStoreServers();
  rmSync(dataDir, { recursive: true, force: true });
});

// Run the official Vercel Workflow SDK v5 World contract test suite directly
// against the live `.rvf` Cognitive Container World (zero Postgres, zero SQLite).
const worldEntry = resolve(import.meta.dirname, '..', 'dist', 'index.js');
createTestSuite(worldEntry);
