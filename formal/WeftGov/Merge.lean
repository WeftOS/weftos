/-!
# WeftGov.Merge — A2: `RuleDistribution::merge` laws

Models `crates/clawft-kernel/src/rule_distribution.rs` (`merge` ~165, `remote_wins` ~192,
`body_wins` ~217): per rule id, last-writer-wins by the key
`(version, updated_at, origin_node, body)` compared lexicographically, where the body key is
`(active, severity, force_on_match, serialized JSON text)`.

Abstractions (see `formal/SPEC-GAPS.md`): strings (`origin_node`, the serialized text) are `Nat`
ranks; the serialization is ASSUMED injective on rule bodies (two different bodies never share a
text). In Rust `serde_json::to_string(r).unwrap_or_default()` would map a failed serialization to
`""`; that is outside this model. Remote hints / escalation are out of scope.
-/

namespace WeftGov

/-- One versioned rule record, with every field the merge key reads. -/
structure Rec where
  version   : Nat
  updatedAt : Nat
  origin    : Nat
  active    : Nat   -- 0 / 1
  sev       : Nat   -- Advisory 0 < Warning 1 < Blocking 2 < Critical 3
  force     : Nat   -- 0 / 1
  text      : Nat   -- injective stand-in for the serialized body
  deriving DecidableEq, Repr

def Rec.key (r : Rec) : List Nat :=
  [r.version, r.updatedAt, r.origin, r.active, r.sev, r.force, r.text]

theorem Rec.key_inj {a b : Rec} (h : a.key = b.key) : a = b := by
  rcases a with ⟨a1, a2, a3, a4, a5, a6, a7⟩
  rcases b with ⟨b1, b2, b3, b4, b5, b6, b7⟩
  simp [Rec.key] at h
  obtain ⟨h1, h2, h3, h4, h5, h6, h7⟩ := h
  subst h1 h2 h3 h4 h5 h6 h7; rfl

/-- Lexicographic comparison of keys. -/
def lexCmp : List Nat → List Nat → Ordering
  | [], [] => .eq
  | [], _ :: _ => .lt
  | _ :: _, [] => .gt
  | a :: as, b :: bs =>
    match compare a b with
    | .eq => lexCmp as bs
    | o => o

theorem cmp_swap (a b : Nat) : compare b a = (compare a b).swap := by
  rcases Nat.lt_trichotomy a b with h | h | h
  · have : ¬ b < a := by omega
    have : b ≠ a := by omega
    simp [compare, compareOfLessAndEq, *, Ordering.swap]
  · subst h; simp [compare, compareOfLessAndEq, Ordering.swap]
  · have : ¬ a < b := by omega
    have : a ≠ b := by omega
    simp [compare, compareOfLessAndEq, *, Ordering.swap]

theorem cmp_eq_iff (a b : Nat) : compare a b = .eq ↔ a = b := by
  rcases Nat.lt_trichotomy a b with h | h | h
  · have : a ≠ b := by omega
    simp [compare, compareOfLessAndEq, h, this]
  · subst h; simp [compare, compareOfLessAndEq]
  · have : ¬ a < b := by omega
    have : a ≠ b := by omega
    simp [compare, compareOfLessAndEq, *]

theorem cmp_lt_iff (a b : Nat) : compare a b = .lt ↔ a < b := by
  rcases Nat.lt_trichotomy a b with h | h | h
  · simp [compare, compareOfLessAndEq, h]
  · subst h; simp [compare, compareOfLessAndEq]
  · have : ¬ a < b := by omega
    have : a ≠ b := by omega
    simp [compare, compareOfLessAndEq, *]

theorem cmp_gt_iff (a b : Nat) : compare a b = .gt ↔ b < a := by
  rcases Nat.lt_trichotomy a b with h | h | h
  · have : ¬ b < a := by omega
    simp [compare, compareOfLessAndEq, h, this]
  · subst h; simp [compare, compareOfLessAndEq]
  · have : ¬ a < b := by omega
    have : a ≠ b := by omega
    simp [compare, compareOfLessAndEq, *]

theorem lexCmp_swap : ∀ (as bs : List Nat), lexCmp bs as = (lexCmp as bs).swap
  | [], [] => rfl
  | [], _ :: _ => rfl
  | _ :: _, [] => rfl
  | a :: as, b :: bs => by
    simp only [lexCmp]
    rw [cmp_swap a b]
    cases h : compare a b <;> simp [Ordering.swap, lexCmp_swap as bs]

theorem lexCmp_eq : ∀ (as bs : List Nat), lexCmp as bs = .eq → as = bs
  | [], [], _ => rfl
  | [], _ :: _, h => by simp [lexCmp] at h
  | _ :: _, [], h => by simp [lexCmp] at h
  | a :: as, b :: bs, h => by
    simp only [lexCmp] at h
    cases hc : compare a b <;> simp [hc] at h
    have := (cmp_eq_iff a b).mp hc
    subst this
    rw [lexCmp_eq as bs h]

theorem lexCmp_refl : ∀ (as : List Nat), lexCmp as as = .eq
  | [] => rfl
  | a :: as => by simp [lexCmp, lexCmp_refl as]

theorem lexCmp_trans_lt : ∀ (as bs cs : List Nat),
    lexCmp as bs = .lt → lexCmp bs cs = .lt → lexCmp as cs = .lt
  | [], [], _, h, _ => by simp [lexCmp] at h
  | [], _ :: _, [], _, h => by simp [lexCmp] at h
  | [], _ :: _, _ :: _, _, _ => rfl
  | _ :: _, [], _, h, _ => by simp [lexCmp] at h
  | _ :: _, _ :: _, [], _, h => by simp [lexCmp] at h
  | a :: as, b :: bs, c :: cs, h1, h2 => by
    have key1 : compare a b ≠ .gt := by intro hg; simp [lexCmp, hg] at h1
    have key2 : compare b c ≠ .gt := by intro hg; simp [lexCmp, hg] at h2
    rw [Ne, cmp_gt_iff] at key1 key2
    have hab : a ≤ b := by omega
    have hbc : b ≤ c := by omega
    rcases Nat.lt_or_eq_of_le hab with hab' | hab'
    · have : compare a c = .lt := (cmp_lt_iff a c).mpr (by omega)
      simp [lexCmp, this]
    · subst hab'
      rcases Nat.lt_or_eq_of_le hbc with hbc' | hbc'
      · have : compare a c = .lt := (cmp_lt_iff a c).mpr hbc'
        simp [lexCmp, this]
      · subst hbc'
        simp [lexCmp] at h1 h2 ⊢
        exact lexCmp_trans_lt as bs cs h1 h2

/-- `a ≺ b`: `b` has a strictly greater merge key. -/
def Rec.lt (a b : Rec) : Prop := lexCmp a.key b.key = .lt

theorem Rec.lt_irrefl (a : Rec) : ¬ a.lt a := by
  simp [Rec.lt, lexCmp_refl]

theorem Rec.lt_trans {a b c : Rec} : a.lt b → b.lt c → a.lt c := lexCmp_trans_lt _ _ _

theorem Rec.lt_total (a b : Rec) : a.lt b ∨ a = b ∨ b.lt a := by
  unfold Rec.lt
  rw [lexCmp_swap a.key b.key]
  cases h : lexCmp a.key b.key
  · exact Or.inl rfl
  · exact Or.inr (Or.inl (Rec.key_inj (lexCmp_eq _ _ h)))
  · exact Or.inr (Or.inr rfl)

instance (a b : Rec) : Decidable (a.lt b) := by unfold Rec.lt; infer_instance

/-- `remote_wins local remote`, as the merge of two records of the same id: the greater key wins. -/
def mergeRec (lcl rmt : Rec) : Rec := if lcl.lt rmt then rmt else lcl

theorem mergeRec_comm (a b : Rec) : mergeRec a b = mergeRec b a := by
  unfold mergeRec
  rcases Rec.lt_total a b with h | h | h
  · have : ¬ b.lt a := fun h' => Rec.lt_irrefl a (Rec.lt_trans h h')
    simp [h, this]
  · subst h; rfl
  · have : ¬ a.lt b := fun h' => Rec.lt_irrefl a (Rec.lt_trans h' h)
    simp [h, this]

theorem mergeRec_idem (a : Rec) : mergeRec a a = a := by
  simp [mergeRec, Rec.lt_irrefl]

theorem mergeRec_assoc (a b c : Rec) :
    mergeRec (mergeRec a b) c = mergeRec a (mergeRec b c) := by
  unfold mergeRec
  by_cases hab : a.lt b <;> by_cases hbc : b.lt c
  · simp [hab, hbc, Rec.lt_trans hab hbc]
  · simp [hab, hbc]
  · simp [hab, hbc]
  · have hca : ¬ a.lt c := by
      intro hac
      rcases Rec.lt_total a b with h | h | h
      · exact hab h
      · subst h; exact hbc hac
      · rcases Rec.lt_total b c with h' | h' | h'
        · exact hbc h'
        · subst h'; exact Rec.lt_irrefl _ (Rec.lt_trans h hac)
        · exact Rec.lt_irrefl _ (Rec.lt_trans (Rec.lt_trans h' h) hac)
    simp [hab, hbc, hca]

/-- The merge only moves a record UP in the key order (it never replaces a record with a lesser one). -/
theorem mergeRec_ge (a b : Rec) : a = mergeRec a b ∨ a.lt (mergeRec a b) := by
  unfold mergeRec
  by_cases h : a.lt b <;> simp [h]

/-! ### F2 (documented hazard): the merge is NOT tighten-only. -/

def strictRule : Rec := ⟨1, 10, 1, 1, 2, 0, 0⟩  -- version 1, Blocking
def looseRule  : Rec := ⟨2, 11, 2, 1, 0, 0, 0⟩  -- version 2, Advisory

/-- A higher-version envelope can replace a Blocking rule with an Advisory one. Tightening is
not preserved today because envelopes are unsigned (F2); this theorem DOCUMENTS the hazard.
When gossip loosening is restricted to an authorised signed origin (owner decision Q3) it becomes
a positive theorem about the guarded merge. -/
theorem merge_can_loosen : (mergeRec strictRule looseRule).sev < strictRule.sev := by
  decide

end WeftGov
