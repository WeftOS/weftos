#!/usr/bin/env node
// cog-spot.mjs: score files or directories on the working tree for cog-shape.
// Usage: node cog-spot.mjs [--min N] [--json] [--library PATH] <file|dir>...
// Prints one line per file at or above --min (default 45), best first.

import fs from 'node:fs';
import path from 'node:path';
import { scoreSource, SOURCE_EXT, isSkippedPath, loadLibrary, matchLibrary, coveringCog, proposeName, effortOf } from './cogscore.mjs';

const args = process.argv.slice(2);
let min = 45;
let json = false;
let libPath;
const targets = [];
for (let i = 0; i < args.length; i++) {
  if (args[i] === '--min') min = Number(args[++i]);
  else if (args[i] === '--json') json = true;
  else if (args[i] === '--library') libPath = args[++i];
  else if (args[i] === '-h' || args[i] === '--help') {
    console.log('usage: cog-spot.mjs [--min N] [--json] [--library PATH] <file|dir>...');
    process.exit(0);
  } else targets.push(args[i]);
}
if (!targets.length) targets.push('.');

const files = [];
const cogDirs = [];
function walk(p) {
  let st;
  try { st = fs.statSync(p); } catch { return; }
  if (st.isDirectory()) {
    const base = path.basename(p);
    if (/^(node_modules|target|\.git|dist|build|vendor|\.cargo-target)$/.test(base)) return;
    if (fs.existsSync(path.join(p, 'cog.toml'))) cogDirs.push(p);
    for (const e of fs.readdirSync(p)) walk(path.join(p, e));
  } else if (SOURCE_EXT.test(p) && !isSkippedPath(p)) files.push(p);
}
targets.forEach(walk);

const lib = loadLibrary(libPath);
const rows = [];
for (const f of files) {
  let text;
  try { text = fs.readFileSync(f, 'utf8'); } catch { continue; }
  const r = scoreSource(f, text, { cogDirs });
  if (r.score < min || r.alreadyCog) continue;
  const cover = coveringCog(r.category, f, lib);
  const near = matchLibrary(r.category, lib)[0];
  rows.push({ ...r, proposed: proposeName(r), effort: effortOf(r), covered_by: cover ? `${cover.id} (${cover.status})` : null, nearest: near ? `${near.id} (${near.status})` : null });
}
rows.sort((a, b) => b.score - a.score);
if (json) console.log(JSON.stringify({ library: lib.path, rows }, null, 2));
else for (const r of rows) console.log(`${r.score}\t${r.effort}\t${r.proposed}\t${r.covered_by || '-'}\t${r.path}`);
