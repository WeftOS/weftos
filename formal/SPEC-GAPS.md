# What the proofs in `formal/` do NOT cover

"Proved" means "proved against this Lean model". Read this list before quoting a theorem.
Source plan: `docs/research/lean-governance-proofs-2026-12-08.md` (§7). Card: board `616b9f15`.

## Model-to-code gap
- The Lean model is **hand-written**, not extracted from the Rust. It is tied to
  `GovernanceEngine::evaluate_for_caller` (`crates/clawft-kernel/src/governance.rs`, loop ~1399-1486,
  decision table ~1488-1501) by differential random testing
  (`crates/clawft-kernel/tests/governance_drt.rs` and `governance_gate_drt.rs`, verdict kind only),
  and to `RuleDistribution::merge` by `rule_merge_drt.rs` (one rule id, up to six records and nine
  deliveries per case).
- DRT is testing, not proof. Its random cases use one request shape (a browser agent spawn with a
  binding-thread mismatch, three effect levels), at most 8 rules, no learned scorer, no rate limit.
  It does not test `apply_browser_policy_rule` / `apply_binding_thread_rule` / selector matching
  beyond the variants needed to make each boolean true or false.
- A Rust change to either function can silently diverge from the model. Rebuild the proofs and rerun
  DRT on every commit that touches `governance.rs`, `rule_distribution.rs`, `gate.rs`,
  `governance_overlay.rs`.

## Abstractions in the verdict model (`WeftGov/Verdict.lean`)
| Abstracted | Rust | Consequence |
|---|---|---|
| selector filtering | `rule.selectors_match(request)` | proofs hold for the rules AFTER filtering; the filter itself is unproved |
| browser / binding predicates | `apply_browser_policy_rule`, `apply_binding_thread_rule` | one boolean `pred` per rule; what makes it fire is unproved |
| risk threshold | `magnitude > self.risk_threshold`, `f64`, optional learned `GovernanceScorerModel` | one boolean `thr`; floats and the scorer are outside the proofs |
| `Critical` severity | treated like `Blocking` by every arm | merged into `Sev.blocking` |
| decision text | `blocking_reason` is **order dependent by design** ("first blocking rule supplies the text", binding-thread canonical reason) | the theorems cover the decision KIND only, never the reason string |
| `Vec` of active rules | `self.active_rules()` | a list; duplicates and ids are not modelled |

## Not modelled at all
- Rate limiting / per-principal and per-peer quota (WEFT-148; a quota miss is a `Deny`).
- `evaluate_in_environment` (can only tighten to `Deny`; monotone, add later).
- `GovernanceGate` chain logging, `TileZeroGate`, permit tokens.
- Overlay merge (`governance_overlay.rs` `merge`, tighten-only) — plan target A3.
- Chain linking, fork refusal, reserved sources — plan target A4.
- Concurrency, the mesh transport, key material.

## Merge model (`WeftGov/Merge.lean`)
- A record id is a `Nat` **assumed to determine the record**. In Rust it is SHA-256 over a canonical,
  length-prefixed encoding; collision resistance and the encoding's injectivity are assumed here and
  only unit-tested there (`every_field_changes_the_record_id`).
- Signature validity and signer authorisation are one boolean `sigOk`. Ed25519, key custody and who
  is in the set are outside the proofs. Convergence holds between nodes with the **same** authorised
  set; a node with fewer keys stays stricter.
- One rule id. The Rust keeps ids apart, so a claim cannot reach another rule id (unit-tested).
- `unauthorised_never_loosens` is about the merge. It says nothing about a deny that a hostile peer
  adds (any unsigned peer can tighten), about records that never arrive, or about memory: records are
  never dropped.
- At the gate the theorem covers refusals, not the warning label: a grant on an exempted action turns
  a deny into a plain permit, so an added blocking rule can remove a warning (`gate_grant_erases_warning`).
- `escalate` is not modelled. It never forwards; a local deny stands (unit-tested).

## Exemption model (`WeftGov/Exempt.lean`)
- **F1 is fixed** (card `9306d28b`): `gate.rs` implements `gateFixed`, checked by differential test
  `governance_gate_drt.rs` at both places a grant applies. `gateCurrent` is the old behaviour.
- **Not in the model: rate limiting.** A quota refusal happens before any rule runs. `gate.rs` lets
  an exemption override it, as before, EXCEPT when any active blocking hard-deny rule selects the
  request (whatever its effect threshold or predicate would have said). That is stricter than
  `gateFixed` and covered only by the unit test `a_rate_limited_grant_cannot_slip_past_a_hard_deny`.

## Trust base
Lean kernel (mitigated by a multi-kernel check, Phase 1 criterion 2), the theorem STATEMENTS and
definitions (need a second reviewer against `docs/governance/r9-g3-rule-order-review.md`), the
model-to-code link above, and the axioms `propext`, `Quot.sound`, `Classical.choice` only
(`tools/axiom-audit.sh` enforces this and bans `sorry` / `native_decide`).
