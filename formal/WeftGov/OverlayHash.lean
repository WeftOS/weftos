import WeftGov.OverlayTighten

/-!
# WeftGov.OverlayHash — does `effective_hash` depend on listing order?

Not on the order of the parent's rules, of the `[[deny]]` entries, or of `[[require_approval]]`
entries that all have an id (`effectiveHash_perm`). It DOES depend on the order of the globs inside
one entry and on the order of approval entries without an id, because the generated rule ids
contain the position (`glob_order_changes_the_rules`, `anonymous_approval_order_changes_the_rules`).

SHA-256 and canonical JSON are arbitrary functions here, so nothing is claimed about collisions.
-/

namespace WeftGov

/-! ## Canonical order -/

/-- Order of the sort key of `sorted_rule_values`: normalised id, then serialised content. -/
def keyLe (a b : String × String) : Bool :=
  decide (a.1 < b.1) || (a.1 == b.1 && decide (a.2 ≤ b.2))

theorem keyLe_iff (a b : String × String) :
    keyLe a b = true ↔ a.1 < b.1 ∨ (a.1 = b.1 ∧ a.2 ≤ b.2) := by
  simp [keyLe]

theorem keyLe_trans (a b c : String × String) (h₁ : keyLe a b = true) (h₂ : keyLe b c = true) :
    keyLe a c = true := by
  rw [keyLe_iff] at *
  rcases h₁ with h₁ | ⟨e₁, h₁⟩ <;> rcases h₂ with h₂ | ⟨e₂, h₂⟩
  · exact .inl (Std.lt_trans h₁ h₂)
  · exact .inl (e₂ ▸ h₁)
  · exact .inl (e₁ ▸ h₂)
  · exact .inr ⟨e₁.trans e₂, Std.le_trans h₁ h₂⟩

theorem keyLe_total (a b : String × String) : (keyLe a b || keyLe b a) = true := by
  rw [Bool.or_eq_true, keyLe_iff, keyLe_iff]
  by_cases h₁ : a.1 < b.1
  · exact .inl (.inl h₁)
  · by_cases h₂ : b.1 < a.1
    · exact .inr (.inl h₂)
    · have e : a.1 = b.1 := Std.le_antisymm (Std.not_lt.mp h₂) (Std.not_lt.mp h₁)
      rcases Std.le_total (a := a.2) (b := b.2) with h | h
      · exact .inl (.inr ⟨e, h⟩)
      · exact .inr (.inr ⟨e.symm, h⟩)

theorem keyLe_antisymm (a b : String × String) (h₁ : keyLe a b = true) (h₂ : keyLe b a = true) :
    a = b := by
  rw [keyLe_iff] at *
  rcases h₁ with h₁ | ⟨e₁, h₁⟩ <;> rcases h₂ with h₂ | ⟨e₂, h₂⟩
  · exact absurd (Std.lt_trans h₁ h₂) Std.lt_irrefl
  · exact absurd (e₂ ▸ h₁) Std.lt_irrefl
  · exact absurd (e₁ ▸ h₂) Std.lt_irrefl
  · exact Prod.ext e₁ (Std.le_antisymm h₁ h₂)

/-- Sort by key, keep the content: `sorted_rule_values`, and the entry sort in `overlay_hash`. -/
def canon {α : Type} (key : α → String × String) (l : List α) : List String :=
  ((l.map key).mergeSort keyLe).map (·.2)

/-- Equal multisets have equal canonical forms. -/
theorem canon_perm {α : Type} (key : α → String × String) {l₁ l₂ : List α} (h : l₁.Perm l₂) :
    canon key l₁ = canon key l₂ := by
  unfold canon
  congr 1
  refine List.Perm.eq_of_pairwise (le := fun a b => keyLe a b = true)
    (fun a b _ _ => keyLe_antisymm a b)
    (List.pairwise_mergeSort keyLe_trans keyLe_total _)
    (List.pairwise_mergeSort keyLe_trans keyLe_total _) ?_
  exact ((List.mergeSort_perm _ _).trans (h.map key)).trans (List.mergeSort_perm _ _).symm

/-! ## The hash -/

/-- Serialisers and digests, all arbitrary. `denyKey` / `approvalKey` stand for the canonical JSON
of an entry with its globs sorted. -/
structure Hasher (D : Type) where
  ruleKey     : RawRule → String × String
  denyKey     : DenyEntry → String × String
  approvalKey : ApprovalEntry → String × String
  parent      : List String → Limits → D
  overlay     : List String → List String → Limits → D
  effective   : D → D → List String → Limits → D

/-- `effective_hash`: parent hash, overlay hash, merged rules and merged limits. -/
def effectiveHash {D : Type} (H : Hasher D) (p : Parent) (o : Overlay) : Option D :=
  (merge p o).map fun e =>
    H.effective (H.parent (canon H.ruleKey p.rules) p.limits)
      (H.overlay (canon H.denyKey o.deny) (canon H.approvalKey o.approval) o.limits)
      (canon H.ruleKey e.rules) e.limits

/-! ## Permuting the inputs -/

/-- Every approval entry names its own rule id. -/
def Overlay.approvalsNamed (o : Overlay) : Bool := o.approval.all (·.id.isSome)

theorem freeApprovalId_perm {t t' : List Str} (h : t.Perm t') (i n : Nat) :
    freeApprovalId t i n = freeApprovalId t' i n := by
  unfold freeApprovalId
  simp only [h.length_eq, h.contains_eq]

theorem approval_rules_named (l : List ApprovalEntry) (h : ∀ a ∈ l, a.id.isSome = true)
    (t t' : List Str) (k : Nat) :
    (l.zipIdx k).flatMap (fun (a, i) => a.rules t i) = l.flatMap (·.rules t' 0) := by
  induction l generalizing k with
  | nil => rfl
  | cons a l ih =>
    have ha : a.rules t k = a.rules t' 0 := by
      have := h a List.mem_cons_self
      cases hid : a.id with
      | none => simp [hid] at this
      | some i => simp [ApprovalEntry.rules, hid]
    simp only [List.zipIdx_cons, List.flatMap_cons, ha,
      ih (fun b hb => h b (List.mem_cons_of_mem _ hb))]

/-- `o'` lists the same entries as `o`, perhaps in another order. Approval entries may move only
if all of them have an id. -/
structure SameEntries (o o' : Overlay) : Prop where
  form     : o.wellFormed = o'.wellFormed
  limits   : o.limits = o'.limits
  deny     : o.deny.Perm o'.deny
  approval : o.approval = o'.approval ∨ (o.approvalsNamed = true ∧ o.approval.Perm o'.approval)

theorem SameEntries.approvalPerm {o o' : Overlay} (h : SameEntries o o') :
    o.approval.Perm o'.approval :=
  h.approval.elim (fun e => e ▸ .refl _) (·.2)

theorem SameEntries.added {o o' : Overlay} (h : SameEntries o o') {t t' : List Str}
    (ht : t.Perm t') : (o.added t).Perm (o'.added t') := by
  refine (h.deny.flatMap_right _).append ?_
  rcases h.approval with e | ⟨hn, hp⟩
  · have hf : ∀ a i, ApprovalEntry.rules t a i = ApprovalEntry.rules t' a i := fun a i => by
      simp only [ApprovalEntry.rules, freeApprovalId_perm ht]
    simp only [e, hf]
    exact .refl _
  · have hall : ∀ a ∈ o.approval, a.id.isSome = true := by simpa [Overlay.approvalsNamed] using hn
    rw [approval_rules_named _ hall t [],
      approval_rules_named _ (fun a ha => hall a (hp.mem_iff.mpr ha)) t' []]
    exact hp.flatMap_right _

theorem all_perm {α : Type} {f g : α → Bool} {l₁ l₂ : List α} (h : l₁.Perm l₂)
    (hfg : ∀ x, f x = g x) : l₁.all f = l₂.all g := by
  rw [Bool.eq_iff_iff, List.all_eq_true, List.all_eq_true]
  exact ⟨fun H x hx => hfg x ▸ H x (h.mem_iff.mpr hx),
    fun H x hx => (hfg x).symm ▸ H x (h.mem_iff.mp hx)⟩

theorem nodup_perm {l₁ l₂ : List Str} (h : l₁.Perm l₂) : decide l₁.Nodup = decide l₂.Nodup :=
  decide_eq_decide.mpr h.nodup_iff

/-- Whether an overlay is accepted does not depend on listing order. -/
theorem accepts_perm {p p' : Parent} {o o' : Overlay} (hp : p.rules.Perm p'.rules)
    (hl : p.limits = p'.limits) (ho : SameEntries o o') : accepts p o = accepts p' o' := by
  have hids : o.ids.Perm o'.ids := (ho.deny.map _).append (ho.approvalPerm.filterMap _)
  have hpids : p.ids.Perm p'.ids := hp.map _
  have hshape : o.shapeOk = o'.shapeOk := by
    unfold Overlay.shapeOk
    rw [ho.form, all_perm hids fun _ => rfl, nodup_perm (hids.map _),
      all_perm ho.deny fun _ => rfl, all_perm ho.approvalPerm fun _ => rfl]
  have hcontains (i : Str) : (!p.ids.contains i) = !p'.ids.contains i := by
    rw [hpids.contains_eq]
  have hglobs : o.approvalGlobs.Perm o'.approvalGlobs := ho.approvalPerm.flatMap_right _
  have hdenies : p.denyGlobs.Perm p'.denyGlobs := hp.filterMap _
  have hadd : (o.added p.ids).Perm (o'.added p'.ids) := ho.added hpids
  have hrules : o.fitsRules p = o'.fitsRules p' := by
    unfold Overlay.fitsRules
    rw [all_perm hids fun i => hcontains (normId i), nodup_perm (hadd.map _),
      all_perm hadd fun r => hcontains (normId r.id),
      all_perm hglobs fun g => all_perm (f := fun d => !globsOverlap g d) hdenies fun _ => rfl]
  have hlim : limitsOk p o.limits = limitsOk p' o'.limits := by
    simp only [limitsOk, Parent.risk, hl, ho.limits]
  simp only [accepts, hshape, hrules, hlim]

/-- `effective_hash` does not depend on the order of the parent's rules, of the deny entries, or of
approval entries that all have ids; nor does whether the overlay is refused. -/
theorem effectiveHash_perm {D : Type} (H : Hasher D) {p p' : Parent} {o o' : Overlay}
    (hp : p.rules.Perm p'.rules) (hl : p.limits = p'.limits) (ho : SameEntries o o') :
    effectiveHash H p o = effectiveHash H p' o' := by
  have hml : mergeLimits p o.limits = mergeLimits p' o'.limits := by
    simp only [mergeLimits, Parent.risk, hl, ho.limits]
  have hra : raised p o = raised p' o' := by simp only [raised, hml, hl]
  unfold effectiveHash merge mergeWith
  rw [accepts_perm hp hl ho, hra, hml]
  cases accepts p' o' with
  | false => rfl
  | true =>
    have hrules :
        ((if raised p' o' then p.rules.map hardenFixed else p.rules) ++ o.added p.ids).Perm
          ((if raised p' o' then p'.rules.map hardenFixed else p'.rules) ++ o'.added p'.ids) := by
      refine List.Perm.append ?_ (ho.added (hp.map _))
      cases raised p' o' with
      | true => exact hp.map _
      | false => exact hp
    simp only [ite_true, Option.map_some]
    rw [canon_perm H.ruleKey hp, canon_perm H.denyKey ho.deny,
      canon_perm H.approvalKey ho.approvalPerm, canon_perm H.ruleKey hrules, hl, ho.limits]

/-! ## Where the order does show -/

def twoGlobs (a b : Char) : Overlay := ⟨true, [⟨['d'], [[a], [b]], [], none⟩], [], noLimits⟩

/-- Swapping two globs INSIDE one entry changes the merged rules, because `d[0]` and `d[1]` swap
their globs. `overlay_hash` sorts the globs and does not move; `effective_hash` does. -/
theorem glob_order_changes_the_rules :
    ¬ ((twoGlobs 'x' 'y').added []).Perm ((twoGlobs 'y' 'x').added []) := by
  decide

def twoApprovals (a b : Char) : Overlay :=
  ⟨true, [], [⟨none, [[a]], [], none⟩, ⟨none, [[b]], [], none⟩], noLimits⟩

/-- The same for two approval entries without ids: they are numbered by position. -/
theorem anonymous_approval_order_changes_the_rules :
    ¬ ((twoApprovals 'x' 'y').added []).Perm ((twoApprovals 'y' 'x').added []) := by
  decide

end WeftGov
