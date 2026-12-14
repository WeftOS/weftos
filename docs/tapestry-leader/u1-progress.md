# U1 progress (bot host inside the daemon)

Branch `lane/weft-u1`, cut from `w2/rc-integration` at `4519fbd0b`. Local only, nothing pushed.

## Outcome: PLAN ONLY, no code written

| Step | State |
|---|---|
| Read the leader kind docs, project-only view, PDR, GBF-002, ADR-099/103/122/114/065/133, held branch design note and routes | done |
| Read the Tapestry side: handoff, owner survey answers, session-channel note, the `bots/` host crates (`bot-hostd` main, config, wire, server, keys, transport) | done |
| Plan written: `docs/tapestry-leader/u1-bot-host-plan.md` (three hosting forms, recommended slice S1, seams, out of scope, risks, gate impact, test plan, 8 owner questions) | done |
| Implementation | not started, by the task's own stop rule |

## Why no code

The smallest slice that meets the owner's purpose needs a decision first:

- **Q1/Q2**: embedding the host library needs a new dependency from another repository (a Cargo.toml change, owner-gated, and a
  way for WeftOS CI to fetch it); the dependency-free forms either add a `net` surface (loopback proxy) or leave calls ungoverned
  (supervise only).
- **Q3**: "use the mesh identity key" is a key-derivation and signing design choice (node key directly, a derived subkey, or a
  bound key id), with a node-key-rotation interaction. It touches identity code.
- The slice is about 400 to 600 non-test lines in a sensitive crate, over the "few hundred" bound once the Tapestry-side change and
  tests are counted.

## Verified in this lane

- `bash scripts/diff-gate.sh --json --base 4519fbd0b --head HEAD` on the plan commit `025285747`: `failed: 0, approved: 0,
  findings: []` (a docs-only diff). Output saved outside the repository in the lane-logs directory.
- No `Co-Authored-By` trailer on the lane's commits.
- Facts the plan leans on, checked in the tree: `ExtRoute` capability field and the streaming-intercept limit (`rpc_ext.rs`),
  `check_detailed` returns `None` when there is no engine (`gate.rs`), `workload_place_policy::parse` signature, the leader kind's
  file sizes, `Host::start`/`start_with_keys` and the TCP-bound `Sink`/`server` in `bot-hostd`, `HostKey` is Ed25519 and
  `OwnerKey` is a 32-byte symmetric secret (`bot-journal/src/keys.rs`), the self-asserted `session` field in `bot-hostd/src/wire.rs`,
  the frozen `mesh.bot.*` method names in `bot-proto`, and that `ed25519-dalek`, `sha2`, `chacha20poly1305`, `toml`, `thiserror`
  appear in `Cargo.lock`.

## Not verified

- No Rust was written, compiled or run, so no test counts exist. `rust-review` was not applicable (no Rust diff).
- The size estimates (400 to 600 lines for form B, 1,000+ for A, +250 for C) are judgements from the leader kind's file sizes,
  not measurements.
- Version agreement of the bots crates' dependencies with WeftOS's lockfile, and their full transitive set, were not checked.
- `build-script`/`proc-macro` exposure of the dependency set is unknown until the owner approves a dependency form.
- The held branch was read for ideas only; no merge or pick was tried, and its 14-file conflict count was taken from the task.

## Gate rows

None drafted: a docs-only diff has no findings, so there is nothing to approve. Prospective counts by rule are in section 8 of
the plan. Rows for the real slice are drafted last, after the code is final, because blob rows go stale on any edit.
