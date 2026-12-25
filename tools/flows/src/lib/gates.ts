import type { GateSpec } from '../jobs/types.js';
import { Refused } from '../refuse.js';
import { readFromBranch } from './git.js';

export const GATES_PATH = 'tools/flows/gates.json';

export interface GateConfig {
  gates: GateSpec[];
  protectedPaths: string[];
}

/** Gates come from the target branch, so a lane cannot edit what checks it. */
export async function loadGates(repo: string, target: string): Promise<GateConfig> {
  const text = await readFromBranch(repo, target, GATES_PATH);
  let config: Partial<GateConfig>;
  try {
    config = JSON.parse(text);
  } catch {
    throw new Refused('bad-gates', `${GATES_PATH} on ${target} is not JSON`);
  }
  const { gates, protectedPaths } = config;
  if (
    !Array.isArray(gates) ||
    gates.length === 0 ||
    !gates.every((g) => typeof g?.name === 'string' && /^[A-Za-z0-9-]+$/.test(g.name) && typeof g.command === 'string') ||
    !Array.isArray(protectedPaths) ||
    !protectedPaths.every((p) => typeof p === 'string' && p.length > 0)
  ) {
    throw new Refused('bad-gates', `${GATES_PATH} on ${target} needs "gates" and "protectedPaths"`);
  }
  return { gates, protectedPaths };
}

export function fillGates(gates: GateSpec[], base: string): GateSpec[] {
  if (!/^[0-9a-f]{40}$/.test(base)) throw new Refused('bad-sha', 'not a full commit SHA');
  return gates.map((gate) => ({ ...gate, command: gate.command.replaceAll('{base}', base) }));
}
