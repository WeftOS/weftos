import WeftGov.Verdict

/-!
# WeftGov.Buggy — mutation guard

Re-creates the pre-G0 defect: a sequential loop where a non-blocking browser match OVERWRITES
`blocking` instead of OR-ing into it. If the order theorem in `Verdict.lean` were vacuous, this
model would satisfy it too. It does not: the same two rules give different verdicts per order.
-/

namespace WeftGov

/-- Pre-fix behaviour: assignment, not OR, for a matching browser rule. -/
def buggyStep (thr : Bool) (f : Flags) (r : Rule) : Flags :=
  match r.kind, r.pred with
  | .browser, true => { Flags.join f (contrib thr r) with blocking := r.sev == .blocking }
  | _, _ => Flags.join f (contrib thr r)

def buggyEvaluate (humanReq thr : Bool) (rs : List Rule) : Verdict :=
  verdict humanReq thr (rs.foldl (buggyStep thr) Flags.bot)

def blockRule : Rule := ⟨.general, .blocking, .none, false, true⟩
def bpWarnRule : Rule := ⟨.browser, .warning, .none, true, false⟩

/-- The G0 witness: order changes the buggy verdict... -/
theorem buggy_order_dependent :
    buggyEvaluate false true [blockRule, bpWarnRule] ≠ buggyEvaluate false true [bpWarnRule, blockRule] := by
  decide

/-- ...while the fixed model is order independent on exactly the same input (theorem `evaluate_perm`). -/
theorem fixed_order_independent :
    evaluate false true [blockRule, bpWarnRule] = evaluate false true [bpWarnRule, blockRule] :=
  evaluate_perm false true (List.Perm.swap _ _ [])

end WeftGov
