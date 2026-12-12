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

The tables below are the scanner's raw output, unreviewed. Rows marked "covered" in the ranked table are sorted
after the uncovered ones.

### Ranked finds

| # | Score | Proposed cog | Job | Path | Branch | Effort | LOC | Covered by | Nearest library entry |
|---|---|---|---|---|---|---|---|---|---|
| 1 | 97 | `gcs-object-upload` | object-store uploader | `weftos/tools/weftos-seed-store/src/gcs.rs` | only on feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | M | 357 | none | segment-uploader (candidate) |
| 2 | 95 | `drive-object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/drive.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | M | 923 | none | segment-uploader (candidate) |
| 3 | 95 | `test-bucket-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/seed-drive-d1/src/test_bucket.rs` | only on w2/adr131-hardlink-fix, w2/adr131-license-prep, w2/adr131-local-pin +1 | S | 126 | none | bridge (exists) |
| 4 | 94 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/signal/channel.rs` | target-0.8.5 (+4 branch variants) | M | 957 | none | bridge (exists) |
| 5 | 94 | `timer` | timer / scheduler | `weftos/crates/clawft-services/src/cron_service/mod.rs` | target-0.8.5 | M | 330 | none | timer (candidate) |
| 6 | 94 | `rustfs-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/rustfs.rs` | target-0.8.5 (+349 branch variants) | M | 422 | none | segment-uploader (candidate) |
| 7 | 92 | `api-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/discord/api.rs` | target-0.8.5 (+6 branch variants) | M | 375 | none | bridge (exists) |
| 8 | 92 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/irc/channel.rs` | target-0.8.5 (+4 branch variants) | M | 962 | none | bridge (exists) |
| 9 | 92 | `chat-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/chat.rs` | target-0.8.5 (+13 branch variants) | S | 170 | none | catalog (exists) |
| 10 | 92 | `ws-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/ws.rs` | target-0.8.5 (+29 branch variants) | S | 202 | none | catalog (exists) |
| 11 | 92 | `s3-object-upload` | object-store uploader | `weftos/tools/weftos-seed-store/src/s3.rs` | only on feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | S | 227 | none | segment-uploader (candidate) |
| 12 | 92 | `link-serial-bridge` | serial / device bridge | `weftos/crates/weftos-ld6004-scope/src/link.rs` | only on wip/main-checkout-2026-10-28 | S | 290 | none | mcu-bridge (exists) |
| 13 | 91 | `mqtt-bridge` | MQTT bridge | `weftos/crates/weftos-venq-xensiv/src/mqtt.rs` | only on w2/venq-node, w2/venq-xensiv-cog | M | 329 | none | mqtt-bridge (candidate) |
| 14 | 90 | `mqtt-bridge` | MQTT bridge | `weftos/crates/weftos-venq-xensiv/src/main.rs` | only on w2/venq-node, w2/venq-xensiv-cog | S | 165 | none | mqtt-bridge (candidate) |
| 15 | 89 | `http-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/weft-licence/src/http.rs` | target-0.8.5 (+1 branch variants) | M | 345 | none | bridge (exists) |
| 16 | 88 | `doc-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/diff-gate-tokens/src/doc.rs` | target-0.8.5 | M | 430 | none | bridge (exists) |
| 17 | 88 | `coldjoin-object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/coldjoin.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1-cold, feat/adr131-d1-policy-a +12 | S | 278 | none | segment-uploader (candidate) |
| 18 | 87 | `backend-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/backend.rs` | target-0.8.5 (+31 branch variants) | M | 476 | none | segment-uploader (candidate) |
| 19 | 85 | `session-fan-in-out` | fan-in / fan-out router | `weftos/crates/clawft-service-terminal/src/session.rs` | target-0.8.5 (+3 branch variants) | M | 529 | none | fan-in (idea) |
| 20 | 85 | `kokoro-schema-adapter` | schema adapter / format converter | `weftos/crates/clawft-voice-tts/src/kokoro.rs` | target-0.8.5 (+207 branch variants) | M | 466 | none | gamepad-map (exists) |
| 21 | 85 | `link-recorder-replay` | recorder / replay | `weftos/crates/weftos-display-client/src/wire_leaf/link.rs` | target-0.8.5 (+1 branch variants) | S | 197 | none | signed-journal (candidate) |
| 22 | 85 | `backend-object-upload` | object-store uploader | `weftos/crates/weftos-release/src/backend.rs` | target-0.8.5 (+6 branch variants) | M | 532 | none | segment-uploader (candidate) |
| 23 | 85 | `audit-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/audit.rs` | target-0.8.5 (+335 branch variants) | M | 367 | none | segment-uploader (candidate) |
| 24 | 85 | `resolve-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/tools/diff-gate-tokens/src/resolve.rs` | target-0.8.5 (+5 branch variants) | M | 475 | none | bridge (exists) |
| 25 | 85 | `object-upload` | object-store uploader | `weftos/tools/seed-drive-d1/src/main.rs` | only on backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | S | 153 | none | segment-uploader (candidate) |
| 26 | 85 | `share-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/share.rs` | only on chore/scrub-client-name, docs/adr126-catchup-20261109, docs/adr126-catchup-20261110 +231 | M | 838 | none | segment-uploader (candidate) |
| 27 | 84 | `dag-dedup` | de-duplication by sequence or content hash | `weftos/crates/exo-dag/src/dag.rs` | target-0.8.5 (+1 branch variants) | S | 257 | none | dedup (idea) |
| 28 | 84 | `window-aggregate` | windowed aggregate / downsample | `weftos/crates/weftos-sensor-pipeline/src/lib.rs` | target-0.8.5 (+420 branch variants) | M | 883 | none | window-aggregate (candidate) |
| 29 | 83 | `mic-dsp-transform` | signal transform (FFT, filter bank) | `weftos/crates/clawft-substrate/src/mic.rs` | target-0.8.5 (+12 branch variants) | M | 469 | none | spectrum (exists) |
| 30 | 83 | `http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/weftos-cos/src/server.rs` | target-0.8.5 (+13 branch variants) | M | 372 | none | catalog (exists) |
| 31 | 83 | `wake-object-upload` | object-store uploader | `weftos/crates/weftos-store/src/wake.rs` | only on origin/w2/adr126-l1-follower-view, weftos/w2/adr126-l1-follower-view | S | 291 | none | segment-uploader (candidate) |
| 32 | 82 | `channel-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-channels/src/teams/channel.rs` | target-0.8.5 (+184 branch variants) | M | 793 | none | bridge (exists) |
| 33 | 82 | `health-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-mesh-service/src/health.rs` | target-0.8.5 (+472 branch variants) | S | 76 | none | bridge (exists) |
| 34 | 82 | `broadcaster-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/clawft-services/src/api/broadcaster.rs` | target-0.8.5 (+26 branch variants) | S | 202 | none | catalog (exists) |
| 35 | 82 | `orpheus-gateway-intake` | gateway: accept external clients and publish what they send | `weftos/crates/clawft-voice-tts/src/orpheus.rs` | target-0.8.5 (+17 branch variants) | M | 536 | none | bridge (exists) |
| 36 | 82 | `liveness-watchdog` | watchdog / heartbeat / staleness monitor | `weftos/crates/clawft-weave/src/liveness.rs` | target-0.8.5 (+406 branch variants) | M | 419 | none | heartbeat-watch (idea) |
| 37 | 82 | `agent-client-http-export` | HTTP / SSE / WebSocket exporter | `weftos/crates/weftos-cos-console/src/host/agent_client.rs` | target-0.8.5 (+2 branch variants) | S | 286 | none | catalog (exists) |
| 38 | 82 | `bridge-dedup` | de-duplication by sequence or content hash | `weftos/crates/weftos-cos/src/bridge.rs` | target-0.8.5 (+3 branch variants) | M | 845 | none | dedup (idea) |
| 39 | 82 | `glance-recorder-replay` | recorder / replay | `weftos/crates/weftos-cos/src/glance.rs` | target-0.8.5 (+12 branch variants) | M | 436 | none | signed-journal (candidate) |
| 40 | 80 | `dsp-transform` | signal transform (FFT, filter bank) | `weftos/crates/clawft-substrate/src/lib.rs` | target-0.8.5 (+494 branch variants) | S | 197 | none | spectrum (exists) |

### Branch-only finds

| Score | Proposed cog | Path | Branches | Covered by |
|---|---|---|---|---|
| 97 | `gcs-object-upload` | `weftos/tools/weftos-seed-store/src/gcs.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 95 | `drive-object-upload` | `weftos/tools/seed-drive-d1/src/drive.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 95 | `test-bucket-gateway-intake` | `weftos/tools/seed-drive-d1/src/test_bucket.rs` | w2/adr131-hardlink-fix, w2/adr131-license-prep, w2/adr131-local-pin +1 | none |
| 92 | `s3-object-upload` | `weftos/tools/weftos-seed-store/src/s3.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 92 | `link-serial-bridge` | `weftos/crates/weftos-ld6004-scope/src/link.rs` | wip/main-checkout-2026-10-28 | none |
| 91 | `mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/mqtt.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 90 | `mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/main.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 88 | `coldjoin-object-upload` | `weftos/tools/seed-drive-d1/src/coldjoin.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1-cold, feat/adr131-d1-policy-a +12 | none |
| 85 | `object-upload` | `weftos/tools/seed-drive-d1/src/main.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 85 | `share-object-upload` | `weftos/crates/weftos-store/src/share.rs` | chore/scrub-client-name, docs/adr126-catchup-20261109, docs/adr126-catchup-20261110 +231 | none |
| 83 | `wake-object-upload` | `weftos/crates/weftos-store/src/wake.rs` | origin/w2/adr126-l1-follower-view, weftos/w2/adr126-l1-follower-view | none |
| 79 | `link-gateway-intake` | `weftos/crates/weftos-router-leaf/src/link.rs` | w2/router-leaf | none |
| 78 | `ws-client-http-export` | `weftos/ui/src/lib/ws-client.ts` | development-0.7.0, origin/development-0.7.0, origin/feat/claude-code-plugin +10 | none |
| 76 | `overlay-rt-object-upload` | `weftos/tools/seed-drive-d1/src/overlay_rt.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `d1-run-gateway-intake` | `weftos/tools/seed-drive-d1/scripts/d1_run.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `wal-recorder-replay` | `weftos/tools/seed-drive-d1/src/wal.rs` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 75 | `gateway-intake` | `weftos/crates/weft-computer-hub/src/main.rs` | feat/weft-computer-hub | none |
| 73 | `bucket-kill4-gateway-intake` | `weftos/tools/seed-drive-d1/scripts/bucket_kill4.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 73 | `gcsflow-object-upload` | `weftos/tools/weftos-seed-store/src/gcsflow.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 72 | `gcs2s3-object-upload` | `weftos/tools/seed-drive-d1/scripts/gcs2s3.py` | backup/adr131-d1-policy-a-pre-rebase, feat/adr131-d1, feat/adr131-d1-cold +14 | none |
| 72 | `seed-import-object-upload` | `weftos/tools/weftos-seed-store/src/bin/seed-import.rs` | integration/post-085, rup8/importer | none |
| 72 | `cli-mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/cli.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 70 | `out-mqtt-bridge` | `weftos/crates/weftos-venq-xensiv/src/out.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 69 | `object-upload` | `weftos/tools/weftos-seed-store/src/client.rs` | feat/adr131-d1-policy-a, integration/post-085, rup7/gcs-base +10 | none |
| 69 | `hosted-realtime-http-export` | `weftos/crates/clawft-channels/src/voice/hosted_realtime.rs` | w2/vn-weftos-vendor-names | none |
| 64 | `axum-adapter-http-export` | `weftos/ui/src/lib/adapters/axum-adapter.ts` | development-0.7.0, docs/weft-175-imessage-drop, feat/weft-225-226-voice-security +26 | none |
| 64 | `mesh-dedup` | `weftos/crates/weftos-venq-xensiv/src/mesh.rs` | w2/venq-node, w2/venq-xensiv-cog | none |
| 63 | `voice-chat-http-export` | `weftos/ui/src/lib/voice-chat.ts` | development-0.7.0, docs/weft-175-imessage-drop, feat/weft-225-226-voice-security +23 | none |
| 63 | `daemon-watchdog` | `weftos/crates/clawft-weave/src/daemon.rs` | development-0.7.0, master, origin/development-0.7.0 +13 | none |
| 62 | `http-gateway-intake` | `weftos/crates/weftos-cog-host/src/http.rs` | 0.8-metaharness, origin/0.8-metaharness, origin/fix/windows-0.8.2 +26 | none |
| 62 | `claude-grok-watch-dedup` | `weftos/scripts/claude-grok-watch.mjs` | wip/main-checkout-2026-10-28 | none |
| 60 | `usekernelws-http-export` | `weftos/gui/src/hooks/useKernelWs.ts` | 0.8-metaharness, development-0.7.0, docs/weft-175-imessage-drop +41 | none |
| 59 | `mesh-gateway-intake` | `weftos/crates/weftos-cog-host/src/mesh.rs` | 0.8-metaharness, origin/0.8-metaharness, origin/fix/windows-0.8.2 +21 | none |
| 59 | `channel-schema-adapter` | `weftos/crates/clawft-channels/src/google_chat/channel.rs` | origin/feat/claude-code-plugin, origin/feat/mesh-chain-integration, origin/feature/lewm-worldmodel-rs-page +7 | none |
| 58 | `gateway-intake` | `weftos/crates/weftos-cog-host/src/main.rs` | 0.8-metaharness, origin/0.8-metaharness, origin/fix/windows-0.8.2 +26 | none |
| 54 | `causal-schema-adapter` | `weftos/crates/clawft-kernel/src/causal.rs` | origin/feature/weftos-kernel-sprint, weftos/feature/weftos-kernel-sprint | none |
| 52 | `protocol-gateway-intake` | `weftos/crates/clawft-weave/src/protocol.rs` | development-0.7.0, origin/development-0.7.0, origin/feature/weftos-kernel-sprint +2 | none |
| 50 | `introspect-serial-bridge` | `weftos/crates/weftos-cog-host/src/introspect.rs` | 0.8-metaharness, origin/0.8-metaharness, origin/fix/windows-0.8.2 +21 | none |
| 50 | `usb-serial-bridge` | `weftos/crates/weftos-cog-host/src/usb.rs` | 0.8-metaharness, origin/0.8-metaharness, origin/fix/windows-0.8.2 +26 | none |
| 50 | `dsp-transform` | `weftos/crates/clawft-substrate/src/goertzel/mod.rs` | feat/goertzel-eml | none |

### Finds by job

- gateway-intake: 52
- http-export: 34
- dedup: 27
- object-upload: 25
- schema-adapter: 25
- rate-limit: 24
- fan-in-out: 15
- collector-sink: 10
- dsp-transform: 9
- watchdog: 8
- ring-buffer: 7
- window-aggregate: 6
- serial-bridge: 5
- mqtt-bridge: 5
- recorder-replay: 5
- timer: 2
- store-sink: 2
- anomaly: 1

### Scan

- weftos: base `target-0.8.5`, 511 branches, 8375 source blobs, 8375 scored, 7593 branch-only file versions, 19 s
- weftos-cogs: base `origin/main`, 15 branches, 418 source blobs, 175 scored, 182 branch-only file versions, 0 s
