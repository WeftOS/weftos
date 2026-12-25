import { randomBytes } from 'node:crypto';
import { existsSync, readdirSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import type { ApprovalSignal } from '../lib/approval.js';
import type { GoalOverride } from '../lib/card.js';
import { readJson, writeJson } from '../lib/files.js';

// The CLI talks to the host through files in the owner-only state directory, so
// there is no listener, and a signal sent while the host is down is kept.
export type HostRequest =
  | { type: 'start'; card: string; override?: GoalOverride }
  | { type: 'approval'; card: string; signal: ApprovalSignal }
  | { type: 'pause' | 'resume' | 'cancel'; card: string };

export type HostResponse = { ok: true; message: string } | { ok: false; code: string; message: string };

const inbox = (stateDir: string) => join(stateDir, 'inbox');

export function submit(stateDir: string, request: HostRequest): string {
  const id = `${Date.now()}-${randomBytes(4).toString('hex')}`;
  writeJson(join(inbox(stateDir), `${id}.req.json`), request);
  return id;
}

export function pendingRequests(stateDir: string): { id: string; request: HostRequest }[] {
  if (!existsSync(inbox(stateDir))) return [];
  const found: { id: string; request: HostRequest }[] = [];
  for (const name of readdirSync(inbox(stateDir)).filter((n) => n.endsWith('.req.json')).sort()) {
    const id = name.slice(0, -'.req.json'.length);
    let request: HostRequest | null = null;
    try {
      request = readJson<HostRequest>(join(inbox(stateDir), name));
    } catch {
      // Answered below: one damaged file must not stall every other request.
    }
    if (typeof request?.type === 'string' && typeof request.card === 'string') found.push({ id, request });
    else respond(stateDir, id, { ok: false, code: 'bad-request', message: 'the request could not be read' });
  }
  return found;
}

export function respond(stateDir: string, id: string, response: HostResponse): void {
  writeJson(join(inbox(stateDir), `${id}.res.json`), response);
  unlinkSync(join(inbox(stateDir), `${id}.req.json`));
}

export function takeResponse(stateDir: string, id: string): HostResponse | null {
  const path = join(inbox(stateDir), `${id}.res.json`);
  const response = readJson<HostResponse>(path);
  if (response) unlinkSync(path);
  return response;
}
