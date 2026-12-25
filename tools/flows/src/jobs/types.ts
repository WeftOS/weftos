export type JobKind = 'build' | 'fix' | 'review' | 'gates';

export type LauncherName = 'claude' | 'stub' | 'ci';

export interface GateSpec {
  name: string;
  command: string;
  /** A failure here may only be clearable by an owner commit (ADR-137 D7). */
  ownerApproval?: boolean;
}

export interface JobSpec {
  /** Idempotency key: one key, one agent, ever. */
  key: string;
  runId: string;
  kind: JobKind;
  launcher: LauncherName;
  /** The lane worktree. */
  cwd: string;
  prompt?: string;
  model?: string;
  gates?: GateSpec[];
  /** CI lane name and commit for gate jobs. */
  ci?: { lane: string; sha: string; scriptsDir: string; host: string; seedLane?: string };
  stubScript?: string;
  claudeBin?: string;
}

export interface GateOutcome {
  name: string;
  ok: boolean;
  ownerApproval: boolean;
  tail: string;
}

export interface JobResult {
  status: 'done' | 'failed' | 'lost' | 'expired' | 'cancelled';
  /** True only for a finished job that succeeded (a passing review or gate run). */
  ok: boolean;
  summary: string;
  gates?: GateOutcome[];
}
