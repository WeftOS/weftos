// Compiles the "use workflow" / "use step" files under src/flows with the SDK's
// standalone builder (@workflow/builders). Every `<flow>.v<N>.ts` and its
// `.steps.ts` is picked up, so a new flow version is just two new files.
import { readdir } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { StandaloneBuilder } from '@workflow/builders';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const flowDir = join(root, 'src', 'flows');
const files = (await readdir(flowDir))
  .filter((name) => /\.v\d+(\.steps)?\.ts$/.test(name))
  .sort()
  .map((name) => join(flowDir, name));
if (files.length === 0) throw new Error(`no flow files under ${flowDir}`);

class FlowsBuilder extends StandaloneBuilder {
  // The stock builder globs the whole working directory, which here would also
  // take in test scratch repositories.
  async getInputFiles() {
    return files;
  }
}

await new FlowsBuilder({
  buildTarget: 'standalone',
  workingDir: root,
  dirs: ['src/flows'],
  stepsBundlePath: './.well-known/workflow/v1/__step_registrations.mjs',
  workflowsBundlePath: './.well-known/workflow/v1/flow.mjs',
  webhookBundlePath: './.well-known/workflow/v1/webhook.mjs',
}).build();
