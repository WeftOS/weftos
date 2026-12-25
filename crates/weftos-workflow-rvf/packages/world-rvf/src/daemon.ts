import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

export interface DaemonOptions {
  rvfPath: string;
  binaryPath?: string;
  signingKeyHex?: string;
  serverUrl?: string;
}

export interface DiscoveryInfo {
  url: string;
  pid: number;
  rvfPath: string;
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

async function probeHealth(url: string, expectedRvfPath: string): Promise<boolean> {
  try {
    const res = await fetch(`${url}/v1/health`, {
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
 * - If `<rvfPath>.server.json` points to a healthy daemon for the same `.rvf` file, shares it.
 * - Otherwise spawns `weftos-workflow-rvf serve --rvf <rvfPath> --listen 127.0.0.1:0` and owns its lifecycle.
 */
export class RvfDaemonClient {
  readonly rvfPath: string;
  private readonly binaryPath: string;
  private readonly signingKeyHex?: string;
  private readonly explicitUrl?: string;

  private readyPromise: Promise<string> | null = null;
  private child: ChildProcess | null = null;
  private owned = false;
  private closed = false;
  private exitCleanup?: () => void;

  constructor(opts: DaemonOptions) {
    this.rvfPath = resolve(opts.rvfPath);
    this.binaryPath = resolveRustBinary(opts.binaryPath);
    this.signingKeyHex = opts.signingKeyHex ?? process.env.WORKFLOW_RVF_SIGNING_KEY_HEX;
    this.explicitUrl = opts.serverUrl ?? process.env.WORKFLOW_RVF_SERVER_URL;
  }

  async url(): Promise<string> {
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

  private async connectOrSpawn(): Promise<string> {
    if (this.explicitUrl) {
      return this.explicitUrl.replace(/\/+$/, '');
    }

    // 1. Check discovery file for an existing healthy daemon
    const discPath = discoveryPathFor(this.rvfPath);
    if (existsSync(discPath)) {
      try {
        const disc = JSON.parse(readFileSync(discPath, 'utf8')) as DiscoveryInfo;
        if (disc.url && (await probeHealth(disc.url, this.rvfPath))) {
          return disc.url;
        }
      } catch {
        // Stale or partial discovery file — fall through to spawn
      }
    }

    // 2. Ensure parent directory exists and spawn single-writer Rust RVF daemon
    mkdirSync(dirname(this.rvfPath), { recursive: true });

    const args = ['serve', '--rvf', this.rvfPath, '--listen', '127.0.0.1:0'];
    if (this.signingKeyHex) {
      args.push('--sign-key-hex', this.signingKeyHex);
    }

    const child = spawn(this.binaryPath, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env },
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

    return await new Promise<string>((resolveReady, rejectReady) => {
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
  }

  async request<T = unknown>(
    method: 'GET' | 'POST',
    path: string,
    body?: unknown
  ): Promise<{ status: number; data: T }> {
    const base = await this.url();
    const res = await fetch(`${base}${path}`, {
      method,
      headers: body !== undefined ? { 'content-type': 'application/json' } : undefined,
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
      const base = this.readyPromise ? await this.readyPromise.catch(() => null) : null;
      if (base && child.exitCode === null && child.signalCode === null) {
        await fetch(`${base}/v1/shutdown`, {
          method: 'POST',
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
