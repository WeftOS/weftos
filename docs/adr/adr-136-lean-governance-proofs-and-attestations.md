# ADR-136: Lean-checked governance proofs and proof attestations on ExoChain

**Date**: 2026-12-24
**Status**: Accepted (owner, 2026-12-24)
**Deciders**: owner (approved the plan on 2026-12-23 and accepted this record on 2026-12-24)
**Depends-On**: ADR-033 (three-branch governance), ADR-041 (ChainAnchor), ADR-089 (governance replicated on the chain), ADR-092 (chain event namespace), ADR-103 (daemon topology, reserved chain sources), ADR-129 (`weftos-pq-sign`)
**Plan**: `docs/research/lean-governance-proofs-2026-12-08.md`. Prior decision history is UNKNOWN: the decision store timed out when consulted on 2026-12-24.

## Context

Governance, merge, replication, commitment and admission logic decides what a
node accepts. Tests sample it. The `formal/` project models it in Lean 4 and
proves stated properties of the model; differential random testing compares the
Rust with the model. Nothing recorded which sources a given proof run was about.

"The chain" here is ExoChain: a per-node, hash-linked, signed audit log. It is
not a consensus blockchain, so "proofs on the chain" means recording an
attestation, not verifying a proof on-chain.

"Cardano" in the scoring model means Girolamo Cardano's dice mathematics, not
the Cardano blockchain.

## Decision

### 1. Models and proofs

- `formal/` uses the Lean standard library only, with a pinned toolchain.
- Allowed axioms are `propext`, `Quot.sound` and `Classical.choice`. No `sorry`,
  no `native_decide`, no project axiom. `formal/tools/axiom-audit.sh` enforces
  this from the compiled environment.
- `formal/subjects.txt` lists the Rust files the models describe.

### 2. Attestation (phase B1)

An attestation is one chain event, source `formal`, kind `lean.proof.attested`:

| Field | Content |
|---|---|
| `schema` | payload version, `1` |
| `commit` | git commit the hashes were read from |
| `subject` | modelled Rust files, path and SHA-256 |
| `spec` | Lean sources, toolchain, manifest, subject list and attestation tools, path and SHA-256 |
| `theorems` | names the audit counted |
| `axioms` | axioms the audit found in use |
| `lean` | toolchain |
| `checkers` | checker, version, `accepted`, `rejected` or `declined` |

`formal/tools/attest.mjs` builds the record. It refuses uncommitted subjects or
specification, and runs the axiom audit first. `weaver chain attest <file>` sends
it to the daemon, which refuses an unknown field, an unpermitted axiom, a
rejecting checker, or no accepting checker, and answers only after the event is
on disk.

The `formal` source is kernel-reserved: `chain.append` and the chain bridge
cannot write it, so an attestation on a node's own chain came through
`chain.attest` (Admin). Replication may carry it.

### 3. An attestation is evidence, not authority

Nothing reads it to allow or refuse anything. The daemon does not re-check the
proof or compare the hashes with its own binary. A record from a peer says that
the peer recorded it, not that it is true.

It says nothing about whether the Rust matches the model. That link is the
differential tests, which the record does not include.

### 4. Later phases

- **B2**: a verifier re-checks an exported proof with at least two independent
  kernels, at least one not built on the Lean runtime; no rejection, and
  `declined` is not `accepted`. It adds the export hash and reference to the
  record. Nodes that rely on a proof check it themselves.
- **B3**: a rule or overlay change carries a proof over the proposed bytes, as an
  extra required gate that never replaces human approval. It waits for the
  compiled rule function (ISOP G1). If any node then treats the event as
  authority, its kind must also be refused from replication.

## Consequences

- A reader can tell which sources a proof run covered, and whether a later
  source differs.
- Today one checker (the Lean kernel) signs off, run by whoever built the
  record. That is weaker than B2 and must not be described as independent.
- The record is only as good as the statements proved. Reviewing them is still
  a human job; open gaps are listed in `formal/SPEC-GAPS.md`.
- Emitting the record from CI needs a CI file change, which the owner approves.
