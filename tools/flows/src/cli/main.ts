import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { loadSettings, type Settings } from '../config.js';
import { hostPid } from '../host/lock.js';
import { RunRegistry } from '../lib/runs.js';
import { isRefused, Refused } from '../refuse.js';
import { processTerminal, type Terminal } from './io.js';
import { keygenCommand, signCommand } from './owner.js';
import { report, send, startCommand } from './start.js';

export const USAGE = `weft-flows: durable card flows (ADR-137)
  serve --target <branch> [--launcher claude|stub] [--stub <script>] [--allow-unmerged-code]
  start <card> [--override-goal --reason "<why>"]
  status [card]
  approve <card> [--key <path>]      sign the waiting commit (needs a terminal)
  reject <card> [--key <path>]
  pause <card> | resume <card> | cancel <card>
  keygen [--out <path>]              make the owner's approval key (needs a terminal)
Every command takes --repo <checkout>.`;

const OPTIONS = {
  repo: { type: 'string' },
  target: { type: 'string' },
  launcher: { type: 'string' },
  stub: { type: 'string' },
  'allow-unmerged-code': { type: 'boolean' },
  'override-goal': { type: 'boolean' },
  reason: { type: 'string' },
  key: { type: 'string' },
  out: { type: 'string' },
  help: { type: 'boolean' },
} as const;

const FLAGS: Record<string, (keyof typeof OPTIONS)[]> = {
  serve: ['target', 'launcher', 'stub', 'allow-unmerged-code'],
  start: ['override-goal', 'reason'],
  status: [],
  approve: ['key'],
  reject: ['key'],
  pause: [],
  resume: [],
  cancel: [],
  keygen: ['out'],
};

function status(settings: Settings, terminal: Terminal, card?: string): void {
  const runs = new RunRegistry(join(settings.stateDir, 'runs.json'));
  const pid = hostPid(settings.stateDir);
  terminal.print(pid === null ? 'flow host: not running' : `flow host: pid ${pid}`);
  const shown = card ? [runs.latest(card)].filter((run) => run !== undefined) : runs.all().slice(-20);
  if (card && shown.length === 0) throw new Refused('no-run', `there is no run for ${card}`);
  if (shown.length === 0) terminal.print('no runs yet');
  for (const run of shown) {
    terminal.print(`${run.cardRef}  ${run.flow}  ${run.outcome ?? run.phase}${run.paused ? ' (paused)' : ''}  ${run.runId}`);
    if (run.branch) terminal.print(`  branch ${run.branch} -> ${run.targetBranch}`);
    if (run.pending) terminal.print(`  waiting for your signature on ${run.pending.sha}`);
    if (run.lastRefusal) terminal.print(`  last signature refused: ${run.lastRefusal}`);
    if (run.detail && card) terminal.print(`  ${run.detail}`);
  }
}

async function serve(settings: Settings, values: Record<string, unknown>, terminal: Terminal): Promise<void> {
  const target = (values.target as string | undefined) ?? process.env.WEFT_FLOWS_TARGET;
  if (!target) throw new Refused('no-target', 'serve needs --target <branch>');
  const launcher = (values.launcher as string | undefined) ?? 'claude';
  if (launcher !== 'claude' && launcher !== 'stub') throw new Refused('bad-arguments', '--launcher is claude or stub');
  const { FlowHost } = await import('../host/host.js');
  const host = await FlowHost.open({
    settings,
    target,
    agentLauncher: launcher,
    stubScript: values.stub as string | undefined,
    allowUnmergedCode: values['allow-unmerged-code'] === true,
    log: (line) => terminal.print(line),
  });
  if (values['allow-unmerged-code']) terminal.print('WARNING: the merged-code check is off');
  if (launcher === 'stub') terminal.print('WARNING: stub launcher; no agent and no real gate runs');
  terminal.print(`flow host ready: target ${target}, state ${settings.stateDir}`);
  await new Promise<void>((resolve) => {
    for (const signal of ['SIGINT', 'SIGTERM'] as const) process.once(signal, () => resolve());
  });
  await host.close();
}

export async function main(argv: string[], terminal: Terminal = processTerminal): Promise<number> {
  try {
    const { values, positionals } = parseArgs({ args: argv, options: OPTIONS, allowPositionals: true });
    const [command, card, ...extra] = positionals;
    if (!command || command === 'help' || values.help) {
      terminal.print(USAGE);
      return 0;
    }
    const allowed = FLAGS[command];
    if (!allowed) throw new Refused('bad-command', `unknown command: ${command}`);
    const stray = Object.keys(values).find((name) => name !== 'repo' && !allowed.includes(name as never));
    if (stray) throw new Refused('bad-arguments', `--${stray} does not go with ${command}`);
    const takesCard = !['serve', 'keygen', 'status'].includes(command);
    if (extra.length > 0 || (takesCard && !card) || (card && (command === 'serve' || command === 'keygen'))) {
      throw new Refused('bad-arguments', `wrong arguments for ${command}`);
    }
    const settings = await loadSettings(process.env, values.repo);
    if (command === 'serve') await serve(settings, values, terminal);
    else if (command === 'status') status(settings, terminal, card);
    else if (command === 'keygen') await keygenCommand(settings, terminal, values.out);
    else if (command === 'approve' || command === 'reject') await signCommand(settings, terminal, command, card!, values.key);
    else if (command === 'start') {
      await startCommand(settings, terminal, card!, { overrideGoal: values['override-goal'], reason: values.reason });
    } else {
      report(terminal, await send(settings, terminal, { type: command as 'pause' | 'resume' | 'cancel', card: card! }));
    }
    return 0;
  } catch (error) {
    const refused = isRefused(error);
    terminal.print(refused ? `refused (${error.code}): ${error.message}` : `error: ${String(error)}`);
    return refused ? 2 : 1;
  }
}
