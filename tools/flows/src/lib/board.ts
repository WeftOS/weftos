import { Refused } from '../refuse.js';
import type { Card } from './card.js';
import { exec } from './exec.js';

export interface Goal {
  id: string;
  title: string;
  status: string;
}

export interface Board {
  show(ref: string): Promise<Card>;
  goals(): Promise<Goal[]>;
  link(cardId: string, goalId: string): Promise<void>;
  claim(cardId: string): Promise<void>;
  /** Hands a claimed card back to `todo`. */
  release(cardId: string): Promise<void>;
  note(cardId: string, text: string): Promise<void>;
  done(cardId: string, evidence: string): Promise<void>;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Reads and writes the board only through `scripts/dashboard-board.mjs`. */
export class ScriptBoard implements Board {
  constructor(
    private readonly script: string,
    private readonly env: NodeJS.ProcessEnv = process.env,
  ) {}

  private async call(args: string[]): Promise<string> {
    const result = await exec(process.execPath, [this.script, ...args], { env: this.env, timeoutMs: 60_000 });
    if (result.code !== 0) {
      throw new Error(`board ${args[0]} failed: ${result.stderr.trim().slice(-500)}`);
    }
    return result.stdout;
  }

  private async json(args: string[]): Promise<unknown> {
    const text = await this.call([...args, '--json']);
    try {
      return JSON.parse(text);
    } catch {
      throw new Refused('board-bad-output', `board ${args[0]} did not return JSON`);
    }
  }

  async show(ref: string): Promise<Card> {
    if (!/^[A-Za-z0-9][A-Za-z0-9:._-]{0,200}$/.test(ref)) {
      throw new Refused('bad-card-ref', `not a card reference: ${ref}`);
    }
    let raw: unknown;
    try {
      raw = await this.json(['show', ref]);
    } catch (error) {
      // A bare source key is accepted: the board stores it as `harness:<key>`.
      if (UUID.test(ref) || ref.includes(':') || !String(error).includes('Ticket not found')) throw error;
      raw = await this.json(['show', `harness:${ref}`]);
    }
    const t = raw as Record<string, unknown> | null;
    if (
      !t ||
      typeof t.id !== 'string' ||
      !UUID.test(t.id) ||
      typeof t.title !== 'string' ||
      typeof t.description !== 'string' ||
      typeof t.status !== 'string' ||
      !('goal_id' in t)
    ) {
      throw new Refused('board-bad-card', `the board returned no usable card for ${ref}`);
    }
    const sourceId = typeof t.source_id === 'string' ? t.source_id.replace(/^[a-z]+:/, '') : '';
    return {
      id: t.id,
      ref: /^[A-Za-z0-9._-]{1,80}$/.test(sourceId) ? sourceId : t.id,
      title: t.title,
      description: t.description,
      status: t.status,
      goalId: typeof t.goal_id === 'string' && t.goal_id.length > 0 ? t.goal_id : null,
    };
  }

  async goals(): Promise<Goal[]> {
    const raw = await this.json(['goals']);
    if (!Array.isArray(raw)) throw new Refused('board-bad-goals', 'the board returned no goal list');
    return raw.map((goal: Record<string, unknown>) => {
      if (typeof goal?.id !== 'string' || typeof goal.title !== 'string') {
        throw new Refused('board-bad-goals', 'the board returned a goal without an id or title');
      }
      return { id: goal.id, title: goal.title, status: String(goal.status ?? '') };
    });
  }

  async link(cardId: string, goalId: string): Promise<void> {
    await this.call(['link', cardId, goalId]);
  }

  async claim(cardId: string): Promise<void> {
    await this.call(['claim', cardId]);
  }

  async release(cardId: string): Promise<void> {
    await this.call(['move', cardId, 'todo']);
  }

  async note(cardId: string, text: string): Promise<void> {
    await this.call(['note', cardId, text]);
  }

  async done(cardId: string, evidence: string): Promise<void> {
    await this.call(['done', cardId, evidence]);
  }
}
