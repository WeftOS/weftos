# U1 progress (bot host inside the daemon)

Branch `lane/weft-u1`, cut from `w2/rc-integration` at `4519fbd0b`. Local only, nothing pushed.

## Outcome: slice S1 built (owner decisions of 2026-12-14)

Decisions applied: hosting form B (host library embedded), bots crates vendored as a snapshot, host signs with a derived subkey,
one host per daemon owned by the node identity, events by polling with resume only, script model only, Admin required for the
`ManageAgents` and `Admin` scope commands.

| Step | State |
|---|---|
| Plan (`u1-bot-host-plan.md`, updated for the build) | done |
| Vendored snapshot: nine crates under `crates/vendor-tapestry-bots/` with `VENDORED.md` (source repo, source commit `df64e994b`, every local change) | done |
| Daemon glue: `mesh_bot_host.rs`, `mesh_bot_backend.rs`, `mesh_bot_rpc.rs`, the route in both `ROUTES` tables, `capability.rs`, boot start in `workload_place_rpc.rs`, bounded stop in `daemon.rs` | done |
| Tests, red first (11 of 11 failed on a `todo!()` skeleton), then green | done |
| Gate rows | drafted last: `u1-gate-rows-draft.toml` (19 rows, `--ledger-hash` validates) |

## What the route does

`mesh.bot.call`, params `{"body": <GW-19 envelope>}`, capability `Write`, off unless `tapestry-bot-host.json` (`data_dir`, `cos`,
`bots`; mode 0600; unknown keys refused) exists in the runtime directory. The daemon sets `body.principal` to the node identity
and the session to `owner_client` only for a caller holding `Admin` (else `delegated`), adds the host's own token (never returned),
refuses `session`/`token`/`principal` beside `body`, refuses a project-scoped caller, refuses `ManageAgents`/`Admin` scope commands
without `Admin`, refuses a `push` subscribe, asks the governance gate for `mesh.bot.<method>` (deny, defer, no gate: refused before
the host), caps calls in flight at 8, and appends a `mesh_bot.call` chain event with method, session and outcome class, never body
or token. A host thread that ends reports `mesh_bot_down`. A refused file or a host that fails to start is logged and the daemon
runs without the feature.

## Verified

- Targeted tests, `WEFTOS_RUNTIME_DIR` pinned, one cargo at a time:
  `cargo test --offline -p clawft-weave --lib -- mesh_bot_host rpc_ext capability`: 52 passed, 0 failed (12 `mesh_bot_host`
  tests plus the existing `rpc_ext` and `capability` tests, which check every route against the capability table).
- The 12: the nine planned (`no_file_means_no_host_and_no_route`, `bad_file_is_refused_and_node_keeps_running`,
  `principal_comes_from_the_caller_not_the_envelope`, `session_is_set_by_the_daemon`,
  `gate_deny_defer_noengine_quota_all_refuse_before_the_host`, `send_then_tail_round_trip` on the real host with the script model,
  `chain_event_has_method_and_outcome_but_never_body_or_token`, `host_thread_panic_marks_feature_down`,
  `shutdown_joins_the_host_within_the_bound`) plus `derived_keys_are_a_subkey_not_the_node_key`,
  `delegated_caller_cannot_resolve_an_approval_on_the_real_host` and `stale_lock_of_a_dead_host_is_cleared_and_a_live_one_is_not`.
- `cargo clippy --offline -p clawft-weave -p bot-hostd -p bot-host --lib --tests`: no warnings (run before the last two small test
  and doc edits, which were then re-tested).
- Diff gate, `--base 4519fbd0b` at tip `c50908a97` (before any rows are in the tree): failed 824, approved 0:
  `sensitive-crate` 752 (all in `crates/clawft-weave`), `new-dep` 71 (67 in the nine vendored manifests, 4 in
  `clawft-weave/Cargo.toml`), `include` 1 (`bot-proto/src/command.rs:417`, an unchanged upstream `concat!` doc attribute). No `net`,
  `process`, `unsafe`, `build-script` or `proc-macro` findings. Rows: `docs/tapestry-leader/u1-gate-rows-draft.toml`.
- No dependency outside `Cargo.lock`: only the nine `bot-*` workspace packages were added; the one version change is the relaxed
  `rvf-runtime` requirement in `bot-paging` (`"0.5"` instead of `=0.5.6`, so it resolves to the locked 0.5.5).
- No `Co-Authored-By` trailer on the lane's commits.

## Unconfirmed (owner to confirm or change)

1. **Admin for admin-scope commands**: `ManageAgents` and `Admin` scope methods need the `Admin` capability. `ManageMemory` and
   `ManageRoutines` stay at `Write`.
2. **OwnerKey derived from the node seed** (label `owner`), beside the host signing key (label `host`): the plan left this open.
3. **Project-scoped callers are refused** in S1: the host has one owner, so mapping a project principal needs a host change.
4. **Principal overwrite, not refusal**: a different `body.principal` is replaced by the owner, not rejected (the host's own
   identity check would have rejected it).
5. **Vendored `LICENSE`** is the Tapestry Apache-2.0 text without its first copyright line (it names the upstream vendor); the
   source `bots/` has no NOTICE or per-file headers.
6. **Stale-lock handling** lives in the daemon (the vendored process table is inert): a dead holder's `host.lock` is removed, a
   live or unknowable holder refuses the start.
7. **Feature `tapestry-bots` is in `default`** so the host is linked everywhere; it still starts only when the file exists.

## Not verified

- Vendored unit tests were not built or run here (`test = false` in the manifests); they run in the source repository.
- No weftos-ci run and no full or workspace build; no `--no-default-features` build of `clawft-weave` (the `cfg(feature)` edges
  were not compiled without the feature); no `scripts/build.sh gate`.
- No real daemon boot with a policy file, no cross-node or push behaviour, and no non-script model.
- The `mesh_bot.call` chain kind was not checked against any chain-kind registry beyond the tests that ran.
- `mesh_bot_host_tests.rs` is over the 500-line guideline (about 510 lines).
