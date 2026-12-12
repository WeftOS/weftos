# Project-only scoped view (owner call F-1, 2026-12-12), progress

Branch `w2/project-only-view`, cut from `w2/owner-calls`. Board card `e0773dc1`. Nothing pushed, no tags.
Source: owner survey answers 2026-12-12, item F-1 ("no root image at all: the sandbox does not see the
root image"), and OPEN CHOICE 1 of the Tapestry `fork-owner-calls-progress.md`.

## What the old form was

`ViewSpec` had `base` includes (read-only, bound at `/`) and one optional `work` prefix (bound at `/work`).
`view.json` always listed `ro <root>/base -> /` first, so Tapestry's root image sat at `/`. A spec with an
empty `base` was legal but still produced an (almost empty) `base/` bound at `/`, with no strict check
of the project prefix (an empty prefix meant the whole bucket).

## What was built

1. **A project-only form.** `ViewSpec.form` (`base_plus_work`, the default, or `project_only`) in
   `crates/weftos-store/src/drive/view/spec.rs`.
   - Strict `validate`: no `base`, no `mount_points`, exactly one `work`, and a project prefix that is
     non-empty, relative, has no `.`/`..`/empty segment/backslash, and is not store control state
     (`.wt/`, `.drive/`, a project bucket's `worktrees/`). `read_only` on the open call is refused too.
     All refusals are `ViewError::Spec`, so they are the existing code `spec`.
   - The form is not serialised when it is the default, so old specs and the hashes of open views are
     unchanged.
2. **A manifest without a root.** Schema 2 (`PROJECT_ONLY_SCHEMA`): no `base` key (`ViewManifest.base` is now
   `Option<PathBuf>`, always `Some` in schema 1), `form: "project_only"`, one bind (the work bind at
   `/work`, `rw` or `overlay`), empty `base_includes` and `mount_points`. No `base/` directory is created.
   `ScopedView::load` refuses a manifest whose `schema` or `form` disagrees with the spec, so a schema 1
   launcher fails closed on a schema 2 manifest.
3. **RPC and CLI.** `store.view.open` reply gained `form` and `warnings` (the old form with a work tree
   carries one deprecation warning; the project-only form and a read-only include view carry none);
   `status` gained `form`. `weaver store view open --project-only` builds the spec form. Code:
   `crates/clawft-weave/src/store_view.rs`, `commands/store_view_args.rs`.
4. **Error codes.** None added. Every new refusal is `spec`; the table in `store-scoped-view.md` section 6.3
   is still 20 codes, and the section says so.
5. **Docs.** `docs/architecture/store-scoped-view.md`: header update, new section 2a (the form, the table,
   the validation list, what the sandbox can reach), `ViewSpec` listing, manifest schema 2 note, section
   6.3 (flag, reply fields, no new code), failure-mode row, enforcement-map row. ADR-126 (the ADR that
   governs the scoped view) got an `Updated` line dated 2026-12-12; its status is unchanged.

## Tests

Library, `crates/weftos-store/src/drive/view/tests_project_only.rs`:
`a_project_only_view_holds_the_project_tree_and_no_root_image` (root listing, no `base/`, nothing of the root
image or sibling projects anywhere under the root, one bind and none at `/`, no `base` key),
`a_project_prefix_without_its_slash_does_not_reach_a_sibling_project`,
`project_only_is_strict_and_refuses_before_anything_is_created` (14 refusals, no root, no lease),
`the_form_is_read_from_a_spec_document_and_defaults_to_the_old_one`,
`a_hostile_listing_cannot_put_anything_outside_the_project_tree` (`..`, `.`, empty segment, backslash),
`symlinks_a_session_plants_in_the_project_tree_never_leave_it` (file link to the host, link to the view's own
state, directory swapped for a link: nothing uploaded, nothing written outside),
`a_project_only_view_publishes_only_under_the_project_prefix_and_closes_clean`,
`an_overlay_project_only_view_binds_the_overlay_at_work_and_nothing_at_root`,
`a_project_only_manifest_cannot_be_reloaded_as_the_old_schema_or_the_old_form`,
`the_base_plus_project_form_is_unchanged`.
RPC, `crates/clawft-weave/src/store_view_project_only_tests.rs` (3) and one CLI test in
`commands/store_view_args.rs`.

Run on weftos-ci (lane `project-view`, job dir removed afterwards):
- `cargo test --locked -p weftos-store --lib -- drive::view`: 51 passed, 0 failed (41 before, 10 new).
- `cargo test --locked -p clawft-weave --lib -- store_view store_error`: 30 passed, 0 failed, 1 ignored (the
  live RustFS test, as before). That includes the 3 new RPC tests and the new CLI test.
- `cargo clippy --locked -p weftos-store -p clawft-weave --all-targets -- -D warnings`: clean.
- Bite check: with `validate_project_only` made a no-op and `tree::manifest` forced to the old shape, 3 of the 10
  new library tests fail (`project_only_is_strict_and_refuses_before_anything_is_created`,
  `an_overlay_project_only_view_binds_the_overlay_at_work_and_nothing_at_root`,
  `a_project_only_view_holds_the_project_tree_and_no_root_image`). The rest of the new tests pin behaviour that
  already held (hostile listing, symlinks, old form unchanged) and would fail to compile without the `form`
  field.
- Not run: the full workspace suite (owner rule), the live RustFS view test, a real bwrap launch.

## Tapestry side (what the fork must change; this lane did not touch that repo)

1. **Drop the read-only base at `/`.** The Tapestry scoped-view caller must stop sending a `base` include for
   the root image and stop expecting a bind at `/`. It opens one view per session with the spec
   `{"form": "project_only", "work": {"prefix": "projects/<worktree dir>/", "start": "clone"|"empty"}}`
   (or `weaver store view open --project-only --work <prefix>`), no `base`, no `mount_points`. The `--spec`
   JSON takes the same keys. `bucket` stays the one `--name` binds to.
2. **Read the new manifest.** `view.json` is `schema` 2 with `form: "project_only"` and no `base` key. Its
   parser (`ViewManifest` in the fork, which today requires `base`) must accept schema 2, make `base`
   optional, and keep refusing an unknown schema. `binds` has exactly one entry; the launcher must bind that
   and nothing else, and must not synthesize a `ro ... -> /`. Keep accepting schema 1 only for older
   daemons.
3. **Re-pin the one-view test.** The test that pins "one `open` per session, work prefix `projects/<worktree
   dir>/`, an empty work prefix refused" now also pins: the spec carries `form: "project_only"`, carries no
   `base`, the manifest has one bind and no bind at `/`, and an empty work prefix is refused by the daemon
   with code `spec` (and still by the fork before the call).
4. **Where `/` comes from.** With no store-provided `/`, the sandbox's system directories (the read-only
   allow list, `/tmp`) are the launcher's own: bwrap/Landlock plans must supply them from the host and not
   from the store. Check that the Landlock plan and the bwrap argv do not rely on `base/` existing.
5. **Deprecation.** The open reply of an old-form view carries `warnings` with one "deprecated" string; the
   fork can surface it once. Error handling needs no change: `spec` is already in `VIEW_CODES`. A daemon
   older than this change does not know `form`: `ViewSpec` has no `deny_unknown_fields`, so it would open the
   spec as an old-form view with the project as `work` and an empty `base`. The fork should check that the
   open reply says `"form": "project_only"` and refuse otherwise.
6. **Status.** `store.view.status` also returns `form`.

## Open choices

1. Mount path: the project is still bound at `/work` (the old work bind, unchanged), not at `/`. A launcher
   that wants the project as the sandbox root can bind `work/` wherever it likes; the manifest's `dest` is
   `/work`.
2. A directory swapped for a symlink makes publish and refresh refuse (an error), not skip. That is the
   existing fail-closed behaviour of the shared code and it is unchanged here.
3. Schema 2 breaks old launchers by design. If the owner would rather keep schema 1 with an optional `base`,
   the change is local to `spec.rs` (`schema()`), at the cost of an old launcher binding a manifest with no
   base without noticing.

## Diff gate

`scripts/diff-gate.sh --worktree --base 488d93a2a`: REJECTED, 678 findings, 0 approved, as expected: 670 are
`sensitive-crate` and 8 are `approvals-change` (the 8 owner-calls rows, not on the trusted base tip, so they
approve nothing yet; not touched here). No net, unsafe, process, ffi, build.rs or new-dependency finding.
Files this lane changed that show as sensitive-crate findings (all need an owner blob row; the first two have
rows for an older version from the owner-calls branch only if they were among its 8, else none):
- `crates/clawft-weave/src/store_view.rs` (56 lines in the gate's view, includes the owner-calls changes)
- `crates/clawft-weave/src/commands/store_view_args.rs` (6)
- `crates/weftos-store/src/drive/view.rs` (10)
- `crates/weftos-store/src/drive/view/spec.rs` (63)
- `crates/weftos-store/src/drive/view/tree.rs` (6)
- `crates/weftos-store/src/drive/view/tests_project_only.rs` (new, 207)
`store_view_project_only_tests.rs` and `store_view_tests.rs` are test-only files the gate does not list. The other
files in the gate output (store_error.rs, store_drive.rs, store_cmd.rs, daemon.rs, lib.rs, scope_gate*.rs) are
from the owner-calls branch and are unchanged by this lane. Dependencies: none added, no `Cargo.toml` change.

`PROJECT-VIEW: DONE`
