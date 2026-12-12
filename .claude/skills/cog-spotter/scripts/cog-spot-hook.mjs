#!/usr/bin/env node
// cog-spot-hook.mjs: PostToolUse advisory hook (Write | Edit | MultiEdit).
//
// After Claude writes a source file, score it with cogscore.mjs. When it is clearly
// cog-shaped, add ONE line of context suggesting a cog. Quiet by design:
//   - score must reach COG_SPOTTER_MIN (default 80) with strong job evidence
//   - each file is mentioned at most once per session
//   - at most COG_SPOTTER_MAX (default 3) mentions per session
//   - files already inside a cog, tests, fixtures and vendored code are skipped
//   - never blocks, never fails the tool call: any error exits 0 with no output
// Off switches: COG_SPOTTER=off, or the file ~/.cache/cog-spotter/off.

import fs from 'node:fs';
import path from 'node:path';

const done = (out) => {
  if (out) process.stdout.write(JSON.stringify(out));
  process.exit(0);
};

try {
  const home = process.env.HOME || '';
  const stateDir = path.join(home, '.cache', 'cog-spotter');
  if (process.env.COG_SPOTTER === 'off' || fs.existsSync(path.join(stateDir, 'off'))) done();

  let raw = '';
  try { raw = fs.readFileSync(0, 'utf8'); } catch { done(); }
  const ev = JSON.parse(raw || '{}');
  const tool = ev.tool_name || '';
  if (!/^(Write|Edit|MultiEdit)$/.test(tool)) done();
  const file = ev.tool_input?.file_path;
  if (!file || !fs.existsSync(file)) done();

  const { scoreSource, matchLibrary, coveringCog, loadLibrary, proposeName, isSkippedPath } = await import('./cogscore.mjs');
  if (isSkippedPath(file)) done();

  // A cog.toml in the file's directory or up to three parents means it is already a cog.
  let dir = path.dirname(file);
  for (let i = 0; i < 4; i++) {
    if (fs.existsSync(path.join(dir, 'cog.toml'))) done();
    const up = path.dirname(dir);
    if (up === dir) break;
    dir = up;
  }

  const stat = fs.statSync(file);
  if (stat.size > 400_000) done();
  const r = scoreSource(file, fs.readFileSync(file, 'utf8'));
  const min = Number(process.env.COG_SPOTTER_MIN || 80);
  if (r.alreadyCog || r.score < min || r.strong < 1) done();

  const lib = loadLibrary();
  const cov = coveringCog(r.category, file, lib);
  if (cov && cov.status === 'exists') done(); // already a cog for this job and path: stay quiet

  fs.mkdirSync(stateDir, { recursive: true });
  const sid = String(ev.session_id || 'nosession').replace(/[^\w-]/g, '').slice(0, 64);
  const stateFile = path.join(stateDir, `${sid}.json`);
  let state = { files: [] };
  try { state = JSON.parse(fs.readFileSync(stateFile, 'utf8')); } catch { /* fresh */ }
  const max = Number(process.env.COG_SPOTTER_MAX || 3);
  if (state.files.includes(file) || state.files.length >= max) done();
  state.files.push(file);
  fs.writeFileSync(stateFile, JSON.stringify(state));

  const hit = cov || matchLibrary(r.category, lib)[0];
  const cover = hit ? ` Library: ${hit.id} (${hit.status}${hit.where ? `, ${hit.where}` : ''}).` : ' Not in the cog library yet.';
  const msg =
    `[cog-spotter] ${path.basename(file)} looks cog-shaped (${r.job}, score ${r.score}; codex first pass ${r.grade || "fits?"}${r.checks && r.checks.length ? " " + r.checks.join(",") : ""}).` +
    ` Proposed cog: ${proposeName(r)}.${cover}` +
    ' If it fits the cog pattern, say so to the user in one line and offer to split it off' +
    ' (cog-spotter skill). Do not interrupt the current task for it, and do not repeat the offer if declined.';
  done({ hookSpecificOutput: { hookEventName: 'PostToolUse', additionalContext: msg } });
} catch {
  done();
}
