# Lane port-cogbus-b6: cogbus B6 follow-ups from the old card branch (2026-12-17)

Source: branch `w2/card-4ebc1e9c` (commits `da5ff5498`, `dc0646a6e`, 2026-11-14, older base). Not merged;
each behaviour was compared with the release candidate (RC, `c50a38c78`) and ported only where the RC lacked it.

## Outcome per behaviour

| Behaviour on the old branch | Outcome | Why |
|---|---|---|
| `cogbus list` shows served and remote subscriptions | Already in RC; branch version dropped | The RC has `mesh_served` and `mesh_remote` in `cogbus_serve::list_json` and `render_mesh_links` in `cogbus_cmd.rs`, with a render test (`list_shows_served_and_remote_mesh_subscriptions` family). Porting the branch's nested `mesh` section would add a second JSON shape for the same data. |
| Mesh-name check with a live source (`MeshNameSource`, `set_mesh_name_source`) | Ported | The RC sets a static name at boot, and only when the mesh id already exists. A node whose id arrives later (pairing) never gets a name and accepts any `weftos://` authority for the life of the daemon. |
| Refusal text names both meshes | Ported | The RC says only "`<mesh>` is not this node's mesh". |
| Refuse stream topics whose ring takes records over 64 KiB, at subscribe | Dropped | The RC already caps at the source: `MAX_STREAM_RECORD` (64 KiB) drops and counts a larger record without spending the subscriber's credit, tested by `a_record_over_the_proxy_ring_limit_is_dropped_and_counted_at_the_source`, and ADR-122 section 14 documents it. The branch's refusal would make any ring opened with `max_record` above 64 KiB unservable even when its records are small. That is a stricter rule than the RC's recorded design; changing it is an owner call, not a port. |
| ADR-122 text | Updated where code differs | Updated line plus the "Follow-ups closed" bullet of section 14. The branch's list and 64 KiB prose was not carried (RC text is the truth for those). |

## What changed

- `crates/weftos-cogbus/src/mesh_ops.rs`: `MeshNameSource` type, `Broker::set_mesh_name_source`; `Broker::mesh_name()` now
  returns the live source's answer first and the boot value second (the source runs outside the broker lock);
  `subscribe_mesh` uses it and the refusal names both meshes. `lib.rs` exports `MeshNameSource`.
- `crates/clawft-weave/src/cogbus_serve.rs`: `set_mesh_name_source_from(broker, LocalMeshId)`.
- `crates/clawft-weave/src/workload_place_rpc.rs`: the daemon calls it from `licence_boot::store().local_mesh_id()`, next to the existing
  `set_mesh_name_from`, which stays as the fallback.
- RC design kept: `Broker::set_mesh_name` and `mesh_name()` (still used by `set_mesh_name_from` and its two tests), `mesh_served`/`mesh_remote` list keys,
  source-side 64 KiB drop-and-count.

## Tests (each bites)

- `weftos-cogbus` `mesh::tests::tests_remote::a_name_for_another_mesh_is_refused_naming_both_meshes_and_follows_the_live_id`:
  no id yet is not refused; an id that appears later refuses and names both; the live id wins over a boot value.
- `clawft-weave` `cogbus_mesh::tests::a_mesh_id_that_arrives_after_boot_is_checked_and_a_refusal_names_both_meshes`:
  the daemon path (`set_mesh_name_from` with no id, then `set_mesh_name_source_from` with a `LocalMeshId` set later).
- Reverts run on the CI host: making `mesh_name()` ignore the source failed both tests; restoring the old one-mesh message failed the
  `weftos-cogbus` test (assertion at `tests_remote.rs:197`). The host source was restored and showed a clean `git status`.

## Verification (weftos-ci host, lane `port-cogbus-b6`, head `e7332963a`)

- `cargo test -p weftos-cogbus`: lib 108 passed, 0 failed; integration binaries and doctests all ok.
- `cargo test -p clawft-weave --features placement --lib cogbus`: 72 passed, 0 failed (1730 filtered out).
- `cargo clippy -p weftos-cogbus --all-targets -- -D warnings`: exit 0.
- `cargo clippy -p clawft-weave --features placement --all-targets -- -D warnings`: exit 0.
- Diff gate (`--json --base c50a38c78 --head HEAD`): exit 1 with 11 `sensitive-crate` findings, all in the two `clawft-weave` files above; draft rows
  written outside `config/` and checked with `--ledger-hash` (each FAIL rule and path has a row, blobs equal HEAD's).

## Not verified

- No two-host run; the in-process and channel tests do not exercise a real pairing that sets the mesh id after boot.
- `cargo fmt` was not applied: the tree is not rustfmt-clean, so the new code follows the surrounding style.
