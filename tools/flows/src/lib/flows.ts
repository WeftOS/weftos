import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Refused } from '../refuse.js';
import type { FlowRef } from './card.js';

export interface FlowVersion {
  id: string;
  workflowId: string;
  digest: string;
}

/**
 * Resolves `<name>@<version>` to the compiled workflow of `src/flows/<name>.v<version>.ts`,
 * so adding a version is adding files.
 */
export function resolveFlow(codeDir: string, flow: FlowRef): FlowVersion {
  const id = `${flow.name}@${flow.version}`;
  const source = `src/flows/${flow.name}.v${flow.version}.ts`;
  const manifest = JSON.parse(readFileSync(join(codeDir, '.well-known/workflow/v1/manifest.json'), 'utf8')) as {
    workflows?: Record<string, Record<string, { workflowId: string }>>;
  };
  const found = Object.values(manifest.workflows?.[source] ?? {});
  if (found.length !== 1) throw new Refused('unknown-flow', `there is no flow ${id}`);
  return {
    id,
    workflowId: found[0]!.workflowId,
    digest: createHash('sha256').update(readFileSync(join(codeDir, source))).digest('hex'),
  };
}

export function parseFlowId(id: string): FlowRef {
  const [name, version] = id.split('@');
  return { name: name!, version: Number(version) };
}
