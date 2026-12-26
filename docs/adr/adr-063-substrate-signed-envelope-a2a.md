# ADR-063: Signed, content-addressed envelope for substrate A2A messaging

**Date**: 2026-07-03
**Status**: Accepted (owner 2026-12-05, with the amendments below)
**Updated**: 2026-12-05. Accepted with the 2026-12-05 amendments; build cards E1–E5 on the dashboard board.
**Updated**: 2026-12-05. Leaf robustness (cards e965610d, 24e03d8e): terminal `WLR1` refusal, denial dedup, edge backlog clock rule, seq reset on re-enrollment; terminal only for reasons that hold forever (`not_owned`, `stale_seq`, `too_old`), each one chained, wedges chained once. See "Leaf robustness" under Implementation status.
**Updated**: 2026-12-23. Amendment 7 (WS-96.3): a relayed edge author must be enrolled; a self-certifying key is no longer enough. Step 1 is built (relayed edge writes are off); the rest is planned.
**Deciders**: Substrate/mesh security review 2026-07-03 (AgentBBS pattern study)
**Depends-On**: ADR-025 (Ed25519 node identity), ADR-028 (ML-DSA dual signing),
ADR-057 (substrate per-path read ACLs), ADR-022 (ExoChain mandatory audit)
**Interlocks-With**: ADR-064 (anti-entropy reconciliation), ADR-065 (bridge
subkey identity), ADR-066 (capability tokens + human-join)

## Context

The substrate wire vocabulary today is [`StateDelta`]
(`crates/clawft-substrate/src/delta.rs`): a three-arm enum
(`Append` / `Replace` / `Remove`) carrying an absolute topic-rooted `path`
and a `serde_json::Value`. [`Substrate::apply`]
(`crates/clawft-substrate/src/snapshot.rs`) folds deltas into a flat
`BTreeMap<String, Value>` **with no authentication step**. Any code that can
hand a delta to `apply` — the daemon's own adapters today, but tomorrow any
A2A IPC peer or ESP32 edge publisher — is implicitly trusted to write any
path.

Two already-accepted decisions assume a write-side authentication that the
wire format does not yet carry:

- **ADR-057** (read ACLs) states that the write side "already has a per-path
  gate (the publish prefix `substrate/<publisher-node-id>/` is enforced by
  signature check per ADR-025 + JOURNALED-NODE-ESP32.md §3.5)." That
  enforcement is specified in the node journal but is **not expressible on
  `StateDelta`** — the delta has no author field and no signature, so the
  daemon cannot actually verify "this publish came from the node that owns
  this path prefix."
- **JOURNALED-NODE-ESP32.md §2–3** requires every ESP32 publish to (a) target
  a path under `substrate/<esp32-node-id>/` and (b) be signed by that node's
  Ed25519 key, with unsigned publishes rejected "at the substrate boundary."
  The ESP32 firmware already carries `ed25519-dalek` for chain signing
  (ADR-025), so the key material exists; the envelope to carry the signature
  does not.

The moment the substrate stops being a single-process, single-trust-domain
map — i.e. the moment ESP32 nodes publish StateDeltas over A2A IPC, or two
daemons sync substrate subtrees across a mesh link — an unauthenticated delta
is a forgery primitive: a compromised or buggy peer can `Replace`
`substrate/<other-node>/sensor/mic/summary` with fabricated data, or worse,
overwrite `substrate/<mesh-id>/acl/**` and unlock the read gate from ADR-057.

We need the substrate's unit of change to be **self-authenticating**: any
receiver, with no trusted intermediary, must be able to prove *who* authored a
delta and that it has *not been altered*, and must be able to reject a delta
whose author is not entitled to write its path.

## Decision

Introduce a **`SubstrateEnvelope`** as the authenticated unit of substrate
mutation. A bare `StateDelta` remains the in-process value type, but **every
delta that crosses a trust boundary** (A2A IPC, edge-node publish, cross-node
sync) MUST be wrapped in a signed, content-addressed envelope, and
`Substrate::apply` gains an authenticated sibling that only accepts verified
envelopes.

### Envelope shape

```
SubstrateEnvelope
  ├─ author:   NodeId | ActorId      (the Ed25519 identity claiming the write)
  ├─ delta:    StateDelta            (op + path + value, unchanged)
  ├─ seq:      u64                   (per-author monotonic; ordering/replay aid)
  ├─ ts_ms:    u64                   (author wall clock; skew-bounded on ingest)
  ├─ id:       EnvelopeId            (BLAKE3 of the canonical signing bytes)
  ├─ ed_sig:   Ed25519 signature over the canonical bytes
  └─ pq_sig:   Option<ML-DSA-65 signature>   (see "Dual signing" below)
```

### Canonical signing bytes (content addressing)

Following the content-addressing discipline we import from AgentBBS ADR-0003,
the bytes that are hashed and signed are a **fixed-field, length-prefixed**
encoding, not serialized JSON — JSON key ordering and whitespace are an
injection surface we refuse to depend on. The encoding is:

- a version tag line `weftos.substrate.env.v1\n`;
- author identity (hex), `seq`, `ts_ms`, and the delta `op` — each on its own
  newline-terminated line;
- the delta `path` **length-prefixed** (`"{byte_len}:" + path`);
- the delta `value` serialized to canonical bytes and **length-prefixed**
  likewise, so an embedded newline or delimiter in a path or value can never
  forge a field boundary.

`EnvelopeId = hex(BLAKE3(signing_bytes))`. The author signs exactly these
bytes. Verification **recomputes** the id from the content and rejects a
mismatch **before** checking the signature; then it verifies the Ed25519
signature under `author`'s public key. Both checks are re-run on every hop —
there is no "already verified upstream" shortcut.

### The path-ownership gate (this is the write ACL ADR-057 assumed)

Verification is necessary but not sufficient. After signature verification,
`apply_signed` MUST enforce **path ownership**:

1. Resolve `author` to its node-id / actor-id string form
   (`n-<hex>` per JOURNALED-NODE-ESP32.md, or `a-<hex>` for Actors).
2. A delta targeting `substrate/<owner-id>/**` is accepted only if
   `author`'s id equals `<owner-id>`.
3. Writes to the mesh-owned subtree (`substrate/<mesh-id>/acl/**`,
   `.../cluster/**`) are accepted only from the mesh bootstrap identity
   (`scope:admin`), reusing the ADR-057 rule that only the bootstrap Actor may
   write the ACL table.
4. Any other path resolves to deny-by-default; an explicit grant (capability
   token, ADR-066) is required to write outside one's own prefix.

A rejected write emits a `substrate.write.denied` ExoChain event (ADR-022),
mirroring ADR-057's `substrate.read.denied`, so write-policy violations are
forensically traceable.

### Idempotent apply (content addressing pays off twice)

Because `id` is a pure function of content, `apply_signed` is naturally
idempotent: an envelope whose `id` was already applied is a no-op. This is the
property ADR-064 relies on to make cross-node replication safe to replay — a
duplicate delivered by anti-entropy collides on id and does nothing.

### Dual signing (cross-node vs local)

Consistent with ADR-028's split for chain events:

- **Cross-node envelopes** (an envelope that crosses a node boundary during
  substrate sync, ADR-064) MUST carry **both** `ed_sig` and `pq_sig`
  (ML-DSA-65), and both MUST verify or the envelope is rejected.
- **Local / edge-publish envelopes** default to Ed25519-only. ESP32 nodes are
  performance- and memory-constrained; requiring a 3,309-byte ML-DSA-65 signature
  on every `pcm_chunk` publish is not viable on an S3. Edge publishes are
  Ed25519-signed; if their deltas are later replicated cross-node, the
  receiving daemon re-seals them into dual-signed envelopes under its own
  identity (it vouches for faithful relay, not for the edge author's
  post-quantum resistance — see ADR-064).

### The no_std ESP32 publisher fit

ESP32 edge nodes already hold an `ed25519-dalek` `SigningKey` (ADR-025,
JOURNALED-NODE-ESP32.md §2.1). The envelope was chosen so the publisher side
is buildable under `no_std`:

- The canonical-bytes encoder is pure byte concatenation over `heapless`
  buffers — no `serde_json`, no allocation beyond a fixed scratch buffer.
- The publisher only needs Ed25519 **signing**; it never verifies. BLAKE3 has
  a `no_std` core. The `ed25519-dalek` + `blake3` pair is already in the edge
  build.
- The publisher only ever authors deltas under its own `substrate/<self>/`
  prefix, so it never needs the path-ownership table — it is structurally
  incapable of forging another node's path because the daemon rejects any
  envelope whose signed `author` does not match the path prefix.

This mirrors AgentBBS's "client holds the key, node only verifies"
split (their ADR-0016): the constrained device signs; the daemon is the
verifier and policy point.

## Consequences

### Positive

- Closes the write-forgery hole that exists the instant the substrate admits a
  second trust domain. The ACL-table-overwrite escalation against ADR-057 is
  structurally blocked.
- Makes the write gate that ADR-057 and JOURNALED-NODE-ESP32.md already assume
  *actually exist* on the wire, rather than being an unenforceable prose
  requirement.
- Content addressing gives idempotent apply for free, which is the
  precondition for safe anti-entropy replay (ADR-064).
- Edge publishers stay cheap (Ed25519-only, no_std-friendly); the expensive
  post-quantum signature is paid only where it matters (cross-node, long-lived
  audit trail), exactly as ADR-028 reasons for chain events.
- A delta is verifiable in isolation, so the A2A IPC transport and any relay
  never need to be trusted — only the author's key matters.

### Negative

- Adds a signing cost to every boundary-crossing publish and a verify +
  path-lookup cost to every accepted write. High-rate sensor streams
  (`pcm_chunk`) will feel this; the verify path must use the same path-trie
  structure ADR-057 mandates for reads, and batch verification where a peer
  delivers many envelopes at once.
- The canonical encoding is now a **wire contract**. Any change to field order
  or framing is a `v1 → v2` break that invalidates existing ids and
  signatures; the version tag makes the break explicit but migration is real
  work.
- `StateDelta` and `SubstrateEnvelope` are now two types with a "when do I need
  which" rule that is easy to get wrong. In-process adapter deltas stay bare;
  everything crossing a boundary must be wrapped. Lint/review discipline is
  required so an adapter author does not accidentally expose an `apply` (bare)
  path to a remote caller.
- Re-sealing edge Ed25519-only envelopes into dual-signed cross-node envelopes
  (see ADR-064) means the cross-node author identity is the *relaying daemon*,
  not the origin edge node. Consumers that need the original author must read
  it from the inner delta's origin metadata, not the envelope author — the
  same "bridge vouches for relay, not authorship" semantics ADR-065 uses.

### Neutral

- The envelope is a **complement** to the ADR-057 read gate, not a replacement:
  reads are gated by the ACL table, writes by signature + path ownership. A
  path can be publicly readable (`allow: public`) yet writable only by its
  owner. The two gates are independent.
- Identity-string derivation is not unified here: ADR-025 derives node ids as
  `hex(SHAKE-256(pubkey)[0..16])` while JOURNALED-NODE-ESP32.md uses
  `n-<blake3(pubkey)[0..3]>`. The envelope binds to whatever id form appears in
  the path segment and verifies the signature against the key; it does not
  require the two derivations to converge. Reconciling the two derivations is
  deferred to a dedicated identity ADR.

## Amendments on acceptance (2026-12-05)

The owner accepted this ADR on 2026-12-05 with these changes. Where they
conflict with the text above, they win.

1. **The value is carried as the exact signed bytes.** The envelope carries
   `value_bytes`, the value's serialized bytes exactly as signed and sent, and
   length-prefixes them in the signing bytes. The receiver parses the value
   only after the id and signature verify. There is no separate
   canonicalisation step. Two implementations (the daemon with `serde_json`
   and a `no_std` ESP32 publisher without it) would otherwise have to agree on
   one canonical JSON form, which is a lasting source of bugs. Content
   addressing and idempotent apply are unchanged, because the id still hashes
   the bytes that were signed.
2. **The author's key comes from a registry, never from the envelope.**
   Verification resolves `author` to a public key through a trusted key
   registry (the node registry for nodes, the agent registry for Actors). A
   key carried in the message is never trusted. A constrained publisher can
   therefore send its key by reference (the author id only), and the compact
   edge form omits the key. Pattern from rufield-provenance
   (`TrustedKeyRegistry`) and rucelium's compact envelope v2; no code copied.
3. **Replay protection.** Besides idempotence on `id`, `apply_signed` keeps a
   per-author `seq` high-water mark, and `ts_ms` is checked against a
   configurable skew bound. A lower `seq` with a new `id` is refused.
4. **Dual signing uses `weftos-pq-sign`.** `pq_sig` is a
   `weftos_pq_sign::DualSignature` (Ed25519 + ML-DSA-65, ADR-129). A
   cross-node envelope is accepted only when the `Verdict` says the
   post-quantum half verified; a legacy-suite signature is refused. ML-DSA-65
   signatures are 3,309 bytes (the earlier text said 2,420, which is ML-DSA-44).
5. **Post-quantum default for daemons.** Owner rule 2026-12-05: review
   everything for post-quantum exposure as the work proceeds. Every envelope
   a daemon authors is dual-signed, local or cross-node. Ed25519-only
   envelopes are accepted only from a registered constrained edge identity,
   and only for that identity's own prefix. That classical edge hop is a
   known, tracked post-quantum gap (a board card), not a silent default.
6. **One path-ownership function.** `node_registry::required_path_prefix` and
   `path_belongs_to` move into the envelope crate, so the RPC gate and
   `apply_signed` share one implementation.

Build order (dashboard cards): E1 envelope crate, E2 `Substrate::apply_signed`,
E3 `substrate.publish` takes envelopes, E4 ESP32 compact publisher, E5
cross-node dual-signed envelopes and re-sealing (the unit ADR-064 reconciles).

## Implementation status (2026-12-05)

E1–E4 landed on `target-0.8.5` (merge `8db77d027`, suite rename `53ad9bae2`).
E5 is built on `w2/e5-relay` (section below).

- **E1** `crates/weftos-substrate-envelope`: v1 signing bytes, BLAKE3
  `EnvelopeId`, `EdgeEnvelope` (Ed25519, `no_std`), `DualEnvelope` (std),
  `KeyRegistry`, and the shared ownership functions (amendment 6), which refuse
  `.`, `..` and empty segments. The dual suite line is `ed25519+ml-dsa-65.v3`
  and its signature is `weftos_pq_sign` v3 context-bound, checked with
  `verify_pq_required`; an unbound v2, legacy or ML-DSA-stripped signature is
  refused (amendment 4).
- **E2** `Substrate::apply_signed` (`clawft-substrate/src/signed.rs`): verify,
  path policy, then under one lock the per-author duplicate check, seq
  high-water mark and ts skew (amendment 3). Nothing is applied or recorded on
  a denial. Replay state is in memory only.
- **E3** kernel and RPC: `substrate.publish` accepts an `envelope`; the node
  registry is the key registry; denials become `substrate.write.denied` chain
  events, rate-limited. RPC `node.register` grants the Daemon class only;
  `ConstrainedEdge` comes only from leaf enrollment (amendment 5). The old
  `node_publish_payload` form is accepted for one deprecation window.
- **E4** compact edge form (`WSEC`, 69 bytes over the signing bytes) and leaf
  ingest in `mesh_serve.rs`: ACK only on applied or already applied. The ESP32
  publisher `LeafLink::enqueue_substrate` builds in the ESP-IDF container but
  is not called yet.

Open, each on a board card:

- No ML-DSA-65 key is bound to node identities, so every dual envelope is
  refused (`PqKeyMissing`) and the daemon has no envelope signer (97fedea2).
  This blocks E5.
- Post-quantum gaps: Ed25519-only edge hop (b8cd8712), WLF1 link (f56a385b),
  `node.register` proof (d0513d8d), the legacy payload form (05c938c4), the
  leaf `PublishAck` and the leaf `PublishRefusal` (4d347001).

### Leaf robustness (cards e965610d, 24e03d8e)

- **Terminal refusal (`WLR1`).** When a frame that passed the leaf replay
  floor is refused for a reason that cannot change on a retry, the daemon
  commits the floor at that frame with the refusal recorded and answers with
  a `PublishRefusal` (`weftos-leaf-types`, `link::refusal`): leaf id, frame
  seq, frame digest and a one-byte reason, Ed25519-signed by the machine key
  under its own domain. The leaf verifies it with the pinned mesh key, like
  `PublishAck`, and drops that one entry (`OfflineJournal::refuse`, counted in
  `refused`). A resend of the frame gets the same refusal, never a second
  apply. Compatibility: an older leaf ignores `WLR1` and keeps retrying, but each
  retry is a floor duplicate, so nothing is applied or chained again; an older
  daemon never sends `WLR1`. The refusal is classical only (card 4d347001).
  Every terminal refusal chains one `mesh` / `leaf.frame.refused` event when
  the floor commits (leaf id, seq, frame digest, reason; no payload bytes or
  keys); a resend is answered from the floor and chains nothing.
- **Which refusals are terminal (rule).** The leaf deletes the write on a
  refusal, so a reason is terminal only if it holds forever for that exact
  frame, whatever the daemon's version, config or clock. The outer WLF1
  signature already proves the leaf wrote the frame, so a payload the daemon
  cannot use is version skew between leaf and daemon code, not an attack.
  When in doubt the refusal is not terminal: losing data is worse than a
  visible wedge. Terminal, and why each holds forever:
  - `not_owned`, from `VerifyError::PathNotOwned` only: the envelope's path
    is signed and the author's own `substrate/<id>/` prefix is fixed by the
    certificate's key.
  - `stale_seq`: the envelope seq is at or below the author's applied
    high-water mark and its id is not remembered as applied. The mark only
    rises (a reset needs a re-issued certificate, which also voids the old
    frames), and the leaf delivers in order, so that seq never becomes new.
  - `too_old`: a stamp older than the backlog bound only grows older, once
    the daemon's clock has settled (10 minutes after boot; see the clock
    rule below, including the risk of a forward clock step).

  Not terminal (no floor commit, no reply, the connection closes, the leaf
  keeps the entry): an envelope id or signature that does not verify, a
  payload that does not decode as a compact envelope or does not match the
  frame, an IPC payload or topic outside the daemon's allowlist, an op the
  store does not take yet (append, remove: `UnsupportedOp`), a value or path
  form the daemon refuses, an ownership rule that depends on grants or the
  bootstrap identity, no store or write policy installed, an unknown author
  (enrollment race), a future stamp. Each such wedge chains one
  `mesh` / `leaf.frame.stuck` event per (leaf, seq) per hour, within a
  16-per-minute budget; the frame seq must be the floor plus one, so a leaf
  has at most one stuck head at a time. The edge pad firmware journals
  `replace` deltas only until the store takes the other ops.
- **Denial dedup.** `DenialBudgets` holds a `DenialDedup`: a verified denial
  is chained at most once per (author, envelope id) per hour (1024 pairs,
  oldest forgotten first); repeats are counted and the count rides on the next
  event for that pair (`repeats`). Unproven denials are not keyed (a claimed id
  could silence a real one) and keep their budget.
- **Clock: edge backlog rule (decision).** A fresh edge envelope (seq above
  its author's high-water mark, from a constrained edge identity) may carry a
  `ts_ms` up to `ReplayConfig::max_edge_backlog` (default 24 h) in the past; a
  future stamp keeps the symmetric 5-minute skew bound, and dual envelopes
  keep the symmetric bound both ways. Replay of an old envelope is still
  refused by the seq high-water mark and, across daemon restarts (the mark is
  in memory), by the leaf's durable replay floor, the only way an edge
  envelope enters. Past 24 h the write is refused for good (`too_old`), but
  only once the daemon trusts its own clock: within the first 10 minutes
  after daemon boot (`DaemonClock::SETTLE`) a too-old stamp is not terminal
  and the entry stays, because the host clock may not be synced yet. The
  daemon has no clock-synced signal of its own (its mesh `ClockSource` is
  always `Local`), so the boot window is the only guard. Accepted risk: a
  daemon clock that steps forward by more than 24 h after that window makes
  every pending journal entry look too old, and those entries are dropped. The
  leaf does not sign a substrate envelope while its wall clock reads earlier
  than its certificate's `issued_at` (`LeafCertificate::synced_wall_ms`), so
  a pre-SNTP stamp near the epoch is never journaled; the daemon refuses one
  from older firmware for good rather than wedging.
- **Seq reset on re-enrollment.** `leaf.reset_floor` now calls
  `MeshRuntime::reset_leaf_floor`, which removes the replay floor (same
  re-issued-certificate rule) and then calls
  `SignedWriteGate::reset_author`, forgetting that author's high-water mark
  and remembered ids. A reflashed leaf's envelopes, which restart at seq 1
  with the journal, are then accepted. Frames from before the reset still
  fail on the old certificate.

### E5: cross-node envelopes and relay seals (card 80c91c83)

Built on `w2/e5-relay`, on top of ADR-133 (pinned node ML-DSA-65 keys).

- **Transport.** Control topic `mesh.substrate.envelope`
  (`clawft_kernel::mesh_substrate_sync`). `{"t":"env"}` carries the sender's
  own dual envelope; `{"t":"relay"}` carries a relay seal. Accepted only on a
  connection admission verified as a full node (`peer_not_admitted`
  otherwise, and no answer to an unverified peer). The write goes through
  `SubstrateService::publish_signed` with the node registry (pinned keys),
  the store's write policy, the local clock and the runtime's own peer
  `DenialBudgets`; gate denials are chained as `substrate.write.denied`. The
  answer carries a stable `code` (and `verify_code`).
- **Direct envelopes** must be dual (`pq_required` for an Ed25519-only one)
  and authored by the sending node (`author_not_peer`).
- **Relay seal** (`weftos_substrate_envelope::RelayEnvelope`). Seal bytes
  `weftos.substrate.relay.v1`: relay id, relay seq and ts, inner suite, inner
  author, inner id and, for an edge inner, the author's Ed25519 key. Signed
  with the bound v3 dual suite under context `weftos/substrate-relay/v1`
  (never valid as an envelope signature). The receiver checks: the relay is
  the sending node (`relay_not_peer`) and not the inner author
  (`relay_self`); the seal id; the relay is a registered daemon
  (`relay_not_daemon`) with a pinned ML-DSA-65 key; the seal signature
  (`relay_seal_failed`). Then the inner envelope as itself
  (`relay_inner_failed`): a dual inner under its author's pinned keys; an edge
  inner under the key the seal carries, accepted only when it derives to the
  author id (`SHA-256(key)[..16]`) and the author is not a registered node
  (`relayed_key_mismatch`). A relay cannot forge or alter a known author's
  write. E5 as first built also let it vouch for any edge key it had made
  itself; amendment 7 closes that. Path policy applies to the inner author and path.
- **Replay.** Both the relay's seq (one counter with its own envelopes) and
  the inner author's seq are checked against their high-water marks under
  the one replay lock. A seal already applied, or a fresh seal around an inner
  envelope already applied (a second relay of it), is a no-op; a lower relay
  seq is `relay_stale_seq`; a lower inner seq is `stale_seq`, whichever node
  relays it.
- **Clock.** The seal stamp and the inner stamp both get the symmetric
  5-minute bound (`relay_clock_skew`, `clock_skew`).
- **Peer limits, before any decoding or ML-DSA-65 work.** Each admitted
  peer has a frame budget (default 64 a second, `rate_limited`), an
  in-flight queue (default 32, `in_flight_limit`) and a refusal budget
  charged with each frame it gets refused (default 32 a minute). A peer that
  uses up its refusal budget is cut off (`peer_throttled`) until the window
  ends. Admitted frames are verified by one worker per peer on the blocking
  pool, in arrival order, so seq semantics are unchanged and signature work
  never runs on the async runtime.
- **Refusals before the gate** (`peer_not_admitted`, `rate_limited`,
  `in_flight_limit`, `peer_throttled`, `malformed`, `pq_required`,
  `author_not_peer`, `relay_not_peer`) are chained as `substrate.write.denied`
  with `"stage": "sync"` and `"identity": "claimed"`, once per (peer, code)
  per hour through the same dedup kind as gate denials; repeats ride on the
  next event. From an unverified connection they also draw on the
  `unproven` budget.

Ambiguities, decided fail-closed (owner decisions):

1. *Forwarding a daemon's own dual envelope without a seal.* The decision text
   says a relay need not be trusted, so a bare forward could verify. E5
   requires the sender to be the author; anything else needs a seal.
2. *Edge backlog across nodes.* The 24 h edge backlog is WLF1-only; this node
   holds no replay floor for another node's leaves. A relayed edge write older
   than 5 minutes is refused, so an offline leaf's journal replicates
   cross-node only while fresh.
3. *Which relay may vouch for an edge author.* Any admitted, pinned daemon may
   relay any self-certifying edge id; nothing ties a leaf to its parent here.
   *Superseded by amendment 7.*
4. *Relayed daemon envelopes are symmetric too*, so anti-entropy catch-up of
   older daemon writes (ADR-064) is refused until a rule exists.
5. Replay state stays in memory: after a restart, a relay could replay a
   genuine envelope still inside the 5-minute window.

Not built: deciding which writes replicate to which peers (ADR-064), calling
`send_envelope` / `send_relay` from the leaf ingest path.

## Amendment 7 (2026-12-23): relayed edge authors must be enrolled

A key that derives to its own author id proves only that the signer holds that
key. Anyone can make one, so under E5 any admitted relay could invent a device
and vouch for it. It could also present a revoked daemon's classical key as a
device. This amendment replaces the E5 rule.

**Rule.** A relayed edge envelope is accepted only if its author is enrolled by
the operator, is not a daemon (registered now, or with a pinned ML-DSA-65 key
from before), and the seal's key derives to the author id. The owner's decision
(2026-12-23) is that the operator key is the only authority that enrols or
revokes devices.

### Built now (step 1)

- `NodeRegistry` accepts a relayed edge author only from its enrolled set. The
  set is empty and has no loader, configuration key or setter: **relayed edge
  writes are off** (`relay_inner_failed`, verify code `edge_not_enrolled`).
- A registered or pinned daemon id is never a device
  (`relayed_key_mismatch`). A pin outlives revocation and removal. A removed
  daemon that never had a pin is refused because nothing is enrolled.
- Refusals are chained as `substrate.write.denied` under the unproven budget,
  and leave no replay entry.
- Devices writing to their own home node, direct daemon envelopes and relayed
  daemon envelopes are unchanged.

### Planned, not built

- A versioned enrolment list signed by a pinned operator key, bound to the mesh
  id, valid for at most 90 days, naming each device's key and the daemons that
  may relay it. A newer list without a device revokes it.
- Refusing dual and relayed envelopes stamped before the receiver's gate
  started (ambiguity 5 stays open until then).
- Leaf replay-floor marks in the chain.

### Accepted risks

A lost operator key means resetting every device by hand. A stolen one can
enrol devices once the list exists. The planned list is signed with Ed25519
only, which is not post-quantum.

### Anchor limit

There is no hardware anchor. The planned chain records can show that a single
file was rolled back. A rollback of the whole disk, chain included, **cannot be
detected**: it can bring back an older enrolment list, including revoked devices
until that list expires, and older replay state.

## Alternatives considered

- **Sign at the transport layer (per-connection), not per-delta.** A
  Noise/TLS session authenticates the *peer*, but the substrate's value is that
  a delta remains verifiable after it is stored and re-replicated by an
  untrusted relay (ADR-064). Transport auth dies at the socket; content
  signatures survive the hop. Rejected for the same reason AgentBBS re-verifies
  every message on ingest rather than trusting the relayer (their ADR-0007).
- **Sign the serialized JSON of the delta directly.** Avoids a separate
  canonical encoder but re-introduces JSON-canonicalization ambiguity (key
  order, number formatting, whitespace) as a forgery surface. Rejected in
  favor of explicit length-prefixed framing, matching AgentBBS ADR-0003.
- **Merkle-root the whole substrate and sign the root instead of per-delta.** A
  single signed root is cheap to verify but forces whole-tree snapshots and
  loses per-write attribution and per-write path-ownership enforcement.
  Rejected as the *primary* unit; a signed snapshot digest is still used for
  bootstrap in ADR-064, layered on top of per-delta envelopes.
- **Require ML-DSA on every publish for uniform post-quantum safety.** Correct
  in the abstract, but a ~3.3 KB ML-DSA-65 signature per `pcm_chunk` is not affordable on
  an ESP32-S3 and would dominate the WiFi budget. Rejected in favor of the
  ADR-028 cross-node/local split.

## References

- **AgentBBS** (github.com/ruvnet/AgentBBS) — read for design patterns only.
  AgentBBS is **FSL-1.1-MIT** (Functional Source License, inherited from
  late.sh), *not* MIT or Apache. No code was copied; the patterns below were
  reimplemented from the design described in its ADRs.
  - ADR-0003 (Content-Addressed, Signed Messages) — the id = hash(canonical
    length-prefixed signing bytes) discipline and verify-recomputes-id-then-
    checks-signature order.
  - ADR-0002 (Anonymous Ed25519 Identity) — key-only, self-authenticating
    authorship.
  - ADR-0016 (Anonymous Client-Held Keys) — the constrained-client-signs /
    server-only-verifies split, applied here to the ESP32 publisher.
  - ADR-0007 (Zero-Trust Federation) — re-verify on every ingest, never trust
    the relayer.
- WeftOS internal: ADR-025, ADR-028, ADR-057, ADR-022;
  `crates/clawft-substrate/src/delta.rs`, `snapshot.rs`;
  `.planning/sensors/JOURNALED-NODE-ESP32.md`.
