// What stands between the World's recovery and a run: the delivery gate and the
// digests of the flows the host loaded.
import { describe, expect, test } from 'vitest';
import { holdDeliveries } from '../src/host/gate.js';
import { loadFlows } from '../src/lib/flows.js';
import { FLOWS_DIR } from './helpers.js';

const message = (body: string) => new Request('http://127.0.0.1/flow', { method: 'POST', body });

function gate() {
  const delivered: string[] = [];
  const route = holdDeliveries(
    async (request) => {
      delivered.push(await request.text());
      return Response.json({ timeoutSeconds: 1 });
    },
    (runId) => runId === 'wrun_held',
  );
  return { delivered, send: async (body: string) => (await route(message(body))).json() };
}

describe('the delivery gate', () => {
  test('drops a held run without asking for redelivery', async () => {
    const { delivered, send } = gate();
    expect(await send('{"runId":"wrun_held","recovery":true}')).toEqual({});
    expect(delivered).toEqual([]);
  });

  test('passes on other runs, health checks and damaged messages untouched', async () => {
    const { delivered, send } = gate();
    const bodies = ['{"runId":"wrun_open"}', '{"__healthCheck":true}', 'not json'];
    for (const body of bodies) expect(await send(body)).toEqual({ timeoutSeconds: 1 });
    expect(delivered).toEqual(bodies);
  });
});

describe('loaded flows', () => {
  const flows = loadFlows(FLOWS_DIR);

  test('resolves a compiled version', () => {
    const flow = flows({ name: 'work-item', version: 1 });
    expect(flow.id).toBe('work-item@1');
    expect(flow.digest).toMatch(/^[0-9a-f]{64}$/);
  });

  test('refuses a flow or version that was not compiled', () => {
    for (const ref of [{ name: 'work-item', version: 2 }, { name: 'nothing', version: 1 }]) {
      expect(() => flows(ref)).toThrow(/there is no flow/);
    }
  });
});
