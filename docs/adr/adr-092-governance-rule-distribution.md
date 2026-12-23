# ADR-092: Cluster-wide GovernanceRule distribution

- **Status**: Accepted (foundation); merge and escalation amended 2026-12-23 (F2)
- **Closes / tracks**: WEFT-146
- **Date**: 2026-07-31
- **Related**: ADR-089 (ExoChain DAG merge / split-brain), governance engine

## Context

`Vec<GovernanceRule>` has historically been static and per-node. Under
multi-node mesh operation, nodes can drift on policy (one node permits
what another denies). Cross-node governance needs:

1. Versioned rule sets
2. Gossip / distribution of rules
3. Conflict resolution after split
4. Escalation when local policy denies but a peer holds a newer rule

## Decision

Introduce `crates/clawft-kernel/src/rule_distribution.rs`:

| Type | Role |
|------|------|
| `VersionedRule` | rule + version + origin_node + updated_at + optional signed `LooseningClaim` |
| `RuleGossipEnvelope` | wire payload for full/partial push |
| `RuleDistribution` | local store: upsert, merge (set union), escalate |
| `LooseningAuthority` | Ed25519 keys whose signature may loosen; empty by default |
| `EscalationOutcome` | `LocalStand` \| `Forward { peer, rule_id, peer_version }` |

**Merge**: a node keeps every record it has seen, by content hash, and merge
is set union. All records of a rule apply together until superseded. A record
supersedes others only through a `LooseningClaim` that names their hashes and
is signed by a key in the receiver's `LooseningAuthority`; otherwise it is
refused. So unsigned gossip can only tighten, and `version` orders nothing.
Proofs: `formal/WeftGov/Merge.lean`. (Until 2026-12-23 merge was
last-writer-wins on `(version, updated_at_unix, origin_node)`, which let any
peer disable a rule: finding F2.)

**Escalation**: a local `Deny` always stands and is recorded as an
`EscalationRecord`. `Forward` is not produced: it trusted a peer's unsigned
version claim. Whether to keep cross-node forwarding is open (finding F3).

Mesh transport wiring (actually sending `RuleGossipEnvelope` over
`mesh_ipc`) is left to a follow-up; the types are serde-ready.

## Consequences

- Engines can inject `RuleDistribution::active_rules()` instead of a
  static vec.
- Tests cover split/merge and escalation.
- Full K6 production gossip loop + chain anchoring of rule mutations
  remain follow-ups (not blocking WEFT-146 foundation AC).
