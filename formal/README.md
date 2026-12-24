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

## Rules (from the plan, Q8/Q9)
Exports only, never untrusted Lean source, on any verifier node. Permitted axioms: `propext`,
`Quot.sound`, `Classical.choice`. No `sorry`, no `native_decide`; `decide +kernel` is allowed.
