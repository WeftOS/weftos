#!/usr/bin/env node
// cog-gap-scan.mjs: find cog-shaped code that has no cog yet, across every branch.
//
// For each repo: score every source file on the base branch, then every file whose
// blob differs on any other branch (new files and diverged ones). Blobs are read
// once each through `git cat-file --batch`; nothing is checked out. Files already
// inside a cog (a cog.toml in the same or a parent dir on that branch) are skipped.
// Each find is compared with the software cog library (cog-library skill).
//
// Usage:
//   node cog-gap-scan.mjs --repo PATH [--repo PATH...] [--base BRANCH] [--remotes]
//        [--min 45] [--top 40] [--md OUT.md] [--json OUT.json] [--library PATH]
//        [--redact-file FILE] [--max-blobs N]
// --redact-file: one regex per line; matches in branch names and paths become
//   <redacted>. Default ~/.config/cog-gap-scan/redact.txt when present. Use it
//   before writing a report into a public repo.

import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const enginePaths = [
  path.join(here, '../../cog-codex/scripts/cogscore.mjs'),
  path.join(process.env.HOME || '', '.claude/skills/cog-codex/scripts/cogscore.mjs'),
];
const engine = enginePaths.find((p) => fs.existsSync(p));
if (!engine) {
  console.error('cog-gap-scan: needs the cog-codex skill (scripts/cogscore.mjs) installed beside it');
  process.exit(2);
}
const { scoreSource, SOURCE_EXT, isSkippedPath, loadLibrary, matchLibrary, coveringCog, proposeName, effortOf } = await import(engine);

// ---------------------------------------------------------------- args
const a = process.argv.slice(2);
const opt = { repos: [], base: null, remotes: false, min: 45, top: 40, md: null, json: null, library: null, redact: null, maxBlobs: 60000 };
for (let i = 0; i < a.length; i++) {
  const k = a[i];
  const v = () => a[++i];
  if (k === '--repo') opt.repos.push(path.resolve(v()));
  else if (k === '--base') opt.base = v();
  else if (k === '--remotes') opt.remotes = true;
  else if (k === '--min') opt.min = Number(v());
  else if (k === '--top') opt.top = Number(v());
  else if (k === '--md') opt.md = v();
  else if (k === '--json') opt.json = v();
  else if (k === '--library') opt.library = v();
  else if (k === '--redact-file') opt.redact = v();
  else if (k === '--max-blobs') opt.maxBlobs = Number(v());
  else if (k === '-h' || k === '--help') {
    console.log(fs.readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n').slice(1, 20).join('\n'));
    process.exit(0);
  } else { console.error(`unknown argument ${k}`); process.exit(2); }
}
if (!opt.repos.length) opt.repos.push(process.cwd());

const redactFile = opt.redact || path.join(process.env.HOME || '', '.config/cog-gap-scan/redact.txt');
const redactors = fs.existsSync(redactFile)
  ? fs.readFileSync(redactFile, 'utf8').split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#')).map((l) => new RegExp(l, 'gi'))
  : [];
const redact = (s) => redactors.reduce((acc, r) => acc.replace(r, '<redacted>'), s);

// ---------------------------------------------------------------- git helpers
function git(repo, args) {
  const r = spawnSync('git', ['-C', repo, ...args], { encoding: 'utf8', maxBuffer: 1 << 30 });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')}: ${r.stderr.trim()}`);
  return r.stdout;
}

function defaultBase(repo) {
  for (const cand of ['origin/HEAD', 'main', 'master']) {
    const r = spawnSync('git', ['-C', repo, 'rev-parse', '--verify', '--quiet', cand], { encoding: 'utf8' });
    if (r.status === 0) {
      if (cand === 'origin/HEAD') {
        const s = spawnSync('git', ['-C', repo, 'symbolic-ref', '--short', 'refs/remotes/origin/HEAD'], { encoding: 'utf8' });
        if (s.status === 0) return s.stdout.trim();
      }
      return cand;
    }
  }
  return 'HEAD';
}

/** path -> blob sha for every file in a tree, plus the dirs that hold a cog.toml. */
function lsTree(repo, ref) {
  const out = git(repo, ['ls-tree', '-r', '--full-tree', ref]);
  const files = new Map();
  const cogDirs = new Set();
  for (const line of out.split('\n')) {
    const tab = line.indexOf('\t');
    if (tab < 0) continue;
    const [, type, sha] = line.slice(0, tab).split(' ');
    if (type !== 'blob') continue;
    const p = line.slice(tab + 1);
    if (p.endsWith('/cog.toml') || p === 'cog.toml') cogDirs.add(path.posix.dirname(p));
    files.set(p, sha);
  }
  return { files, cogDirs };
}

function underCog(p, cogDirs) {
  let d = path.posix.dirname(p);
  for (let i = 0; i < 5 && d && d !== '.'; i++) {
    if (cogDirs.has(d)) return true;
    d = path.posix.dirname(d);
  }
  return false;
}

const wanted = (p) => SOURCE_EXT.test(p) && !isSkippedPath(p) && !/(^|\/)\.[^/]+\//.test(p) && !/^docs\//.test(p);

/** Read many blobs through one cat-file --batch process; calls onBlob(sha, text). */
function catBlobs(repo, shas, onBlob) {
  return new Promise((resolve, reject) => {
    const p = spawn('git', ['-C', repo, 'cat-file', '--batch'], { stdio: ['pipe', 'pipe', 'inherit'] });
    let buf = Buffer.alloc(0);
    let want = null;
    p.stdout.on('data', (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      for (;;) {
        if (!want) {
          const nl = buf.indexOf(10);
          if (nl < 0) return;
          const hdr = buf.subarray(0, nl).toString();
          buf = buf.subarray(nl + 1);
          const [sha, type, size] = hdr.split(' ');
          if (type === 'missing' || !size) continue;
          want = { sha, size: Number(size) };
        }
        if (buf.length < want.size + 1) return;
        const body = buf.subarray(0, want.size);
        buf = buf.subarray(want.size + 1);
        if (!body.includes(0)) onBlob(want.sha, body.toString('utf8'));
        want = null;
      }
    });
    p.on('error', reject);
    p.on('close', () => resolve());
    for (const s of shas) p.stdin.write(s + '\n');
    p.stdin.end();
  });
}

// ---------------------------------------------------------------- scan
const lib = loadLibrary(opt.library);
const finds = [];
const stats = [];

for (const repo of opt.repos) {
  const t0 = Date.now();
  const base = opt.base && spawnSync('git', ['-C', repo, 'rev-parse', '--verify', '--quiet', opt.base]).status === 0 ? opt.base : defaultBase(repo);
  const refsArg = opt.remotes ? ['refs/heads', 'refs/remotes'] : ['refs/heads'];
  const branches = git(repo, ['for-each-ref', '--format=%(refname)', ...refsArg])
    .split('\n').filter((r) => r && !r.endsWith('/HEAD'))
    .map((r) => r.replace(/^refs\/(heads|remotes)\//, ''))
    .filter((b) => b !== base);

  const baseTree = lsTree(repo, base);
  // blob -> { paths:Set, branches:Set, onBase:bool, cogDirs:Set (union of trees it was seen in) }
  const blobs = new Map();
  const note = (sha, p, branch, onBase, cogDirs) => {
    let e = blobs.get(sha);
    if (!e) { e = { paths: new Set(), branches: new Set(), onBase: false, underCog: false }; blobs.set(sha, e); }
    e.paths.add(p);
    if (branch) e.branches.add(branch);
    if (onBase) e.onBase = true;
    if (underCog(p, cogDirs)) e.underCog = true;
  };
  for (const [p, sha] of baseTree.files) if (wanted(p)) note(sha, p, null, true, baseTree.cogDirs);

  let branchOnly = 0;
  for (const b of branches) {
    let t;
    try { t = lsTree(repo, b); } catch { continue; }
    for (const [p, sha] of t.files) {
      if (!wanted(p)) continue;
      if (baseTree.files.get(p) === sha) continue; // same as base: scored there
      if (!baseTree.files.has(p)) branchOnly += 1;
      note(sha, p, b, false, t.cogDirs);
    }
  }

  // Bound work: base blobs first, then the rest by the number of branches that carry them.
  let shas = [...blobs.keys()].filter((s) => !blobs.get(s).underCog);
  if (shas.length > opt.maxBlobs) {
    shas.sort((x, y) => Number(blobs.get(y).onBase) - Number(blobs.get(x).onBase) || blobs.get(y).branches.size - blobs.get(x).branches.size);
    shas = shas.slice(0, opt.maxBlobs);
  }

  const byPath = new Map();
  await catBlobs(repo, shas, (sha, text) => {
    const e = blobs.get(sha);
    const p0 = [...e.paths][0];
    const r = scoreSource(p0, text);
    if (r.score < opt.min || r.alreadyCog) return;
    for (const p of e.paths) {
      const prev = byPath.get(p);
      const onBase = e.onBase || (prev?.onBase ?? false);
      const brs = new Set([...(prev?.branches || []), ...e.branches]);
      if (!prev || r.score > prev.score) byPath.set(p, { ...r, path: p, onBase, branches: brs, blob: sha });
      else { prev.onBase = onBase; prev.branches = brs; }
    }
  });

  for (const f of byPath.values()) {
    const exists = coveringCog(f.category, f.path, lib);
    const listed = exists || matchLibrary(f.category, lib)[0];
    const brs = [...f.branches].sort();
    finds.push({
      repo: path.basename(repo),
      path: redact(f.path),
      where: f.onBase ? `${base}${brs.length ? ` (+${brs.length} branch variants)` : ''}` : `only on ${redact(brs.slice(0, 3).join(', '))}${brs.length > 3 ? ` +${brs.length - 3}` : ''}`,
      branchOnly: !f.onBase,
      branches: brs.map(redact),
      score: f.score,
      category: f.category,
      job: f.job,
      proposed: proposeName(f),
      effort: effortOf(f),
      loc: f.loc,
      signals: f.signals,
      grade: f.grade,
      checks: f.checks,
      covered_by: exists ? `${exists.id} (${exists.status})` : null,
      library: listed ? `${listed.id} (${listed.status})` : null,
      blob: f.blob,
    });
  }
  stats.push({ repo: path.basename(repo), base, branches: branches.length + 1, blobsSeen: blobs.size, blobsScored: shas.length, branchOnlyFiles: branchOnly, seconds: Math.round((Date.now() - t0) / 1000) });
}

// Rank: uncovered first, then score; a path found in several repos is listed per repo.
finds.sort((x, y) => Number(!!x.covered_by) - Number(!!y.covered_by) || y.score - x.score);

// ---------------------------------------------------------------- output
const md = [];
md.push('| # | Score | Proposed cog | Job | Path | Branch | Effort | LOC | Codex | Covered by | Nearest library entry |');
md.push('|---|---|---|---|---|---|---|---|---|---|---|');
finds.slice(0, opt.top).forEach((f, i) => {
  md.push(`| ${i + 1} | ${f.score} | \`${f.proposed}\` | ${f.job} | \`${f.repo}/${f.path}\` | ${f.where} | ${f.effort} | ${f.loc} | ${f.grade}${f.checks.length ? ` (${f.checks.join(',')})` : ''} | ${f.covered_by || 'none'} | ${f.library || 'not listed'} |`);
});
const branchOnly = finds.filter((f) => f.branchOnly);
const bo = ['| Score | Proposed cog | Path | Branches | Covered by |', '|---|---|---|---|---|'];
branchOnly.slice(0, opt.top).forEach((f) => bo.push(`| ${f.score} | \`${f.proposed}\` | \`${f.repo}/${f.path}\` | ${f.where.replace(/^only on /, '')} | ${f.covered_by || 'none'} |`));
const cats = {};
for (const f of finds) cats[f.category] = (cats[f.category] || 0) + 1;

const out = {
  generated: new Date().toISOString(),
  library: lib.path ? path.basename(lib.path) : null,
  min: opt.min,
  stats,
  categories: cats,
  finds,
};
if (opt.json) fs.writeFileSync(opt.json, JSON.stringify(out, null, 2));
if (opt.md) {
  fs.writeFileSync(opt.md, [
    '<!-- generated by cog-gap-scan.mjs; tables only, the report around them is hand-written -->',
    '## Ranked finds', '', ...md, '',
    '## Branch-only finds', '', ...bo, '',
    '## Finds by job', '', ...Object.entries(cats).sort((x, y) => y[1] - x[1]).map(([k, v]) => `- ${k}: ${v}`), '',
    '## Scan', '', ...stats.map((s) => `- ${s.repo}: base \`${redact(s.base)}\`, ${s.branches} branches, ${s.blobsSeen} source blobs, ${s.blobsScored} scored, ${s.branchOnlyFiles} branch-only file versions, ${s.seconds} s`), '',
  ].join('\n'));
}
if (!opt.md && !opt.json) {
  console.log(md.join('\n'));
} else {
  console.error(`cog-gap-scan: ${finds.length} finds >= ${opt.min}; ${stats.map((s) => `${s.repo} ${s.branches} branches ${s.seconds}s`).join('; ')}`);
}
