# formal/ — Lean 4 proofs for WeftOS governance

Stdlib-only Lake project (no Mathlib, no dependencies). Not part of the cargo workspace, not shipped in
any binary, not a cog. Plan: `docs/research/lean-governance-proofs-2026-12-08.md`.
**Read `SPEC-GAPS.md` before quoting any theorem.**

| File | Contents |
|---|---|
| `WeftGov/Verdict.lean` | model of `evaluate_flagged`; `evaluate_perm` (order independence, all orders), `evaluate_ext` (only the set of rules matters), `add_rule_mono`, `verdict_mono`, `hard_is_deny`, `firing_hard_deny_denies` (any rule kind), reachability invariant |
| `WeftGov/Buggy.lean` | mutation guard: the pre-G0 bug breaks order independence on a concrete pair |
| `WeftGov/Merge.lean` | F2: `RuleDistribution::merge` as set union: `Store.join_comm`, `_assoc`, `_idem`, `receiveAll_ext` (order and repeats do not matter), `unauthorised_never_loosens` (engine) and `_gate`, `mixed_unauthorised_never_loosens` (mixed into signed traffic), `evaluate_rules?_eq` (dropped records); mutant `naive_filter_diverges` |
| `WeftGov/MergeLww.lean` | the merge before F2 was fixed, kept as the hazard: it converges and `merge_can_loosen` |
| `WeftGov/Exempt.lean` | F1: `gateCurrent` (old hazard) vs `gateFixed` (owner decision, now in `gate.rs`); `firing_hard_deny_stands` |
| `WeftGov/Glob.lean` | selectors and globs; `globsOverlap_iff` (the overlap check is exact for non-empty globs), `globsOverlap_misses_empty` |
| `WeftGov/Overlay.lean` | A3: definitions only. Rules with selectors, the project-overlay merge (`merge` as in the Rust, `mergeOld` as before card `8c9a26e0`) and its refusals |
| `WeftGov/OverlayTighten.lean` | `overlay_merge_tightens` and `_gate` (tighten-only, no hypothesis), `overlay_mergeOld_can_loosen` (defect A3-1, fixed: the old merge was not), `merge_limits_tighten`, `append_rules_tightens` (user overlay), `overlay_deny_always_denies`, `overlay_approval_never_permits`, `parent_deny_stands`, `accepted_approval_is_disjoint`, `overlap_check_misses_denies`; mutant `merge_without_hardening_loosens` |
| `WeftGov/OverlayHash.lean` | `effectiveHash_perm` (parent rules, deny entries and named approval entries in any order), and where order does show (defect A3-2): `glob_order_changes_the_rules`, `anonymous_approval_order_changes_the_rules` |
| `WeftGov/DrtCase.lean` | PRNG, digests and rule drawing the vector tools share; no claims |
| `tools/DrtGen.lean`, `tools/MergeDrtGen.lean`, `tools/OverlayDrtGen.lean` | write the differential-test vectors the Rust harnesses read |
| `tools/axiom-audit.sh`, `tools/AxiomAudit.lean` | fails on `sorry`, `native_decide`, a build warning, a project `axiom`, any axiom outside `propext` / `Quot.sound` / `Classical.choice`, an unimported source, or zero theorems |

## Build

```sh
cd formal
lake build                 # a few seconds once the toolchain is installed
sh tools/axiom-audit.sh    # axiom + sorry gate
sh tools/audit-selftest.sh # negative control: plants bad proofs, the audit must reject each
```

Toolchain pin: `lean-toolchain` (Lean 4.36.0, about 3 GB on disk). Install it outside a full home
disk with `ELAN_HOME=<dir> elan toolchain install leanprover/lean4:v4.36.0`.

## Differential random testing (Rust against the model)

`crates/clawft-kernel/tests/governance_drt.rs` compares `GovernanceEngine` with verdicts computed by
this model: all 554,400 G0 evaluations and 1,048,576 pseudo-random cases (fixed seed; one FNV-1a
digest per 4096 cases). It also reintroduces the pre-G0 bug and requires a mismatch. Run it with
`scripts/build.sh test clawft-kernel --test governance_drt --test governance_gate_drt`. The second
target compares the gate, with and without an operator exemption, against `gateFixed`.

`crates/clawft-kernel/tests/rule_merge_drt.rs` does the same for `RuleDistribution::merge`: 4,096
cases of unsigned, signed and forged records with real Ed25519 signatures, comparing the held set,
the set in force and the engine verdict. The last-writer-wins merge is its mutant.

`crates/clawft-kernel/tests/overlay_merge_drt.rs` does it for `governance_overlay::merge`: 32,768
cases (8,253 accepted) comparing acceptance, every merged rule, the limits, and the engine verdicts of
the parent alone and of the merge on four requests each. Its mutants are a merge that does not harden
the parent's rules, one that keeps the approval tag on a rule of any kind, and one that lets the
overlay raise the threshold. Its `#[ignore]`d test is the open defect A3-2 (`SPEC-GAPS.md`); it FAILS
when run with `scripts/build.sh test ... --ignored`.

Regenerate the vectors after a model change (about 40 s):

```sh
cd formal
lake build
lake env lean --run tools/DrtGen.lean ../crates/clawft-kernel/tests/data/governance_drt_v1.txt
lake env lean --run tools/MergeDrtGen.lean ../crates/clawft-kernel/tests/data/rule_merge_drt_v1.txt
lake env lean --run tools/OverlayDrtGen.lean ../crates/clawft-kernel/tests/data/overlay_merge_drt_v1.txt
```

A changed vector file means the model's behaviour changed; review it as such. The PRNG and case
encoding exist twice (`WeftGov/DrtCase.lean`, `tests/support/drt_rules.rs`); the `GOLD` lines check they
agree. The G0 rule sets exist twice too (`tools/DrtGen.lean`, `tests/support/g0_domain.rs`), and so do the
overlay tables (`tools/OverlayDrtGen.lean`, `tests/support/overlay_cases.rs`).

## Chain replication (A4)

What a node accepts from a peer. Gaps and open defects: `SPEC-GAPS.md`, section "Chain model".

| File | Contents |
|---|---|
| `WeftGov/ChainEvent.lean` | an event, the exact bytes `compute_event_hash` covers, and when they determine the fields: `preimage_covered`, `only_the_boundary_is_ambiguous`, `nul_moves_the_boundary` (C3) |
| `WeftGov/Chain.lean` | `append_replica_verified`: `accepted_extends_tip`, `run_sound`, `run_appends`, `sound_localAppend`, `occupied_sequence_unchanged`, `fork_refused`, `different_content_is_a_fork`, `equal_head_equal_preimages`, `equal_head_equal_history`, `uncovered_fields_are_free` (C1) |
| `WeftGov/ChainNames.lean` | what replication refuses by name: the reserved sources and kinds, and what a node folds from its own chain (`is_local_only`) |
| `WeftGov/ChainReplica.lean` | `ReplicaProof::verify_batch`, `append_signed` and the mesh batch loop: `proof_establishes`, `proof_fixes_batch`, `accepted_history_is_the_signers`, `applyBatch_is_run`, `applyBatch_history_is_the_signers_prefix`, `unverified_batch_changes_nothing`, `proof_ignores_uncovered_fields`; mutants `no_link_check_is_unsound`, `no_trim_misses_a_padded_source` |
| `WeftGov/ChainGuards.lean` | what the replication checks protect: `reserved_refused`, `reserved_never_replicated`, `local_only_never_replicated`, `replication_cannot_stop_saves`, `run_nulFree`, `localAppend_nulFree`; `replication_cannot_swallow_an_append`; `localAppend_old_read`; mutants `unreserved_cutover_stops_saves` (C4), `nul_splits_one_head` (C3), `planted_key_swallows_an_append` (C2), `old_null_read_refuses_an_honest_event` (C6), `listed_names_admit_a_store_grant` |
| `tools/ChainDrtGen.lean` | writes the vectors, with its own SHAKE-256 |

**What a `ReplicaProof` establishes**, if signatures cannot be forged: the trusted signer signed this
`(chain id, sequence, hash)`, and the batch recomputes and links up to it. If that signer only signs
heads of its own linked log, then after an event accepted by the single-event rule (`acceptSigned`,
`append_signed`) the receiver's whole history is the signer's in every field the hash covers (given
`NoCollision`, and no NUL in `source` or `kind`, which replication refuses). That is
`accepted_history_is_the_signers`. A batch (`applyBatch`) can stop part way;
`applyBatch_history_is_the_signers_prefix` says that whenever it changed anything, the receiver's whole
history is the signer's up to some point, not necessarily up to the signed head.
Replication is not wired in production today: only tests call it.
**What it does not**: who authored an event, that the events are true or allowed, that the head is
recent, that the batch fits this receiver's chain (`accept` checks that), that the signer showed the
same history to everyone, or any field outside the hash (sub-second time, idempotency key).

Collision resistance is the hypothesis `NoCollision H A B`: no collision between the byte strings of
the two logs being compared. It is never an axiom, and never global injectivity, which no 32-byte hash has.

`crates/clawft-kernel/tests/chain_replica_drt.rs` compares 2,048 cases with the real `ChainManager`
(half one event at a time through `append_signed`, half as JSON batches through `MeshRuntime`), on every
refusal, the log length and the head hash. Fourteen mutants each leave out one check or restore an old behaviour; all are caught.
`chain_replica_gaps.rs` holds the open defects as ignored, failing tests.

```sh
scripts/build.sh test clawft-kernel --test chain_replica_drt --test chain_replica_gaps
scripts/build.sh test clawft-kernel --test chain_replica_gaps --ignored --no-fail-fast   # fails: open defects
cd formal && lake build    # then regenerate the vectors, about 2 min:
lake env lean --run tools/ChainDrtGen.lean ../crates/clawft-kernel/tests/data/chain_replica_drt_v1.txt
```

## Merkle commitments (A5)

`WeftGov/Merkle.lean`: `mmr_root_injective`, `mmr_sound`, `mmr_complete`, `smt_sound`,
`field_injective`, `event_bytes_injective`, with the old forgeries as `mmr_untagged_confusable`,
`smt_raw_forgeable` and `event_bytes_nul_ambiguous`. Limits: `SPEC-GAPS.md`, section "Merkle model".

`crates/exo-dag/tests/merkle_drt.rs` compares mountain-range roots for 1 to 65 leaves and 4,000 sparse
proofs with the model; `soundness.rs` holds the three forgeries.

```sh
scripts/build.sh test weftos-exo-dag
cd formal && lake build    # then regenerate the vectors:
lake env lean --run tools/MerkleDrtGen.lean ../crates/exo-dag/tests/data/merkle_drt_v1.txt
```

## Delegation chains (A6)

`WeftGov/Delegation.lean`: `chain_signers_named`, `chain_hands_on`, `chain_within_root`, `chain_live`,
`message_injective`, with the old forgeries as `old_accepts_stranger`, `old_accepts_wider_scope` and
`pipe_ambiguous`. Limits: `SPEC-GAPS.md`, section "Delegation model".

`crates/exo-resource-tree/tests/delegation_drt.rs` judges 3,000 chains, really signed, as the model does;
`delegation_soundness.rs` holds the forgeries and the cache defects.

```sh
scripts/build.sh test exo-resource-tree
cd formal && lake build    # then regenerate the vectors:
lake env lean --run tools/DelegationDrtGen.lean ../crates/exo-resource-tree/tests/data/delegation_drt_v1.txt
```

## Node admission (A7)

`WeftGov/Admission.lean`: `admitted_only_if`, `enforce_serves_only_members`, `enforce_refuses_unverified`,
`scope_trusted_only_for_members`, `unverified_never_member`, `enforce_leaf_is_limited`. Limits:
`SPEC-GAPS.md`, section "Admission model".

`crates/clawft-kernel/tests/admission_drt.rs` runs every case of the model (216 verified hellos and 9
unverified) through the real gate.

```sh
scripts/build.sh test clawft-kernel --test admission_drt
cd formal && lake env lean --run tools/AdmissionDrtGen.lean ../crates/clawft-kernel/tests/data/admission_drt_v1.txt
```

## Bid scoring and settlement (A8)

`WeftGov/Cardano.lean` specifies the scoring rules of the offload plan before any code exists. Two of
its results are decisions still open: see `SPEC-GAPS.md`, section "Bid scoring and settlement".

## Workload gate and caller doors

`WeftGov/Workload.lean` (the `workload.*` gate): `permit_only_if`, `no_permits_never_permits`,
`revocation_holds`, `ceiling_beats_permit`, `permit_order_irrelevant`, `teardown_permit_only_if`.
`WeftGov/Doors.lean` (what callers may append): `door_accepts_only_replicable`, `blind_door_suffices`.

`workload_drt.rs` judges every effect under an allow-all permit and 4,000 random cases as the model
does; `doors_drt.rs` runs 17,556 name pairs through the door filters. Limits: `SPEC-GAPS.md`.

```sh
scripts/build.sh test clawft-kernel --test workload_drt
scripts/build.sh test clawft-kernel --test doors_drt
cd formal && lake env lean --run tools/WorkloadDrtGen.lean ../crates/clawft-kernel/tests/data/workload_drt_v1.txt
lake env lean --run tools/DoorsDrtGen.lean ../crates/clawft-kernel/tests/data/doors_drt_v1.txt
```

## Proof attestations (ADR-136)

`subjects.txt` lists the modelled Rust files. With those and the specification committed, this runs
the audit and writes a record of what was proved about which hashes:

```sh
node formal/tools/attest.mjs > attestation.json   # from the repository root, `lake` on PATH
weaver chain attest attestation.json              # appends it to the daemon's chain
```

The record is evidence only. Nothing reads it to decide anything, and it does not show that the Rust
matches the model; the differential tests above do that.

## Rules (from the plan, Q8/Q9)
Exports only, never untrusted Lean source, on any verifier node. Permitted axioms: `propext`,
`Quot.sound`, `Classical.choice`. No `sorry`, no `native_decide`; `decide +kernel` is allowed.
