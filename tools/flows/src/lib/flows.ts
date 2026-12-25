import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Refused } from '../refuse.js';
import type { FlowRef } from './card.js';

export interface FlowVersion {
  id: string;
  workflowId: string;
  digest: string;
}

export type Flows = (flow: FlowRef) => FlowVersion;

const SOURCE = /^src\/flows\/([a-z0-9-]+)\.v(\d+)\.ts$/;

/**
 * Reads every compiled flow once: `<name>@<version>` is the workflow of
 * `src/flows/<name>.v<version>.ts`, so adding a version is adding files. The
 * digest covers that file and its steps, as they were when the host loaded them.
 */
export function loadFlows(codeDir: string): Flows {
  const manifest = JSON.parse(readFileSync(join(codeDir, '.well-known/workflow/v1/manifest.json'), 'utf8')) as {
    workflows?: Record<string, Record<string, { workflowId: string }>>;
  };
  const loaded = new Map<string, FlowVersion>();
  for (const [source, workflows] of Object.entries(manifest.workflows ?? {})) {
    const [, name, version] = SOURCE.exec(source) ?? [];
    const found = Object.values(workflows);
    if (!name || found.length !== 1) continue;
    const digest = createHash('sha256').update(readFileSync(join(codeDir, source)));
    const steps = join(codeDir, source.replace(/\.ts$/, '.steps.ts'));
    if (existsSync(steps)) digest.update(readFileSync(steps));
    const id = `${name}@${Number(version)}`;
    loaded.set(id, { id, workflowId: found[0]!.workflowId, digest: digest.digest('hex') });
  }
  return (flow) => {
    const id = `${flow.name}@${flow.version}`;
    const version = loaded.get(id);
    if (!version) throw new Refused('unknown-flow', `there is no flow ${id}`);
    return version;
  };
}

export function parseFlowId(id: string): FlowRef {
  const [name, version] = id.split('@');
  return { name: name!, version: Number(version) };
}
