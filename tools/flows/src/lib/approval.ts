import { createPrivateKey, createPublicKey, generateKeyPairSync, sign, verify } from 'node:crypto';
import { Refused } from '../refuse.js';

export type ApprovalAction = 'approve' | 'reject';

export interface ApprovalSubject {
  runId: string;
  cardId: string;
  action: ApprovalAction;
  /** The lane branch commit the owner looked at. */
  sha: string;
}

export interface ApprovalSignal {
  action: ApprovalAction;
  sha: string;
  signature: string;
}

export const OWNER_PUBLIC_KEY_PATH = 'tools/flows/owner-approval.pub';
export const MIN_PASSPHRASE = 8;

/** The signed bytes. Every field is checked, so none can smuggle in another line. */
export function approvalMessage(subject: ApprovalSubject): Buffer {
  const { runId, cardId, action, sha } = subject;
  if (!/^wrun_[A-Za-z0-9_]+$/.test(runId)) throw new Refused('bad-run-id', 'not a run id');
  if (!/^[0-9a-f-]{36}$/i.test(cardId)) throw new Refused('bad-card-id', 'not a card id');
  if (action !== 'approve' && action !== 'reject') throw new Refused('bad-action', 'action is approve or reject');
  if (!/^[0-9a-f]{40}$/.test(sha)) throw new Refused('bad-sha', 'not a full commit SHA');
  return Buffer.from(`weftos-flow-approval-v1\n${runId}\n${cardId}\n${action}\n${sha}\n`, 'utf8');
}

export function generateOwnerKey(passphrase: string): { privatePem: string; publicPem: string } {
  if (passphrase.length < MIN_PASSPHRASE) {
    throw new Refused('weak-passphrase', `the passphrase needs at least ${MIN_PASSPHRASE} characters`);
  }
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  return {
    privatePem: privateKey.export({ type: 'pkcs8', format: 'pem', cipher: 'aes-256-cbc', passphrase }) as string,
    publicPem: publicKey.export({ type: 'spki', format: 'pem' }) as string,
  };
}

export function signApproval(privatePem: string, passphrase: string, subject: ApprovalSubject): string {
  if (!privatePem.includes('ENCRYPTED PRIVATE KEY')) {
    throw new Refused('unencrypted-key', 'the owner key must be passphrase-encrypted');
  }
  let key;
  try {
    key = createPrivateKey({ key: privatePem, format: 'pem', passphrase });
  } catch {
    throw new Refused('bad-passphrase', 'the key could not be opened with that passphrase');
  }
  return sign(null, approvalMessage(subject), key).toString('base64');
}

export function verifyApproval(publicPem: string, subject: ApprovalSubject, signature: string): boolean {
  const key = createPublicKey(publicPem);
  if (key.asymmetricKeyType !== 'ed25519') throw new Refused('bad-owner-key', 'the owner key is not Ed25519');
  if (typeof signature !== 'string' || signature.length === 0) return false;
  return verify(null, approvalMessage(subject), key, Buffer.from(signature, 'base64'));
}
