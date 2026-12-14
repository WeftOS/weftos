# Read-only project-only scoped view (owner decision 2026-12-14), progress

Branch `lane/weft-ro-pov`, cut from `w2/rc-integration` at `a09e3ec8d`. Nothing pushed, no tags.
Follows the F-1 work in `project-only-view-progress.md`.

## Why `read_only` was refused

A validation rule, not a missing enforcement. `read_only` on `store.view.open` set `spec.work = None`, and a
project-only spec without a `work` has no project to show, so `ViewSpec::validate` refused it (`spec`). The
read-only machinery already existed for `base` includes (no lease, tree 0555/0444, `publish` refused with
`read_only`, tamper detection, refresh repair), but project-only forbids `base`, so there was nowhere to put
the project.

## What changed

- `ViewSpec::into_read_only` (`weftos-store`, `drive/view/spec.rs`): for a project-only spec the project
  prefix becomes the one `base` include at the top; the older form just drops its work tree, as before.
  `validate_project_only` accepts exactly that shape (one include at the top, no `work`, no mount points,
  the same prefix rules) and refuses every other.
- The one read-only tree is mirrored into `work/` (`Layout::includes`), not `base/`; there is still no
  `base/` directory and no bind at `/`. Manifest: `schema` 2, `form` project_only, new `access`
  (`write`|`read`, written for project-only only), one bind `{ro, work/, /work}`, no `work`/`work_start`/`lease`.
  `load` refuses a manifest whose `access` disagrees with its spec; a writable manifest written before
  `access` existed still loads.
- Daemon (`clawft-weave/src/store_view.rs`): `build_spec` calls `into_read_only`. Reply unchanged (`form:
  project_only`, `read_only: true`, `warnings: []`); `access` is in the manifest returned by `status`. No new
  error code: `publish`, `renew`, `resolve` on a read-only view are the existing `read_only`.
- `work.start` on a read-only open is not refused (it only describes how writes are staged).
- Docs: `docs/architecture/store-scoped-view.md` header, section 2a ("Read-only"), 6.2, 6.3, enforcement map;
  ADR-126 `Updated` line (status unchanged).

## Where the read-only guarantee is enforced

Bind kind `ro` (made real by the launcher's mount); file modes 0555/0444 (advisory on a host where the owner
can chmod, and `status().tampered` reports an owner-side edit, `refresh` repairs and relocks); the daemon has
no write path (no lease, so publish/renew/resolve fail before touching the store; `close --publish` publishes
nothing). Tests exercise each.

## Tests and results (weftos-ci lane `ro-pov`, final run on commit `d98cbe86b`)

- `cargo test --locked -p weftos-store --lib -- drive::view`: 63 passed, 0 failed (51 before, 12 new in
  `tests_project_only.rs`, plus extra assertions in one existing test).
- `cargo test --locked -p clawft-weave --lib -- store_view store_error`: 32 passed, 0 failed, 1 ignored (the
  live RustFS test, as before). New: `a_read_only_project_only_open_binds_the_project_read_only_and_says_so`,
  `a_writable_project_only_open_and_the_old_read_only_open_are_unchanged`; the refusals test now asserts that a
  read-only open with no project is `spec` (it used to assert that `read_only` itself was `spec`).
- `cargo clippy --locked -p weftos-store -p clawft-weave --all-targets -- -D warnings`: clean.
- Negative write test: `a_write_through_a_read_only_project_view_is_refused_everywhere_it_is_served` (file
  write, new file, delete refused; publish/renew/resolve `ReadOnly`; nothing put to the store) and the RPC test
  (`read_only` code on publish/renew/resolve). Old forms: `the_base_plus_project_form_is_unchanged`,
  `the_old_forms_carry_no_access_key_and_the_old_read_only_view_still_binds_the_base_at_root`, the RPC
  `..._are_unchanged` test.
- Bite checks (library, `tests_project_only`, one mutation each, each failed exactly one test): spec conversion
  undone (`into_read_only_turns_...`), read bind made `rw` (`a_read_only_project_view_is_the_project_tree_bound_...`),
  tree left writable at open (`a_write_through_a_read_only_project_view_...`).
- Test-first note: tests were written before the implementation but never run against the old code (they do
  not compile without `ViewAccess`/`into_read_only`); the old behaviour is the first bite mutation above.

## Not done / not verified

- No real bwrap or Landlock launch; no live RustFS test; no full workspace suite (owner rule); no macOS run
  of the new tests beyond the CI container's Linux.
- The files under `work/` are hard links to the drive's files, as `base/` is. If the Tapestry sandbox refuses
  any bound file with a link outside the tree, it must apply that check to the writable bind only (see
  section 2a). Not checked against the fork.
- The Tapestry client was not touched. It can drop the old form for read-only views by sending
  `{"form":"project_only","work":{"prefix":...}}` with `read_only: true` and checking `form == project_only`;
  it should read `access` from the manifest (older launchers that ignore it still bind the `ro` bind).

## Diff gate

`scripts/diff-gate.sh --json --base a09e3ec8d --head d98cbe86b`: 306 findings, all `sensitive-crate`, 0
approved: `tests_project_only.rs` 222, `spec.rs` 59, `view.rs` 12, `store_view.rs` 6, `work.rs` 4, `tree.rs` 3. No
net, unsafe, process, ffi, build.rs or dependency finding; no Cargo.toml change. Proposed owner rows (6, blob
rows for those files at `d98cbe86b`; stale after any edit to them): `docs/tapestry-leader/ro-pov-gate-rows-draft.toml`,
checked with `--ledger-hash`.
