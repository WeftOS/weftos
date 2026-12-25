// The World re-queues every open run when it starts, including one whose flow
// source changed since the run began. Replaying that could diverge from its
// event log, so the host decides at delivery which runs it may advance.

type FlowRoute = (request: Request) => Promise<Response>;

/** The run a queue message is for. A health check has none. */
function runIdOf(body: string): string | undefined {
  try {
    const { runId } = JSON.parse(body) as { runId?: unknown };
    return typeof runId === 'string' ? runId : undefined;
  } catch {
    return undefined; // The flow route refuses a damaged message itself.
  }
}

/**
 * Drops deliveries for held runs. A held run stays as it is until a host running
 * its version starts and the World queues it again.
 */
export function holdDeliveries(route: FlowRoute, isHeld: (runId: string) => boolean): FlowRoute {
  return async (request) => {
    const runId = runIdOf(await request.clone().text());
    return runId !== undefined && isHeld(runId) ? Response.json({}) : route(request);
  };
}
