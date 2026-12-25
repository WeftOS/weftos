import { resolve } from 'node:path';
import { createTestSuite } from '@workflow/world-testing';

// Run the official Vercel Workflow SDK v5 World contract test suite directly
// against the live `.rvf` Cognitive Container World (zero Postgres, zero SQLite).
const worldEntry = resolve(import.meta.dirname, '..', 'dist', 'index.js');
createTestSuite(worldEntry);
