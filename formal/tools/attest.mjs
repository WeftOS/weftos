#!/usr/bin/env node
// Prints a proof attestation (ADR-136) for the current commit as JSON on stdout.
//
//   node formal/tools/attest.mjs > attestation.json
//   weaver chain attest attestation.json
//
// Refuses unless the specification and every file in subjects.txt are exactly as
// committed, and the axiom audit (which builds the proofs) passes. All hashes are
// of the committed contents.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const SPEC = [
  "formal/WeftGov",
  "formal/WeftGov.lean",
  "formal/lakefile.toml",
  "formal/lake-manifest.json",
  "formal/lean-toolchain",
  "formal/subjects.txt",
  "formal/tools/AxiomAudit.lean",
  "formal/tools/attest.mjs",
  "formal/tools/axiom-audit.sh",
];

function run(command, args, cwd = root) {
  return execFileSync(command, args, {
    cwd,
    maxBuffer: 64 * 1024 * 1024,
    stdio: ["ignore", "pipe", "inherit"],
  });
}

const text = (command, args, cwd) => run(command, args, cwd).toString("utf8").trim();

function fail(message) {
  process.stderr.write(`attest: ${message}\n`);
  process.exit(1);
}

const committed = (path) => run("git", ["cat-file", "blob", `HEAD:${path}`]);

const hashed = (path) => ({
  path,
  sha256: createHash("sha256").update(committed(path)).digest("hex"),
});

function requireClean(paths) {
  const changed = text("git", ["status", "--porcelain", "--", ...paths]);
  if (changed) fail(`not as committed:\n${changed}`);
}

const subjects = committed("formal/subjects.txt")
  .toString("utf8")
  .split("\n")
  .map((line) => line.trim())
  .filter((line) => line && !line.startsWith("#"));
const commit = text("git", ["rev-parse", "HEAD"]);

requireClean([...SPEC, ...subjects]);
let audit;
try {
  audit = text("sh", ["formal/tools/axiom-audit.sh"]);
} catch (error) {
  process.stderr.write(error.stdout?.toString("utf8") ?? "");
  fail("the axiom audit failed");
}
// The audit takes minutes: refuse if the tree moved under it.
requireClean([...SPEC, ...subjects]);
if (text("git", ["rev-parse", "HEAD"]) !== commit) fail("HEAD moved during the audit");

const logged = (kind) =>
  [...audit.matchAll(new RegExp(`(?:^|info: |: )${kind} (\\S+)$`, "gm"))].map((m) => m[1]);
const theorems = logged("theorem");
const counted = audit.match(/AUDIT OK: (\d+) theorems/);
if (!counted || Number(counted[1]) !== theorems.length) {
  fail(`read ${theorems.length} theorem names, the audit counted ${counted?.[1] ?? "none"}`);
}

const spec = text("git", ["ls-files", "--", ...SPEC]).split("\n");
const attestation = {
  schema: 1,
  commit,
  subject: subjects.map(hashed),
  spec: spec.map(hashed),
  theorems,
  axioms: logged("axiom"),
  lean: committed("formal/lean-toolchain").toString("utf8").trim(),
  checkers: [
    {
      checker: "lean-kernel",
      version: text("lake", ["env", "lean", "--version"], resolve(root, "formal")),
      result: "accepted",
    },
  ],
};
process.stdout.write(`${JSON.stringify(attestation, null, 2)}\n`);
