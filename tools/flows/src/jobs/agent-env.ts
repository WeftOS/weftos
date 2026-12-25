import { must } from '../lib/exec.js';

/** Credentials and channels an agent job has no use for. */
const STRIPPED = [
  'WEFTOS_BOARD_TOKEN',
  'WEFTOS_BOARD_TOKEN_FILE',
  'GH_TOKEN',
  'GITHUB_TOKEN',
  'SSH_AUTH_SOCK',
  'CARGO_REGISTRY_TOKEN',
  'NPM_TOKEN',
  'DIFF_GATE_OWNER_APPROVED',
  'WORKFLOW_RVF_SIGNING_KEY_HEX',
];

/**
 * An environment in which `git push` cannot reach a remote. This is a second
 * barrier behind the tool allow list, not a sandbox: a program running as this
 * user can undo it.
 */
export async function agentEnv(cwd: string, base: NodeJS.ProcessEnv = process.env): Promise<NodeJS.ProcessEnv> {
  const env: NodeJS.ProcessEnv = { ...base };
  for (const name of STRIPPED) delete env[name];
  const remotes = (await must('git', ['-C', cwd, 'remote'])).split('\n').filter(Boolean);
  const config: [string, string][] = [
    ['push.default', 'nothing'],
    ['credential.helper', ''],
    ...remotes.map((name): [string, string] => [`remote.${name}.pushurl`, 'disabled://flows-never-push']),
  ];
  env.GIT_CONFIG_COUNT = String(config.length);
  config.forEach(([key, value], i) => {
    env[`GIT_CONFIG_KEY_${i}`] = key;
    env[`GIT_CONFIG_VALUE_${i}`] = value;
  });
  env.GIT_SSH_COMMAND = 'false';
  env.GIT_ASKPASS = 'false';
  env.GIT_TERMINAL_PROMPT = '0';
  return env;
}
