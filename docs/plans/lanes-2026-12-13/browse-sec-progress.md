# Lane weft-browse-sec: security review of the store.browse pool widening (queue decision 10)

Branch `lane/weft-browse-sec`, base `90f20dc8d` (`w2/rc-integration`). Nothing pushed, tagged or published.
Reviewed: `e900dc5ee` (batch5), which let the `store.browse.*` tree adapter (`crates/clawft-weave/src/store_browse_wt.rs`,
`Governed::route`) read any non-listing key under `.wt/obj/sha256/` in the browsed worktree bucket.

## Data model (what was checked)

- Schema 2 (`share_schema.rs`, ADR-126 `sha256-fan2-gen`): file bytes live at `.wt/obj/sha256/<hex[0..2]>/<hex>.g<gen>`
  in the worktree's own bucket. The pool is per worktree bucket, not shared across projects or worktrees. The writer
  of the worktree (its publish) is the only writer. The pool also holds the git bundle (`bundle_object()`),
  retiring objects (old content kept through a GC grace), and the bytes of entries a browse or fetch must not
  serve (dangerous paths, including the protected editor and agent trees from `6eeb6cebb`; secret-looking names;
  case-collision losers).
- The dashboard caller never supplies a storage key. `store.browse.get` takes a tree path; the follower library
  (`follower_browse.rs`) maps it through the manifest's servable entries (`servable()`), so the library only ever
  asks for `object_key(f)` of the servable entry for that path. Policy (`store-browse.json`) is checked on
  `.wt/tree/<path>` before anything is read. Every read goes through `BrowseStore` as `Caller::local(member:<id>)`
  (grant table, suspension, activity log); there is no daemon-identity read on this path.

## Threat model findings (adversarial review of `e900dc5ee`)

CONFIRMED (failing cases in `store_browse_wt_seam_tests.rs`, all fail with the `e900dc5ee` predicate restored):
1. The adapter's independent guard no longer held. Its module doc promised `.wt/git/` and the rest were "unreachable
   even if the library were wrong"; after `e900dc5ee` any pool key was served, which in schema 2 includes the git
   bundle (branch history), retiring objects, the bytes of unservable entries (`.claude/settings.json`,
   `.vscode/tasks.json`, `.env`), and another path's object than the one asked for. Tests:
   `a_pool_object_no_manifest_entry_names_is_not_served`, `an_unservable_entrys_pool_object_is_not_served_even_when_listed`,
   `another_listed_paths_object_is_not_served_for_this_request`, `a_listing_request_reads_no_object_at_all`.
2. A prefix check is not a key check: `.wt/obj/sha256/../../git/branch.bundle`, `%2e%2e` forms, uppercase,
   trailing `.`, sub-keys and `.wt/tree/<path>` lookalikes all reached the store (`starts_with`). Test:
   `traversal_and_lookalike_keys_under_the_pool_prefix_are_not_served`.
3. An existence oracle at the adapter: a present pool key answered with bytes, an absent one with nothing. Test:
   `an_unreachable_key_is_absent_whether_or_not_it_exists_and_is_audited`.
4. Forged bytes at the right key reached the library (only the library's own checksum stood behind them). Test:
   `a_forged_object_at_the_pinned_key_is_refused_by_the_adapter`.

NOT ESTABLISHED as reachable from the RPC: with the current library, a dashboard caller could not make it request a
pool key other than the servable entry's own object, because the caller cannot name a key or a hash. So this was a
loss of defence in depth (the second, independent layer), not a demonstrated end-to-end read of another
project's or path's data. (a) Cross-project or cross-worktree: the adapter pins the one bucket asked for; the pool is
per bucket (regression pin: `a_pool_key_of_another_worktree_is_outside_the_shared_tree`). (e) Size: unchanged, the
library's `MAX_GET_BYTES` and head-before-get apply. (f) Identity: no escalation found; every read is the
principal's governed read. (g) Audit: the request was already noted on the chain (`store.as`); an unreachable key
is now also recorded as a `Browse` refusal in the store's activity log.

## Fix

- `weftos-store`: `follower_browse::served_object(manifest_bytes, path) -> Option<(object, sha256)>`: the one object
  `browse_get` may read for `path`, under the same `servable()` rule.
- `clawft-weave` adapter: on a `get`, the adapter pins `(object, sha256)` from the manifest bytes that pass through it
  in that request, for the one path asked for (already policy-checked). Only the meta, the manifest and that pinned
  key reach the store; any other worktree key is answered as absent without asking the store (no oracle) and
  recorded as a refusal. A listing reads no object. The pinned object's bytes must hash to the manifest's SHA-256.
  Applies to schema 1 (`.wt/tree/<path>`) the same way, so the old `.wt/tree/` prefix allowance is narrowed too.
- Library contract test `s2_browse::served_object_is_exactly_the_object_browse_get_reads` keeps the adapter's pin and
  the library's read in step (servable, protected tree, secret, case-collision, unlisted, folder).

## Verification (weftos-ci host)

- Fix: `cargo test --locked -p weftos-store --lib`: 314 passed. `cargo test --locked -p clawft-weave --lib -- store_browse
  store_worktree store_view`: 153 passed, 0 failed, 2 ignored (pre-existing, need a live RustFS). The three tests that
  motivated `e900dc5ee` (tree get, paging, credential-shaped text) pass.
- Bite: branch `lane/weft-browse-sec-bite` (`761f36385`, guard reverted to the `e900dc5ee` predicate, hash check off):
  7 of the 10 seam tests fail. The 3 that pass are the legitimate-read positive test, the schema 2 precondition,
  and the cross-worktree regression pin.
- Final run at `04c006eb3` (same tree as the squashed fix commit `55748223b`): `cargo test --locked -p weftos-store --lib`
  314 passed; `cargo test --locked -p weftos-store --test s2_browse` 7 passed (includes the new contract test);
  `cargo test --locked -p clawft-weave --lib -- store_browse store_worktree store_view` 153 passed, 0 failed, 2 ignored;
  `cargo clippy --locked -p weftos-store -p clawft-weave --all-targets -- -D warnings` exit 0, no warnings.

## Gate

`bash scripts/diff-gate.sh --json --base 90f20dc8d --head 55748223b`: exit 1, 89 findings, all `sensitive-crate` on three
files (`store_browse.rs`, `store_browse_wt.rs`, `follower_browse.rs`). Proposed rows (NOT applied):
`docs/plans/lanes-2026-12-13/browse-sec-gate-rows-draft.toml`, 3 blob rows at `55748223b`. They supersede any earlier
batch5 row for `store_browse_wt.rs` (that blob is now stale).

## Owner decision

None needed for the fix: the safest default (pinned reads) is in code and needs no design call. Open question only if
the owner wants it: should the pool ever be browsable by hash (for example a dashboard "show this object" by sha)? This
change assumes no: a hash is not a capability, and the manifest is the only map from a permitted path to content.

## Not verified

- Live RustFS: the seam tests run on the in-memory backend. Key normalisation of `..` and `%2e` by a real S3/RustFS
  backend was not exercised; the adapter no longer depends on it (exact key equality).
- `cargo fmt`: `store_browse_wt.rs` was not rustfmt-clean before this change (house wide-line style); not reformatted.
