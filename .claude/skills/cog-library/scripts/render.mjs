#!/usr/bin/env node
// render.mjs: render software-cogs.toml as the Markdown catalogue.
// Usage: node render.mjs path/to/software-cogs.toml > software-cog-library.md

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const { parseLibrary } = await import(path.join(here, '../../cog-codex/scripts/cogscore.mjs'));

const src = process.argv[2] || path.join(here, '../software-cogs.toml');
const text = fs.readFileSync(src, 'utf8');
const cogs = parseLibrary(text);
const updated = (text.match(/^updated\s*=\s*"([^"]+)"/m) || [])[1] || '';

const FAMILIES = [
  ['buffer', 'Buffer'], ['intake', 'Intake'], ['sink', 'Sink'], ['flow', 'Flow control'],
  ['transform', 'Transform'], ['bridge', 'Protocol bridges'], ['analytics', 'Analytics'],
  ['record', 'Record and replay'], ['routing', 'Routing'], ['ops', 'Operations'],
  ['ai', 'AI pipeline'], ['service', 'Services'],
];
const list = (v) => (Array.isArray(v) ? v : v ? [v] : []).map((x) => `\`${x}\``).join(', ') || '-';
const esc = (s) => String(s ?? '').replace(/\|/g, '\\|');
const count = (st) => cogs.filter((c) => c.status === st).length;

const out = [];
out.push('# Software cog library');
out.push('');
out.push('<!-- generated from software-cogs.toml by the cog-library skill (scripts/render.mjs); edit the TOML -->');
out.push('');
out.push('Cogs that do not own a device. They buffer, bridge, adapt, filter, record or analyse what other cogs');
out.push('publish on the node\'s cogbus (WeftOS ADR-122), so a hardware cog does one thing and the rest of the');
out.push('pipeline is built from small, single-purpose parts. Hardware cogs are listed in the [README](../../README.md).');
out.push('');
out.push(`Updated ${updated}. ${cogs.length} entries: ${count('exists')} exist, ${count('building')} building, ` +
  `${count('candidate')} candidates (code exists, not yet a cog), ${count('idea')} ideas.`);
out.push('');
out.push('Status: **exists** (a cog in this repo), **building** (a branch is making it), **candidate** (working code');
out.push('elsewhere, not yet a cog), **idea** (no code). Topics are cogbus kinds (`<kind>/<source>`);');
out.push('`external:` marks the one outside system a bridge or sink talks to.');
out.push('');
const FAMILY_INTRO = {
  bridge: [
    'cogbus is not compatible with MQTT, Kafka, NATS or AMQP: it is length-prefixed JSON over a token-gated Unix socket.',
    'Each outside protocol is therefore its own single-job bridge cog (cog codex K1, I1), and every bridge declares the',
    'same **topic-map contract** in its config, so a new protocol slots in without redesign:',
    '',
    '- **topics**: the explicit list of cogbus topics and outside topics, subjects or queues it maps. No wildcard mirroring by default.',
    '- **direction** per mapping: `out` (cogbus to outside), `in` (outside to cogbus) or both.',
    '- **schema mapping**: the cogbus schema on one side, the payload format on the other (SenML JSON, raw, Avro and so on).',
    '- **QoS and ack mapping**: how the outside delivery guarantee (MQTT QoS 0/1/2, Kafka acks, JetStream acks) maps to the',
    '  cog\'s own; for at-least-once out of the node, put the ring cog in front.',
    '- **credentials**: `secret_refs` only (K12).',
    '',
    'A device that should connect to the node with no outside broker uses an intake cog instead (`mqtt-ingress`, `gateway`).',
  ],
};
const codexCell = (c) => {
  const checks = Array.isArray(c.codex_checks) ? c.codex_checks : [];
  return c.codex ? `${c.codex}${checks.length ? ` (${checks.join(', ')})` : ''}` : '-';
};
out.push('**Direction** is the I/O role from the cog codex (section 8): ingress, egress, both, or none for a transform.');
out.push('**Codex** is the grade against the cog codex checklist (ADR-134): fits, split or not-a-cog, with the failing checks.');
out.push('');
for (const [fam, title] of FAMILIES) {
  const rows = cogs.filter((c) => c.family === fam);
  if (!rows.length) continue;
  out.push(`## ${title}`);
  out.push('');
  if (FAMILY_INTRO[fam]) { out.push(...FAMILY_INTRO[fam]); out.push(''); }
  out.push('| Cog | Job | In | Out | Direction | Status | Codex | Where | Effort |');
  out.push('|---|---|---|---|---|---|---|---|---|');
  for (const c of rows) {
    out.push(`| \`${c.id}\` | ${esc(c.job)} | ${esc(list(c.inputs))} | ${esc(list(c.outputs))} | ${c.direction || '-'} | ${c.status} | ${codexCell(c)} | ${esc(c.where || '-')} | ${c.effort || '-'} |`);
  }
  out.push('');
  const noted = rows.filter((c) => c.notes || c.codex_note || (c.links && c.links.length));
  for (const c of noted) {
    const parts = [];
    if (c.codex_note) parts.push(c.codex_note);
    if (c.notes) parts.push(c.notes);
    if (c.links && c.links.length) parts.push(`See: ${c.links.join('; ')}.`);
    out.push(`- **${c.id}**: ${parts.join(' ')}`);
  }
  if (noted.length) out.push('');
}
out.push('## Adding an entry');
out.push('');
out.push('Edit `software-cogs.toml` (one job per entry; search first, extend rather than duplicate), then regenerate');
out.push('this page. Candidates found in private work are described by what the code does, not whose it is. The');
out.push('`scan` keys tie an entry to the cog-gap scanner\'s job categories; the first key is the job the entry covers.');
out.push('');
process.stdout.write(out.join('\n'));
