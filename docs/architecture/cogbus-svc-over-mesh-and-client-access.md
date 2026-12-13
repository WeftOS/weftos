# cogbus: svc.* over the mesh (Vision 4) and client access for non-cog programs (Vision 6)

Status: design, first slice built (2026-12-13). Extends ADR-122 section 14 and ADR-120.
Tickets: `harness:vision-svc-over-mesh`, `harness:vision-client-access`. Epic 30e898d7.

## Today

- The mesh carries topic subscriptions only: `TopicRequest` 0x12 and `TopicData` 0x13 (B6).
- `serve`, `call` and `reply` for `svc.*` kinds are node-local.
- A program that is not a cog (eikon, a Python script) has no way in except the broker socket, which needs a cog token and a unix socket.

## Vision 4: a call crosses nodes

### Frames

Two new mesh frame types, same payload layout as the topic frames (`[ver][head_len][head JSON][tail]`), so `wire::encode` and `wire::decode` are reused.

| frame | direction | head |
|---|---|---|
| `SvcRequest` | caller node to provider node | `call{req, kind, source_id, deadline_ms, body_len}`, `body_slice{req, offset, last}` |
| `SvcReply` | provider node to caller node | `result{req, body}`, `error{req, code, message}`, `blob{req, hash, size}` |

Frame type bytes are not assigned in this slice; they are chosen with the mesh frame table when the frames land.

Request bodies over 1 MiB do not ride in the call. The caller uploads the bytes as a blob (the existing `Fetch` path, in the other direction, in `MAX_TAIL` slices) and the call names the hash. Replies carry blob handles the same way.

### Admission (built)

`mesh::svc::admit` decides one call as a pure function of the peer, the call, the registry's answer for that peer, the caps and the caller's open calls. The order is fixed so an unadmitted peer learns nothing:

1. peer is not an enforced-admission full node: `unadmitted_peer`;
2. kind is not `svc.*`: `not_a_service`;
3. the call is a relay of another node's call: `onward_refused` (ADR-101 InferRequest precedent: admitted peer, exposed only, never onward);
4. the service is not exposed to this peer: `not_exposed` (the registry's reason is kept for the log);
5. deadline zero or over 120 s: `bad_deadline`;
6. body over 1 MiB: `body_too_large`;
7. the caller has 8 calls open: `too_many_in_flight`.

Each code has a test. Operators may lower the caps per exposure; they cannot raise them.

### Not built yet

- the two frames and their dispatch in `MeshTopicHub::on_frame`;
- `weaver expose on svc.vision.ocr/<src> --audience paired` (the registry already holds topic exposures; svc kinds need the same row type);
- the per-call activity record on the provider (`exposure`, `caller_node`, `bytes_out`, `duration_ms`, `outcome`), written through `TopicExposures::record`;
- the local-wins kill switch: switching the exposure off cancels open calls at once, as it ends subscriptions today;
- the two-node acceptance run (a cog on node A calls `svc.vision.ocr` on node B).

## Vision 6: programs that are not cogs

### Proposed shape (not built; needs owner decision)

1. A loopback JSON endpoint on the daemon, `127.0.0.1` only, bearer token read from a `0600` file in the user runtime dir. The token file path is printed by `weaver cogbus token-path`; the token is never printed.
2. Each token names a client identity (`eikon`). The identity is the caller recorded in the activity log, and governance sees it as a principal like a cog's.
3. `POST /v1/svc/<kind>` with a JSON body and optional `blob` upload. The daemon turns it into the same `call` the broker serves, locally or through Vision 4.
4. `weaver cogbus call <kind> <file>` is a client of the same endpoint, for scripts.

This adds a listening socket and a bearer-token surface. Under the diff gate that is a net change and needs the owner's approval row and an owner decision on the token model before it is written.

### Platform behaviour (what the code says today)

- The broker socket and the memfd rings are unix. `mesh::Streams` and `Tap` are compiled out on non-unix, and a stream topic then fails with "stream topics cross the mesh on unix nodes only".
- Reading and blob topics and the new svc policy do not depend on unix.
- Linux: stream rings are sealed memfds (`shm.rs`); the seal check is proven in the arm64 VM.
- macOS: stream rings use `shm_open`, development only, with no seals (`shm.rs` says so). Unix sockets work.
- Native Windows: `shm.rs` refuses to create a ring ("cogbus stream rings need Linux (memfd) or macOS (shm_open)"). Not proven otherwise. The Windows laptop run (card 9) is the only evidence that counts and has not happened. Until then the documented support for a Windows user daemon is: readings, blobs and svc calls over the loopback endpoint; no stream topics.

## Decisions for the owner

1. Token model for the loopback endpoint: one token per client identity in a directory, or one token with an identity header.
2. Whether `weaver expose` for svc kinds reuses `topic.<kind>/<src>` ids or a separate `svc.<kind>/<src>` namespace. The built policy takes the registry's answer and does not care.
3. Whether a Windows daemon ships the loopback endpoint only or also a named-pipe broker.
