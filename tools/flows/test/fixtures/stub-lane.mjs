// The stub launcher's script: plays an agent or a gate run as $STUB_SCENARIO says.
import { execFileSync } from 'node:child_process';
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const spec = JSON.parse(readFileSync(0, 'utf8'));
const scenario = JSON.parse(readFileSync(process.env.STUB_SCENARIO, 'utf8'));
appendFileSync(process.env.STUB_LOG, `${JSON.stringify({ key: spec.key, kind: spec.kind, pid: process.pid })}\n`);
await new Promise((resolve) => setTimeout(resolve, scenario.sleepMs?.[spec.kind] ?? 0));

const git = (...args) => execFileSync('git', args, { cwd: spec.cwd });
let result = { status: 'done', ok: true, summary: 'stub' };
if (spec.kind === 'build' || spec.kind === 'fix') {
  const n = spec.key.split(':').pop();
  const file = join(spec.cwd, scenario.writes ?? 'feature.txt');
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, `attempt ${n}\n`);
  git('add', '-A');
  git('commit', '-q', '-m', `card: attempt ${n}`);
} else if (spec.kind === 'gates') {
  const earlier = readFileSync(process.env.STUB_LOG, 'utf8').split('\n').filter((l) => l.includes('"kind":"gates"'));
  // A gate run that breaks, as against one that fails.
  if (earlier.length <= (scenario.brokenGates ?? 0)) process.exit(3);
  const fail = earlier.length <= (scenario.failGates ?? 0);
  result = {
    status: 'done',
    ok: !fail,
    summary: fail ? 'gate test failed: stub' : '',
    gates: [{ name: 'test', ok: !fail, ownerApproval: scenario.ownerGate === true, tail: '' }],
  };
}
console.log(JSON.stringify(result));
