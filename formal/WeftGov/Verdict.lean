/-!
# WeftGov.Verdict

Hand-written model of the verdict logic of `GovernanceEngine::evaluate_flagged`
(`crates/clawft-kernel/src/governance.rs`; `evaluate` and `evaluate_for_caller` delegate to it):
its `for rule in self.active_rules()` loop and the `let decision = if has_blocking` table after it.

This is a MODEL, not extracted code. It is tied to the Rust by differential testing (Phase 1 DRT).

What is modelled: the five flags the Rust loop sets, the three match arms (browser-policy,
binding-thread, general), and the final decision table.

Abstractions (see `formal/SPEC-GAPS.md`):
* selector filtering (`rule.selectors_match`) is assumed already applied to the rule list;
* `apply_browser_policy_rule` / `apply_binding_thread_rule` are the boolean `Rule.pred`;
* `magnitude > risk_threshold` is the input bit `thr` (floats and the learned scorer are outside the proofs);
* decision text (`blocking_reason`) is order dependent by design in Rust and is NOT modelled;
* rate limiting, environment tightening and operator exemptions are separate layers.
-/

namespace WeftGov

inductive Kind where
  | browser | binding | general
  deriving DecidableEq, Repr

/-- `RuleSeverity`: `Critical` is treated exactly like `Blocking` by every arm of the Rust loop. -/
inductive Sev where
  | advisory | warning | blocking
  deriving DecidableEq, Repr

/-- `rule.sop_category`: the two overlay tags the engine reads. -/
inductive Tag where
  | none | deny | approval
  deriving DecidableEq, Repr

structure Rule where
  kind  : Kind
  sev   : Sev
  tag   : Tag
  /-- result of `apply_browser_policy_rule` / `apply_binding_thread_rule` firing (ignored for `general`). -/
  pred  : Bool
  /-- `rule.force_on_match` (general rules only). -/
  force : Bool
  deriving DecidableEq, Repr

structure Flags where
  blocking : Bool
  hard     : Bool
  needs    : Bool
  other    : Bool
  warn     : Bool
  deriving DecidableEq, Repr

namespace Flags

def bot : Flags := ⟨false, false, false, false, false⟩

/-- Pointwise OR: every flag in the Rust loop only ever goes false -> true. -/
def join (a b : Flags) : Flags :=
  ⟨a.blocking || b.blocking, a.hard || b.hard, a.needs || b.needs,
   a.other || b.other, a.warn || b.warn⟩

/-- Pointwise order, as a `Bool`. -/
def le (a b : Flags) : Bool :=
  (!a.blocking || b.blocking) && (!a.hard || b.hard) && (!a.needs || b.needs) &&
  (!a.other || b.other) && (!a.warn || b.warn)

/-- Reachability invariant: the three cause flags are set only with `blocking`, and `blocking`
is set only together with at least one cause flag. Every state the Rust loop can reach has it. -/
def wf (f : Flags) : Bool :=
  (!(f.hard || f.needs || f.other) || f.blocking) && (!f.blocking || (f.hard || f.needs || f.other))

theorem join_comm (a b : Flags) : join a b = join b a := by
  cases a; cases b; simp [join, Bool.or_comm]

theorem join_assoc (a b c : Flags) : join (join a b) c = join a (join b c) := by
  cases a; cases b; cases c; simp [join, Bool.or_assoc]

theorem join_left_comm (a b c : Flags) : join a (join b c) = join b (join a c) := by
  rw [← join_assoc, join_comm a b, join_assoc]

theorem join_bot (a : Flags) : join a bot = a := by
  cases a; simp [join, bot]

end Flags

/-- The flags one rule contributes. Independent of every other rule: this is the G0 fix. -/
def contrib (thr : Bool) (r : Rule) : Flags :=
  match r.kind with
  | .browser =>
    if r.pred then
      match r.sev with
      | .blocking => ⟨true, r.tag == .deny, false, true, false⟩
      -- non-blocking browser rule (Warning AND Advisory) only records a warning
      | _ => ⟨false, false, false, false, true⟩
    else Flags.bot
  | .binding =>
    if r.pred then
      match r.sev with
      | .blocking => ⟨true, r.tag == .deny, false, true, false⟩
      | .warning => ⟨false, false, false, false, true⟩
      | .advisory => Flags.bot
    else Flags.bot
  | .general =>
    let applies := thr || r.force
    match r.sev with
    | .blocking =>
      if applies then
        match r.tag with
        | .deny => ⟨true, true, false, false, false⟩
        | .approval => ⟨true, false, true, false, false⟩
        | .none => ⟨true, false, false, true, false⟩
      else Flags.bot
    | .warning => if applies then ⟨false, false, false, false, true⟩ else Flags.bot
    | .advisory => Flags.bot

def fold (thr : Bool) (rs : List Rule) : Flags :=
  rs.foldr (fun r acc => Flags.join (contrib thr r) acc) Flags.bot

inductive Verdict where
  | permit | permitWarn | escalate | deny
  deriving DecidableEq, Repr

/-- Strictness: Deny > EscalateToHuman > PermitWithWarning > Permit. -/
def Verdict.rank : Verdict → Nat
  | .permit => 0
  | .permitWarn => 1
  | .escalate => 2
  | .deny => 3

/-- The decision table (`let decision = if has_blocking` in `GovernanceEngine::evaluate_flagged`).
`humanReq` is `self.human_approval_required`. -/
def verdict (humanReq thr : Bool) (f : Flags) : Verdict :=
  if f.blocking then
    (if !f.hard && (humanReq || (f.needs && !f.other)) then .escalate else .deny)
  else if thr && f.warn then .permitWarn
  else .permit

def evaluate (humanReq thr : Bool) (rs : List Rule) : Verdict :=
  verdict humanReq thr (fold thr rs)

/-! ## Theorems -/

theorem fold_cons (thr : Bool) (r : Rule) (rs : List Rule) :
    fold thr (r :: rs) = Flags.join (contrib thr r) (fold thr rs) := rfl

/-- The verdict depends on the SET of rules, never their order (G0 / R9-G3). All orders. -/
theorem fold_perm (thr : Bool) {l₁ l₂ : List Rule} (h : l₁.Perm l₂) :
    fold thr l₁ = fold thr l₂ := by
  induction h with
  | nil => rfl
  | cons x _ ih => simp only [fold_cons, ih]
  | swap x y l => simp only [fold_cons, Flags.join_left_comm]
  | trans _ _ ih₁ ih₂ => exact ih₁.trans ih₂

theorem evaluate_perm (humanReq thr : Bool) {l₁ l₂ : List Rule} (h : l₁.Perm l₂) :
    evaluate humanReq thr l₁ = evaluate humanReq thr l₂ := by
  simp only [evaluate, fold_perm thr h]

theorem Flags.join_self (a : Flags) : Flags.join a a = a := by
  cases a; simp [Flags.join]

theorem Flags.bot_join (a : Flags) : Flags.join Flags.bot a = a := by
  rw [Flags.join_comm, Flags.join_bot]

/-- A rule already in the list adds nothing a second time. -/
theorem fold_absorb (thr : Bool) {r : Rule} {rs : List Rule} (h : r ∈ rs) :
    Flags.join (contrib thr r) (fold thr rs) = fold thr rs := by
  induction rs with
  | nil => simp at h
  | cons x xs ih =>
    rw [fold_cons]
    rcases List.mem_cons.mp h with rfl | hm
    · rw [← Flags.join_assoc, Flags.join_self]
    · rw [Flags.join_left_comm, ih hm]

theorem fold_join_of_subset (thr : Bool) {l₁ l₂ : List Rule} (h : ∀ r ∈ l₁, r ∈ l₂) :
    Flags.join (fold thr l₁) (fold thr l₂) = fold thr l₂ := by
  induction l₁ with
  | nil => exact Flags.bot_join _
  | cons x xs ih =>
    rw [fold_cons, Flags.join_assoc, ih fun r hr => h r (List.mem_cons_of_mem _ hr),
      fold_absorb thr (h x List.mem_cons_self)]

/-- Only which rules are present matters: not their order, not how often each appears. -/
theorem fold_ext (thr : Bool) {l₁ l₂ : List Rule} (h : ∀ r, r ∈ l₁ ↔ r ∈ l₂) :
    fold thr l₁ = fold thr l₂ := by
  have h₁₂ := fold_join_of_subset thr fun r => (h r).mp
  have h₂₁ := fold_join_of_subset thr fun r => (h r).mpr
  rw [Flags.join_comm, h₁₂] at h₂₁
  exact h₂₁.symm

/-- The verdict is a function of the SET of rules. -/
theorem evaluate_ext (humanReq thr : Bool) {l₁ l₂ : List Rule} (h : ∀ r, r ∈ l₁ ↔ r ∈ l₂) :
    evaluate humanReq thr l₁ = evaluate humanReq thr l₂ := by
  simp only [evaluate, fold_ext thr h]

/-- Every state the loop can reach satisfies the invariant. -/
theorem contrib_wf (thr : Bool) (r : Rule) : (contrib thr r).wf = true := by
  rcases r with ⟨k, s, t, p, f⟩
  cases k <;> cases s <;> cases t <;> cases p <;> cases f <;> cases thr <;> decide

theorem join_wf {a b : Flags} (ha : a.wf = true) (hb : b.wf = true) : (Flags.join a b).wf = true := by
  rcases a with ⟨a1, a2, a3, a4, a5⟩
  rcases b with ⟨b1, b2, b3, b4, b5⟩
  cases a1 <;> cases a2 <;> cases a3 <;> cases a4 <;> cases a5 <;>
  cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> cases b5 <;>
  simp_all [Flags.wf, Flags.join]

theorem fold_wf (thr : Bool) (rs : List Rule) : (fold thr rs).wf = true := by
  induction rs with
  | nil => exact (by decide : Flags.wf Flags.bot = true)
  | cons r rs ih => rw [fold_cons]; exact join_wf (contrib_wf thr r) ih

/-- Monotonicity of the decision table on reachable states (kernel reflection over 2^12 cases).
It is FALSE without the invariant: `blocking` with no cause flag is unreachable in Rust but breaks it. -/
theorem verdict_mono_bool :
    ∀ (hr thr b1 b2 b3 b4 b5 c1 c2 c3 c4 c5 : Bool),
      Flags.wf ⟨b1, b2, b3, b4, b5⟩ = true → Flags.wf ⟨c1, c2, c3, c4, c5⟩ = true →
      Flags.le ⟨b1, b2, b3, b4, b5⟩ ⟨c1, c2, c3, c4, c5⟩ = true →
      (verdict hr thr ⟨b1, b2, b3, b4, b5⟩).rank ≤ (verdict hr thr ⟨c1, c2, c3, c4, c5⟩).rank := by
  decide +kernel

theorem verdict_mono (humanReq thr : Bool) {f g : Flags}
    (hf : f.wf = true) (hg : g.wf = true) (hle : Flags.le f g = true) :
    (verdict humanReq thr f).rank ≤ (verdict humanReq thr g).rank := by
  rcases f with ⟨b1, b2, b3, b4, b5⟩
  rcases g with ⟨c1, c2, c3, c4, c5⟩
  exact verdict_mono_bool humanReq thr b1 b2 b3 b4 b5 c1 c2 c3 c4 c5 hf hg hle

theorem le_join_right (a b : Flags) : Flags.le b (Flags.join a b) = true := by
  rcases a with ⟨a1, a2, a3, a4, a5⟩
  rcases b with ⟨b1, b2, b3, b4, b5⟩
  cases a1 <;> cases a2 <;> cases a3 <;> cases a4 <;> cases a5 <;>
  cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> cases b5 <;> decide

/-- Adding a rule never lowers strictness: a Warning/Advisory rule can never soften a Deny/Escalate
(the old G0 defect). -/
theorem add_rule_mono (humanReq thr : Bool) (r : Rule) (rs : List Rule) :
    (evaluate humanReq thr rs).rank ≤ (evaluate humanReq thr (r :: rs)).rank := by
  unfold evaluate
  rw [fold_cons]
  exact verdict_mono humanReq thr (fold_wf thr rs) (join_wf (contrib_wf thr r) (fold_wf thr rs))
    (le_join_right _ _)

/-- A hard deny (`OVERLAY_DENY_TAG`) always denies, regardless of `human_approval_required`. -/
theorem hard_is_deny (humanReq thr : Bool) {f : Flags}
    (hb : f.blocking = true) (hh : f.hard = true) : verdict humanReq thr f = .deny := by
  simp [verdict, hb, hh]

/-- `r` is a hard deny that fires on this request: blocking, `OVERLAY_DENY_TAG`, and firing by the
rule of its own kind (general: over threshold or `force_on_match`; browser, binding: predicate). -/
def Rule.firesHardDeny (thr : Bool) (r : Rule) : Bool :=
  r.sev == .blocking && r.tag == .deny &&
    match r.kind with
    | .general => thr || r.force
    | .browser | .binding => r.pred

/-- Such rules, of all three kinds, are exactly the ones that set the `hard` flag. -/
theorem contrib_hard (thr : Bool) (r : Rule) : (contrib thr r).hard = r.firesHardDeny thr := by
  rcases r with ⟨k, s, t, p, f⟩
  cases k <;> cases s <;> cases t <;> cases p <;> cases f <;> cases thr <;> rfl

theorem fold_hard_of_mem (thr : Bool) {r : Rule} {rs : List Rule} (hr : r ∈ rs)
    (h : (contrib thr r).hard = true) : (fold thr rs).hard = true := by
  rw [← fold_absorb thr hr]
  simp [Flags.join, h]

theorem Flags.blocking_of_hard {f : Flags} (hw : f.wf = true) (hh : f.hard = true) :
    f.blocking = true := by
  rcases f with ⟨b, h, n, o, w⟩
  cases b <;> simp_all [Flags.wf]

/-- Any rule list containing a firing hard-deny rule, of any kind and in any position, denies. -/
theorem firing_hard_deny_denies (humanReq thr : Bool) (rs : List Rule) (r : Rule)
    (hr : r ∈ rs) (hf : r.firesHardDeny thr = true) : evaluate humanReq thr rs = .deny := by
  have hh := fold_hard_of_mem thr hr ((contrib_hard thr r).trans hf)
  exact hard_is_deny humanReq thr (Flags.blocking_of_hard (fold_wf thr rs) hh) hh

/-- The hypothesis of `firing_hard_deny_denies` is satisfiable for every rule kind. -/
example :
    (⟨.general, .blocking, .deny, false, true⟩ : Rule).firesHardDeny false = true ∧
    (⟨.browser, .blocking, .deny, true, false⟩ : Rule).firesHardDeny false = true ∧
    (⟨.binding, .blocking, .deny, true, false⟩ : Rule).firesHardDeny false = true := by
  decide

/-- The GENERAL-rule case of `firing_hard_deny_denies`: a firing general overlay-deny rule denies,
in any position. Browser and binding rules are covered by the theorem above, not by this one. -/
theorem overlay_deny_denies (humanReq thr : Bool) (rs : List Rule) (r : Rule)
    (hr : r ∈ rs) (hk : r.kind = .general) (hs : r.sev = .blocking) (ht : r.tag = .deny)
    (ha : (thr || r.force) = true) : evaluate humanReq thr rs = .deny :=
  firing_hard_deny_denies humanReq thr rs r hr (by simp [Rule.firesHardDeny, hk, hs, ht, ha])

end WeftGov
