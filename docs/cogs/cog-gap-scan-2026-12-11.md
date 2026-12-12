# Cog-gap scan, 2026-12-11

The first run of the `cog-gap-scan` helper over WeftOS and `weftos-cogs`. It looks for code that fits the cog
pattern (one job, typed cogbus topics in and out, ADR-100 and ADR-122) and has no cog yet, on every branch.
Background: the 2026-12-11 fleet-messaging spike turned up three generic software cogs (gateway, collector,
durable ring). The ring buffer had already been written, but it sat unnoticed on one branch. This scan looks for
more code like that.

## Scope

| Repo | Base | Refs scanned | Source blobs | Scored | Branch-only file versions | Time |
|---|---|---|---|---|---|---|
| weftos | `target-0.8.5` | 511 (local and `origin`, `weftos` remotes) | 8,375 | 8,375 | 7,593 | 19 s |
| weftos-cogs | `origin/main` | 15 | 418 | 175 (the rest are inside cogs) | 182 | under 1 s |

```bash
node ~/.claude/skills/cog-gap-scan/scripts/cog-gap-scan.mjs \
  --repo ~/weftos --repo ~/dev/weftos-cogs --remotes --base target-0.8.5 \
  --library ~/dev/weftos-cogs/docs/cogs/software-cogs.toml --top 40 --md tables.md --json finds.json
```

Library: `software-cogs.toml` v1 (branch `docs/software-cog-library` of weftos-cogs). There were 262 finds at
score 45 or more. The top 40 were reviewed by hand; the generated tables are in the appendix. Branch names were
checked against the private redact list, and none matched.

## Verified finds

These are the finds whose one job and topics could be stated after reading the code. The effort column is the work
needed to reach a placed, tested cog.

| # | Code | Branch | Job | Proposed cog | Effort | Covered by |
|---|---|---|---|---|---|---|
| 1 | `tools/weftos-seed-store/src/ring.rs` | branch-only: `rup8/importer`, `rup7/gcs-base`, `integration/post-085` and 10 more | durable write-behind ring (slot files, generation-stamped hashed records, replay on open) | `durable-ring` | building | `durable-ring`: session durable-ring, `crates/weftos-ring` on `claude/durable-pubsub-ring-ee309f` |
| 2 | `tools/weftos-seed-store/src/{gcs,s3,gcsflow}.rs` and the upload half of `ring.rs` | branch-only, same 13 branches | upload segments to GCS or S3 by content hash, with conditional PUT | `segment-uploader` | M | none (library: candidate) |
| 3 | `crates/weftos-venq-xensiv/src/mqtt.rs`, `out.rs` | branch-only: `w2/venq-node`, `w2/venq-xensiv-cog` | mirror SenML readings to an MQTT broker | `mqtt-bridge` | M | none (library: candidate) |
| 4 | `crates/weftos-venq-xensiv/src/{router,msgpack}.rs` | branch-only, same 2 branches | read the MCU router's msgpack-RPC and publish SenML | (part of `mcu-bridge`) | S | `mcu-bridge` (exists): reconcile before either ships |
| 5 | `crates/weftos-sensor-pipeline/src/lib.rs` | base | collect, window-aggregate and encode sensor samples to signed frames | `window-aggregate` | M | none (library: candidate) |
| 6 | `crates/clawft-services/src/cron_service/mod.rs` | base | cron parsing and JSONL-persisted schedules (a platform service today) | `timer` | S | none (library: candidate) |
| 7 | `crates/clawft-mesh-service/src/journal.rs` | base | hash-chained, signed JSONL journal | `signed-journal` | M | none (library: candidate) |
| 8 | `crates/weftos-ld6004-scope/src/link.rs` | branch-only: `wip/main-checkout-2026-10-28` | LD6004 serial session for a scope UI | none | - | the `ld6004-radar` hardware cog; the scope should subscribe to it |

Finds 2 to 7 are now `candidate` rows in the software cog library. Find 1 is linked as `building`. Find 8 shows an
engine gap (see below).

### Codex grades (ADR-134)

The eight verified finds, graded against the cog codex checklist (`docs/cogs/cog-codex.md` section 7) after the codex was written.

| # | Find | Grade | Failing checks | The cut |
|---|---|---|---|---|
| 1 | `ring.rs` | split | K1 | Two jobs: a durable ring and segment upload. The ring half is `durable-ring` (fits, building as the ring cog); the upload half is find 2. |
| 2 | seed-store uploaders | fits, as `segment-uploader` | K12 to settle | An egress. Store credentials become `secret_refs`; the lift drops any key in config or argv. |
| 3 | venq-xensiv `mqtt.rs` | fits, as `mqtt-bridge` | none for the bridge | The crate as a whole is `split` (K1: router read, SenML out and MQTT in one binary, no `cog.toml`). Lift only `mqtt.rs`. |
| 4 | venq-xensiv `router.rs` and `msgpack.rs` | not-a-cog (reuse) | K10, K6 | `mcu-bridge` already owns the MCU router socket. A second reader breaks B4. Subscribe to `svc.mcu`. |
| 5 | `weftos-sensor-pipeline` | split | K1 | Collect, aggregate and encode signed frames are three jobs. Only the aggregate step is `window-aggregate`. |
| 6 | `cron_service` | not-a-cog as it stands | K4 | A platform service of the agent runtime. A new small `timer` cog that only publishes ticks fits; do not move `cron_service`. |
| 7 | mesh-service `journal.rs` | not-a-cog as it stands | K4 | The machine journal signs with the machine key. A `signed-journal` cog fits only with its own key, from `secret_refs`. |
| 8 | `weftos-ld6004-scope` `link.rs` | split | K6, K11 | It opens the serial port the `ld6004-radar` cog owns, and its logic sits in the app. Drop the link, subscribe to the cog's topics, and make the GUI a panel (codex 4.1). |

From now on, the scanner's Codex column gives the engine's first-pass grade for every row (`fits?` means a reader still has to confirm K1, K2 and K7).

### Branch-only finds worth a decision

The code that is easiest to lose is code that lives only off the base branch.

- **`tools/weftos-seed-store`** (13 branches, not on `target-0.8.5`). Holds the ring, the GCS and S3 backends, and
  `seed-import`. The durable-ring session is extracting the ring. The uploaders stay stranded until
  `segment-uploader` is built or the seed store lands.
- **`tools/seed-drive-d1`** (17 branches, the ADR-131 D1 line: `drive.rs`, `coldjoin.rs`, `wal.rs`,
  `overlay_rt.rs`). This is a drive or filesystem, not a cog. Its `wal.rs` overlaps the durable ring's job. Decide
  whether D1 lands, then whether `wal.rs` should use the ring.
- **`crates/weftos-venq-xensiv`** (2 branches). Called an "owner cog" in its commit message, but it has no `cog.toml`.
  It holds the MQTT mirror (find 3) and the router adapter (find 4).
- **`crates/weftos-router-leaf`** (`w2/router-leaf`) and **`crates/weft-computer-hub`** (`feat/weft-computer-hub`).
  These are intake loops that were not reviewed in depth. Look at them when those branches are next picked up.

## False positives dropped

| Pattern | Examples | Why it is not a cog |
|---|---|---|
| Object-store backends of the platform store | `weftos-store/src/{rustfs,backend,audit,share,wake}.rs`, `weftos-release/src/backend.rs` | Storage engine internals, not stream jobs. `segment-uploader` may reuse the backend trait. |
| Agent channel adapters | `clawft-channels/src/{signal,irc,discord,email}/…` | These are agent I/O channels with their own contract, not cogbus topics. |
| Daemon and agent-runtime services | `clawft-services/src/api/{chat,ws,mod}.rs`, `clawft-service-terminal/src/session.rs`, `clawft-llm/src/retry.rs` | HTTP middleware, sessions and retries inside a service. |
| Licence and tooling servers | `weft-licence/src/http.rs`, `tools/diff-gate-tokens/src/doc.rs`, `seed-drive-d1/scripts/*.py` | Single-purpose servers and scripts with no stream on either side. |
| Domain-model dedup | `exo-dag/src/dag.rs`, `weftos-cos/src/{config,model}.rs`, `weftos-fsutil` | The dedup keywords match set logic, not stream de-duplication. |
| Firmware | `clawft-edge-pad-idf`, `weftos-n6-node` | MCU leaves, not placed cogs. Penalised in the engine after this review, so they are gone from the appendix. |
| UI clients | `ui/src/lib/ws-client.ts`, `ui/src/lib/adapters/axum-adapter.ts` | Browser clients. |

`weftos-cogs` had no finds at score 35 or more. Its source is either already inside a cog, part of the cog
platform crates (`crates/cog-*`), or tooling.

## Engine changes made during this run, and ones still worth making

Made: test-support and `_tests` files are skipped; cog host, manager, repo and protocol crates count as platform;
daemon and kernel crates rank lower; firmware is penalised; a file needs stream I/O on both sides, or repeated
strong evidence, to rank; coverage is claimed only by an entry's first `scan` key or a `paths` prefix (before
this, any intake was marked as covered by the Seed `bridge` cog).

Still worth making:

1. **Know the hardware cogs.** The library lists software cogs only, so the engine cannot see that LD6004 code is
   covered by `ld6004-radar`. Read `weftos-cogs/src/cogs/*/cog.toml` ids and match on the part name.
2. **Rank channel and agent-runtime crates lower** (`clawft-channels`, `clawft-services`, `clawft-llm`). Together
   they are most of the remaining false positives.
3. **Per-repo path weights** in a small config beside the redact list, so platform crates can be named per repo
   rather than hard-coded.

## Open decisions for the owner

1. Should the `tools/weftos-seed-store` uploaders become a `segment-uploader` cog, or land with the seed store as
   it is?
2. What happens to `weftos-venq-xensiv`: finish it as a cog (add a `cog.toml`, split the MQTT mirror into
   `mqtt-bridge`), or fold its router path into the existing `mcu-bridge` cog?
3. Should the timer and signed-journal cogs reuse platform code (cron parser, journal line format), or stay
   ideas until a consumer needs them?

## Appendix: generated tables

The tables below are the scanner's raw output, unreviewed, from a rerun after the codex was added (Codex column: first-pass grade). Branch counts differ slightly from the first run because branches moved in between. Rows marked "covered" in the ranked table are sorted
after the uncovered ones.

### Ranked finds

| # | Score | Proposed cog | Job | Path | Branch | Effort | LOC | Codex | Covered by | Nearest library entry |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 97 | `gcs-object-upload` | object-store uploader | `weftos/tools/weftos-seed-store/src/gcs.rs` | only on feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | M | 357 | fits? | none | segment-uploader (candidate) |
| 2 | 95 | `drive-object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/drive.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | M | 923 | fits? | none | segment-uploader (candidate) |
| 3 | 95 | `test-bucket-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/seed-drive-d1/src/test_bucket.rs` | only on w2/adr131-hardlink-fix, w2/adr131-license-prep, w2/adr131-local-pin +1 | S | 126 | fits? | none | bridge (exists) |
| 4 | 94 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/signal/channel.rs` | origin/master (+2 branch variants) | M | 957 | fits? | none | bridge (exists) |
| 5 | 94 | `timer` | timer / scheduler | `weftos/crates/clawft-services/src/cron_service/mod.rs` | origin/master | M | 330 | fits? | none | timer (candidate) |
| 6 | 94 | `rustfs-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/rustfs.rs` | only on chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +380 | M | 422 | fits? | none | segment-uploader (candidate) |
| 7 | 92 | `api-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/discord/api.rs` | origin/master (+2 branch variants) | M | 375 | fits? | none | bridge (exists) |
| 8 | 92 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/irc/channel.rs` | origin/master (+2 branch variants) | M | 962 | fits? | none | bridge (exists) |
| 9 | 92 | `chat-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/chat.rs` | origin/master (+1 branch variants) | S | 170 | fits? | none | catalog (exists) |
| 10 | 92 | `ws-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/ws.rs` | origin/master (+13 branch variants) | S | 202 | fits? | none | catalog (exists) |
| 11 | 92 | `s3-object-upload` | object-store uploader | `weftos/tools/weftos-seed-store/src/s3.rs` | only on feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | S | 227 | fits? | none | segment-uploader (candidate) |
| 12 | 92 | `link-serial-bridge` | serial / device bridge | `weftos/crates/weftos-ld6004-scope/src/link.rs` | only on wip/main-checkout-2026-10-28 | S | 290 | fits? | none | mcu-bridge (exists) |
| 13 | 91 | `mqtt-bridge` | MQTT bridge | `weftos/crates/weftos-venq-xensiv/src/mqtt.rs` | only on w2/venq-node, w2/venq-xensiv-cog | M | 329 | fits? | none | mqtt-bridge (candidate) |
| 14 | 90 | `mqtt-bridge` | MQTT bridge | `weftos/crates/weftos-venq-xensiv/src/main.rs` | only on w2/venq-node, w2/venq-xensiv-cog | S | 165 | fits? | none | mqtt-bridge (candidate) |
| 15 | 89 | `http-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/weft-licence/src/http.rs` | origin/master (+1 branch variants) | M | 345 | fits? | none | bridge (exists) |
| 16 | 88 | `coldjoin-object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/coldjoin.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1-cold, feat/adr131-d1-policy-a +12 | S | 278 | fits? | none | segment-uploader (candidate) |
| 17 | 88 | `doc-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/diff-gate-tokens/src/doc.rs` | only on claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +120 | M | 430 | fits? | none | bridge (exists) |
| 18 | 87 | `backend-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/backend.rs` | only on chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +369 | M | 463 | fits? | none | segment-uploader (candidate) |
| 19 | 85 | `session-fan-in-out` | fan-in / fan-out router | `weftos/crates/clawft-service-terminal/src/session.rs` | origin/master (+1 branch variants) | M | 529 | fits? | none | fan-in (idea) |
| 20 | 85 | `kokoro-schema-adapter` | schema adapter / format converter | `weftos/crates/clawft-voice-tts/src/kokoro.rs` | origin/master (+287 branch variants) | M | 466 | split (K7) | none | gamepad-map (exists) |
| 21 | 85 | `link-recorder-replay` | recorder / replay | `weftos/crates/weftos-display-client/src/wire_leaf/link.rs` | origin/master (+1 branch variants) | S | 197 | fits? | none | signed-journal (candidate) |
| 22 | 85 | `object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/main.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | S | 153 | fits? | none | segment-uploader (candidate) |
| 23 | 85 | `backend-object-upload` | object-store uploader | `weftos/crates/weftos-release/src/backend.rs` | only on chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +367 | M | 532 | fits? | none | segment-uploader (candidate) |
| 24 | 85 | `audit-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/audit.rs` | only on chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +369 | M | 367 | fits? | none | segment-uploader (candidate) |
| 25 | 85 | `share-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/share.rs` | only on chore/scrub-client-name, docs/adr126-catchup-20261109, docs/adr126-catchup-20261110 +231 | M | 838 | fits? | none | segment-uploader (candidate) |
| 26 | 85 | `resolve-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/diff-gate-tokens/src/resolve.rs` | only on claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +127 | M | 475 | fits? | none | bridge (exists) |
| 27 | 84 | `dag-dedup` | de-duplication by sequence or content hash | `weftos/crates/exo-dag/src/dag.rs` | origin/master (+1 branch variants) | S | 257 | fits? | none | dedup (idea) |
| 28 | 84 | `window-aggregate` | windowed aggregate / downsample | `weftos/crates/weftos-sensor-pipeline/src/lib.rs` | origin/master (+407 branch variants) | M | 883 | fits? | none | window-aggregate (candidate) |
| 29 | 83 | `http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/weftos-cos/src/server.rs` | origin/master (+13 branch variants) | M | 372 | fits? | none | catalog (exists) |
| 30 | 82 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/teams/channel.rs` | origin/master (+338 branch variants) | M | 793 | fits? | none | bridge (exists) |
| 31 | 82 | `health-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-mesh-service/src/health.rs` | origin/master (+10 branch variants) | S | 75 | fits? | none | bridge (exists) |
| 32 | 82 | `broadcaster-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/broadcaster.rs` | origin/master (+12 branch variants) | S | 202 | fits? | none | catalog (exists) |
| 33 | 82 | `orpheus-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-voice-tts/src/orpheus.rs` | origin/master (+13 branch variants) | M | 536 | fits? | none | bridge (exists) |
| 34 | 82 | `liveness-watchdog` | watchdog / heartbeat / staleness monitor | `weftos/crates/clawft-weave/src/liveness.rs` | origin/master (+53 branch variants) | M | 419 | not-a-cog (K4) | none | heartbeat-watch (idea) |
| 35 | 82 | `agent-client-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/weftos-cos-console/src/host/agent_client.rs` | origin/master (+2 branch variants) | S | 286 | fits? | none | catalog (exists) |
| 36 | 82 | `bridge-dedup` | de-duplication by sequence or content hash | `weftos/crates/weftos-cos/src/bridge.rs` | origin/master (+3 branch variants) | M | 845 | split (K7) | none | dedup (idea) |
| 37 | 82 | `glance-recorder-replay` | recorder / replay | `weftos/crates/weftos-cos/src/glance.rs` | origin/master (+12 branch variants) | M | 436 | fits? | none | signed-journal (candidate) |
| 38 | 80 | `dsp-transform` | signal transform (FFT, filter bank) | `weftos/crates/clawft-substrate/src/lib.rs` | origin/master (+15 branch variants) | S | 197 | fits? | none | spectrum (exists) |
| 39 | 80 | `mic-dsp-transform` | signal transform (FFT, filter bank) | `weftos/crates/clawft-substrate/src/mic.rs` | origin/master (+4 branch variants) | L | 1112 | fits? | none | spectrum (exists) |
| 40 | 79 | `gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-delegation/src/lib.rs` | origin/master (+66 branch variants) | M | 847 | fits? | none | bridge (exists) |

### Branch-only finds

| Score | Proposed cog | Path | Branches | Covered by |
|---|---|---|---|---|
| 97 | `gcs-object-upload` | `weftos/tools/weftos-seed-store/src/gcs.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 95 | `drive-object-upload` | `weftos/tools/seed-drive-d1/src/drive.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 95 | `test-bucket-gateway-intake` | `weftos/tools/seed-drive-d1/src/test_bucket.rs` | w2/adr131-hardlink-fix, w2/adr131-license-prep, w2/adr131-local-pin +1 | none |
| 94 | `rustfs-object-upload` | `weftos/crates/weftos-store/src/rustfs.rs` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +380 | none |
| 92 | `s3-object-upload` | `weftos/tools/weftos-seed-store/src/s3.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 92 | `link-serial-bridge` | `weftos/crates/weftos-ld6004-scope/src/link.rs` | wip/main-checkout-2026-10-28 | none |
| 91 | `mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/mqtt.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 90 | `mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/main.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 88 | `coldjoin-object-upload` | `weftos/tools/seed-drive-d1/src/coldjoin.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1-cold, feat/adr131-d1-policy-a +12 | none |
| 88 | `doc-gateway-intake` | `weftos/tools/diff-gate-tokens/src/doc.rs` | claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +120 | none |
| 87 | `backend-object-upload` | `weftos/crates/weftos-store/src/backend.rs` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +369 | none |
| 85 | `object-upload` | `weftos/tools/seed-drive-d1/src/main.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 85 | `backend-object-upload` | `weftos/crates/weftos-release/src/backend.rs` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +367 | none |
| 85 | `audit-object-upload` | `weftos/crates/weftos-store/src/audit.rs` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +369 | none |
| 85 | `share-object-upload` | `weftos/crates/weftos-store/src/share.rs` | chore/scrub-client-name, docs/adr126-catchup-20261109, docs/adr126-catchup-20261110 +231 | none |
| 85 | `resolve-gateway-intake` | `weftos/tools/diff-gate-tokens/src/resolve.rs` | claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +127 | none |
| 79 | `gateway-intake` | `weftos/crates/weft-computer-hub/src/server.rs` | claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +123 | none |
| 79 | `link-gateway-intake` | `weftos/crates/weftos-router-leaf/src/link.rs` | w2/router-leaf | none |
| 76 | `overlay-rt-object-upload` | `weftos/tools/seed-drive-d1/src/overlay_rt.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `d1-run-gateway-intake` | `weftos/tools/seed-drive-d1/scripts/d1_run.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `wal-recorder-replay` | `weftos/tools/seed-drive-d1/src/wal.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `gateway-intake` | `weftos/crates/weft-computer-hub/src/main.rs` | feat/weft-computer-hub | none |
| 73 | `bucket-kill4-gateway-intake` | `weftos/tools/seed-drive-d1/scripts/bucket_kill4.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 73 | `store-ingest-store-sink` | `weftos/crates/clawft-weave/src/store_ingest.rs` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +369 | none |
| 73 | `gcsflow-object-upload` | `weftos/tools/weftos-seed-store/src/gcsflow.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 72 | `gcs2s3-object-upload` | `weftos/tools/seed-drive-d1/scripts/gcs2s3.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 72 | `dedup` | `weftos/crates/weftos-fsutil/src/lib.rs` | claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +41 | none |
| 72 | `share-publish-object-upload` | `weftos/crates/weftos-store/src/share_publish.rs` | claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f, docs/adr-064-108-status +144 | none |
| 72 | `seed-import-object-upload` | `weftos/tools/weftos-seed-store/src/bin/seed-import.rs` | integration/post-085, rup8/importer | none |
| 72 | `cli-mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/cli.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 70 | `out-mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/out.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 69 | `object-upload` | `weftos/tools/weftos-seed-store/src/client.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 69 | `hosted-realtime-http-export` | `weftos/crates/clawft-channels/src/voice/hosted_realtime.rs` | w2/vn-weftos-vendor-names | none |
| 65 | `adr126-s2-meta-s3-object-upload` | `weftos/scripts/bench/adr126_s2_meta_s3.py` | chore/scrub-client-name, claude/cog-spotter-5fec90, claude/durable-pubsub-ring-ee309f +371 | none |
| 64 | `mesh-dedup` | `weftos/crates/weftos-venq-xensiv/src/mesh.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 62 | `http-gateway-intake` | `weftos/crates/weftos-cog-host/src/http.rs` | 0.8-metaharness, rescue/cos-console-avatar-shader, rescue/namespace-drops-example +14 | none |
| 62 | `console-rate-limit` | `weftos/crates/weftos-cos-console/src/console.rs` | backup/adr131-d1-policy-a-pre-rebase, chore/ruflo-3.71.1, chore/scrub-client-name +411 | none |
| 62 | `claude-grok-watch-dedup` | `weftos/scripts/claude-grok-watch.mjs` | wip/main-checkout-2026-10-28 | none |
| 60 | `usekernelws-http-export` | `weftos/gui/src/hooks/useKernelWs.ts` | 0.8-metaharness, development-0.7.0, docs/weft-175-imessage-drop +17 | none |
| 59 | `mesh-gateway-intake` | `weftos/crates/weftos-cog-host/src/mesh.rs` | 0.8-metaharness, rescue/cos-console-avatar-shader, rescue/namespace-drops-example +13 | none |

### Finds by job

- gateway-intake: 53
- http-export: 29
- dedup: 27
- object-upload: 24
- rate-limit: 24
- schema-adapter: 23
- fan-in-out: 15
- collector-sink: 10
- dsp-transform: 9
- watchdog: 7
- ring-buffer: 7
- window-aggregate: 6
- serial-bridge: 5
- mqtt-bridge: 5
- recorder-replay: 5
- timer: 2
- store-sink: 2
- anomaly: 1

### Scan

- weftos: base `origin/master`, 448 branches, 7814 source blobs, 7814 scored, 87089 branch-only file versions, 17 s
- weftos-cogs: base `origin/main`, 5 branches, 380 source blobs, 154 scored, 85 branch-only file versions, 0 s
