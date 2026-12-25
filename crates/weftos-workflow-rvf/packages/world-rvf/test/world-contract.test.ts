import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createTestSuite } from '@workflow/world-testing';
import { afterAll } from 'vitest';

// A throwaway store per test run, so one run never sees another's records.
const dataDir = mkdtempSync(join(tmpdir(), 'world-rvf-contract-'));
process.env.WORKFLOW_RVF_DATA_DIR = dataDir;
afterAll(() => rmSync(dataDir, { recursive: true, force: true }));

// Run the official Vercel Workflow SDK v5 World contract test suite directly
// against the live `.rvf` Cognitive Container World (zero Postgres, zero SQLite).
const worldEntry = resolve(import.meta.dirname, '..', 'dist', 'index.js');
createTestSuite(worldEntry);
