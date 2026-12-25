import { resolve } from 'node:path';
import { createTestSuite } from '@workflow/world-testing';

// Point WORKFLOW_TARGET_WORLD at our built @weftos/world-ruvector-pg module
const worldEntry = resolve(import.meta.dirname, '../dist/index.js');

createTestSuite(worldEntry);
