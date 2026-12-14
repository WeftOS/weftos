# post-085 landing: progress (lane/post085-land)

Base: `w2/rc-integration` at `a09e3ec8d`. Owner decision 2026-12-14: land the ADR-131 seed-drive D1
stack into the RC through `integration/post-085` (`68b29f1d9`). Local only; nothing pushed.

## What landed, in order

1. `114abb008`: merge of `integration/post-085` (49 commits: ADR-131 D1 drive on the policy-A line incl.
   `w2/adr131-meta-cache-r2` 0eb49e5e9 + a82cc3a1e, rup7 GCS base, rup8 importer, 8G dash reporter,
   cogbus chain receipts, c21 fusion guard, ADR-064/108 status docs).
2. 16 cherry-picks (`-x`) of the Windows line from `w2/adr131-local-pin` that post-085 did not carry
   (dce654f20 .. 3caed2829: fsx portability layer, native Windows drive, hardlink fix, long paths,
   LICENSE-APACHE for weftos-seed-store and weftos-pq-sign).
3. `46cce2739` picked: `tools/weftos-seed-store/Cargo.lock`. Needed: without it `cargo test --locked`
   in that crate cannot run (no lock file).
4. Own commits: tool lockfiles take ml-dsa 0.1.3 / module-lattice 0.2.7 (the RC's hard-pq pin, reached
   through the `weftos-pq-sign` path dependency); ADR-131 status and pq-sign pin lines updated;
   fusion-guard doc line reworded so the gate does not read it as an `unsafe` block.

## Conflict map and resolutions

| Where | Conflict | Resolution |
|---|---|---|
| merge: `config/diff-gate-approvals.toml` | both sides appended rows (post-085 carries the owner's 33 D1 rows, 4e2baa58a) | RC version kept. Rows redrafted blob-scoped in `post085-gate-rows-draft.toml`. `git diff a09e3ec8d HEAD -- config/diff-gate-approvals.toml config/diff-gate-owner-ledger.toml` is empty. |
| merge: `tools/weftos-seed-store/cloudbuild/` (22aa51a48) | none (clean add) | Left out: it names internal cloud project, service account and secret names. Owner question. |
| pick 3603213b8: `tools/seed-drive-d1/src/main.rs` | RUP-8 sparse-join guard (post-085) vs Windows `win_symlink_copy` flag | Union: the `C::Up` arm takes `win_symlink_copy`, sets the fsx switch, then runs the sparse guard. |
| pick 16569915d: same file | sparse guard vs Windows `std::path::absolute` rebinding | Union: absolute paths first (cfg windows), then the sparse guard, so `SPARSE` checks use the same path. |
| pick a67f2ce5f (pq-sign pin 0.8.5-rc.1) | post-085 already pins `0.8.5-rc.2` | Kept rc.2 (the RC workspace version); pick skipped as empty. |
| everything else | auto-merged | `crates/clawft-weave/{daemon,lib,workload_place_rpc}.rs`, `weftos-cogbus/src/broker.rs`, `weftos-sensor-pipeline/src/lib.rs`, ADR-122 merged clean; read the weave hunks: additive only (receipts shutdown step, module decls, receipts install). |

Not included, per brief: `style/rustfmt-2026-12-07`, `rup6/weftos-src`, `a3d80bdee` (raw logs; not in
post-085). The three RC-duplicate commits on local-pin (539ebb321, ff19da03e, 7b2b2445e) and the vault/hub
commits were not picked (already in the RC under other SHAs).

## Checks run (Mac, CARGO_BUILD_JOBS=2, runtime dir pinned, one cargo at a time)

| Command | Result |
|---|---|
| `cargo metadata --locked` (root) | ok (root Cargo.lock needed no change) |
| `cargo test --locked` in `tools/weftos-seed-store` | 31 passed |
| `cargo test --locked` in `tools/seed-drive-d1` | 111 passed |
| `cargo test --locked --features devtools` in `tools/seed-drive-d1` | 112 passed |
| `cargo test --locked -p weftos-fusion-guard` | 35 passed |
| `cargo test --locked -p weftos-dash-reporter` | 40 passed |
| `cargo test --locked -p clawft-types --lib -- cog_topics` | 22 passed |
| `cargo test --locked -p weftos-cogbus --lib` | 106 passed |
| `cargo test --locked -p weftos-sensor-pipeline --lib` | 14 passed |
| `cargo check --locked -p clawft-weave --all-targets` | ok |
| `cargo test --locked -p clawft-weave --lib -- cogbus_receipts ruview_source_token workload_place` | 38 passed |

Not run: clippy, the full workspace suite, Windows (the Windows drive tests and `--features devtools`
on Windows), real-bucket tests (the drive's bucket tests use loopback servers here), weftos-ci.

## Diff gate (`scripts/diff-gate.sh --json --base a09e3ec8d --head d74ee0f8b`)

994 findings, 993 FAIL, 1 approved (existing pq-sign row): sensitive-crate 914 (6 clawft-weave files),
net 38, new-dep 28, process 9, unsafe 4. 29 (rule, path) groups, drafted as 29 rows in
`post085-gate-rows-draft.toml` (`--ledger-hash` ok). unsafe/net/process rows hand-edited to keep the blob
and a pattern on the finding keyword (owner D1 patterns where one existed). The real gate cannot be run
with the draft rows without an approvals commit or ledger entry; a script check confirmed every blob
matches HEAD and every FAIL finding text is matched by a row.

Need a real owner decision (not covered by the D1 rows): new crates `weftos-fusion-guard`
(`publish = true`) and `weftos-dash-reporter`; new deps `subtle 2.6` (clawft-weave),
`weftos-fusion-guard` (sensor-pipeline, root workspace dep), `weftos-cogbus` optional (dash-reporter);
the RUP-8 `git ls-files` process call in `tools/weftos-seed-store/src/import.rs`; the six clawft-weave
sensitive-crate files (cogbus receipts rest on the ADR-122 s5 amendment, still Draft).

## Left

- Owner appends rows; owner answers the questions in the lane report.
- `weftos-dash-reporter` uses `std::os::unix` without a cfg gate (CI builds it only on Linux today).
- Carried docs mention internal host names (as many RC docs already do); not rewritten.
