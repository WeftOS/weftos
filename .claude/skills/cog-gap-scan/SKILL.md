---
name: cog-gap-scan
description: Sweep a large repo, across all of its branches (local and optionally remote), for code that fits the WeftOS cog pattern but has no cog yet, compare each find with the software cog library, and write a ranked report (path, branch, job, proposed cog name, effort, and whether an existing cog covers it). Use when asked to find cog candidates, "what could be cogs", audit a repo or a set of repos for cog-like code, or hunt for useful code stranded on side branches (a durable ring buffer that only exists on one branch). Not for one file during normal work (use cog-spotter).
---

# cog-gap-scan

Find cog-shaped code we do not have as cogs yet, including code that only lives on side branches.

## Run

```bash
node ~/.claude/skills/cog-gap-scan/scripts/cog-gap-scan.mjs \
  --repo ~/weftos --base target-0.8.5 \
  --md /path/to/report-tables.md --json /path/to/finds.json --top 40
```

- `--repo` may repeat. `--base` defaults to `origin/HEAD`, then `main`, then `master`.
- Local branches by default; `--remotes` adds `refs/remotes` (use it for repos whose branches live on origin).
- `--min` (default 45) is the score floor; `--library` points at `software-cogs.toml` (default: the
  weftos-cogs checkout, else the snapshot in the cog-library skill).
- `--redact-file` (default `~/.config/cog-gap-scan/redact.txt`, one regex per line) replaces client names in
  branch names and paths. **Always redact before writing a report into a public repo.**

Nothing is checked out. The base tree is scored once; on every other branch only files whose blob differs from
the base are scored, each blob once, through one `git cat-file --batch` stream. Files beside or under a
`cog.toml`, tests, fixtures, vendored, generated and hidden-dir files are skipped. 450 branches take about a
minute.

## How to read the score

Same engine as cog-spotter (`cog-codex/scripts/cogscore.mjs`; the cog-codex skill must be installed beside this one), 0 to 100: job keywords (up to 45), an input
side and an output side (20), a long-running loop (10), size 60 to 1500 lines (10), few crate-internal imports
(15); minus tests, tooling scripts, the cog platform itself, and code with no stream on both sides.

It is a keyword heuristic. **Read every top find before you report it.** Drop false positives, and say which you
dropped and why. A find is worth reporting when you can state its one job and its topics in and out.

The Codex column is the engine's first-pass grade, with the failing checks it could prove. Confirm the top finds against the cog-codex checklist before reporting them.

## Report

Write the report where the project keeps docs (WeftOS: `docs/cogs/`), named
`cog-gap-scan-<date>.md`. It holds:

1. Scope: repos, base branches, branch counts, the command line, engine version (git hash of the skill).
2. Top finds you verified, each with: path, branch, job, proposed cog id, effort (S/M/L), covered by (an
   existing or building cog, or none), and one line on what the split would take.
3. Branch-only finds: code that exists only off the base branch. These are the easiest to lose.
4. The generated tables (from `--md`) as an appendix.
5. False positives dropped, and engine changes worth making.
6. Proposed library entries: new `candidate` rows for `software-cogs.toml` (cog-library skill).

Then offer, do not do: adding the candidates to the library, filing tracker items for the top finds, and
splitting any one of them (cog-spotter's split playbook). The cogs repo is public: no client names, private
paths or addresses in anything that goes there.
