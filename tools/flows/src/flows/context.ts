import type { JobTable } from '../jobs/table.js';
import type { LauncherName } from '../jobs/types.js';
import type { Board } from '../lib/board.js';
import type { Chain } from '../lib/chain.js';
import type { RunRegistry } from '../lib/runs.js';

export interface StepConfig {
  repo: string;
  /** The host's `--target`. Run records on disk must agree with it. */
  target: string;
  ownerPin: string;
  worktreesDir: string;
  agentLauncher: LauncherName;
  gateLauncher: LauncherName;
  agentModel: string;
  claudeBin: string;
  stubScript?: string;
  ciScriptsDir: string;
  ciHost: string;
  ciSeedLane?: string;
}

/**
 * What steps may touch. The host sets it; the compiled step bundle reads it
 * through `globalThis`, since it holds its own copy of every module.
 */
export interface FlowContext {
  config: StepConfig;
  board: Board;
  chain: Chain;
  runs: RunRegistry;
  jobs: JobTable;
  witnessRoot(): Promise<string>;
}

const KEY = Symbol.for('weftos.flows.context');

export function setContext(context: FlowContext | undefined): void {
  (globalThis as Record<symbol, unknown>)[KEY] = context;
}

export function getContext(): FlowContext {
  const context = (globalThis as Record<symbol, unknown>)[KEY] as FlowContext | undefined;
  if (!context) throw new Error('no flow host context: steps run only inside the flow host');
  return context;
}
