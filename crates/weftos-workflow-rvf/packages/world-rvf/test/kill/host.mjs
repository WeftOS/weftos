// A flow host: the World, the SDK's flow route and a small control API.
// The kill tests run it as its own process group and SIGKILL it.
//
// `node host.mjs` serves; `node host.mjs resume <token> <json>` and
// `node host.mjs start <workflow> <jsonArgs>` act on the store with no host up.
import { createServer } from 'node:http';
import { setTimeout as delay } from 'node:timers/promises';
import { getRun, resumeHook, start } from 'workflow/api';
import { getWorld } from 'workflow/runtime';
import manifest from './app/.well-known/workflow/v1/manifest.json' with { type: 'json' };

const workflows = Object.assign({}, ...Object.values(manifest.workflows));
const [mode = 'serve', ...args] = process.argv.slice(2);

const workflow = (name) => {
  if (!workflows[name]) throw new Error(`no workflow ${name}`);
  return workflows[name];
};

if (mode === 'serve') {
  await serve();
} else {
  // Deliveries go nowhere: this process is not a host.
  process.env.PORT = '1';
  const world = await getWorld();
  if (mode === 'resume') {
    await resumeHook(args[0], JSON.parse(args[1]));
  } else if (mode === 'start') {
    const run = await start(workflow(args[0]), JSON.parse(args[1]));
    process.stdout.write(`${run.runId}\n`);
  } else {
    throw new Error(`unknown mode ${mode}`);
  }
  await world.close();
  process.exit(0);
}

async function serve() {
  const { POST: flow } = await import('./app/.well-known/workflow/v1/flow.mjs');
  const world = await getWorld();

  async function route(req, body) {
    const url = new URL(req.url, 'http://host');
    const [, first, second] = url.pathname.split('/').map(decodeURIComponent);
    if (url.pathname === '/.well-known/workflow/v1/flow') {
      return flow(new Request(url, { method: 'POST', headers: req.headers, body }));
    }
    if (first === 'start') {
      const { name, args } = JSON.parse(body);
      return Response.json({ runId: (await start(workflow(name), args)).runId });
    }
    if (first === 'hooks') {
      await resumeHook(second, JSON.parse(body));
      return Response.json({ ok: true });
    }
    if (first === 'result') {
      return Response.json({ value: await getRun(second).returnValue });
    }
    if (first === 'runs') {
      const run = await world.runs.get(second, { resolveData: 'none' });
      return Response.json({ status: run.status });
    }
    if (first === 'events') {
      const page = await world.events.list({ runId: second });
      return Response.json(
        page.data.map((event) => ({
          type: event.eventType,
          id: event.correlationId,
          at: event.createdAt,
          resumeAt: event.eventData?.resumeAt,
        }))
      );
    }
    return new Response('not found', { status: 404 });
  }

  const server = createServer(async (req, res) => {
    try {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const response = await route(req, chunks.length ? Buffer.concat(chunks) : undefined);
      res.writeHead(response.status, Object.fromEntries(response.headers));
      res.end(Buffer.from(await response.arrayBuffer()));
    } catch (error) {
      res.writeHead(500);
      res.end(String(error?.stack ?? error));
    }
  });
  const listen = () =>
    new Promise((resolve) =>
      server.listen(0, '127.0.0.1', () => {
        process.env.PORT = String(server.address().port);
        resolve();
      })
    );

  // Some apps start the World before their server accepts connections.
  if (process.env.HOST_START_BEFORE_LISTEN === '1') {
    delete process.env.PORT;
    await world.start();
    await delay(1_500);
    await listen();
  } else {
    await listen();
    await world.start();
  }
  process.stdout.write(`${JSON.stringify({ ready: true, port: server.address().port })}\n`);
}
