# formal/ — Lean 4 proofs for WeftOS governance

Stdlib-only Lake project (no Mathlib, no dependencies). Not part of the cargo workspace, not shipped in
any binary, not a cog. Plan: `docs/research/lean-governance-proofs-2026-12-08.md`.
**Read `SPEC-GAPS.md` before quoting any theorem.**

| File | Contents |
|---|---|
| `WeftGov/Verdict.lean` | model of `evaluate_for_caller`; `evaluate_perm` (order independence, all orders), `add_rule_mono`, `verdict_mono`, `hard_is_deny`, `overlay_deny_denies`, reachability invariant |
| `WeftGov/Buggy.lean` | mutation guard: the pre-G0 bug breaks order independence on a concrete pair |
| `WeftGov/Merge.lean` | `RuleDistribution::merge` as a join: `mergeRec_comm`, `_assoc`, `_idem`, `_ge`; F2 hazard `merge_can_loosen` |
| `WeftGov/Exempt.lean` | F1: `gateCurrent` (hazard) vs `gateFixed` (owner decision) |
| `tools/axiom-audit.sh` | fails on `sorry`, `native_decide`, or any axiom outside `propext` / `Quot.sound` / `Classical.choice` |

## Build

```sh
cd formal
lake build                 # a few seconds once the toolchain is installed
sh tools/axiom-audit.sh    # axiom + sorry gate
```

Toolchain pin: `lean-toolchain` (Lean 4.36.0, about 3 GB on disk). Install it outside a full home
disk with `ELAN_HOME=<dir> elan toolchain install leanprover/lean4:v4.36.0`.

## Rules (from the plan, Q8/Q9)
Exports only, never untrusted Lean source, on any verifier node. Permitted axioms: `propext`,
`Quot.sound`, `Classical.choice`. No `sorry`, no `native_decide`; `decide +kernel` is allowed.
