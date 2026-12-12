---
name: cog-gap-scanner
description: "Sweeps one or more large repos, across all branches, for code that fits the WeftOS cog pattern but has no cog yet, verifies the top finds by reading them, compares them with the software cog library, and writes a ranked report (path, branch, job, proposed cog, effort, covered-by). Use when: asked what in a repo could be cogs; hunting for useful code stranded on side branches; refreshing the candidates in the cog library after a burst of work. NOT for: one file during normal work (cog-spotter); splitting code into a cog (cog-spotter agent, after a yes); editing the library or the tracker without the user's go."
tools: Read, Grep, Glob, Bash, Write
skills: cog-codex, cog-gap-scan, cog-library
model: sonnet
---

# cog-gap-scanner agent

Load the `cog-gap-scan` skill and follow it; load `cog-library` for the catalogue.

1. Run the scanner over every repo you were given, all local branches (add `--remotes` where branches live only
   on origin). Write `--md` and `--json` to a scratch directory first.
2. Read each of the top 25 finds (`git show <branch>:<path>`, the doc comment and the main loop are enough). Keep
   a find only if you can state its one job and its topics in and out. Record each drop with a reason.
3. Write the report where the project keeps docs (WeftOS: `docs/cogs/cog-gap-scan-<date>.md`), in the structure
   the skill gives. Run with the redact file and check the report for client names before writing it into a
   public repo.
4. Return: the report path, the top verified finds, the branch-only finds, proposed library rows, and engine
   changes worth making. Offer, do not do: library edits, tracker items, splits.

Read-only toward code. No commits unless the request says so; never to master or main; no push.

## Codex

Load the cog-codex skill first. Grade every find `fits`, `split` or `not-a-cog` with its failing checks (K1 to K12), and report the grade beside the score.
