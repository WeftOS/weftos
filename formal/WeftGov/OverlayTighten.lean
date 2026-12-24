import WeftGov.Overlay
import WeftGov.Exempt

/-!
# WeftGov.OverlayTighten — is the overlay merge tighten-only?

* `overlay_merge_tightens`: yes, for every request, every rule kind and severity and every limit,
  PROVIDED that, when the overlay raises `human_approval_required`, no blocking browser-policy or
  binding-thread rule of the parent carries the approval tag.
* `overlay_merge_can_loosen`: without that condition it is false; a parent `Deny` becomes
  `EscalateToHuman`.
* `overlay_mergeFixed_tightens`: with the proposed one-line fix it holds for every parent.
-/

namespace WeftGov

/-! ## Flags -/

/-- How the flags must be related when the human-approval flag goes from off to on: whatever made
the parent deny (`other`, `hard`) must now be a hard deny. -/
def Flags.hardenedBy (f g : Flags) : Bool :=
  (!f.blocking || g.blocking) && (!f.hard || g.hard) && (!f.other || g.hard) && (!f.warn || g.warn)

theorem hardenedBy_join {a b c d : Flags} (h₁ : a.hardenedBy c = true)
    (h₂ : b.hardenedBy d = true) : (Flags.join a b).hardenedBy (Flags.join c d) = true := by
  simp only [Flags.hardenedBy, Flags.join, Bool.and_eq_true, Bool.or_eq_true,
    Bool.not_eq_true', Bool.or_eq_false_iff] at *
  grind

theorem hardenedBy_join_right {a b : Flags} (c : Flags) (h : a.hardenedBy b = true) :
    a.hardenedBy (Flags.join b c) = true := by
  simp only [Flags.hardenedBy, Flags.join, Bool.and_eq_true, Bool.or_eq_true,
    Bool.not_eq_true'] at *
  grind

theorem le_join {a b c d : Flags} (h₁ : Flags.le a c = true) (h₂ : Flags.le b d = true) :
    Flags.le (Flags.join a b) (Flags.join c d) = true := by
  simp only [Flags.le, Flags.join, Bool.and_eq_true, Bool.or_eq_true,
    Bool.not_eq_true', Bool.or_eq_false_iff] at *
  grind

theorem le_join_left {a b : Flags} (c : Flags) (h : Flags.le a b = true) :
    Flags.le a (Flags.join b c) = true := by
  simp only [Flags.le, Flags.join, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true'] at *
  grind

/-- Both layers at once, the engine verdict and what the gate does with an operator exemption
(`gateTable`), same human-approval flag, more flags, threshold crossed at least as often. -/
theorem table_mono_le :
    ∀ (ex hr t u b1 b2 b3 b4 b5 c1 c2 c3 c4 c5 : Bool), (!t || u) = true →
      Flags.wf ⟨b1, b2, b3, b4, b5⟩ = true → Flags.wf ⟨c1, c2, c3, c4, c5⟩ = true →
      Flags.le ⟨b1, b2, b3, b4, b5⟩ ⟨c1, c2, c3, c4, c5⟩ = true →
      (verdict hr t ⟨b1, b2, b3, b4, b5⟩).rank ≤ (verdict hr u ⟨c1, c2, c3, c4, c5⟩).rank ∧
      (gateTable ex hr t ⟨b1, b2, b3, b4, b5⟩).refusal ≤
        (gateTable ex hr u ⟨c1, c2, c3, c4, c5⟩).refusal := by
  decide +kernel

/-- The same when the flag goes from off to on. -/
theorem table_mono_raised :
    ∀ (ex t u b1 b2 b3 b4 b5 c1 c2 c3 c4 c5 : Bool), (!t || u) = true →
      Flags.wf ⟨b1, b2, b3, b4, b5⟩ = true →
      Flags.hardenedBy ⟨b1, b2, b3, b4, b5⟩ ⟨c1, c2, c3, c4, c5⟩ = true →
      (verdict false t ⟨b1, b2, b3, b4, b5⟩).rank ≤
        (verdict true u ⟨c1, c2, c3, c4, c5⟩).rank ∧
      (gateTable ex false t ⟨b1, b2, b3, b4, b5⟩).refusal ≤
        (gateTable ex true u ⟨c1, c2, c3, c4, c5⟩).refusal := by
  decide +kernel

/-! ## One rule -/

theorem contrib_le {t u : Bool} (htu : (!t || u) = true) (r : Rule) :
    Flags.le (contrib t r) (contrib u r) = true := by
  rcases r with ⟨k, s, g, p, f⟩
  cases t <;> cases u <;> first | exact absurd htu (by decide) | skip
  all_goals cases k <;> cases s <;> cases g <;> cases p <;> cases f <;> decide

/-- The rules the current hardening step handles correctly: a blocking rule tagged as an approval is
a general rule. -/
def RawRule.approvalIsGeneral (r : RawRule) : Bool :=
  !(r.sev == .blocking && r.tag == .approval && r.kind != .general)

theorem harden_selects (q : Req) (r : RawRule) : (harden r).selects q = r.selects q := by
  unfold harden; split <;> rfl

theorem hardenFixed_selects (q : Req) (r : RawRule) : (hardenFixed r).selects q = r.selects q := by
  unfold hardenFixed; split <;> rfl

theorem harden_eq_fixed {r : RawRule} (h : r.approvalIsGeneral = true) :
    harden r = hardenFixed r := by
  rcases r with ⟨i, d, k, s, a, g, ac, tl, pr, f⟩
  cases k <;> cases s <;> cases g <;> first | rfl | cases h

/-- `hardenFixed` after abstraction. -/
def Rule.hardenFixed (r : Rule) : Rule :=
  { r with tag :=
      if r.sev == .blocking && !(r.tag == .approval && r.kind == .general) then .deny else r.tag }

theorem hardenFixed_toRule (pred : Pred) (q : Req) (r : RawRule) :
    (hardenFixed r).toRule pred q = (r.toRule pred q).hardenFixed := by
  unfold hardenFixed Rule.hardenFixed RawRule.toRule
  split <;> simp_all

theorem contrib_rule_hardenFixed {t u : Bool} (htu : (!t || u) = true) (r : Rule) :
    (contrib t r).hardenedBy (contrib u r.hardenFixed) = true := by
  rcases r with ⟨k, s, g, p, f⟩
  cases t <;> cases u <;> first | exact absurd htu (by decide) | skip
  all_goals cases k <;> cases s <;> cases g <;> cases p <;> cases f <;> decide

theorem contrib_hardenFixed (pred : Pred) (q : Req) {t u : Bool} (htu : (!t || u) = true)
    (r : RawRule) :
    (contrib t (r.toRule pred q)).hardenedBy (contrib u ((hardenFixed r).toRule pred q)) = true :=
  hardenFixed_toRule pred q r ▸ contrib_rule_hardenFixed htu _

/-! ## Rule lists -/

theorem visible_append (pred : Pred) (q : Req) (a b : List RawRule) :
    visible pred q (a ++ b) = visible pred q a ++ visible pred q b := by
  simp [visible]

theorem fold_append (t : Bool) (a b : List Rule) :
    fold t (a ++ b) = Flags.join (fold t a) (fold t b) := by
  induction a with
  | nil => exact (Flags.bot_join _).symm
  | cons x xs ih => rw [List.cons_append, fold_cons, fold_cons, ih, Flags.join_assoc]

theorem fold_le {t u : Bool} (htu : (!t || u) = true) (rs : List Rule) :
    Flags.le (fold t rs) (fold u rs) = true := by
  induction rs with
  | nil => exact (by decide : Flags.le Flags.bot Flags.bot = true)
  | cons r rs ih => rw [fold_cons, fold_cons]; exact le_join (contrib_le htu r) ih

theorem fold_hardenFixed (pred : Pred) (q : Req) {t u : Bool} (htu : (!t || u) = true)
    (rs : List RawRule) :
    (fold t (visible pred q rs)).hardenedBy
      (fold u (visible pred q (rs.map hardenFixed))) = true := by
  induction rs with
  | nil => exact (by decide : Flags.hardenedBy Flags.bot Flags.bot = true)
  | cons r rs ih =>
    cases hs : r.selects q with
    | false =>
      simpa [visible, List.filter_cons, hs, hardenFixed_selects] using ih
    | true =>
      have := hardenedBy_join (contrib_hardenFixed pred q htu r) ih
      simpa [visible, List.filter_cons, hs, hardenFixed_selects, fold_cons] using this

/-! ## Limits -/

theorem exceeds_mono (q : Req) {a b : Nat} (h : b ≤ a) :
    (!exceeds q a || exceeds q b) = true := by
  unfold exceeds
  cases q.score with
  | none => rfl
  | some s =>
    by_cases h₁ : a < s
    · simp [h₁, Nat.lt_of_le_of_lt h h₁]
    · simp [h₁]

/-- `none` is "no limit": `x` is at least as tight as `y`. -/
def capLe (x y : Option Nat) : Prop := ∀ b, y = some b → ∃ a, x = some a ∧ a ≤ b

theorem capLe_of_fits {p o : Option Nat} (h : fits p o = true) : capLe (o <|> p) p := by
  intro b hb
  subst hb
  cases o with
  | none => exact ⟨b, rfl, Nat.le_refl b⟩
  | some a => exact ⟨a, rfl, by simpa [fits] using h⟩

theorem mergeWith_eq {h : RawRule → RawRule} {p : Parent} {o : Overlay} {e : Effective}
    (hm : mergeWith h p o = some e) :
    accepts p o = true ∧
    e.rules = (if raised p o then p.rules.map h else p.rules) ++ o.added ∧
    e.limits = mergeLimits p o.limits := by
  unfold mergeWith at hm
  split at hm
  · next ha => cases hm; exact ⟨ha, rfl, rfl⟩
  · cases hm

/-- Every limit an accepted overlay touches ends at least as tight: threshold, process cap and spawn
budget only go down, the human-approval flag only goes on. -/
theorem merge_limits_tighten {h : RawRule → RawRule} {p : Parent} {o : Overlay} {e : Effective}
    (hm : mergeWith h p o = some e) :
    e.policy.risk ≤ p.policy.risk ∧ capLe e.limits.procs p.limits.procs ∧
    capLe e.limits.spawn p.limits.spawn ∧ (p.policy.human = true → e.policy.human = true) := by
  obtain ⟨ha, _, hl⟩ := mergeWith_eq hm
  simp only [accepts, limitsOk, Bool.and_eq_true] at ha
  obtain ⟨_, ⟨⟨⟨⟨⟨_, _⟩, hr⟩, hp⟩, hs⟩, _⟩, _⟩ := ha
  refine ⟨?_, ?_, ?_, ?_⟩
  · simp only [Effective.policy, Parent.policy, policyOf, hl, mergeLimits, Option.getD_some]
    cases ho : o.limits.risk with
    | none => exact Nat.le_refl _
    | some r => simpa [fits, ho, Parent.risk] using hr
  · rw [hl]; exact capLe_of_fits hp
  · rw [hl]; exact capLe_of_fits hs
  · simp only [Effective.policy, Parent.policy, policyOf, hl, mergeLimits]
    cases p.limits.human <;> cases o.limits.human <;> simp_all

/-- If the flag was not raised, both engines run with the same flag. -/
theorem human_of_raised {h : RawRule → RawRule} {p : Parent} {o : Overlay} {e : Effective}
    (hm : mergeWith h p o = some e) :
    (raised p o = true → p.policy.human = false ∧ e.policy.human = true) ∧
    (raised p o = false → e.policy.human = p.policy.human) := by
  obtain ⟨ha, _, hl⟩ := mergeWith_eq hm
  simp only [accepts, limitsOk, Bool.and_eq_true] at ha
  obtain ⟨_, ⟨_, hh⟩, _⟩ := ha
  simp only [Effective.policy, Parent.policy, policyOf, raised, hl, mergeLimits]
  revert hh
  cases p.limits.human with
  | none => cases o.limits.human with
    | none => decide
    | some b => cases b <;> decide
  | some a => cases a <;> cases o.limits.human with
    | none => decide
    | some b => cases b <;> decide

/-! ## The main theorems -/

/-- `GovernanceGate::check` with an operator exemption for the request's action, or without. -/
def Policy.gate (exempt : Bool) (pred : Pred) (P : Policy) (q : Req) : Verdict :=
  gateFixed exempt P.human (exceeds q P.risk) (visible pred q P.rules)

/-- Both statements for the fixed merge: no hypothesis on the parent. -/
theorem overlay_mergeFixed_tightens_both (exempt : Bool) (pred : Pred) {p : Parent} {o : Overlay}
    {e : Effective} (hm : mergeFixed p o = some e) (q : Req) :
    (p.policy.verdict pred q).rank ≤ (e.policy.verdict pred q).rank ∧
    (p.policy.gate exempt pred q).refusal ≤ (e.policy.gate exempt pred q).refusal := by
  have htu := exceeds_mono q (merge_limits_tighten hm).1
  obtain ⟨hon, hoff⟩ := human_of_raised hm
  obtain ⟨_, hrules, _⟩ := mergeWith_eq hm
  have her : e.policy.rules = e.rules := rfl
  have hpr : p.policy.rules = p.rules := rfl
  unfold Policy.verdict Policy.gate
  cases hr : raised p o with
  | true =>
    rw [(hon hr).1, (hon hr).2, her, hpr, hrules, hr, ite_eq_left rfl, visible_append]
    have hf := hardenedBy_join_right (fold (exceeds q e.policy.risk) (visible pred q o.added))
      (fold_hardenFixed pred q htu p.rules)
    rw [← fold_append] at hf
    exact table_mono_raised exempt _ _ _ _ _ _ _ _ _ _ _ _ htu (fold_wf _ _) hf
  | false =>
    rw [hoff hr, her, hpr, hrules, hr, ite_eq_right Bool.false_ne_true, visible_append]
    have hf := le_join_left (fold (exceeds q e.policy.risk) (visible pred q o.added))
      (fold_le htu (visible pred q p.rules))
    rw [← fold_append] at hf
    exact table_mono_le exempt _ _ _ _ _ _ _ _ _ _ _ _ _ htu (fold_wf _ _) (fold_wf _ _) hf

/-- With the proposed fix the merge is tighten-only, for every parent, overlay and request. -/
theorem overlay_mergeFixed_tightens (pred : Pred) {p : Parent} {o : Overlay} {e : Effective}
    (hm : mergeFixed p o = some e) (q : Req) :
    (p.policy.verdict pred q).rank ≤ (e.policy.verdict pred q).rank :=
  (overlay_mergeFixed_tightens_both false pred hm q).1

/-- The condition under which today's Rust is tighten-only: if the overlay raises the human-approval
flag, every blocking parent rule with the approval tag is a general rule. -/
def Safe (p : Parent) (o : Overlay) : Prop :=
  raised p o = true → ∀ r ∈ p.rules, r.approvalIsGeneral = true

/-- Under that condition the current merge IS the fixed one. -/
theorem merge_eq_fixed {p : Parent} {o : Overlay} (hs : Safe p o) : merge p o = mergeFixed p o := by
  unfold merge mergeFixed mergeWith
  cases hr : raised p o with
  | false => rfl
  | true =>
    have : p.rules.map harden = p.rules.map hardenFixed :=
      List.map_congr_left fun r hm => harden_eq_fixed (hs hr r hm)
    rw [this]

/-- TIGHTEN-ONLY, the merge in the Rust today: for every request the merged policy is at least as
strict as the parent alone. `Safe` cannot be dropped (`overlay_merge_can_loosen`). -/
theorem overlay_merge_tightens (pred : Pred) {p : Parent} {o : Overlay} {e : Effective}
    (hs : Safe p o) (hm : merge p o = some e) (q : Req) :
    (p.policy.verdict pred q).rank ≤ (e.policy.verdict pred q).rank :=
  overlay_mergeFixed_tightens pred (merge_eq_fixed hs ▸ hm) q

/-- The same at the gate, with the same operator exemptions on both sides: a refusal never softens.
As in `gateFixed_add_rule_mono`, the warning label is not covered. -/
theorem overlay_merge_tightens_gate (exempt : Bool) (pred : Pred) {p : Parent} {o : Overlay}
    {e : Effective} (hs : Safe p o) (hm : merge p o = some e) (q : Req) :
    (p.policy.gate exempt pred q).refusal ≤ (e.policy.gate exempt pred q).refusal :=
  (overlay_mergeFixed_tightens_both exempt pred (merge_eq_fixed hs ▸ hm) q).2

/-- An overlay that leaves the human-approval flag alone is safe whatever the parent's rules are. -/
theorem safe_of_not_raised {p : Parent} {o : Overlay} (h : raised p o = false) : Safe p o :=
  fun h' => absurd h' (by simp [h])

/-- Appending rules to a running engine, threshold and flag unchanged, never makes it less strict.
This is what the user daemon's own overlay does (`user_overlay_rules`, which refuses limits). -/
theorem append_rules_tightens (pred : Pred) (P : Policy) (extra : List RawRule) (q : Req) :
    (P.verdict pred q).rank ≤
      (Policy.verdict pred { P with rules := P.rules ++ extra } q).rank := by
  have htu : (!exceeds q P.risk || exceeds q P.risk) = true := by
    cases exceeds q P.risk <;> rfl
  have hf := le_join_left (fold (exceeds q P.risk) (visible pred q extra))
    (fold_le htu (visible pred q P.rules))
  rw [← fold_append, ← visible_append] at hf
  exact (table_mono_le false _ _ _ _ _ _ _ _ _ _ _ _ _ htu (fold_wf _ _) (fold_wf _ _) hf).1

/-! ## The defect -/

/-- A parent browser-policy rule, blocking, that carries the approval tag. The engine ignores that
tag on a browser rule, so the parent alone denies. -/
def taggedBrowserRule : RawRule :=
  ⟨['b'], [], .browser, .blocking, true, .approval, none, none, none, false⟩

def noLimits : Limits := ⟨none, none, none, none⟩

/-- An overlay that only says `human_approval_required = true`. -/
def askHuman : Overlay := ⟨true, [], [], { noLimits with human := some true }⟩

def anyRequest : Req := ⟨[], ['x'], [], none⟩

/-- NOT tighten-only in general: this accepted overlay turns the parent's deny into an escalation.
Real rule set and real engine: `overlay_merge_drt.rs`. -/
theorem overlay_merge_can_loosen :
    let p : Parent := ⟨[taggedBrowserRule], noLimits⟩
    p.policy.verdict (fun _ _ _ _ => true) anyRequest = .deny ∧
    (merge p askHuman).map (·.policy.verdict (fun _ _ _ _ => true) anyRequest) = some .escalate ∧
    (mergeFixed p askHuman).map (·.policy.verdict (fun _ _ _ _ => true) anyRequest) =
      some .deny := by
  decide

/-- Mutation guard: a merge without the hardening step loosens even an ordinary blocking rule, so
`overlay_mergeFixed_tightens` is not vacuous. -/
theorem merge_without_hardening_loosens :
    let p : Parent := ⟨[selectorRule ['r'] ['x'] [] .none none], noLimits⟩
    p.policy.verdict (fun _ _ _ _ => false) anyRequest = .deny ∧
    (mergeWith id p askHuman).map (·.policy.verdict (fun _ _ _ _ => false) anyRequest) =
      some .escalate ∧
    (merge p askHuman).map (·.policy.verdict (fun _ _ _ _ => false) anyRequest) = some .deny := by
  decide

/-! ## What the overlay's own entries guarantee -/

/-- Any rule of the merged policy that selects the request is seen by the engine. -/
theorem mem_visible {pred : Pred} {q : Req} {rs : List RawRule} {r : RawRule} (h : r ∈ rs)
    (hs : r.selects q = true) : r.toRule pred q ∈ visible pred q rs :=
  List.mem_map_of_mem (List.mem_filter.mpr ⟨h, hs⟩)

theorem expand_mem {base : Str} {actions : List Str} {reason : Str} {tag : Tag}
    {principal : Option Str} {g : Str} (h : g ∈ actions) :
    ∃ id, selectorRule id g reason tag principal ∈ expand base actions reason tag principal := by
  obtain ⟨n, hn, rfl⟩ := List.getElem_of_mem h
  refine ⟨globId base actions.length n, List.mem_map.mpr ⟨(actions[n], n), ?_, rfl⟩⟩
  exact List.mk_mem_zipIdx_iff_getElem?.mpr (List.getElem?_eq_getElem hn)

theorem selectorRule_selects {id g reason : Str} {tag : Tag} {principal : Option Str} {q : Req}
    (hg : selMatches g q.action = true) (hp : principalMatches principal q.agent = true) :
    (selectorRule id g reason tag principal).selects q = true := by
  simp [RawRule.selects, selectorRule, optMatches, hg, hp]

/-- An overlay `deny` glob denies every request it matches, for the principals it names, whatever
the parent's rules, the limits and the other entries are. -/
theorem overlay_deny_always_denies {h : RawRule → RawRule} (pred : Pred) {p : Parent} {o : Overlay}
    {e : Effective} (hm : mergeWith h p o = some e) {d : DenyEntry} (hd : d ∈ o.deny) {g : Str}
    (hg : g ∈ d.actions) (q : Req) (hq : selMatches g q.action = true)
    (hp : principalMatches d.principal q.agent = true) : e.policy.verdict pred q = .deny := by
  obtain ⟨_, hr, _⟩ := mergeWith_eq hm
  obtain ⟨id, hid⟩ :=
    expand_mem (base := d.id) (reason := d.reason) (tag := .deny) (principal := d.principal) hg
  have hmem : selectorRule id g d.reason .deny d.principal ∈ e.policy.rules := by
    show _ ∈ e.rules
    rw [hr]
    exact List.mem_append_right _
      (List.mem_append_left _ (List.mem_flatMap.mpr ⟨d, hd, hid⟩))
  exact firing_hard_deny_denies _ _ _ _ (mem_visible hmem (selectorRule_selects hq hp))
    (by simp [Rule.firesHardDeny, RawRule.toRule, selectorRule])

theorem rank_of_blocking (hr t : Bool) {f : Flags} (h : f.blocking = true) :
    2 ≤ (verdict hr t f).rank := by
  unfold verdict
  rw [ite_eq_left h]
  split <;> decide

/-- An overlay `require_approval` glob never lets a matching request through unasked: the verdict is
an escalation or a deny. -/
theorem overlay_approval_never_permits {h : RawRule → RawRule} (pred : Pred) {p : Parent}
    {o : Overlay} {e : Effective} (hm : mergeWith h p o = some e) {a : ApprovalEntry}
    (ha : a ∈ o.approval) {g : Str} (hg : g ∈ a.actions) (q : Req)
    (hq : selMatches g q.action = true) (hp : principalMatches a.principal q.agent = true) :
    Verdict.escalate.rank ≤ (e.policy.verdict pred q).rank := by
  obtain ⟨_, hr, _⟩ := mergeWith_eq hm
  obtain ⟨i, hi, rfl⟩ := List.getElem_of_mem ha
  obtain ⟨id, hid⟩ := expand_mem (base := o.approval[i].id.getD (approvalId i))
    (reason := o.approval[i].reason) (tag := .approval) (principal := o.approval[i].principal) hg
  have hmem : selectorRule id g o.approval[i].reason .approval o.approval[i].principal ∈
      e.policy.rules := by
    show _ ∈ e.rules
    rw [hr]
    refine List.mem_append_right _ (List.mem_append_right _ (List.mem_flatMap.mpr
      ⟨(o.approval[i], i), ?_, hid⟩))
    exact List.mk_mem_zipIdx_iff_getElem?.mpr (List.getElem?_eq_getElem hi)
  have hv := mem_visible (pred := pred) hmem (selectorRule_selects hq hp)
  refine rank_of_blocking _ _ ?_
  rw [← fold_absorb _ hv]
  simp [Flags.join, contrib, RawRule.toRule, selectorRule]

/-! ## What the overlap refusal guarantees -/

/-- After an accepted merge, no action matches both an overlay approval glob and a parent deny glob
that `parent_view` SEES (`denyGlob?`) and that is not empty. Principals are not compared. -/
theorem accepted_approval_is_disjoint {h : RawRule → RawRule} {p : Parent} {o : Overlay}
    {e : Effective} (hm : mergeWith h p o = some e) {g d : Str} (hg : g ∈ o.approvalGlobs)
    (hd : d ∈ p.denyGlobs) (hne : d ≠ []) :
    ¬ ∃ x, selMatches g x = true ∧ selMatches d x = true := by
  obtain ⟨ha, _, _⟩ := mergeWith_eq hm
  simp only [accepts, Overlay.fitsRules, Overlay.shapeOk, Bool.and_eq_true, List.all_eq_true] at ha
  obtain ⟨⟨⟨⟨_, happ⟩, _⟩, _, hov⟩, _⟩ := ha
  have hgne : g ≠ [] := by
    obtain ⟨a, hain, hga⟩ := List.mem_flatMap.mp hg
    have hok := (happ a hain).1
    simp only [actionsOk, validGlob, Bool.and_eq_true, List.all_eq_true] at hok
    intro hnil
    simpa [hnil] using (hok.2 g hga).1.1
  rw [← globsOverlap_iff hgne hne]
  simpa using hov g hg d hd

/-- The refusal is a diagnostic, not the safety property. It does not see a deny with an empty or
absent action selector, a tool selector, no `force_on_match`, or a browser or binding-thread deny:
such overlays are accepted... -/
theorem overlap_check_misses_denies :
    let ask : Overlay := ⟨true, [], [⟨none, [['x']], [], none⟩], noLimits⟩
    let deny (action tool : Option Str) : Parent :=
      ⟨[{ selectorRule ['r'] [] [] .none none with action := action, tool := tool }], noLimits⟩
    (merge (deny (some []) none) ask).isSome = true ∧
    (merge (deny none none) ask).isSome = true ∧
    (merge (deny (some ['x']) (some ['t'])) ask).isSome = true ∧
    (merge (deny (some ['x']) none) ask).isSome = false := by
  decide

/-- ...and what keeps the parent's deny standing is the verdict table (`overlay_merge_tightens`):
whatever the parent denies, the merged policy denies, overlapping approvals included. -/
theorem parent_deny_stands (pred : Pred) {p : Parent} {o : Overlay} {e : Effective} (hs : Safe p o)
    (hm : merge p o = some e) (q : Req) (hd : p.policy.verdict pred q = .deny) :
    e.policy.verdict pred q = .deny := by
  have := overlay_merge_tightens pred hs hm q
  rw [hd] at this
  revert this
  cases e.policy.verdict pred q <;> decide

end WeftGov
