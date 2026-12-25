import { unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { createJson, pidAlive, readJson } from '../lib/files.js';
import { Refused } from '../refuse.js';

const path = (stateDir: string) => join(stateDir, 'host.lock');

export function hostPid(stateDir: string): number | null {
  const lock = readJson<{ pid: number }>(path(stateDir));
  return lock && pidAlive(lock.pid) ? lock.pid : null;
}

/** One host per project: an RVF store takes one writer (ADR-137 D10). */
export function acquireHostLock(stateDir: string): () => void {
  for (let attempt = 0; attempt < 2; attempt++) {
    if (createJson(path(stateDir), { pid: process.pid })) return () => unlinkSync(path(stateDir));
    const holder = hostPid(stateDir);
    if (holder !== null) throw new Refused('host-running', `a flow host is already running (pid ${holder})`);
    unlinkSync(path(stateDir));
  }
  throw new Refused('host-running', 'could not take the host lock');
}
