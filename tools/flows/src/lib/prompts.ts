import type { JobKind } from '../jobs/types.js';

export interface PromptInput {
  kind: Exclude<JobKind, 'gates'>;
  cardRef: string;
  title: string;
  description: string;
  baseSha: string;
  feedback?: string;
}

const RULES = [
  'Work only in the current directory, which is your own git worktree on its own branch.',
  'Do not push, tag, publish, switch branches or merge.',
  'Never write config/diff-gate-approvals.toml and never change anything under tools/flows/.',
  'Do not run builds: the gates run them on the CI host after you finish.',
  'Shell commands allowed: git status, diff, log, show, add, commit, rm, mv and ls. Run one per call: no pipes, &&, heredocs or $(...).',
  'Some files are guarded and need the owner\'s approval. If the card needs a change to one, make that change. Never copy or move code to avoid a gate.',
];

export function agentPrompt(input: PromptInput): string {
  const card = `Card ${input.cardRef}: ${input.title}\n\n${input.description}`;
  if (input.kind === 'review') {
    return [
      'Review the change on this branch against its card. You may only read.',
      `See the change with: git diff ${input.baseSha}...HEAD`,
      'For Rust, report by the rust-review structure: cite file:line and a named rule.',
      'Approve only if nothing must be fixed. List each must-fix item in "findings".',
      card,
    ].join('\n\n');
  }
  return [
    input.kind === 'build'
      ? 'Implement this card. Update or add tests with the change.'
      : 'The change on this branch was not accepted. Fix what is listed below.',
    ...RULES,
    `Commit your work. Begin the commit subject with "${input.cardRef}: ". Leave the tree clean.`,
    card,
    ...(input.feedback ? [`What failed:\n${input.feedback}`] : []),
  ].join('\n\n');
}
