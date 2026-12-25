import { createHash } from 'node:crypto';
import { unlinkSync } from 'node:fs';
import { connect, createServer, type Server } from 'node:net';

/** Longest Unix socket path every supported platform accepts. */
const MAX_SOCKET_PATH_BYTES = 100;

/** Gives up the lock. */
export type ReleaseHostLock = () => Promise<void>;

function socketPathFor(rvfPath: string): string {
  const id = createHash('sha256').update(rvfPath).digest('hex').slice(0, 24);
  if (process.platform === 'win32') return `\\\\.\\pipe\\wrvf-${id}`;
  const beside = `${rvfPath}.host.sock`;
  // `/tmp` and not os.tmpdir(): every process must derive the same path.
  return Buffer.byteLength(beside) <= MAX_SOCKET_PATH_BYTES ? beside : `/tmp/wrvf-${id}.sock`;
}

function listen(path: string): Promise<Server> {
  return new Promise((resolve, reject) => {
    const server = createServer((socket) => socket.destroy());
    server.once('error', reject);
    server.listen(path, () => {
      server.unref();
      resolve(server);
    });
  });
}

/** Whether a live process is listening on `path`. */
function answers(path: string): Promise<boolean> {
  return new Promise((resolve, reject) => {
    const socket = connect(path);
    socket.once('connect', () => {
      socket.destroy();
      resolve(true);
    });
    socket.once('error', (err: NodeJS.ErrnoException) => {
      if (err.code === 'ECONNREFUSED' || err.code === 'ENOENT') resolve(false);
      else reject(err);
    });
  });
}

/**
 * Claims the role of flow host for one store, or returns `null` if a live
 * process holds it.
 *
 * The claim is a listening socket, which the operating system drops when its
 * process dies however it dies, so a killed host never leaves the store locked.
 *
 * @throws if the socket cannot be created or probed.
 */
export async function acquireHostLock(rvfPath: string): Promise<ReleaseHostLock | null> {
  const path = socketPathFor(rvfPath);
  for (let tries = 0; tries < 3; tries += 1) {
    try {
      const server = await listen(path);
      return () => new Promise<void>((resolve) => server.close(() => resolve()));
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== 'EADDRINUSE') throw err;
    }
    if (await answers(path)) return null;
    // Left behind by a dead host.
    try {
      unlinkSync(path);
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== 'ENOENT') throw err;
    }
  }
  throw new Error(`could not claim or probe the host socket ${path}`);
}
