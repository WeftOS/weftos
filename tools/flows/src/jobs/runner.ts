// One job, run detached from the flow host so that a host restart or kill leaves
// it running. Usage: node runner.js <job directory>
import { join } from 'node:path';
import { createJson, readJson } from '../lib/files.js';
import { launch } from './launchers.js';
import type { JobResult, JobSpec } from './types.js';

const dir = process.argv[2];
if (!dir) throw new Error('usage: runner.js <job directory>');

if (createJson(join(dir, 'lock'), { pid: process.pid })) {
  const spec = readJson<JobSpec>(join(dir, 'spec.json'));
  let result: JobResult;
  try {
    if (!spec) throw new Error('no job spec');
    result = await launch(spec);
  } catch (error) {
    result = { status: 'failed', ok: false, summary: String(error).slice(0, 4000) };
  }
  createJson(join(dir, 'result.json'), result);
}
