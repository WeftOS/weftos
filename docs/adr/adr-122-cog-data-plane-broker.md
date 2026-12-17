# ADR-122: Cog data plane: a broker in the node daemon

- **Status**: Accepted — implemented (2026-10-25: the owner asked to start B1, taking the recommended
  answer to each open question; see "Decisions on the open questions"). Card
  `venq-cog-broker-adr`; implementation on cards `venq-cogbus-b1` .. `b6`.
- **Updated**: 2026-12-17 (section 14: the broker reads this node's mesh id live at each subscribe, so an id that arrives after boot is checked, and the refusal names both meshes)
- **Updated**: 2026-12-14 (the 2026-12-01 hash-receipts amendment to section 5 is Accepted by the owner; it was Draft)
- **Updated**: 2026-12-11 (section 14 corrected after the fleet spike's cross-node relay findings: dialled seeds verified under enforce, credit-limited readings wait instead of dropping silently, subscribe-before-advert is held pending. See "Implementation status (2026-12-11)")
- **Updated**: 2026-12-04 (ADR audit: B1 to B6 and S1 have all landed, not only B1 and B4; gap 6 and the one-hour B2 soak remain. See "Implementation status (2026-12-04)")
- **Updated**: 2026-10-27 (section 14: the owner answered the five B6 questions, each cog declares its own mesh limits in `[mesh_limits]`, and open question 2 is approved); 2026-10-25 (B1 and B4 shipped; known gaps recorded with closing cards; section 12 adds service calls for the NPU service, card `d9272837`; gaps 2 and 3 closed in code, pending the owner-run host setup; B5 blob store, section 13; gaps 1, 4 and 5, sections 4b and 11)
- **Deciders**: owner
- **Builds on**: ADR-099 (governed placement, node facts), ADR-100 (cog workload kind),
  ADR-120 (exposures: announce, see, switch off, log), ADR-114 (`weftos://` names),
  ADR-117 (display bindings subscribe to mesh data), ADR-031 (JSON `KernelMessage` on the
  mesh; RVF deferred), ADR-111 (SenML sensor profile).
- **Plan**: [`docs/plans/ventuno-q-cog-plan.md`](../plans/ventuno-q-cog-plan.md) sections
  4.1–4.5 and owner decisions 1 and 2 (2026-10-25).
- **Prior decisions**: the decision-record store could not be consulted when this was
  written (2026-10-25, Ruflo unavailable), so earlier recorded decisions on this topic are
  unknown here. The ADRs above were read instead.

## Context

A cog has one way to hand data to anything else: `POST /api/v1/store/ingest` to the ingest
bridge (`crates/clawft-weave/src/cog_ingest_serve.rs`) with an 8-float vector. The bridge
rate-limits and forwards to the project store as a signed `MeshIpcEnvelope`
(`crates/clawft-kernel/src/mesh_ipc.rs`). That is enough for a radar summary and nothing
else:

- no cog can subscribe to another cog's output, so every consumer re-opens the device
  (the ESP32 UDP :5006 contention is the known case);
- camera frames, PCM audio, CAN traffic and SDR IQ samples have no path at all;
- the bridge binds `127.0.0.1:80`, one daemon per host wins, and an unprivileged daemon
  cannot bind it (the Ventuno's `board-telemetry` cog gets "connection refused" today);
- nothing records who reads what.

P1 (f854f9611) already gives cogs a declaration: `[[outputs]]` and `[[inputs]]` in
`cog.toml` with a topic kind, a registered schema id (`contracts/cogs/`), a class
(`reading`, `stream`, `blob`) and a reader policy. This ADR decides what carries those
declarations at run time.

## Decision

### 1. The broker is a service of the node daemon

`weaver` runs the broker, called `cogbus`, on every node that hosts cogs. It is not a cog
and not a separate system service. The daemon already holds the node key, the mesh
connection, governance and the workload registry, so the broker reuses them instead of
building a second network stack and a second permission model (owner decision 1).

### 2. Names

A live topic is `<kind>/<source_id>`, for example `audio.pcm/venq-mic-0`. `kind` is the
declared topic kind; `source_id` is the installed sensor or source, stable if the part moves
to another node (`docs/architecture/sensor-node.md`). Outside the node the same topic is

```text
weftos://<mesh>/sensors/<source_id>/topics/<kind>
```

which adds a `topics/<kind>` sub-path to ADR-114's `sensors` kind (today "none"). Sources
that are not sensors (an NPU service, an assistant) use `services/<name>/topics/<kind>`.
ADR-114 is Proposed, so the sub-paths are added there when this is accepted.

### 3. Three classes, three carriers

| Class | Carrier on the node | Limit |
|---|---|---|
| `reading` | a message through the broker socket | 64 KiB per message; larger is a blob |
| `stream` | a shared-memory ring per topic: one writer, many readers, each reader with its own cursor | ring size declared per output (default 4 MiB) |
| `blob` | written once to the node's content store, addressed by BLAKE3; messages carry the hash, size, media type and TTL | per-node quota (default 2 GiB), TTL-evicted |

Every message and ring record carries `source_id`, `node_id`, `t_ns` (the producer's capture
clock) and `seq`; the broker adds its own receive time beside `t_ns`, never instead of it.
A gap in `seq` is how a reader sees a drop.

### 4. Control socket and identity

The broker listens on a Unix socket in the daemon's runtime dir (`<runtime>/cogbus.sock`,
mode 0660, owned by the daemon user and a `cogbus` group). The workload runtime starts each
cog with two environment variables, `WEFTOS_COGBUS` (the socket path) and
`WEFTOS_COGBUS_TOKEN` (a per-instance token), the same way it hands out
`COGNITUM_COG_TOKEN` today. The token names the cog instance and its manifest; the broker
also checks `SO_PEERCRED` against the uid the runtime started it as. A cog can only declare,
publish and subscribe as itself. How the uid and the group are real is §4a.

Frames on the socket are length-prefixed JSON, matching the mesh's JSON `KernelMessage`
(ADR-031). A stream ring is handed to the writer and to each reader as a `memfd` passed over
the socket (`SCM_RIGHTS`), so no stream byte goes through the socket.

### 4a. Per-cog uid and the `cogbus` group (gaps 2 and 3)

A user daemon cannot switch uids; the machine service (root, or holding `CAP_SETUID` and
`CAP_SETGID`) can. The runtime therefore has two modes, decided at each placement and shown
in `weaver cogbus list`, never implied.

| | `per-cog-uid` | `shared-uid` |
|---|---|---|
| when | the daemon can switch uids, `cogbus-isolation.json` has a `uid_range`, and the group exists | anything else: a user daemon, no range, no group, range exhausted |
| the cog runs as | the lowest free uid of the range, gid `cogbus`, supplementary groups exactly `[cogbus]` (the daemon's are dropped) | the daemon's uid, as before |
| broker check | the instance is registered with that uid; any other peer uid is refused `uid_mismatch` and logged by the activity log (`record_refusal`), with the instance named | the peer must be a process of the daemon's user |
| `require_cog_uid` | n/a | refuses a placement whose cog declares `[[outputs]]` or `[[inputs]]` (`admission`: "require_cog_uid is on and this cog would share a uid"). Cogs that do not use the bus are not refused. Default off |

- **Allocation.** `attach` takes a uid from the pool; `register` binds it to the instance. A
  placement that fails between the two gives it back at once (the pending guard drops it). A
  stop keeps it, because the instance's data directory is owned by that uid and a restart
  must not meet another cog there. Unload, teardown and revocation free it. The pool is in
  memory: a daemon restart forgets instances, and so their uids.
- **Spawn.** The identity travels in `HostContract.run_as` to the native adapter, which
  stages the data directory as that uid and launches with `setgroups`, `setgid`, `setuid`
  in that order (`Supervised::spawn`, uid 0 still refused). An adapter-level `run_as` stays
  the fallback.
- **Socket.** Created `0660`, never wider. If the `cogbus` group exists the daemon gives
  the socket to it (`chown :cogbus`); with the machine service that is `root:cogbus 0660`.
  If the group is absent or the daemon may not assign it, the group stays the daemon's own and
  the report says why (`socket_note`). The socket's directory and its parents must be `o+x`
  for the cog uids to reach it; `scripts/cogbus-uid-setup.sh status` reports any that are not.
- **Host setup is owner-run.** Creating the group, reserving a uid range and writing
  `cogbus-isolation.json` are `scripts/cogbus-uid-setup.sh apply|undo|status`: a dry run
  unless `--yes`, a manifest of exactly what it created, and an undo that removes only that.
  The daemon never edits the host.

```json
{ "require_cog_uid": false, "uid_range": [60000, 60999], "group": "cogbus" }
```

`cogbus-isolation.json` lives in the runtime dir, owner-only like `cogbus-policy.json`; a
file that does not parse or is group- or world-writable is ignored with a warning and cogs
run shared.

### 4b. One owner per device (P3)

Updated: 2026-10-26 (card `41b3f9b6`, Ventuno cogs P3).

Plan 4.1 says exactly one cog opens a device. A device-owner cog declares what it owns in
`cog.toml`, and the node's **device ledger** (`clawft-kernel` `workload_ctl/device_owner.rs`)
records the owner of each device and refuses anyone else.

```toml
[[devices]]
path = "/dev/video*"            # a node under /dev; * and ? only in the last component
[[devices]]
usb = "1bcf:0b15"               # a USB vid:pid, resolved to its nodes at placement (sysfs)
[[devices]]
socket = "/run/arduino-router.sock"
access = "ro"                   # rw (default) or ro
[[devices]]
netdev = "can*"                 # a network interface (SocketCAN) by name or glob
```

Exactly one of `path`, `usb`, `socket`, `netdev` per table, at most 8 tables, validated at `CogSpec::parse`.

- **Claims.** At place, before anything is loaded, the host admits the cog's `[[devices]]`. A
  claim that overlaps another instance's is refused (`admission`: "<device> is owned by <cog>
  (<instance>); one owner per device"). Overlap is exact: two globs overlap if some path
  matches both (`/dev/snd/pcmC*D*c` and `/dev/snd/pcmC*D*p` do not), a `usb` claim overlaps
  the nodes it resolves to, and a claim in flight (not yet bound to an instance) blocks a
  concurrent one. Unload, teardown, revocation and a failed placement release the claim.
- **Interfaces.** A `netdev` claim lives in its own namespace (`net:<glob>`), so `can*` never
  overlaps a path, and it resolves against `/sys/class/net`. The owner is handed the interface
  names without a leading slash (`can0:can1:can2`). Interfaces have no file owner to change, so
  the privileged chown plan skips them, and the argument check (which looks for absolute paths)
  does not apply to them. Updated 2026-10-26 for the `can-fd` cog.
- **What may be owned (review fixes, 2026-10-26).** A `path` is a character device under
  `/dev` and a `socket` a Unix socket under `/run/` or `/var/run/`; a wildcard needs three literal
  characters in its last component. At parse, a selector that can name raw memory or ports,
  a disk or block device, a terminal or console, a loop or device-mapper node, the watchdog or a
  container-runtime, systemd or D-Bus socket is refused. At admission the ledger resolves each
  selector with `realpath` and looks at what the node is: the wrong kind (a socket selector that
  is a symlink to `/etc/passwd`, a regular file) or a sensitive device by major:minor is refused,
  whatever its name. The grant opens the node `O_PATH|O_NOFOLLOW`, checks it is still the node
  that was planned (kind and identity), and changes it through `/proc/self/fd`, so a symlink
  swapped in afterwards is refused, not followed.
- **Aliases.** A claim is the real path plus, for a device, its major:minor. A
  `/dev/v4l/by-id/...` link, a second node with the same major:minor and the node itself are one
  device and clash both ways, and an argument is compared the same way: after `=`, after a
  short flag (`-d/dev/video0`), inside `a:/dev/video0` or a comma list, or as a symlink to it.
  The owner's claim is resolved again when it starts (`refresh`): a replugged USB device or a
  glob that now matches more is refused if the nodes belong to another owner, and any new node
  is granted.
- **Hand-out.** The owner's `WEFTOS_DEVICES` (`:`-separated absolute paths: the literal paths
  it declared and the nodes its globs and `usb` ids resolved to) comes only from its
  reservation (`HostContract::with_devices`), so no other contract carries a device path. A
  place whose arguments name a path owned by another instance (`--device /dev/video0`,
  `--src=/dev/video1`) is refused: "only its owner may open it". A cog that owns nothing and
  names nothing gets nothing.
- **Isolation, shown never implied.** Each claim has `device_isolation`:
  - `enforced`: the cog has its own uid (per-cog-uid, 4a). The ledger plans a `chown` of each
    owned node to that uid, keeping the node's group, mode `0600` (`0400` for `access = "ro"`),
    and records the node's original owner, group and mode. `GrantPlan` is data; the
    `DeviceApplier` the daemon wires (`SystemApplier`, libc `chown`/`chmod`) runs it before the
    cog starts, and the restore plan runs at unload. A node that does not exist yet is skipped,
    not guessed. A failed grant refuses the placement.
  - `advisory`: a claim on a network interface is always advisory (an interface has no owner to
    change; the report says so in `isolation_note`), and so is a claim whose nodes could not
    all be handed to the owner. Otherwise it is every cog sharing the daemon's uid (a user daemon, as on the Ventuno today).
    File permissions cannot tell cogs apart, so the claim table and the two refusals above are
    the whole guard: a cog that opens a node it never declared, or names an ALSA device such
    as `plughw:1,0` rather than a path, is not stopped. `cogbus.list` shows `device_isolation`
    per owner under `devices`, and the instance `status` rows carry `devices` and
    `device_isolation`.
- **Owner decision (2026-10-26): shared uid for now.** The allowlist is implemented and tested
  at the WeftOS level; file-permission enforcement arrives with the machine service's per-cog
  uids (4a), and the chown plan is unit-tested as data like the uid lane was.
- **Limits.** The ledger is per node and in memory; a daemon restart forgets instances, so a
  reconciled instance claims again at its next place. Containers and VMs (gap 1) get no
  device ledger path: their device passthrough is the container adapter's own.

### 4c. Containers and VMs (gap 1)

The socket is a host file, so who can reach it depends on the route:

| Route | Reaches the broker | How |
|---|---|---|
| `native` | yes | the socket path in `WEFTOS_COGBUS` (section 4a) |
| `container` on a Linux host with Docker or Podman | yes | the socket is bind-mounted at `/run/weftos/cogbus.sock` (`--mount type=bind,...`) and `WEFTOS_COGBUS` names that path; the host path is never in the cog's environment |
| `container` on macOS or Windows (the engine is a VM), Apple `container` (a VM per container) | no | declared unsupported: a host unix socket cannot cross the VM; such cogs keep the ingest HTTP path. `weaver cogbus list` shows `routes.container: unsupported: <reason>` |
| VMs and devices (`seed`, any VM route) | no | declared unsupported: the socket is a host file. A relay would be a second authenticated listener with its own token and rate rules; it is not built, and gap 1 does not need it |

For a container the broker still checks the peer uid, so the uid is recorded per route:

- The container runs as `uid:gid`, set at run time (`--user`), so one image serves every
  instance of a cog. A relay image (the ingest relay is the entrypoint and drops privileges
  itself) takes the same values in its baked `--uid/--gid`, and the identity is part of its
  image tag.
- **gid** is the socket's group (`cogbus` when it was applied, else the daemon's), so the
  container can open the 0660 socket and nothing more.
- **uid**: a daemon that can switch uids and has a `uid_range` allocates one per container
  cog, exactly as for native cogs (`per-cog-uid`; rootful engines honour `--user`). Otherwise
  every container cog shares `container_uid` (default 65534, the image's `nobody`), marked
  `shared-uid`, and `require_cog_uid` refuses it like any shared uid. `container_uid` is a key
  of `cogbus-isolation.json`: set it to the uid the engine really presents when it remaps
  users (rootless Podman or Docker, user-namespace remap), or the broker will refuse the cog
  `uid_mismatch`.

### 5. What a cog may do

- **Publish** only topics in its `[[outputs]]`, with the declared schema and class. The
  broker validates schema ids, not every payload; the producer owns payload validity, and
  the schema's golden vectors are how that is tested.
- **Subscribe** only to topics matching its `[[inputs]]` kind and schema.
- **Cross-project** subscriptions need an explicit grant; the default is the cog's own
  project.
- Every declare, subscribe, refusal and unsubscribe is a governance decision
  (`cogbus.publish` / `cogbus.subscribe` as `GovernanceRequest` actions,
  `crates/clawft-kernel/src/governance.rs`) and lands in the node's activity log (ADR-120
  §5). Individual messages are not chain events.
- *Accepted amendment 2026-12-01 (below, "Amendment (2026-12-01, Accepted 2026-12-14): hash receipts of
  chosen readings on the chain"): a node may opt in to chaining a hash receipt of each
  reading of a configured `(kind, schema)`. Bodies are still never chain events.*

### 6. Reader policies

| Policy | Behaviour |
|---|---|
| `drop-oldest` (default) | the reader's cursor skips forward; the writer never waits |
| `sample` | the reader gets the newest record when it asks; nothing queues |
| `block` | the writer waits for the slowest `block` reader, up to a deadline (default 50 ms); past it that reader becomes `drop-oldest`, the switch is logged and the reader is told |

No reader can stall a writer indefinitely. `block` exists for local pipelines that must not
lose data (a recorder) and is refused across nodes.

### 7. Raw data stays where it is made

Raw frames (`video.frame-ref.v1` blobs) and IQ streams (`iq.cs16.v1`) are served to
consumers on the same node. A cross-node subscription to them is refused unless the
subscription asks for raw data and the exposure allows it (owner decision 2). What leaves a
node by default is derived readings: detections, transcripts, spectrum summaries, SenML.

### 8. Across the mesh

A topic is offered to other nodes only as an ADR-120 exposure of kind `topic`, with an
`audience` (default `local`) and limits (rate, bandwidth). Nothing is exposed by default.

- A remote subscriber's broker sends the subscribe to the source node's broker as a
  `MeshIpcEnvelope`, and the source broker runs the same governance check against the
  exposure and the peer's grant.
- Readings travel as one mesh message each.
- Streams travel in chunks with credit-based flow control: the receiver grants credits,
  and the sender stops when they run out. A slow link drops by the subscriber's policy
  at the source; it does not queue without bound.
- Blobs travel only when fetched by hash.
- ADR-117 display bindings (`bind ... ← weftos://<mesh>/sensors/<id>`) resolve through
  this path; the leaf is a remote subscriber.

### 9. The ingest bridge becomes a consumer

The bridge's HTTP contract (`POST /api/v1/store/ingest` with `COGNITUM_COG_TOKEN`) keeps
working for released cogs, but as a compatibility listener inside the broker: each post is
published as a reading on `store.vector/<cog_id>`, and a built-in store sink subscribes to
`store.vector/*` and forwards to the project store as today. The port-80 bind becomes
optional (`bridge.bind`), and new cogs never need it. The bridge cog's signed cross-node
`POST /ingest` stays until mesh topics (§8) replace it.

B4 as built (2026-10-25, `crates/clawft-weave/src/cogbus_ingest.rs`): the topic is
`store.vector/<instance_id>` rather than `<cog_id>`, because the store keys vectors by
instance and two placements of one cog in two projects on one node would otherwise contend
for one topic (an instance id that is not a valid source id becomes `i-<16 hex>` of its
BLAKE3). The schema is `store.vector.v1`. The bridge publishes as the broker-internal writer
`@ingest-bridge` and waits for the store sink's answer, so the HTTP reply still carries the
store's counts. `bridge.bind` may be `"off"`, and `bridge.fallback_bind` names a loopback
listener used when the primary bind fails.

### 10. What can be seen

- `weaver cogbus list` shows topics, schema, class, writer, readers, rates and drop counts.
- The node's dashboard report gains a topics section beside exposures (ADR-120 §6).
- Placement admits a consumer only where its declared input topics are reachable: published
  on that node, or exposed to it within its bandwidth.

### 11. Failure

- A broker restart (daemon restart) drops connections; cogs reconnect with the same token
  and redeclare. Rings are recreated; readers resume at the writer's head and see the `seq`
  gap.
- A writer that dies leaves its ring readable until a new writer for the same topic
  declares.
- A cog that publishes undeclared topics or exceeds its declared rate is refused and
  logged; repeated refusals stop the cog through the workload runtime (below).
- **Idle connections and caps.** After `hello`, a connection that sends no frame for 60 s
  (`idle_ping_ms`) is sent `{"type":"ping"}`; any frame, or `{"op":"pong"}`, counts as
  life, and 15 s (`pong_timeout_ms`) of silence after the ping closes it with `timeout`
  ("idle") and a refusal-log entry. The client library answers pings itself, so a subscriber
  or provider with nothing to say stays connected; a client that does not know `ping` is
  closed after about 75 s of silence. One connection holds at most 64 subscriptions (readings
  and streams together, `busy` past that) and one instance at most 8 connections (`busy` at
  `hello`, counted as a refusal of that instance). Revoking an instance forgets its
  connection count; a closed connection frees its slot. All four are `BrokerConfig` fields.
  The slot belongs to the `Session` and is released when it is dropped, on any path (a hello
  reply that fails to send, a cancelled task), so a cog that vanishes mid-hello cannot lock its
  instance out. Readings and stream readers count against the same 64.
- **Before hello.** The accept loop bounds a connection before reading from it: at most 8
  unauthenticated connections per peer uid, 64 on the node, and 512 connections in all
  (descriptor protection); one over its cap is closed at once. A connection that has not said
  hello within 5 s (`hello_timeout_ms`) is closed. One cog flooding the socket therefore
  cannot keep another uid from saying hello, though cogs that share a uid (a user daemon, or
  `container_uid`) share its 8.
- **Publish budgets (gap 5).** A cog's declared `[[outputs]].rate` is a per-topic budget when
  it names a message rate: `<n> Hz`, `<n>/s`, `<n>/min`, `<n> msg/s`, `every <n> <ms|s|min|h>`,
  or a sample `Hz` with `<m> ms chunks` (one message per `m` ms); `every <n> s per <x>` is not
  metered (the count of `<x>` is unknown). Anything else (`on change`, samples with no chunk
  size) has no budget; the manifest check, governance and the refusal stop still apply.
  The budget is a token bucket per (instance, topic): twice the declared rate sustained, a
  burst of at least 8, so a cog that follows its manifest never meets it. A publish over it
  is refused `rate_limited` and dropped; it is an ordinary refusal (logged once per 10 s with
  the count folded in) and counts toward the repeated-refusal stop. Stream rings are shared
  memory and not metered here. Internal publishers (the ingest bridge) have their own limiter.
- **Stopping the cog.** When an instance is refused 20 times in 60 s the broker revokes it
  on the bus (connections closed, token refused) and then asks governance whether the
  workload may be stopped: `cogbus.stop` through the same single attributed `GovernanceRequest`
  site (agent = the instance, `tool` = `-`), with the kernel rules and `cogbus-policy.json`
  deny entries applying like any action (an unreadable policy file does not block it: a stop
  makes the node safer). If permitted, the daemon calls the workload host
  (`WorkloadHostService::stop_for_bus`): the host's own gated `workload.stop` (teardown
  check), chained with `cause {source: cogbus, reason}`, plus a chained `workload.lifecycle`
  event (`phase: cogbus`). The instance stays stopped: no lease restart, no supervisor
  restart; an operator `start` registers it on the bus again. If governance denies, the
  denial is in the activity log (`cogbus.stop` refused `denied`) and the cog keeps running
  without the bus.

### 12. Service calls

Some hardware is called, not streamed (plan 4.5: the NPU). The broker carries one
request/reply primitive, with the same checks as a reading and nothing else added. Serve,
call and reply are requests on a session that `hello` authenticated, so the peer-uid check of
§4a applies to them exactly as to a publish; a connection refused for its uid is closed
before any `serve` or `call` is read.

- **Name.** A service is a topic whose kind starts with `svc.`: `svc.infer/<node>`. Over
  the mesh it is `weftos://<mesh>/services/<name>/topics/<kind>` (section 2).
- **Declaration.** The provider lists the kind in `[[outputs]]` (class `reading`), each
  caller in `[[inputs]]`, both with the same registered schema (`infer.v1` for the NPU
  service). Placement, the manifest check and the project rule therefore already apply.
  `publish` and `subscribe` on a `svc.*` kind are refused (`unsupported`).
- **Wire.** `serve {topic_kind, source_id, schema}` makes the connection the provider of
  the topic (one instance per topic; a second is `writer_conflict`; the same instance
  reconnecting replaces its own connection). `call {topic, schema, body, timeout_ms}` is
  routed to it as a pushed `{"type":"call", call, from, timeout_ms, body, ...}` frame;
  `reply {call, body | error}` answers it. The caller's `call` request gets its answer
  (`result.body`) only then, so the client's request id is the call id on the caller's
  side and the broker-assigned `call` is the one on the provider's side.
- **Deadlines.** Every call has a deadline (`timeout_ms`, default 30 s, at most 10 min;
  queueing in the provider counts). At the deadline the broker answers the caller
  `timeout` and forgets the call; a later `reply` is refused (`bad_request`). The provider
  sees the remaining time in `timeout_ms` and should drop what it has not started.
  The server sweeps deadlines every 50 ms.
- **Failure.** A provider connection that closes, or an instance that is revoked, fails
  its pending calls with `unavailable`; a call to a topic nobody serves is `unavailable`
  at once. A provider `error` reaches the caller as `service_error` with the provider's
  message. A body over 64 KiB, either way, is `too_large`; larger input or output is a blob handle (§13).
- **Limits.** 16 calls pending per caller instance and 64 per service (`busy`), so one
  caller cannot fill the provider's queue. The provider's own queue and priorities are its
  business; the call body carries them (`infer.v1` has `priority`).
- **Governance.** `serve` asks `cogbus.serve` once; every `call` asks `cogbus.call` with
  the topic as `tool`, through the same single attributed `GovernanceRequest` site as the
  other actions (section 5). Refusals count toward the repeated-refusal stop; replies do
  not ask governance, since the call they answer was permitted. `cogbus-policy.json`
  deny rules and cross-project grants name the two actions like the others.
- **Not carried.** Streaming replies (a long generation) and cancellation. A reply is
  one body; the caller picks a `max_tokens` that fits. A blob handle in the reply (§13) carries a large result.

### 13. Blobs (B5)

*(Service use, 2026-10-26: `infer.v1` takes an image as a handle, `image_blob`, beside the
small inline `image_b64`. The NPU service reads it with `blob_get` when the call runs, so a
queue holds handles. A caller that is a camera cog or `vision-detect` puts the frame with
`put_blob`, then calls with the handle.)*

A payload over the 64 KiB body limit is a blob: bytes in the node's content store, addressed
by BLAKE3, and a `blob.v1` handle (`hash`, `size`, `media_type`, `expires_ms`) in the message.

- **Store.** `<runtime dir>/cogbus-blobs/<hash>.blob` plus `<hash>.meta`; a restarted daemon
  finds what is still alive and drops the rest. Node quota 2 GiB (decision 4), 512 MiB per
  instance, 256 MiB per blob. Room is made only by dropping expired blobs: a live blob is never
  evicted for a newer one, so a handle that was handed out stays good until its TTL. Declared
  upload sizes are reserved when the upload begins, so concurrent uploads cannot overshoot.
- **TTL.** Default 10 min, at most 24 h. Every read drops an expired blob and a 30 s sweep
  drops the rest. Putting bytes already stored extends the expiry and never shortens it.
- **Wire.** Frames stay 64 KiB, so bytes move in slices: `blob_begin {media_type, size,
  ttl_ms}` returns an `upload` id, `blob_chunk {upload, offset, data (base64, at most 32
  KiB), last}` is strictly sequential and the last one returns the handle, `blob_get {hash,
  offset, len}` returns a slice and `eof`. Four uploads per instance may be open; an upload
  idle for 60 s is dropped. The client library has `put_blob` and `get_blob`.
- **Checks.** The same as every other op, on the hello-authenticated session (token, peer
  uid, section 4a). Put needs an `[[outputs]]` entry of class `blob` or schema `blob.v1` in the
  manifest, and asks governance once per upload (`cogbus.blob.put`, topic `blob/<media type>`).
  Get asks governance on its first slice (`cogbus.blob.get`, topic `blob/<hash>`). A blob is
  readable by its owner, by instances of the owner's project (the node bucket for a
  project-less owner), and by instances it was handed to. A handle is handed on by travelling:
  in a service call (to the provider), in a reply (to the caller) or in a published reading
  (to the subscribers that reading reaches, which already passed the project and grant rules).
  Only the owner's or a holder's handles pass; a service cannot hand on a handle it never held.
  Refusals count toward the repeated-refusal stop like the others.
- **Replies.** A reply body is still at most 64 KiB; a reply that carries a handle is small
  and the caller fetches the result. This is how `image.sd15` results and camera frames reach
  their readers, and a caller can pass a large input the same way (a handle in the call).
- **Review fixes** (`docs/reviews/overnight-2026-10-26.md`). The store also holds at most 1 GiB per
  project (the node bucket counts as one), so several instances cannot fill the node together.
  Re-putting bytes that are already stored adds the putter as a reader but only the owner or a
  holder moves the expiry, and an expired blob is replaced, not revived with its old readers. An
  empty non-final chunk is refused so it cannot keep an upload alive. The store directory is
  made `0700` even if it already existed. Ownership is the pair (project, instance), not the
  instance id: the same id re-placed under another project is a different principal and cannot
  read, extend or inherit the old one's blobs or handed-on handles. Native instance ids now also
  hash the owner (project and requesting controller, venq-p4 `a8ab9ad35`), so the separation
  holds twice. The container adapter calls the same `instance_id` with the owner key (checked in the review, `wt/urth-r1r2` `5e0550778`), and its `/data` is a tmpfs, so there is no host data directory to inherit.
- **Not carried.** Mesh-wide handles (B6: a handle resolves on the node that stores it), blob
  streaming without the 32 KiB slices, and a per-project quota.

### 14. Mesh topics as exposures (B6): plan

**Status: B6a built (exposure kind, registry, CLI; no wire). The owner answered the five
questions on 2026-10-27 (see "Owner decisions" at the end); B6b to B6e are built on them.** It
builds on sections 3 and 8, ADR-120 (exposures, local-wins, activity log) and the precedent of
ADR-101's inference proxy (dedicated mesh frame types, a role exposure, peer admission).

**What is exposed.** One exposure per topic: id `topic.<kind>/<source_id>`, new
`ExposureKind::Topic`, `resource` `cog:<cog id>`, `api` `cogbus.v1`. The broker registers it
when a writer first publishes the topic (or opens its ring), with audience `local` and state
`on`, so nothing is served until an operator runs `weaver expose on topic.<k>/<s> --audience
paired|nodes:<a,b>|project:<id>`. `limits.rate_per_min` and `max_request_bytes` become the
per-subscriber message and byte budget. `weaver expose off` withdraws it at once and ends every
remote subscription with `refused` (local wins, ADR-120 section 4). A topic with no exposure is
never served; the check is `ExposureRegistry::check_serve` on both the advert and the serve path.

**Wire.** Two new frame types in `mesh_framing`, in the shape of `InferRequest` and
`InferResponse`:

| Frame | Direction | Carries |
|---|---|---|
| `TopicRequest` 0x12 | subscriber node to source node | JSON head `{op: subscribe, topic, schema, policy, raw, credit}`, `credit {sub, n}`, `unsubscribe {sub}`, `fetch {hash}` |
| `TopicData` 0x13 | source to subscriber | `reading {sub, seq, t_ns, body}` as JSON; `chunk {sub, seq, bytes}` binary for streams and blobs; `end {sub}`; `error {sub, code, message}` |

Both are served only to admitted, verified peers (the same peer admission as the inference
proxy and `project.fetch`). Nothing is encoded in a `KernelMessage`, so a stream chunk is raw
bytes, not base64 in JSON.

**Source side.** A `MeshTopicHub` in the daemon turns each admitted subscribe into a
broker-internal reader and enforces, in order: the peer is admitted; the exposure exists, is on
and covers the peer (`check_serve`); governance, as `cogbus.mesh.subscribe` through the same
single attributed `GovernanceRequest` site with the peer node as the agent (`mesh:<node id>`),
so kernel rules and `cogbus-policy.json` deny entries apply; then the raw rule below. Every
request is an exposure activity record (caller node, exposure id, bytes, outcome), chained on
refusal like any exposure. The reader's policy (`sample`, `drop-oldest`, `block` falling back as
in section 6) is applied at the source; the hub never queues without bound.

**Credits.** The subscriber grants credit and the source sends only against it: messages for a
reading, bytes for a stream or blob. At zero the source sends nothing more: credit-limited readings
wait in the reader's queue (length `MeshConfig.queue_len`, default 256) until credit returns. A
reading is dropped only by that queue's own drop-oldest policy when a burst outruns it, by the
cog's rate limit, or when the link refuses the frame. Every such drop is counted in the topic's
`cogbus list` DROPS on the source node, and the subscriber sees it as a `seq` gap. Unpaced bursts
longer than the queue are shed and counted, not delivered whole. Credit not renewed for 30 s ends the
subscription, and a link that goes down ends all of a peer's subscriptions; the subscriber
broker resubscribes with backoff. A source node never holds more than a configured number of
remote subscriptions per peer (default 16).

**The raw rule.** Raw frames never cross by accident. A topic is raw when its class is
`stream` or `blob`, or its schema is `iq.cs16.v1`, `pcm.s16le.v1` or `video.frame-ref.v1`. A
raw subscribe is served only if all three hold: the exposure's audience is not `local`; the
operator set `raw` on it (`weaver expose on ... --raw`, audited); and the subscribe itself says
`raw: true`, so a consumer that wanted a derived reading cannot be handed the microphone by
mistake. A raw subscribe without them is refused `raw_not_exposed` and logged at the source.
Blobs travel only by hash (`fetch {hash}` to the node whose store holds it; a handle names its
node), and the reader's access follows the exposure, not the project rule.

**As built (B6a).** `ExposureKind::Topic` (`topic`, kebab) is in the kernel registry. The broker
announces a topic to its sink at the first reading and at each stream open
(`BusSink::topic_opened`, no broker lock held, nothing for refused publishes or internal
publishers); the daemon's sink registers `topic.<kind>/<source_id>` with resource
`cog:<cog id>`, api `cogbus.v1`, audience `local`, state `on`, not announced. Registering is
idempotent and an operator's persisted decision (state, audience) wins, so `weaver expose`
list, `on --audience`, `off` and `pause` already work on topics, and a restart keeps them;
`check_serve` refuses a `local` topic, so nothing is served. There is no `--raw` flag and no
wire yet: both wait on decisions 2 and 4.

**As built (B6b to B6e; 2026-10-27).** `weftos-cogbus` `mesh` holds one `MeshTopicHub` per
node, with no network of its own; `clawft-weave` `cogbus_mesh` gives it the kernel's mesh.

- *Frames.* `FrameType::TopicRequest` 0x12 and `TopicData` 0x13 go raw on the peer connection
  (`[len][type][ver][head_len][head JSON][tail]`, `mesh::wire`), sent with
  `MeshRuntime::try_send_frame` (never waits; a full link drops the frame and the hub counts it)
  and received through `MeshRuntime::set_frame_sink`, which drops a frame from a peer whose node
  id admission did not verify before any sink sees it. The hub then ignores, without a reply, a
  peer whose grant does not qualify (an enforced-admission full node, as for inference).
- *Source.* A subscribe is refused (an `error` frame, an exposure activity record, and a
  `cogbus.mesh.subscribe` refusal in the cogbus activity log that never counts toward a cog's
  repeated-refusal stop) unless, in order: a cog on this node writes the topic (proxy topics are
  never served onward); its writer's manifest declared `[mesh_limits]` (`Broker::set_mesh_limits`
  at register; a released cog without the table runs with the starting values,
  `set_default_mesh_limits`, and is never served); the schema matches; `TopicExposures::serve` says the exposure covers
  the peer; governance allows `cogbus.mesh.subscribe` for `mesh:<node id>`; the policy is not
  `block`; and the raw rule holds. Readings leave only against credit and the cog's
  `readings_per_min`; past either they are dropped and counted, and the reading that does go
  carries the source `seq`, so the gap is visible. Every pump re-checks the exposure and the raw
  rule, so `off`, a narrowed audience or a cleared `--raw` ends the subscription (`weaver expose
  off` also ends it at once); credit not renewed within `credit_timeout_s` ends it.
- *Daemon exposures.* `paired` covers a peer that is a placement target at tier `paired` or
  `pinned`; `nodes:` covers the named ids; `project:<id>` needs a paired peer too, because a
  peer's project membership is not known on this node (decision taken here; it is never wider
  than `paired`). A topic exposure is announced exactly while it is on for a remote audience.
  `weaver expose on <topic> --raw` is refused unless the audience is `nodes:`; `on` without it
  clears raw.
- *Subscriber.* `Broker::subscribe_with(.., raw)` (and `Client::subscribe_with`, the `raw` field
  of `subscribe`) takes a `weftos://<mesh>/sensors|services/<source_id>/topics/<kind>` name. When no
  node offers the topic yet (adverts every 10 s, TTL 30 s), the subscribe is accepted and held
  pending by the broker: the subscriber gets its sub id and queue at once, and the broker binds it
  when an advert offers the topic. Checks that need no offer (name, mesh, declared input, schema,
  governance) still refuse at once. The wait ends when the subscriber unsubscribes or disconnects,
  the instance is revoked, or `[mesh] pending_wait` (default 600 s) passes, when the broker sends
  an `unavailable` error event. A bind that a check refuses (for example `cross_project`) stays
  pending with the reason until the wait ends. At most 1024 subscriptions wait per broker
  (`busy`); `cogbus.list` and `weaver cogbus list` show them as `mesh_pending`. It is
  `raw_not_exposed` when the topic is raw and the subscribe did not ask raw. The proxy topic
  `<kind>/<source_id>` is written by `@mesh:<node>` in the project the audience names (`project:`)
  or the node bucket; a local cog writing the same name is a `writer_conflict` either way.
  Deliveries carry the origin `node_id` and the source `seq`. One mesh subscription serves every
  local reader of a proxy topic; it grants 64 readings and tops up at half, renews every 10 s,
  resubscribes with backoff (1 s doubling to 30 s) after an `end`, an `error` or a link drop
  (following the advert if the source moved nodes), and unsubscribes when its last reader goes.
- *Blobs (B6e).* The source remembers each handle a served reading carried to a peer; a `fetch`
  of any other hash is `not_found`, and a fetch is re-checked against the exposure and the raw
  rule and asks `cogbus.mesh.fetch` at offset 0. Slices are 32 KiB, binary, against the cog's
  `bytes_per_sec`, queued when it is spent. On the subscriber a `blob_get` of a remote handle,
  by a reader the reading reached, answers `unavailable` ("being fetched; retry") and starts one
  fetch into the local store as `@mesh:<node>`'s blob, granted to those readers; it is served
  locally from then on. A failed fetch answers `not_found` with the reason.
- *Streams (B6d).* Built on the existing stream API only. On the source each served stream
  subscription is a tap: an internal instance (`mesh-out-<n>`, the topic's project) that
  connects to the broker socket and reads the ring drop-oldest into a 256-record buffer; records
  leave as `chunk` frames with binary tails only against the subscriber's record and byte
  credit and the cog's `bytes_per_sec`, the rest are dropped and counted. On the subscriber a
  `weftos://` subscribe of a stream topic (raw, so `raw: true`) holds the mesh subscription,
  and the hub keeps a proxy writer (`mesh-in-<sub>`, the project the audience names) that
  writes `<kind>/<source_id>` with `StreamWriter::write_at`, keeping the source seq, so a drop
  at the source is a gap in the local ring. The cog reads it with `stream_subscribe` on
  `<kind>/<source_id>`. Credit is 64 records and 1 MiB, topped up at half. Records over 64 KiB
  do not cross: the source drops and counts them (`MAX_STREAM_RECORD`, shown as DROPS) without
  spending the subscriber's credit. Without a bound broker socket no stream crosses (logged at start).
- *Follow-ups closed (2026-12-13; mesh name amended 2026-12-17).* The daemon sets the broker's
  mesh name to the local `MeshId` hex at boot and also gives it a live source for that id
  (`Broker::set_mesh_name_source`, from the licence store's `LocalMeshId`), read at each
  subscribe and winning over the boot value: a node whose mesh id arrives after boot (pairing)
  checks `weftos://` names from then on. A name for another mesh is refused `bad_request`, naming
  the name's mesh and this node's. A node with no mesh id at all accepts any name, as before.
  `cogbus list` shows served and remote subscriptions (`mesh_served`, `mesh_remote`). Decided: remote
  subscriptions are **not** persisted across a daemon restart. The subscriber is a cog, the
  daemon restores placed cogs and each resubscribes with its own declared inputs, so a stored
  copy would only race the cog's own subscribe.
- *Not built.* Needs a real two-host run: the in-process tests drive two
  brokers over a frame queue (with real broker sockets for streams) and two kernel
  `MeshRuntime`s over channels, not two daemons over Noise.
- *Decided by implementation, owner may revisit.* (1) `project:<id>` needs a paired peer, since
  a peer's project membership is not known on a node, so it is never wider than `paired`.
  (2) `paired` means a placement target at tier `paired` or `pinned`, admitted to the
  inference proxy's standard. (3) `[mesh_limits]` is one table per cog, required only with
  `[[outputs]]`. (4) Operator exposure limits only lower the cog's own
  (`rate_per_min`, `max_request_bytes` as bytes per second). (5) A `blob_get` of a remote handle
  answers `unavailable` (retry) while its one fetch runs. (6) A topic exposure is announced
  exactly while it is on for a remote audience.

**Subscriber side.** A cog subscribes with the topic's `weftos://<mesh>/sensors/<source_id>/topics/<kind>`
name (section 2) in `subscribe.topic`, declared in `[[inputs]]` by the same kind and schema. The
broker opens a mesh subscription and delivers each message as a normal `msg` with the origin
node in `node_id`; the local topic is a proxy named `<kind>/<source_id>` with writer
`@mesh:<node>`. A local writer of the same name is a `writer_conflict`. A remote topic belongs
to the project the exposure's audience names (`project:<id>`), and to the node bucket for
`paired` or `nodes:` audiences; the existing project and grant rules then decide who may read
it. ADR-117 display bindings resolve through this path with the leaf as a remote subscriber.

**Phases.**

| Step | Delivers | Done when |
|---|---|---|
| B6a (built) | `ExposureKind::Topic`; the broker registers topic exposures; `weaver expose` and the report list them; local-wins on off | `weaver expose list` shows `topic.telemetry/venq-board` audience `local`; `off` and `on` persist |
| B6b (built) | frames 0x12/0x13; `MeshTopicHub`; readings with credits; governance and activity | a second in-process node subscribes to a reading topic and receives it; off withdraws; a denied peer is refused and logged |
| B6c (built; two-host run pending) | the subscriber broker: `weftos://` subscribe, proxy topics, resubscribe | a cog on PG reads a Ventuno `telemetry` reading and sees the origin `node_id` |
| B6d (built; two-host run pending) | stream chunks with byte credits; the raw rule | a raw IQ subscribe from PG is refused unless exposed with `--raw` and requested with `raw: true`; with both, chunks flow under credit and drops show as a gap |
| B6e (built; two-host run pending) | blob fetch by hash across nodes | a frame handle from the Ventuno resolves on PG once, and a second node without exposure is refused |

**Owner decisions (2026-10-27).** The owner answered the five questions this plan asked, each
with the recommended option, and added the per-cog limits rule.

1. **Default audience**: `local`. A topic is served to another node only after an explicit
   `weaver expose on`, either to `paired` or to a named audience (`nodes:<a,b>`,
   `project:<id>`). This also answers ADR-120 open question 1 for topics.
2. **Raw data** (microphone PCM, camera frames, IQ): it may cross the mesh, but only when the
   exposure is switched on with `--raw`, only for an audience of named nodes (`nodes:<a,b>`,
   never `paired` as a blanket and never `project:`), and only when the subscribe itself asks
   `raw: true`. Every raw subscribe, served or refused, is an activity record naming the
   subscriber node.
3. **Remote topics and projects**: the mapping above. An exposure audience `project:<id>`
   makes the remote topic that project's on the subscriber; `paired` and `nodes:` make it the
   node bucket's. The existing project and grant rules then decide who may read it.
4. **Wire**: dedicated frames `TopicRequest` 0x12 and `TopicData` 0x13, sent as raw frames on
   the peer connection; stream chunks and blob slices are binary, never base64 or hex.
5. **Limits**: the defaults below are the documented starting values, and every cog declares
   its own. They vary too much between cogs (a 1 Hz telemetry topic, a 2 MS/s IQ stream) for
   one node-wide number.

**Per-cog mesh limits (owner rule, 2026-10-27).** A cog with any `[[outputs]]` must carry a
`[mesh_limits]` table in `cog.toml`. Where it is enforced (revised 2026-10-27, because the 29
cogs of weftos-cogs v0.1.3 predate the rule and run on nodes today):

- **pack**: `weaver workload pack` (`CogSpec::parse_for_pack`) refuses a manifest with outputs
  and no table, with an error that names the table and the four keys. This is where authors
  declare it.
- **expose**: `weaver expose on topic.<kind>/<source_id>` is refused unless the cog writing the
  topic declared its table: a cog sets its own limits before it is served to another node.
- **install and place**: a manifest without the table is accepted. The cog runs with the
  starting values below, a warning names the cog, and it is never served remotely (the broker
  records its limits as not declared, so the expose check and the source hub both refuse).

A table that is present is validated everywhere (all four keys, in range, no others).

```toml
[mesh_limits]
readings_per_min = 600          # per remote subscriber, readings
bytes_per_sec = 4194304         # per remote subscriber, stream chunks and blob slices (4 MiB/s)
subscriptions_per_peer = 16     # remote subscriptions one peer may hold on this cog's topics
credit_timeout_s = 30           # a subscription whose credit is not renewed this long ends
```

All four keys are required; the values above are the starting values the templates and docs
carry. Ranges: `readings_per_min` 1..=60000, `bytes_per_sec` 1..=1 GiB/s,
`subscriptions_per_peer` 1..=256, `credit_timeout_s` 5..=600. The operator's exposure limits
(`limits.rate_per_min`, `limits.max_request_bytes` as bytes per second) can only lower them.

### 15. Durable edges: the ring cog (2026-12-11)

**Status: built, not merged.** The core and the cog are on weftos-cogs branch `feat/ring-cog`; the throwaway proof broker is on this repo's branch `claude/durable-pubsub-ring-ee309f`.

**Problem.** The fleet spike (2026-12-11) lost messages in two cases:
- while a gateway cog was down or being re-placed;
- while a collector was down, which then lost what arrived in that time.

**Decision.** The broker is not changed: reading topics stay `drop-oldest` (section 6) and the reader queue keeps no history. Durability is a cog, **ring**, put in front of a cog's input or behind its output with no change to that cog. Its one job: hold every message on disk until a reader has had it.

**The core.** `cog-ring-core` (weftos-cogs `crates/`) lifts the seed-store write-behind ring (ADR-131, `rup8/importer`) without its bucket drain:
- `slots` preallocated files and a `WRING002` header with a generation;
- records that carry their generation and SHA-256;
- group fsync;
- recovery that replays only records whose generation and hash check out;
- the `RING_PAUSE_AT` crash hook.

On top of that, ordered mode gives each record a ring-wide position and a per-topic seq, plus a durable "published up to" cursor (two alternating fsynced copies). After a restart, every committed record past the cursor comes back in order, and nothing at or below it does. The ring is bounded: when full it either refuses (`Backpressure`) or retires the oldest slot and counts the loss (`DropOldest`). The bytes go through a `Storage` trait (files on Unix, memory elsewhere), so the core builds for wasm32.

**Why the core is in weftos-cogs and not in WeftOS.** Cogs do not link WeftOS crates (weftos-cogs `docs/platform-contracts`). The seed-store ring stays as it is: it is unmerged and drains to a bucket. The first version of this work, a WeftOS crate `weftos-ring` with async edge helpers, is superseded and not merged.

**The cog.** One binary, three modes:
- **intake** owns a TCP NDJSON endpoint and answers `ok <seq>` once the line is fsynced;
- **relay** reads an upstream topic;
- **output** reads the protected cog's output and re-serves it.

Bodies pass through unchanged, so the protected cog keeps its schema.

**Delivery contract.** The broker does not acknowledge a reader's receipt, so the ring gates on reader counts from `list`:
- it publishes only while its out topic (and every `--require` topic further down the chain) has readers;
- a published message stays above the cursor for `--hold-ms`, and the cursor passes it only if readers were present throughout;
- if a reader drops, the ring rewinds and replays from cursor + 1.

The result is at least once with no replay at or below the cursor. A reader that restarts within one poll period, or crashes more than the hold time after receiving a message, is not covered; that needs an acking consumer.

**Contract gap.** `[[inputs]]` and `[[outputs]]` are fixed in the signed cog.toml (ADR-100), so each edge is packed as its own package with the same binary. A place-time topic parameter needs an ADR-100 amendment, which is an owner decision.

**Evidence.**
- Core crash tests (SIGKILL at append, commit, publish, cursor write, cursor sync).
- Gate tests.
- A kill-in-turn proof: producer, ring-in, plain gateway, ring-out, plain collector, on a real broker (`crates/weftos-cogbus/examples/ring_chain.rs`). The gateway, the collector, ring-in and ring-out are killed in turn. Result: no loss, and every replay starts at cursor + 1.

SIGKILL keeps the page cache, so these tests prove the protocol, not fsync against power loss.

## Known gaps (2026-10-25, after B1 and B4)

What the shipped broker does not do yet, what closes each gap, and where it is tracked.
None of these may be dropped silently: a gap leaves this table only when its card's
acceptance test passes, and the row is then marked closed with the commit.

| # | Gap | Risk today | Closes with | Card |
|---|---|---|---|---|
| 1 | **Closed for the code** (`cogbus-gap-containers`, §4c). Containers on a Linux Docker or Podman engine get the bind-mounted socket and run as a recorded `uid:gid`; containers on macOS/Windows engines and Apple `container`, and VM or device routes, are declared unsupported with the reason in `cogbus list` | a container cog shares `container_uid` unless the daemon can allocate per-cog uids; a rootless or remapped engine needs `container_uid` set to the uid it presents; not exercised against a real engine in CI (the run line, image and identity are tested with a recording runner) | run one container cog on a Linux host with Docker (owner) | `cogbus-gap-containers` |
| 2 | **Closed for the code** (`cogbus-gap-uid`, 0865db260 and the root-path proof below; §4a). A privileged daemon with a uid range runs each native cog as its own uid and the broker registers it. Proven as root on the aarch64 VM: a cog launched via setgroups/setgid/setuid as range uid 61000 was accepted, the same token from uid 61001 was refused `uid_mismatch` and logged. A user daemon cannot switch uids, so its cogs are marked `shared-uid` and `require_cog_uid` can refuse them | on a user daemon one cog that steals another's token can still act as it; that is the user daemon's limit, not a defect | the machine service runs privileged with `cogbus-isolation.json` (owner runs `scripts/cogbus-uid-setup.sh apply --yes`) | `cogbus-gap-uid` |
| 3 | **Closed for the code** (same card). Proven as root on the VM: the socket came up `root:cogbus 0660`, cogs get `cogbus` as their only supplementary group, and a uid outside the group got `PermissionError` on connect | until the owner applies the setup on a real host the socket keeps the daemon's group (reported in `cogbus list`) | the same owner-run setup | `cogbus-gap-uid` |
| 4 | **Closed** (`cogbus-gap-idle`, §11 "Idle connections and caps"). Ping after 60 s of silence, close 15 s later without any frame; 64 subscriptions per connection; 8 connections per instance. Tested with 120 ms timers on a real socket | none known; an old client without ping handling is closed after silence | n/a | `cogbus-gap-idle` |
| 5 | **Closed** (`cogbus-gap-rate-stop`, §11 "Publish budgets" and "Stopping the cog"). Per-topic token bucket from `[[outputs]].rate`; `rate_limited` refusals; the repeated-refusal stop now asks governance (`cogbus.stop`) and stops the workload through the host, chained with the cause | rates the manifest writes as free text with no message rate are not metered; streams are not metered | n/a | `cogbus-gap-rate-stop` |
| 6 | Blob store, review leftovers (low): `get` answers `cross_project` for a blob another project holds and `not_found` for one that does not exist, an oracle for "does the node hold exactly these bytes" to someone who already has them; governance is asked on the first slice of a get only;  handles passed to other instances are forgotten at restart (fails closed) | an instance can confirm content it already holds; a mid-download governance change does not cut a get off| answer `not_found` for both refusals; ask governance per slice or per N bytes | `cogbus-blob-review` |

Gaps 2 and 3 also block file-permission enforcement of the plan's P3 device-owner cogs'
allowlists (section 4b records the owner decision to ship the ledger first). After `cogbus-gap-uid` P3 can rely on per-cog uids only where the
machine service is privileged and set up; on a user daemon a device-owner cog shares the
daemon's uid, so a per-device allowlist is not enforceable there and must refuse or warn
(`require_cog_uid` is the lever).

## Alternatives considered

| Option | Why not (as the broker) |
|---|---|
| Separate broker daemon | a second process with its own permission model, mesh link and lifecycle (owner decision 1) |
| MQTT (Mosquitto) | mature and simple, but its own auth and ACLs beside governance, no fd passing for zero-copy streams, and every reading becomes a broker hop with its own retained state |
| Zenoh | the closest fit: pub/sub, shared memory and routing in one Rust library (Apache-2.0/EPL-2.0). It would duplicate the mesh's routing, discovery and trust, which WeftOS already has. Worth revisiting as the stream transport only |
| NATS | a separate server and a network hop for local data |
| D-Bus | not meant for sustained streams; message size and throughput limits |
| Raw cog-to-cog sockets | every pair negotiates its own format; no governance, no discovery, no drop accounting |

For the stream rings themselves, `iceoryx2` (Rust, Apache-2.0/MIT, zero-copy shared-memory
IPC) was evaluated for B2 against our own `memfd` ring. Updated 2026-10-27 (card
`cogbus-iceoryx2`): **we keep our ring. iceoryx2 is not used for cog streams.** We read it at
v0.10.0 (`135d09dd8`, 2026-09-18; main at `1520519d9` changes none of the points below),
built a probe on macOS and on aarch64 Linux (Debian VM), and checked that it compiles for
armv7, x86-64 Linux and Windows-gnu.

What fits:

- **Licence and toolchain.** MIT OR Apache-2.0; MSRV 1.89, against our 1.95.
- **Platforms.** Every one we run. Its README rates Linux x86-64, aarch64 and 32-bit, macOS
  and Windows as tier 2.
- **Crash cleanup.** After a publisher was killed with `SIGKILL`, its `/dev/shm` segments and
  node files were removed when the next node started (`cleanup-dead-nodes-on-creation` is on
  by default).
- **Block with a deadline.** A backpressure handler retried for 50 ms and then dropped data
  for that subscriber only. One send waited 50.1 ms, and a fast subscriber still got 20 of 20.
- **Throughput.** A 300 s cross-process soak of 16 kHz PCM (640-byte chunks, macOS, safe
  overflow on) delivered 15000 of 15000 with no gaps or corruption. Mean latency was 751 µs
  (the reader polls every 1 ms), the maximum 12.6 ms, and the worst write 1.0 ms. Our ring
  did as well on the same machine in the same 300 s soak (`tests/stream_soak.rs`, debug
  build, through the broker): `drop-oldest` and `block` each delivered 15000 of 15000 with
  none skipped, none corrupt and no demotions. Mean latency was 1.26 and 1.30 ms, the
  maximum 14.6 and 13.7 ms, and the worst write 330 and 807 µs.
- **Weight.** 62 crates, including `bindgen` and `clang-sys` as unconditional build
  dependencies (they only run for QNX). A clean release build of the probe took 33 s.

Why it does not fit (the probe showed each one):

- **The broker cannot be the gatekeeper.** Services are found by name under a shared root
  (`/tmp/iceoryx2` plus `/dev/shm/iox2_*`). Any process of the same uid can list every
  service, subscribe to it and create a publisher in it without asking anyone. The probe did
  all three to a service it had no part in. The broker's `SO_PEERCRED` check and the
  governance decision on `stream_subscribe` would sit beside the data path, not in front of
  it. Its roadmap lists "Identity and Access Management" as not started.
- **It breaks per-cog uids (§4a).** Files are `0600` and directories `0750`, owner only, with
  no group mode. On Linux, a process of uid 61001 could not even create a node under a root
  that uid 61000 had created (`InternalError`). The only other mode is the `dev_permissions`
  feature, which makes everything `0666`/`0777`. Its own `Cargo.toml` says that "shall not be
  used in production".
- **Containers (§4c).** Its Docker example bind-mounts the host's whole `/dev/shm` and
  `/tmp/iceoryx2` into each container, with matching uids. A cog container would then see
  every stream on the node. Our design mounts only the `0660` socket, and the ring descriptor
  crosses it by `SCM_RIGHTS`.
- **Readers are not read-only.** Subscribers map the payload segment read-only, but they must
  map the service's dynamic config and connection queues read-write. Our readers get a
  read-only descriptor, and the kernel refuses a writable mapping.
- **Reader policy is set per service, not per reader (§6).** Safe overflow (drop-oldest) is a
  property of the service. Opening the same service with the other setting fails with
  `IncompatibleOverflowBehavior`. If overflow is off so that `block` can work, a demoted or
  `drop-oldest` reader loses the newest samples, not the oldest: the slow subscriber kept
  seqs 1-4 of 20. Mixing policies on one topic would take two services and two writes.
- **Memory grows with the number of readers.** Its payload segment holds
  `max_subscribers × buffer` samples. At the depth of our 4 MiB ring (6550 records of
  640 bytes), it was 4.6 MB for one subscriber and 37 MB for eight. Ours is one 4 MiB ring
  plus a 64-byte cursor page per `block` reader. That difference matters on a Pi Zero 2 W
  with 473 MB.

Revisit if iceoryx2 gains access control, or a way to hand an already-open segment to another
process (fd passing) instead of opening it by name. Until then, two cogs that share a uid and
already trust each other could use it directly, but the broker would neither see nor log it.

## Consequences

- Cogs get a client library (Rust first; a thin C ABI for firmware-side bridges later)
  that wraps declare, publish, subscribe and ring access. Existing cogs keep working
  through §9 without changes.
- The broker is the one place device-owner cogs (`audio-in`, `camera`, `mcu-bridge`,
  `sdr-pluto`) fan out to consumers, which is what makes the one-owner-per-device rule
  (plan §4.1) workable.
- Governance and the activity log see every subscription, so "who reads the microphone"
  has an answer.
- The daemon carries more load. The broker's memory and CPU are reported in node facts so
  placement can see them.

## Phases

| Phase | Work | Done when |
|---|---|---|
| B1 | socket, identity, declare/publish/subscribe for readings, `cogbus list` | two cogs exchange readings; an undeclared publish and a wrong-schema subscribe are refused and logged |
| B2 | stream rings (iceoryx2 evaluated first), reader policies | 16 kHz PCM between two cogs for an hour with no drops; a slow `drop-oldest` reader does not stall the writer; `block` falls back at its deadline |
| B3 | governance actions, activity log, dashboard section | each subscribe and refusal is visible in the activity log and dashboard |
| B4 | ingest compatibility listener and store sink | released cogs posting to the bridge reach the store unchanged; the Ventuno's `board-telemetry` reaches the store without port 80 |
| B5 | blob store by hash, TTL and quota | a frame handle resolves locally and expires on TTL (done: §13) |
| B6 | mesh topics as ADR-120 exposures, credits, raw-data refusal | a PG cog subscribes to a Ventuno reading topic; a raw IQ subscription from PG is refused unless exposed and requested (§14; owner decisions 2026-10-27) |
| S1 | service calls (section 12): `serve`, `call`, `reply`, deadlines, governance | two callers share one provider; an unknown topic, an undeclared caller, a cross-project caller and a late reply are refused; governance sees `cogbus.serve` and `cogbus.call` |

B1–B4 are the plan's P2. B5–B6 are P6. S1 is the primitive the plan's P4 (`npu-infer`) needs.

## Decisions on the open questions (2026-10-25)

The owner took the recommended option for each:

1. **Stream rings**: evaluate iceoryx2 first in B2; write our own `memfd` ring only if it does not fit.
   Updated 2026-10-27: evaluated at v0.10.0, and it does not fit. Cogs find its services by
   name, so the broker cannot control who opens a stream. It has no permission mode that
   works with per-cog uids or containers short of opening every stream to everyone. And its
   overflow policy is set per service, not per reader. The `memfd` ring from B2 stays. The
   reasons and evidence are under "Alternatives considered". Owner decision, 2026-10-27:
   iceoryx2 is shelved for now. Revisit it if it gains access control or a way to hand a
   segment to one process by descriptor.
2. **Reading encoding on the socket**: length-prefixed JSON, matching the mesh today.
   Approved again by the owner on 2026-10-27.
3. **Audit depth**: governance decisions and the activity log for declare, subscribe and
   refuse; no chain event per subscription.
4. **Defaults**: 4 MiB per stream ring and 2 GiB of blobs per node.

## Implementation status (2026-12-11)

Cross-node relay corrections from the fleet spike (3-node mesh, 2026-12-11; board tickets
43cbf557, 37062ba7, 9726487e):

- **Dialled seeds are verified under `enforce`.** `dial_seed_once` (`clawft-kernel`
  `mesh_serve.rs`) verified a dialled seed only in nested-mesh mode, so under plain `enforce` the
  dialler's route stayed unverified: no adverts were sent to it and its topic frames were dropped
  (`mesh_topic_frames.rs`). Now a pinned seed (`addr#node-id`, Noise on) does the reciprocal hello
  and is verified at both ends. Consequence: a node under `enforce` cannot dial a pinned seed that
  runs `observe` or `off` (no hello back; the dial times out and retries), so a mixed mesh needs
  its seeds on `enforce`. An unpinned seed under `enforce` keeps the one-way dial and logs a
  warning. Tested over real TCP and Noise, one-way and mutual dial (`mesh_seed_verify_tests.rs`).
- **Credit exhaustion no longer drops silently.** The source pump took every queued reading and
  discarded those past the credit window without counting them on the topic; the pump now takes at
  most the granted credit and the rest wait (see "Credits"). Rate-limit, tap and link drops are
  counted on the topic.
- **Subscribe-before-advert is held pending** (see "Subscriber").
- **Still open:** the cogbus client only logs a pending-subscription expiry at debug level.

## Implementation status (2026-12-04)

- **Built on `target-0.8.5`:** B1 and B4 (2026-10-25), B2 stream rings with reader policies (b67b8e6d4), B3 governance, activity log and `topics` report (13a78cc31; `dashboard_report_body.rs` attaches it), B5 blob store (fb8a6236e), B6a to B6e mesh topics under credits (73f29e98f, b98b02c8b, 6715a2db2, 2026-10-27), S1 service calls (`crates/weftos-cogbus/src/svc.rs`; used by `infer.vision`, 8830e65fc). The 2026-10-27 Updated line still reads as if only B1 and B4 had shipped.
- **Still open:** gap 6 (blob-store review leftovers) in "Known gaps"; B2's done-when asks for an hour of 16 kHz PCM, and the recorded soak is 300 s (`tests/stream_soak.rs`); gaps 2 and 3 are closed in code but wait on the owner-run host setup.

## Amendment (2026-12-01, Accepted 2026-12-14): hash receipts of chosen readings on the chain

- **Status**: Accepted (2026-12-14, owner, in a poll answer: "Mark Accepted now"). It was Draft from 2026-12-01, when the owner asked for it. The owner's words, as
  relayed by vsrgrp at 10:17 AM ET on 2026-12-01: "receipts, host-stats can get them too, run
  weaver and josh agreed, make the amendment". vsrgrp read "receipts" as hash receipts, not
  full values, which matches the recommendation in the 8G chain specs. Approval of this text
  was the owner's to give and was given on 2026-12-14.
- **Amends**: §5 ("Individual messages are not chain events") and §9 (built-in sinks, one
  per kind).
- **Card / notes**: `reports/8g-weaver-chain-append-spec-20261201.md`,
  `reports/8g-host-metrics-dual-schema-spec-20261201.md`.

**Change to §5.** Individual messages are still not chain events, with one opt-in
exception. A node operator may name `(kind, schema)` pairs in `[cogbus_receipts]` of the
daemon's `weave.toml`. For each reading of those pairs, a built-in **chain-receipt sink** in
the daemon appends one **hash receipt** to the node's own chain, in process:

- source `cogbus.receipt`, kind `<schema>.receipt`;
- payload: `v`, `body_sha256` (SHA-256 of the compact JSON body as the broker holds it),
  `prev_body_sha256` (the previous receipted body on the same topic), `topic`, `schema`,
  `source_id`, `node_id`, `instance_id`, `project_id` when set, the broker `seq`, `t_ns`,
  `recv_ns`, and, when the body carries them, `collected_at` and the split marker `part`.
- **Never the body.** Values on the chain would need their own amendment, with a retention
  and privacy decision.

Rules that do not change:
- A cog never calls `chain.append` or any chain method. It publishes as before; the daemon,
  which owns both the broker and the chain, writes the receipt.
- Receipts are **off by default**. With no section, or `enabled = false`, no sink is added
  and nothing reaches the chain.
- The sink never slows a publisher. The broker hands readings over with a non-blocking send
  into a bounded queue (`queue`, default 256); when it is full, the reading is dropped for
  the sink and counted on the topic. The append runs off the async workers, so a slow chain
  only fills the queue. A drop shows as a `seq` gap between receipts.
- The chain is made durable on its own timer (`persist_interval_secs`, default 900 s) and
  once at shutdown, after the queues are drained. A crash loses at most one interval of
  receipts, which the `seq` gap shows.
- Governance decisions and the activity log are unchanged (§5, §10).

**Change to §9 (sink keying).** Built-in sinks are keyed on `(kind, schema)`, not on kind
alone. A second sink on the same kind is allowed when its schema differs, and a sink for
schema S on kind K only receives readings from K-topics whose schema is S. The topic table is
**not** changed: a topic is still `(kind, source_id)`, with one schema and one writer
(§2, "one instance writes a topic"), and subscribe matching is unchanged. The existing sinks
(`store.vector`/`store.vector.v1` and `telemetry`/`telemetry.v1`) keep their behaviour.

**First use (8G, vsrgrp).** Both on kind `host.metrics`, with different source ids, so the
topics do not collide:

| `(kind, schema)` | topic | writer |
|---|---|---|
| `host.metrics`, `vsrgrp.metrics.v1` | `host.metrics/8g` | reporter cog, `--source-id=8g --ours=none` |
| `host.metrics`, `telemetry.v1` | `host.metrics/8g-host` | host-stats cog, `--source-id 8g-host`, profile `host-stats.v1` |

**Costs and limits.** About 400 B a receipt; at 15 s per topic, two topics come to about
5 to 6 MB a day before compression. Each durable save rewrites the whole chain file, and no
rotation or retention exists yet. Revisit at about 30 days. A receipt proves what the
broker received and when. It does not let a third party recompute the hash from a heartbeat
copy, because the heartbeat block is built separately.

**Implementation.** `crates/weftos-cogbus/src/sink.rs` (keying),
`crates/clawft-weave/src/cogbus_receipts.rs` (sink, config, persist), wired in
`workload_place_rpc.rs` beside the broker install and in the daemon shutdown sequence.
Branch `w2/8g-chain-receipt-sinks`, local only.
