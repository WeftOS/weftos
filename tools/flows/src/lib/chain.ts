import { connect } from 'node:net';
import { Refused } from '../refuse.js';

export interface ChainEntry {
  kind: 'flow.run.start' | 'flow.approval' | 'flow.run.end';
  /** `key=value` facts; the daemon's witness record has no other free field. */
  entries: string[];
  hashAfter?: string;
}

export interface Chain {
  record(entry: ChainEntry): Promise<void>;
  /** Refuses when the daemon cannot be reached. */
  check(): Promise<void>;
}

/** Appends through the daemon's `chain.append` RPC (the daemon writes the chain). */
export class DaemonChain implements Chain {
  constructor(
    private readonly socketPath: string,
    private readonly projectId: string,
  ) {}

  check(): Promise<void> {
    return new Promise((resolve, reject) => {
      const socket = connect(this.socketPath);
      const fail = (why: string) => {
        socket.destroy();
        reject(new Refused('no-daemon', `no daemon to write the chain at ${this.socketPath}: ${why}`));
      };
      socket.setTimeout(5_000, () => fail('timed out'));
      socket.on('error', (error) => fail(error.message));
      socket.on('connect', () => {
        socket.end();
        resolve();
      });
    });
  }

  record(entry: ChainEntry): Promise<void> {
    const request = {
      method: 'chain.append',
      id: `flows-${Date.now()}`,
      auth: 'admin',
      proto: 1,
      // Without it the daemon refuses every kind but the session journal.
      project: this.projectId,
      params: {
        source: 'flows',
        record: {
          kind: entry.kind,
          entries: entry.entries,
          hash_before: '',
          hash_after: entry.hashAfter ?? '',
          ts: new Date().toISOString(),
        },
      },
    };
    return new Promise((resolve, reject) => {
      const socket = connect(this.socketPath);
      let reply = '';
      const fail = (why: string) => {
        socket.destroy();
        const message = `chain.append (${entry.kind}) on ${this.socketPath} failed: ${why}`;
        // The caller retries, so without this the host looks idle.
        console.warn(message);
        reject(new Error(message));
      };
      socket.setTimeout(10_000, () => fail('timed out'));
      socket.on('error', (error) => fail(error.message));
      socket.on('connect', () => socket.write(`${JSON.stringify(request)}\n`));
      socket.on('data', (chunk) => {
        reply += chunk.toString('utf8');
        const end = reply.indexOf('\n');
        if (end < 0) return;
        let response: { ok?: boolean; error?: string };
        try {
          response = JSON.parse(reply.slice(0, end));
        } catch {
          return fail('the reply is not JSON');
        }
        if (response.ok !== true) return fail(response.error ?? 'refused');
        socket.end();
        resolve();
      });
      socket.on('close', () => reject(new Error('chain.append: the daemon closed without a reply')));
    });
  }
}
