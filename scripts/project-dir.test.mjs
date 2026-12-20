/**
 * Tests for scripts/lib/project-dir.mjs: `.tapestry` is preferred, `.grok` is a read fallback.
 * Run: node --test scripts/project-dir.test.mjs
 */
import { test } from "node:test";
import { strict as assert } from "node:assert";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { resolveProjectDir, locateProjectFile } from "./lib/project-dir.mjs";

function project(dirs) {
  const root = mkdtempSync(join(tmpdir(), "project-dir-"));
  for (const [rel, text] of Object.entries(dirs)) {
    mkdirSync(join(root, rel, ".."), { recursive: true });
    writeFileSync(join(root, rel), text);
  }
  return root;
}

test("reads .tapestry when only it exists", () => {
  const root = project({ ".tapestry/rules/a.md": "new" });
  try {
    const r = resolveProjectDir(root);
    assert.equal(r.name, ".tapestry");
    assert.equal(r.notice, null);
    assert.equal(locateProjectFile(root, "rules/a.md"), join(root, ".tapestry/rules/a.md"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("falls back to .grok when only it exists", () => {
  const root = project({ ".grok/rules/a.md": "old" });
  try {
    const r = resolveProjectDir(root);
    assert.equal(r.name, ".grok");
    assert.match(r.notice, /legacy \.grok\//);
    assert.equal(locateProjectFile(root, "rules/a.md"), join(root, ".grok/rules/a.md"));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("prefers .tapestry when both exist, with a one-line notice, and leaves .grok alone", () => {
  const root = project({ ".tapestry/rules/a.md": "new", ".grok/rules/a.md": "old" });
  try {
    const r = resolveProjectDir(root);
    assert.equal(r.name, ".tapestry");
    assert.ok(r.notice && !r.notice.includes("\n"));
    assert.match(r.notice, /using \.tapestry\//);
    assert.equal(locateProjectFile(root, "rules/a.md"), join(root, ".tapestry/rules/a.md"));
    assert.equal(readFileSync(join(root, ".grok/rules/a.md"), "utf8"), "old");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("neither directory defaults to .tapestry", () => {
  const root = project({});
  try {
    assert.equal(resolveProjectDir(root).name, ".tapestry");
    assert.equal(locateProjectFile(root, "rules/a.md"), null);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
