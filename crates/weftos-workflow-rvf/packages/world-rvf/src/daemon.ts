import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, lstatSync, mkdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

export interface DaemonOptions {
  rvfPath: string;
  binaryPath?: string;
  signingKeyHex?: string;
  serverUrl?: string;
  /** Bearer token for `serverUrl`; defaults to the one in the discovery file. */
  serverToken?: string;
}

export interface DiscoveryInfo {
  url: string;
  pid: number;
  rvfPath: string;
  token?: string;
}

interface Connection {
  url: string;
  token?: string;
}

function discoveryPathFor(rvfPath: string): string {
  return `${rvfPath}.server.json`;
}

export function resolveRustBinary(explicit?: string): string {
  const candidates: string[] = [];
  if (explicit) candidates.push(explicit);
  if (process.env.WORKFLOW_RVF_BINARY) candidates.push(process.env.WORKFLOW_RVF_BINARY);

  const here = dirname(fileURLToPath(import.meta.url));
  // packages/world-rvf/dist -> repo root is ../../..
  const repoRoot = resolve(here, '..', '..', '..');
  candidates.push(resolve(repoRoot, 'target', 'release', 'weftos-workflow-rvf'));
  candidates.push(resolve(repoRoot, 'target', 'debug', 'weftos-workflow-rvf'));

  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  return 'weftos-workflow-rvf';
}

function isLoopbackUrl(url: string): boolean {
  try {
    const { protocol, hostname } = new URL(url);
    return protocol === 'http:' && /^(127(\.\d{1,3}){3}|localhost|\[::1\])$/.test(hostname);
  } catch {
    return false;
  }
}

/**
 * Reads `<rvfPath>.server.json`, trusting it only if it is a regular file owned
 * by this user with no group or other access, and names a loopback URL.
 * Anything else could have been planted to capture requests.
 */
function readDiscovery(rvfPath: string): DiscoveryInfo | null {
  try {
    const path = discoveryPathFor(rvfPath);
    const stat = lstatSync(path);
    if (!stat.isFile()) return null;
    // POSIX only: Windows has no uid or mode bits to check.
    if (process.getuid && (stat.uid !== process.getuid() || (stat.mode & 0o077) !== 0)) {
      return null;
    }
    const disc = JSON.parse(readFileSync(path, 'utf8')) as DiscoveryInfo;
    return disc.token && isLoopbackUrl(disc.url) ? disc : null;
  } catch {
    // Missing, partial or unreadable.
    return null;
  }
}

function authHeaders(token: string | undefined): Record<string, string> {
  return token ? { authorization: `Bearer ${token}` } : {};
}

async function probeHealth(
  { url, token }: Connection,
  expectedRvfPath: string
): Promise<boolean> {
  try {
    const res = await fetch(`${url}/v1/health`, {
      headers: authHeaders(token),
      signal: AbortSignal.timeout(1_500),
    });
    if (!res.ok) return false;
    const body = (await res.json()) as { ok?: boolean; rvfPath?: string };
    return body.ok === true && resolve(body.rvfPath ?? '') === resolve(expectedRvfPath);
  } catch {
    return false;
  }
}

/**
 * Manages the connection to the single-writer Rust Live RVF World daemon (`weftos-workflow-rvf serve`).
 *
 * - If an external `serverUrl` is provided, connects directly without spawning.
 * - If an owner-only `<rvfPath>.server.json` points to a healthy daemon for the same `.rvf`
 *   file, shares it.
 * - Otherwise spawns `weftos-workflow-rvf serve --rvf <rvfPath> --listen 127.0.0.1:0` and owns its lifecycle.
 */
export class RvfDaemonClient {
  readonly rvfPath: string;
  private readonly binaryPath: string;
  private readonly signingKeyHex?: string;
  private readonly explicitUrl?: string;
  private readonly explicitToken?: string;

  private readyPromise: Promise<Connection> | null = null;
  private child: ChildProcess | null = null;
  private owned = false;
  private closed = false;
  private exitCleanup?: () => void;

  constructor(opts: DaemonOptions) {
    this.rvfPath = resolve(opts.rvfPath);
    this.binaryPath = resolveRustBinary(opts.binaryPath);
    this.signingKeyHex = opts.signingKeyHex ?? process.env.WORKFLOW_RVF_SIGNING_KEY_HEX;
    this.explicitUrl = opts.serverUrl ?? process.env.WORKFLOW_RVF_SERVER_URL;
    this.explicitToken = opts.serverToken ?? process.env.WORKFLOW_RVF_SERVER_TOKEN;
  }

  async url(): Promise<string> {
    return (await this.connection()).url;
  }

  private async connection(): Promise<Connection> {
    if (this.closed) {
      throw new Error(`RvfDaemonClient for ${this.rvfPath} is closed`);
    }
    if (!this.readyPromise) {
      this.readyPromise = this.connectOrSpawn().catch((err) => {
        this.readyPromise = null;
        throw err;
      });
    }
    return this.readyPromise;
  }

  private async connectOrSpawn(): Promise<Connection> {
    const existing = readDiscovery(this.rvfPath);
    if (this.explicitUrl) {
      const url = this.explicitUrl.replace(/\/+$/, '');
      const token = this.explicitToken ?? (existing?.url === url ? existing.token : undefined);
      return { url, token };
    }

    // 1. Share an existing healthy daemon
    if (existing && (await probeHealth(existing, this.rvfPath))) {
      return { url: existing.url, token: existing.token };
    }

    // 2. Ensure parent directory exists and spawn single-writer Rust RVF daemon
    mkdirSync(dirname(this.rvfPath), { recursive: true, mode: 0o700 });

    const args = ['serve', '--rvf', this.rvfPath, '--listen', '127.0.0.1:0'];
    const env = { ...process.env };
    // The seed goes through the environment only: argv is visible to other users.
    if (this.signingKeyHex) {
      env.WORKFLOW_RVF_SIGNING_KEY_HEX = this.signingKeyHex;
    }

    const child = spawn(this.binaryPath, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      env,
    });
    this.child = child;
    this.owned = true;

    const killChild = () => {
      if (this.child && this.child.exitCode === null && this.child.signalCode === null) {
        try {
          this.child.kill('SIGTERM');
        } catch {
          // ignore
        }
      }
    };
    this.exitCleanup = killChild;
    process.once('exit', killChild);

    const stderrChunks: string[] = [];
    child.stderr?.on('data', (chunk: Buffer) => {
      stderrChunks.push(chunk.toString('utf8'));
    });

    const url = await new Promise<string>((resolveReady, rejectReady) => {
      let settled = false;
      const rl = createInterface({ input: child.stdout! });

      const timer = setTimeout(() => {
        if (!settled) {
          settled = true;
          rl.close();
          killChild();
          rejectReady(
            new Error(
              `Timed out waiting for weftos-workflow-rvf serve (${this.binaryPath}) on ${this.rvfPath}. stderr: ${stderrChunks.join('')}`
            )
          );
        }
      }, 15_000);
      timer.unref?.();

      rl.once('line', (line: string) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        rl.close();
        try {
          const parsed = JSON.parse(line) as DiscoveryInfo;
          if (!parsed.url) {
            throw new Error(`Invalid startup JSON from daemon: ${line}`);
          }
          resolveReady(parsed.url);
        } catch (err) {
          killChild();
          rejectReady(err);
        }
      });

      child.once('error', (err) => {
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          rl.close();
          rejectReady(
            new Error(`Failed to spawn ${this.binaryPath}: ${err.message}`)
          );
        }
      });

      child.once('exit', (code, signal) => {
        if (!settled) {
          settled = true;
          clearTimeout(timer);
          rl.close();
          rejectReady(
            new Error(
              `weftos-workflow-rvf exited before ready (code=${code}, signal=${signal}). stderr: ${stderrChunks.join('')}`
            )
          );
        }
      });
    });

    // The token is in the discovery file, not on stdout.
    const disc = readDiscovery(this.rvfPath);
    if (!disc || disc.url !== url) {
      killChild();
      throw new Error(
        `weftos-workflow-rvf is ready but ${discoveryPathFor(this.rvfPath)} is missing or not private to this user`
      );
    }
    return { url, token: disc.token };
  }

  async request<T = unknown>(
    method: 'GET' | 'POST',
    path: string,
    body?: unknown
  ): Promise<{ status: number; data: T }> {
    const { url, token } = await this.connection();
    const headers = authHeaders(token);
    if (body !== undefined) headers['content-type'] = 'application/json';
    const res = await fetch(`${url}${path}`, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await res.text();
    let data: unknown = null;
    if (text.length > 0) {
      try {
        data = JSON.parse(text);
      } catch {
        data = { message: text };
      }
    }
    return { status: res.status, data: data as T };
  }

  async close(): Promise<void> {
    if (this.closed) return;
    this.closed = true;

    if (this.exitCleanup) {
      process.off('exit', this.exitCleanup);
      this.exitCleanup = undefined;
    }

    if (this.owned && this.child) {
      const child = this.child;
      const ready = this.readyPromise ? await this.readyPromise.catch(() => null) : null;
      if (ready && child.exitCode === null && child.signalCode === null) {
        await fetch(`${ready.url}/v1/shutdown`, {
          method: 'POST',
          headers: authHeaders(ready.token),
          signal: AbortSignal.timeout(1_500),
        }).catch(() => {});
      }
      if (child.exitCode === null && child.signalCode === null) {
        await Promise.race([
          new Promise<void>((res) => child.once('exit', () => res())),
          new Promise<void>((res) => {
            const t = setTimeout(() => {
              try {
                child.kill('SIGTERM');
              } catch {
                // ignore
              }
              res();
            }, 1_500);
            t.unref?.();
          }),
        ]);
      }
      this.child = null;
    }
  }
}
