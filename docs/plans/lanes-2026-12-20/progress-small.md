# Lane 086-small: 0.8.6 small fixes (2026-12-20)

Branch `lane/086-small`, based on `lane/086-final`.

## Card fd0bd06d: store local backend keys.json file mode

Status: already shipped on the base. No code change in this lane.

The fix is in `crates/weftos-store/src/fs.rs` (commits ae56d8fd3, 8141aa769, a309f5914, all
ancestors of `lane/086-final`):

- `write_private` (cfg(unix)): the temp file is created `create_new` (O_EXCL) with mode 0600, written,
  fsynced, renamed over `keys.json`, then the parent directory is fsynced. There is no window in which
  the file is world-readable, and a planted file or link at the temp name is skipped, not written through.
- An existing wide `keys.json` is tightened on the next save (`FsBackend::save_keys`), not on open.
  Open does not rewrite the file (pinned by a test).
- Non-unix: `write_private` is `replace_file` (default behaviour, the file takes the directory ACL).
- The store root and `buckets/` keep the default directory mode. keys.json is the only file in the store
  root that carries access-key records, and it is 0600, so a 0700 root was not added.

Tests (unix-only, run under umask 022, they fail loudly if the umask hides a loosened mode):
`a_new_keys_file_is_private_and_leaves_no_temp`,
`an_existing_wide_keys_file_is_tightened_by_the_next_save_and_keeps_its_keys`,
`a_link_planted_at_keys_json_is_replaced_not_written_through`,
`a_planted_temp_name_is_skipped_not_written_through`,
`a_failed_private_write_keeps_the_error_and_removes_its_temp`,
`a_private_write_succeeds_when_the_real_directory_fsync_is_refused`.

### Other state files in weftos-store (reported, not changed)

| File | Writer | Content | Mode today |
|---|---|---|---|
| service state file (`StoreServiceConfig.state_path`) | `service.rs` `persist` via `fs::write_atomic` | grants, principal to access key id map (ids, not secrets), pending requests, suspended principals | default (0644 under umask 022) |
| grant table file | `access.rs` `GrantTable::save` via `fs::write_atomic` | grants (principal, store, role) | default |
| bucket `meta.json` | `fs.rs` via `write_atomic` | object tags | default, not secret |
| follower state file | `follower.rs` `stage_temp`, `std::fs::write` | follow registry state | default |
| drive index, share hash cache, drive CAS | `drive/index.rs`, `share_hashcache.rs`, `drive/cas.rs` | caches and content | default, not secret |
| RustFS access keys and credentials | `rustfs.rs` `write_secret` and the 0700 dir builder | secrets | already 0600 / 0700 |

The service state file and the grant table have the same pattern as keys.json (authorization metadata
with key ids written at the default mode). They hold no key secrets (secrets live in the RustFS files,
which are already 0600). They were not changed here: the swap is not one line, because both go through
`fs::write_atomic`, which creates parent directories and maps to `StoreError`, and each touch is a new
sensitive-crate blob for the owner to approve. See open decisions.

## Card 756370dd: repoint two clawft-kernel doc comments

Changed, comment-only:

- `crates/clawft-kernel/src/workload_runtime/supervise.rs:28`
- `crates/clawft-kernel/src/workload_runtime/supervise_memory_tests.rs:53` (the card says :50; the line moved)

Both now name `docs/research/rlimit-data-experiment.md`. The target exists. The claims still match it:
worst legitimate overhead above 2x `ram_mb` of 933 MiB, headroom 1280 MiB, 37% margin (target line 112),
and the pinned value `DATA_BACKSTOP_HEADROOM_MB = 1280`.

Note: on this branch `reports/rlimit-data-experiment-20261115.md` and its `.jsonl` rows are still tracked,
so the old path was not dangling here. The card's premise (reports/ removed from history) applies to the
release lineage, not to this base. Nothing else in the tree cites the old path.

## Verification

All run in this worktree with `CARGO_TARGET_DIR=/Volumes/ai-models/weftos-worktrees/target-086-small`
and `WEFTOS_RUNTIME_DIR=/Volumes/ai-models/weftos-worktrees/lane-logs/086/rt-086-small`.

- `scripts/build.sh test weftos-store --lib`: 329 run, 329 passed, 0 skipped (includes the fs mode tests above).
- `scripts/build.sh clippy -p weftos-store -p clawft-kernel`: clean, no warnings (warnings are errors).
- `scripts/build.sh check`: exit 0 (workspace check, the cog_adapter_run example, and the per-package feature sets all finished).

Not verified: Windows (the non-unix `write_private` is a forward to `replace_file`; no Windows build here),
and the kernel crate's tests (comment-only change, compile and clippy only).

## Diff gate rows

Drafted to `lane-logs/086/rows-small-2026-12-20.toml`: one sensitive-crate row for `supervise.rs` (the only finding the gate raises with `DIFF_GATE_BASE=lane/086-final scripts/diff-gate.sh`; the tests-file comment is not flagged). Not applied.

## Open decisions for the owner

1. Move the service state file and the grant table file to `write_private` as well (two more
   weftos-store sensitive blobs), or leave them as authorization metadata at the default mode.
2. Whether the store root should be 0700 (not done; keys.json is the only secret-bearing file there).
3. Whether to drop `reports/rlimit-data-experiment-20261115*` from this lineage, as the card's premise
   says was done for the release lineage.
