# ADR-133: Post-quantum node identity: a bound ML-DSA-65 key per node, pinned at admission

**Date**: 2026-12-05
**Status**: Proposed
**Deciders**: owner (pending)
**Depends-On**: ADR-025 (Ed25519 node identity), ADR-028 (dual signing), ADR-063 (signed substrate envelopes, amendments 2, 4 and 5), ADR-103 D11 (node id hash), ADR-129 (`weftos-pq-sign`)
**Board card**: 97fedea2 (pq-identity-binding). Finding F1 of `docs/research/pq-exposure-audit-2026-12.md`; touches F6 (rotation) and F14 (id truncation). Prior decision history is UNKNOWN: the decision store was unavailable when consulted on 2026-12-05.

## Context

Every WeftOS identity is one Ed25519 key. The node id is
`hex(SHA-256(ed25519_pk)[..16])` (ADR-025 as amended by ADR-103 D11). The
only ML-DSA-65 key a daemon holds is the chain checkpoint key beside its chain
key (`chain_pq::pq_key_path_for`, ADR-129). That key is never advertised,
pinned or registered.

ADR-063 amendment 2 says an envelope author's keys come from a trusted
registry, and amendment 4 says a dual envelope is accepted only when the
ML-DSA-65 half verified under the author's *registered* ML-DSA-65 key. The
node registry has had no such key, so every dual envelope is refused
(`PqKeyMissing`) and E5 (cross-node dual envelopes) cannot be built. ADR-063
deferred the identity question to "a dedicated identity ADR". This is that
ADR.

The threat is forge-later. A cryptographically relevant quantum computer
(CRQC) recovers an Ed25519 secret key from its public key. Anything that
distributes an ML-DSA key *under an Ed25519 signature alone* can then be
forged. So the binding between a node's Ed25519 identity and its ML-DSA key
has to be fixed *before* a CRQC exists: pinned at first contact, or derived
into the id itself.

## Decision

### 1. One ML-DSA-65 key per node identity, beside `node.key`

- A daemon's node ML-DSA-65 key lives at `<runtime>/node.mldsa65`, the
  `pq_key_path_for(node.key)` name. It is generated on first boot with the
  `weftos-pq-sign` keyfile format (version 2, owner-only 0600, `create_new`
  into a temporary name, synced, renamed; symlinks, non-regular files and
  group- or world-readable files are refused). It is loaded with `node.key`
  (`node_identity::load_or_generate`) and handed to the kernel at boot with
  the Ed25519 seed (`Kernel::boot_with_node_keys`).
- It is **separate from the chain checkpoint key.** The user daemon signs its
  chain with `~/.weftos/user.key` (ADR-103 D-5), whose ML-DSA partner is
  `user.mldsa65`: a user identity, not a machine identity. A legacy daemon
  signs with `chain.key` beside the checkpoint. Reusing either for the node
  would tie a machine identity to a user or chain identity, give them one
  rotation schedule, and let a chain-key compromise impersonate the node.
- The one exception is a project kernel (ADR-103 A7). Its node key *is* the
  project key, so its node ML-DSA key should be `project.mldsa65`, the same
  file its chain uses. That is acceptable because A7 already makes the
  project key the single identity of that kernel; splitting only the PQ half
  would add a second identity with no second owner.
- Service mode (ADR-103 P3-U): the machine mesh service holds `node.key` and
  must hold `node.mldsa65` too. Until it does, a service-mode node is
  classical-only on the mesh and its user daemon has no envelope signer.

### 2. The binding: both keys sign

A binding statement says "the holder of Ed25519 key `E` also holds ML-DSA-65
key `M`, in scope `S`":

```text
msg = "weftos/node-pq-binding/v1\0" || E (32) || len(M) u32 BE || M (1952)
      || len(S) u32 BE || S
sig = DualSignature::sign_bound(msg, ctx = "weftos/node-pq-binding/v1", E_sk, M_sk)
```

It is checked with `DualSignature::verify_pq_required`, so only the bound v3
suite with both halves verifying is accepted. The Ed25519 half shows the
classical identity vouches for `M`; the ML-DSA half shows possession of `M`.

`S` is the context the binding is valid in. In a mesh hello it is the hello's
own signed bytes, which include the Noise handshake hash: a captured binding
cannot be replayed into another session. For a pairing payload it would be
the pairing request id and the peer node id.

### 3. Pinning at first admission or pairing (trust on first use)

- `AdmitHello` gains two optional fields: `ml_dsa65` (the verifying key,
  standard base64) and `pq_binding` (the binary `DualSignature`, standard
  base64) over the binding with `S` = the hello's signed bytes. The protocol
  version stays `1` and the Ed25519 `sig` still covers exactly the v1 bytes,
  so a node without this change ignores the new fields and admits the peer as
  before. One field without the other, or a binding that does not verify, is
  a failed hello (`bad_pq_binding`): never a silent fall back to classical.
- The first verified dual hello that an enforcing gate admits as a member
  pins `(E, M)` for that node id and registers the node in the node
  registry. Key possession alone (`off` / `observe`, where a verified key is
  not membership) pins and registers nothing, so a stranger cannot fill the
  store; the store also has a hard cap. Pins persist in
  `<runtime>/node-pq-pins.json` (written through a temporary file and a
  rename). A pin file that cannot be read refuses boot rather than starting
  empty, because an empty store would reopen trust on first use for every
  peer.
- After a pin, for that node id:
  - the same `M` is accepted;
  - a different `M` without a valid rotation record is refused
    (`pq_key_mismatch`);
  - a hello with no ML-DSA key is refused (`pq_downgrade`).

  Both refusals reach the gate as failed hellos, so `enforce` closes the
  connection and `observe` / `off` serve the peer as an unverified legacy
  peer with no bound identity. The check runs before the gate; the pin is
  written only after the gate admits, under the store's lock, so two racing
  hellos cannot both pin.
- The node registry's `KeyRegistry` returns the pinned key, so a dual
  envelope from an admitted daemon verifies through the registry
  (`PqStatus::Verified`). This is what ADR-063 E5 consumes.
- The pairing ceremony (ADR-108 P2b) should pin from the pairing payload:
  `PairPayload` and `report.mesh_identity` carry `ml_dsa65` and
  `pq_binding`, and `workload-peers.json` / `mesh.json` store `ml_dsa65`
  beside `ed25519`. A pairing pin is stronger than trust on first use,
  because the operator approved it out of band. This is not built yet: the
  dashboard action channel caps payloads at 16 KiB, a key plus a binding is
  about 7 KiB of base64, and the dashboard has to relay the new fields.

### 4. Rotation records, signed by the old keys

A node changes its ML-DSA key only with a rotation record:

```text
msg    = "weftos/node-pq-rotation/v1\0" || E || len(M_old) || M_old
         || len(M_new) || M_new || ts_ms u64 BE
by_old = DualSignature::sign_bound(msg, ctx = "weftos/node-pq-rotation/v1", E_sk, M_old_sk)
by_new = binding(E, M_new, S = msg)
```

`by_old` shows the current pinned keys authorised the change; `by_new` shows
possession of the new key. The registry applies a record only when `E` is the
pinned Ed25519 key, `M_old` is the pinned ML-DSA key and `ts_ms` is later than
the pin. A forged record (either signature failing, or an `M_old` that is not
the pin) is refused and the pin is unchanged. A CRQC that has recovered
`E_sk` still cannot forge `by_old`, because it also needs `M_old_sk`.
Ed25519 key rotation (`key_rotation.rs`, WEFT-107) stays a separate,
classical mechanism (audit F6); folding the PQ cutover into it is follow-up
work.

### 5. Ed25519-only peers: upgrade and tolerance

- An unpinned peer that sends a hello with no ML-DSA key is admitted as
  before and marked classical-only (`VerifiedHello::is_post_quantum` is
  false, and the admission log line says `pq=false`). The registry has no
  ML-DSA key for it, so every dual envelope it signs is refused
  (`PqKeyMissing`) and it cannot author cross-node writes.
- When that peer upgrades and sends a dual hello, its key is pinned: that is
  the upgrade path. From then on a classical hello from it is a downgrade and
  is refused.
- Proposal: classical-only node hellos are tolerated until the 0.9.0 release.
  After that a `kernel.mesh.require_pq_identity` setting (default on under
  `enforce`) refuses them. Constrained edge identities (ESP32 leaves) stay
  Ed25519-only under ADR-063 amendment 5; that gap is card b8cd8712.

### 6. The hybrid node id

The card asks for `SHA-256(ed_pk || mldsa_vk)` at 32 bytes for new
identities. Changing what a node id is touches every place a node is named:
envelope signing bytes (`AUTHOR_ID_LEN` is 32), substrate path segments,
`is_node_id`, leaf types, cluster membership, `MeshId`, certificates and
dashboards. The options:

| Option | Id for new nodes | Old ids | Self-certifying | Cost |
|---|---|---|---|---|
| A. Keep the id, bind by pin (built here) | `SHA-256(E)[..16]`, 32 hex | unchanged | No: the ML-DSA key rests on the pin | none beyond this ADR |
| B. Full hybrid, 64 hex | `hex(SHA-256("weftos/node-id/v2\0" ‖ E ‖ M))` | stay 32 hex, never re-derived | yes, 256-bit | envelope signing bytes v2 (author 32 or 64 hex), `is_node_id`, path rules, leaf and mesh types, mixed-version rules |
| C. Truncated hybrid, 32 hex | `SHA-256("weftos/node-id/v2\0" ‖ E ‖ M)[..16]` | unchanged | yes, 128-bit | no length change, but a v2 id looks like a v1 id, so every check must try both derivations or ask the registry |
| D. Tagged | `"q" ‖ hex(SHA-256(...))` | unchanged | yes | as B, plus a non-hex character that breaks every "32 lowercase hex" check |

**Recommendation: A now, B for identities created after a mesh-wide switch.**
B is the only option that removes trust on first use *and* the 128-bit
truncation (audit F14) without making ids ambiguous. The length is the
version tag: ids compare as exact lowercase strings; a 64-hex id is always
checked as `SHA-256(tag ‖ E ‖ M)` and a 32-hex id always as
`SHA-256(E)[..16]` plus its pinned binding. Old ids stay valid forever, and
nothing is re-keyed. The switch needs a v2 envelope signing-bytes rule and a
minimum mesh version, so it is the owner's call and is **not implemented**:
node ids are exactly as they were.

## Consequences

### Positive

- A peer daemon's ML-DSA-65 key is in the registry for every admitted daemon
  that sends a dual hello, so its dual envelopes verify with
  `PqStatus::Verified` (the E5 precondition).
- The binding is pinned before a CRQC exists, so a later CRQC cannot swap a
  pinned node's ML-DSA key: that needs the old ML-DSA secret.
- The daemon seals unsigned local `substrate.publish` calls as dual
  envelopes under its own node keys, so its own RPC writes go through
  `publish_signed` with no Ed25519-only fallback (ADR-063 amendment 5).
- Mixed meshes keep working: old nodes ignore the new hello fields.

### Negative

- Trust on first use: a node first seen after a CRQC exists can be pinned to
  an attacker's ML-DSA key. Pairing pins and the hybrid id (option B) close
  this; option A alone does not.
- A hello grows by about 7 KiB (a 1,952-byte key and a 3,379-byte binary
  dual signature, both base64).
- A node that loses `node.mldsa65` without a rotation record is refused by
  every peer that pinned it until an operator removes its entry from
  `node-pq-pins.json`. This is deliberate.

### Neutral

- Registrations stay in memory; only the PQ pins persist.
- In-process `publish_gated` callers (sensor and control loops inside the
  daemon) still write without an envelope. They are local writes by the
  daemon's own code, not boundary crossings; `Kernel::node_signer` is the
  seam to move them to sealed envelopes later.

## Implementation status (2026-12-05)

Built on `w2/pq-identity-binding` (card 97fedea2):

- `clawft_kernel::node_pq`: the node key file, the binding, rotation records
  and the node envelope signer; `node_pq_pins`: the persisted pin store.
- Boot: the daemon loads `node.mldsa65` with `node.key`; the kernel holds
  it (`Kernel::node_signer`), signs its hellos with it, and the node registry
  returns it for the local node.
- `AdmitHello` optional `ml_dsa65` / `pq_binding`; pin, mismatch and
  downgrade checks in `mesh_serve::admit_first_frame`.
- `substrate.publish` without an envelope or `node_id` is sealed by the
  daemon as a dual envelope and applied through `publish_signed`.

Not built: pairing pins (`PairPayload`, `report.mesh_identity`,
`workload-peers.json`), `mesh.json`, project and user certificates, the
machine mesh service's ML-DSA key, a project kernel's node ML-DSA key,
carrying rotation records in the hello, and the hybrid id (option B).
