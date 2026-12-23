# formal/ — Lean 4 proofs for WeftOS governance

Stdlib-only Lake project (no Mathlib, no dependencies). Not part of the cargo workspace, not shipped in
any binary, not a cog. Plan: `docs/research/lean-governance-proofs-2026-12-08.md`.
**Read `SPEC-GAPS.md` before quoting any theorem.**

| File | Contents |
|---|---|
| `WeftGov/Verdict.lean` | model of `evaluate_for_caller`; `evaluate_perm` (order independence, all orders), `add_rule_mono`, `verdict_mono`, `hard_is_deny`, `overlay_deny_denies`, reachability invariant |
| `WeftGov/Buggy.lean` | mutation guard: the pre-G0 bug breaks order independence on a concrete pair |
| `WeftGov/Merge.lean` | `RuleDistribution::merge` as a join: `mergeRec_comm`, `_assoc`, `_idem`, `_ge`; F2 hazard `merge_can_loosen` |
| `WeftGov/Exempt.lean` | F1: `gateCurrent` (old hazard) vs `gateFixed` (owner decision, now in `gate.rs`) |
| `tools/DrtGen.lean` | writes the differential-test vectors the Rust harness reads |
| `tools/axiom-audit.sh` | fails on `sorry`, `native_decide`, or any axiom outside `propext` / `Quot.sound` / `Classical.choice` |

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

Regenerate the vectors after a model change (about 40 s):

```sh
cd formal
lake build
lake env lean --run tools/DrtGen.lean ../crates/clawft-kernel/tests/data/governance_drt_v1.txt
```

A changed vector file means the model's behaviour changed; review it as such. The PRNG and case
encoding exist twice (`tools/DrtGen.lean`, `tests/support/drt_cases.rs`); the `GOLD` lines check they
agree. The G0 rule sets exist twice too (`tools/DrtGen.lean`, `tests/support/g0_domain.rs`).

## Rules (from the plan, Q8/Q9)
Exports only, never untrusted Lean source, on any verifier node. Permitted axioms: `propext`,
`Quot.sound`, `Classical.choice`. No `sorry`, no `native_decide`; `decide +kernel` is allowed.
