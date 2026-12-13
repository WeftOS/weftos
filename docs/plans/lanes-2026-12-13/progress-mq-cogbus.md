# Progress: MQ-COGBUS (2026-12-13)

WeftOS branch `lane/mq-cogbus` (worktree lane-mq-cogbus). Cogs branch `lane/mq-cogbus` in the weftos-cogs worktree lane-mq-cogbus-cogs (from `feat/mq-cogs` tip 1b9a125; commits 925e3cd, bb9847f). Nothing pushed, tagged, published or signed.

## Tickets

| Ticket | Outcome | Evidence |
|---|---|---|
| FU-5 (25e7de1c) credential `Debug` redaction | done for the credential fields; 3 candidates deliberately left (below) | Commits b5b082738, 773f7b013. Hand-written `Debug` with `[REDACTED]` on `WebSearchConfig`, `ClawHubConfig`, `IpcTcpConfig`, `BraketConfig`, `PasqalConfig`, `HostPair`, Discord `IdentifyPayload` and `ResumePayload`, `XaiRealtimeConnectParams`, `TtsProviderInfo`, `Receiver` (store_ingest). One `debug_redacts_*` test each, all pass on the Mac (xai needs `--features voice-xai`, TtsProviderInfo needs `--features api`). |
| B6 follow-ups (4ebc1e9c, was review) | 3 of 4 items done; two-host run not done, ticket stays open | Commit ba3f3d2fa. `cogbus list` shows served and remote mesh links (test `list_shows_served_and_remote_mesh_subscriptions`); mesh name set from `MeshNames` (`mesh_name_tests`, 2 pass); stream record over 64 KiB is dropped and counted at the source (`a_record_over_the_proxy_ring_limit_is_dropped_and_counted_at_the_source`). Persistence: decided no, cogs resubscribe; recorded in ADR-122. weftos-cogbus lib: 103 pass on aarch64 Linux (VM), 47 filtered pass on the Mac. The Ventuno to PG two-host run needs live hardware and was not done. |
| FU-14 (a1dde499) shm seal check | done | Commit 7aa83df8e. `Mapping::new` calls `require_sealed` (`F_GET_SEALS`, needs `F_SEAL_SHRINK | F_SEAL_GROW`). `an_unsealed_descriptor_is_refused` passes on aarch64 Linux (OrbStack VM `weftos-arm64`); not run on x86-64 Linux. Needs a diff-gate row (new `unsafe`). |
| FU-10 (61442eb2) verify_strict, finite scores | done | Commit ddb12b814. `clawft-delegation` and `clawft-core` signing use `verify_strict` (`small_order_grantor_key_forgery_is_rejected`, `small_order_public_key_forgery_is_refused`, both pass; core needs `--features signing`). `weftos-sensor-pipeline-wire` rejects non-finite scores and caps `decode_cbor` input (`non_finite_scores_are_rejected_at_sign_and_decode`, `crate_private_decode_refuses_an_oversized_buffer`); `aggregate` sums in f64 (`aggregate_mean_of_huge_finite_qualities_stays_finite`). All pass. `decode_cbor` went from `pub` to `pub(crate)`; grep found no outside user. |
| `[mesh_limits]` across cogs (10cf5ca2) | done except the cog-dev templates and the v0.1.4 release | Cogs commit 925e3cd. 18 cogs with `[[outputs]]` (the ticket said 14) now carry a sized `[mesh_limits]`; `cog_lint` L016 fails a cog with outputs and no limits, with range checks. `test_cog_lint_mesh_limits` passes (Python 3.13 in the VM), including a test that every cog in the repo declares it. The cog-dev plugin templates were not changed and the v0.1.4 ship is a signing and publish step, not done. |
| Shared ingest client (55e48f5e) | done | Cogs commit bb9847f. `cog_sensor_sources::ingest` (`COGNITUM_INGEST_URL` loopback only, `COGNITUM_COG_TOKEN` as bearer, CR/LF in the token refused); 20 tests pass. hlk-as201, ld1040c-motion, mentra-live, rd-03e, sen0213-ecg, sen0628-tof, sound-detect and bridge use it; each cog's own tests pass and `clippy --all-targets -D warnings` is clean (arm64 VM). ld6004-radar and ld2450-radar contain `127.0.0.1:80` strings and may hand-roll ingest; not in the ticket's list, not checked. |
| Vision 4 (778ca81a) svc.* over the mesh | first slice only; ticket stays open | Commit 35d9f769c. `mesh::svc::admit` with a test for each refusal (unadmitted peer, not a service, onward, not exposed, deadline, body size, open-call limit); 8 tests pass on Mac and VM. Design in `docs/architecture/cogbus-svc-over-mesh-and-client-access.md`. Frames, dispatch, `weaver expose` for svc kinds, activity record, kill switch and the two-node run are not built. ADR-120 and ADR-122 status not updated. |
| Vision 6 (419fd134) client access, Windows | design only; ticket stays open | Same doc. Loopback endpoint and `weaver cogbus call` not built (a listening socket and token surface need the owner's token-model decision and a gate row). Windows: `shm.rs` refuses stream rings off Linux and macOS; nothing proven on a Windows machine. |
| Mesh bots Phase A (734e1b92, review) | not verified | Branch `feat/mesh-bots-phase-a` (4 commits, top 266d4217e, 49 files) exists with a design note. It holds no recorded test, clippy or diff-gate results, and checking it needs a separate worktree and a long cold compile. The PG exit run and the push are owner-gated; G0 re-verification (O7) is a dependency. |

## Owner approvals needed
Proposed `config/diff-gate-approvals.toml` rows (I did not write that file; `scripts/diff-gate.sh` could not be run in this session, so this list is from reading the diff):
- `crates/weftos-cogbus/src/stream/shm.rs`: new `unsafe` (`libc::fcntl(fd, F_GET_SEALS)` in `require_sealed`), SAFETY comment present. FU-14.
- `crates/weftos-cogbus/src/stream/tests.rs`: new `unsafe` in the Linux-only test (`libc::memfd_create`, `libc::fcntl`/`close`), SAFETY comments present. FU-14.
- Possibly `crates/weftos-cogbus/src/mesh/svc.rs`: no net, process or FFI code, so probably none.
- No `Cargo.toml`, dependency, `build.rs` or CI change in either repo.

## Dead ends
- `reports/review-br-secrets-20261117.md` named in FU-5 does not exist; candidates came from grepping credential-named `String` fields in `Debug`-deriving structs.
- `cargo test` with `-p clawft-core --features clawft-core/signing -p clawft-channels ... -p clawft-services --features clawft-services/api` in one command fails: `clawft-kernel` `node_pq` is `native`-gated and feature unification drops `native`. Ran each crate alone instead. Pre-existing, not touched.
- `cargo fmt --check` on these crates reports many diffs in files I did not touch (the crates are not rustfmt-clean), so I did not reformat. My new code follows rustfmt style by hand.
- Cogs: `test_cog_lint_interfaces.test_every_cog_in_this_repo_declares_valid_interfaces` fails on the base branch (unknown interface `net` in egress, plus two more L015 findings). Not caused by this lane.

## Not verified
- FU-5 candidates left: `SlackEventPayload.token` (legacy verification token, owner call), `ToolPermitToken.gate_token` and `IssuedToken.token_id` (identifiers, not credentials). Tests were not run against the old derived `Debug` to show they fail without the fix.
- FU-10 and B6 tests were not run against the unfixed code.
- FU-14 on x86-64 Linux, and the memfd path on macOS or Windows.
- `clippy -D warnings` for the WeftOS crates: see the last section.
- B6 two-host run, Vision 4 two-node run, Windows behaviour, Mesh bots exit commands.

## Clippy (WeftOS crates)
`cargo clippy -p weftos-cogbus -p clawft-delegation -p weftos-sensor-pipeline -p weftos-sensor-pipeline-wire --all-targets -- -D warnings`: clean (Mac). Not run for clawft-weave, clawft-channels, clawft-services, clawft-android-edge or clawft-core (very long cold builds); their changes are small `Debug` impls, a mesh-name setter, `list` rendering and `verify_strict`, compiled and tested but not linted.

LANE: MQ-COGBUS
MQ-COGBUS: PARTIAL (FU-5, FU-14, FU-10, mesh_limits and shared ingest done; B6 two-host run, Vision 4 beyond the admission slice, Vision 6 and Mesh bots Phase A verification not done; diff-gate not run, clippy not run on the five heavy WeftOS crates)
