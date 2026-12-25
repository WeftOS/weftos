import type { GoalDecision } from './card.js';
import { readJson, writeJson } from './files.js';

/** What is fixed when a run starts; also the workflow's input. */
export interface RunSeed {
  cardId: string;
  cardRef: string;
  title: string;
  description: string;
  flow: string;
  /** Digest of the workflow source the run started on. */
  flowDigest: string;
  targetBranch: string;
  goal: GoalDecision;
  startedAt: string;
}

export interface RunRecord extends RunSeed {
  runId: string;
  phase: string;
  /** Unset while the run is open. */
  outcome?: 'done' | 'failed' | 'rejected' | 'cancelled' | 'duplicate';
  detail?: string;
  paused?: boolean;
  worktree?: string;
  branch?: string;
  baseSha?: string;
  /** Set while the run waits for the owner's signature. */
  pending?: { sha: string };
  lastRefusal?: string;
  /** Side effects already done, so a redelivered step does not repeat them. */
  marks?: string[];
}

/** The host's own index of runs. Only the host process writes it. */
export class RunRegistry {
  constructor(private readonly path: string) {}

  all(): RunRecord[] {
    return readJson<RunRecord[]>(this.path) ?? [];
  }

  get(runId: string): RunRecord | undefined {
    return this.all().find((run) => run.runId === runId);
  }

  require(runId: string): RunRecord {
    const run = this.get(runId);
    if (!run) throw new Error(`no record of run ${runId}`);
    return run;
  }

  openFor(cardId: string): RunRecord | undefined {
    return this.all().find((run) => run.cardId === cardId && !run.outcome);
  }

  /** The newest run of a card, by id or short key. */
  latest(card: string): RunRecord | undefined {
    return this.all()
      .filter((run) => run.cardId === card || run.cardRef === card || run.runId === card)
      .pop();
  }

  add(record: RunRecord): void {
    const runs = this.all();
    if (!runs.some((run) => run.runId === record.runId)) writeJson(this.path, [...runs, record]);
  }

  patch(runId: string, change: Partial<RunRecord>): RunRecord {
    const runs = this.all();
    const index = runs.findIndex((run) => run.runId === runId);
    if (index < 0) throw new Error(`no record of run ${runId}`);
    runs[index] = { ...runs[index]!, ...change };
    writeJson(this.path, runs);
    return runs[index]!;
  }

  async once(runId: string, mark: string, effect: () => Promise<void>): Promise<void> {
    if (this.require(runId).marks?.includes(mark)) return;
    await effect();
    this.patch(runId, { marks: [...(this.require(runId).marks ?? []), mark] });
  }
}
