import WeftGov.Verdict

/-!
# WeftGov.Exempt — F1: operator exemption versus overlay hard deny

`GovernanceGate::exempt_action` (`crates/clawft-kernel/src/gate.rs`, `grant_applies`) turns a
`Deny` / `EscalateToHuman` into `Permit` for an exempted action.

Owner decision 2026-12-22 (research doc Q3, "go with the doc"): an overlay hard deny OUTRANKS an
operator exemption. This file states both behaviours:
* `gateCurrent`  — the behaviour BEFORE the fix, kept as the documented hazard
  (`exemption_overrides_hard_deny`) and as the mutant the differential test must catch;
* `gateFixed`    — the decided behaviour (`gateFixed_hard_stands`), which `gate.rs` now implements
  (differential test `crates/clawft-kernel/tests/governance_gate_drt.rs`).
Rate limiting is not modelled: `gate.rs` also refuses the grant on a rate-limited request that any
hard-deny rule selects (see `formal/SPEC-GAPS.md`).
-/

namespace WeftGov

/-- Behaviour before the fix: the grant overrides every blocking verdict for an exempted action. -/
def gateCurrent (exempt humanReq thr : Bool) (rs : List Rule) : Verdict :=
  let v := evaluate humanReq thr rs
  if exempt && (v == .deny || v == .escalate) then .permit else v

/-- Decided behaviour: the grant never overrides a verdict carrying the overlay hard-deny flag. -/
def gateFixed (exempt humanReq thr : Bool) (rs : List Rule) : Verdict :=
  let f := fold thr rs
  let v := verdict humanReq thr f
  if exempt && !f.hard && (v == .deny || v == .escalate) then .permit else v

/-- A firing overlay-deny rule (general, blocking, `OVERLAY_DENY_TAG`, matched by `force_on_match`). -/
def overlayDenyRule : Rule := ⟨.general, .blocking, .deny, false, true⟩

/-- F1 hazard, documented: with an exemption, the old gate PERMITS what the engine DENIES. -/
theorem exemption_overrides_hard_deny :
    evaluate false false [overlayDenyRule] = .deny ∧
    gateCurrent true false false [overlayDenyRule] = .permit := by
  decide

/-- Decided behaviour: a hard deny stands whether or not the action is exempted. -/
theorem gateFixed_hard_stands (exempt humanReq thr : Bool) (rs : List Rule)
    (hb : (fold thr rs).blocking = true) (hh : (fold thr rs).hard = true) :
    gateFixed exempt humanReq thr rs = .deny := by
  simp [gateFixed, hard_is_deny humanReq thr hb hh, hh]

/-- Without a hard-deny flag the fixed gate behaves exactly like the old one: only F1 changes. -/
theorem gateFixed_eq_current_of_not_hard (exempt humanReq thr : Bool) (rs : List Rule)
    (hh : (fold thr rs).hard = false) :
    gateFixed exempt humanReq thr rs = gateCurrent exempt humanReq thr rs := by
  simp [gateFixed, gateCurrent, evaluate, hh]

/-- The fixed gate is still order independent. -/
theorem gateFixed_perm (exempt humanReq thr : Bool) {l₁ l₂ : List Rule} (h : l₁.Perm l₂) :
    gateFixed exempt humanReq thr l₁ = gateFixed exempt humanReq thr l₂ := by
  simp only [gateFixed, fold_perm thr h]

end WeftGov
