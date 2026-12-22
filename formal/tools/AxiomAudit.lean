import WeftGov

/-! Axiom audit: every public theorem must depend only on `propext`, `Quot.sound`,
`Classical.choice`. No `sorryAx`, no `Lean.ofReduceBool` (`native_decide`).
Run: `lake env lean tools/AxiomAudit.lean` and check the output (see `tools/axiom-audit.sh`). -/

#print axioms WeftGov.fold_perm
#print axioms WeftGov.evaluate_perm
#print axioms WeftGov.contrib_wf
#print axioms WeftGov.join_wf
#print axioms WeftGov.fold_wf
#print axioms WeftGov.verdict_mono_bool
#print axioms WeftGov.verdict_mono
#print axioms WeftGov.add_rule_mono
#print axioms WeftGov.hard_is_deny
#print axioms WeftGov.overlay_deny_denies
#print axioms WeftGov.buggy_order_dependent
#print axioms WeftGov.fixed_order_independent
#print axioms WeftGov.Rec.key_inj
#print axioms WeftGov.lexCmp_swap
#print axioms WeftGov.lexCmp_eq
#print axioms WeftGov.lexCmp_trans_lt
#print axioms WeftGov.Rec.lt_irrefl
#print axioms WeftGov.Rec.lt_trans
#print axioms WeftGov.Rec.lt_total
#print axioms WeftGov.mergeRec_comm
#print axioms WeftGov.mergeRec_assoc
#print axioms WeftGov.mergeRec_idem
#print axioms WeftGov.mergeRec_ge
#print axioms WeftGov.merge_can_loosen
#print axioms WeftGov.exemption_overrides_hard_deny
#print axioms WeftGov.gateFixed_hard_stands
#print axioms WeftGov.gateFixed_eq_current_of_not_hard
#print axioms WeftGov.gateFixed_perm
