import { exec } from '../lib/exec.js';
import { agentEnv } from './agent-env.js';
import { runGates } from './ci-gates.js';
import type { JobResult, JobSpec } from './types.js';

const READ_TOOLS = ['Read', 'Glob', 'Grep', 'Bash(git status:*)', 'Bash(git diff:*)', 'Bash(git log:*)', 'Bash(git show:*)', 'Bash(ls:*)'];
const WRITE_TOOLS = ['Edit(./**)', 'Write(./**)', 'Bash(git add:*)', 'Bash(git commit:*)', 'Bash(git rm:*)', 'Bash(git mv:*)'];
const DENIED_TOOLS = [
  'Bash(git push:*)',
  'Bash(git tag:*)',
  'Edit(./config/diff-gate-approvals.toml)',
  'Edit(./tools/flows/**)',
  'WebFetch',
  'WebSearch',
];

export const REVIEW_SCHEMA = {
  type: 'object',
  properties: { approve: { type: 'boolean' }, findings: { type: 'array', items: { type: 'string' } } },
  required: ['approve', 'findings'],
  additionalProperties: false,
};

/**
 * The OS sandbox. Permission rules match command text, so `git log --output=…`
 * would write any file the user can; the sandbox refuses it outside the worktree.
 */
const SANDBOX = {
  sandbox: { enabled: true, failIfUnavailable: true, autoAllowBashIfSandboxed: false, allowUnsandboxedCommands: false },
};

/** The headless agent's argv. The prompt goes in on stdin. */
export function claudeArgs(spec: JobSpec): string[] {
  const review = spec.kind === 'review';
  return [
    '-p',
    '--output-format', 'json',
    '--model', spec.model ?? 'sonnet',
    // Ignores user, project and local settings, so no saved rule widens the list.
    '--restricted',
    '--settings', JSON.stringify(SANDBOX),
    '--strict-mcp-config',
    '--permission-mode', 'dontAsk',
    '--tools', review ? 'Read,Glob,Grep,Bash' : 'Read,Edit,Write,Glob,Grep,Bash',
    '--allowed-tools', ...READ_TOOLS, ...(review ? [] : WRITE_TOOLS),
    '--disallowed-tools', ...DENIED_TOOLS,
    ...(review ? ['--json-schema', JSON.stringify(REVIEW_SCHEMA)] : []),
  ];
}

/** Turns the CLI's JSON report into a result. Anything unreadable is a failure. */
export function parseClaudeOutput(spec: JobSpec, code: number, stdout: string): JobResult {
  const failed = (summary: string): JobResult => ({ status: 'failed', ok: false, summary: summary.slice(0, 4000) });
  if (code !== 0) return failed(`claude exited ${code}: ${stdout.slice(-2000)}`);
  let report: { is_error?: boolean; result?: unknown; structured_output?: unknown };
  try {
    report = JSON.parse(stdout);
  } catch {
    return failed(`claude did not return JSON: ${stdout.slice(-2000)}`);
  }
  const text = typeof report.result === 'string' ? report.result : '';
  if (report.is_error !== false) return failed(`claude reported an error: ${text}`);
  if (spec.kind !== 'review') return { status: 'done', ok: true, summary: text.slice(0, 4000) };
  let verdict = report.structured_output as { approve?: unknown; findings?: unknown } | undefined;
  try {
    verdict ??= JSON.parse(text);
  } catch {
    return failed(`the review returned no verdict: ${text}`);
  }
  if (typeof verdict?.approve !== 'boolean' || !Array.isArray(verdict.findings)) {
    return failed(`the review returned no verdict: ${text}`);
  }
  return { status: 'done', ok: verdict.approve, summary: verdict.findings.map(String).join('\n').slice(0, 4000) };
}

async function claude(spec: JobSpec): Promise<JobResult> {
  const result = await exec(spec.claudeBin ?? 'claude', claudeArgs(spec), {
    cwd: spec.cwd,
    env: await agentEnv(spec.cwd),
    input: spec.prompt ?? '',
  });
  return parseClaudeOutput(spec, result.code, result.stdout || result.stderr);
}

/** A script that stands in for an agent or a gate run; its last line is the result. */
async function stub(spec: JobSpec): Promise<JobResult> {
  if (!spec.stubScript) throw new Error('the stub launcher needs a script');
  const result = await exec(process.execPath, [spec.stubScript], {
    cwd: spec.cwd,
    env: await agentEnv(spec.cwd),
    input: JSON.stringify(spec),
  });
  if (result.code !== 0) {
    return { status: 'failed', ok: false, summary: `stub exited ${result.code}: ${result.stderr.slice(-2000)}` };
  }
  return JSON.parse(result.stdout.trim().split('\n').pop()!) as JobResult;
}

export function launch(spec: JobSpec): Promise<JobResult> {
  if (spec.launcher === 'claude') return claude(spec);
  if (spec.launcher === 'ci') return runGates(spec);
  if (spec.launcher === 'stub') return stub(spec);
  throw new Error(`unknown launcher: ${String(spec.launcher)}`);
}
