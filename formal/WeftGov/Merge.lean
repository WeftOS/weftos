import WeftGov.Verdict
import WeftGov.Exempt

/-!
# WeftGov.Merge — F2: rule gossip is tighten-only, loosening needs an authorised signature

Models `RuleDistribution::merge` (`crates/clawft-kernel/src/rule_distribution.rs`) for one rule id.

There is no version order. A store holds a SET of records and a SET of superseded record ids, and
merging is union of both, so it is a join-semilattice by construction. An unsigned record can only
join the first set. Only a record whose signature verifies under an authorised key can name ids for
the second. Every held record that is not superseded is in force, next to the others: incomparable
bodies need no winner, and `add_rule_mono` says more rules are never less strict.

Abstractions (see `formal/SPEC-GAPS.md`): a record id is a `Nat` standing for the SHA-256 of the
canonical encoding, ASSUMED to determine the record; signature validity plus membership of the
signer in the authorised set is the boolean `sigOk`.
-/

namespace WeftGov

/-- One gossiped record. `claim` lists the record ids it says it supersedes. -/
structure Msg where
  id    : Nat
  claim : Option (List Nat)
  sigOk : Bool
  deriving Repr

/-- The record may loosen: it carries a claim and the claim is signed by an authorised key. -/
def Msg.authorised (m : Msg) : Bool := m.claim.isSome && m.sigOk

@[ext] structure Store where
  held : Nat → Bool
  gone : Nat → Bool

namespace Store

def empty : Store := ⟨fun _ => false, fun _ => false⟩

def join (a b : Store) : Store :=
  ⟨fun x => a.held x || b.held x, fun x => a.gone x || b.gone x⟩

/-- In force: held and not superseded. -/
def live (s : Store) (x : Nat) : Bool := s.held x && !s.gone x

theorem join_comm (a b : Store) : join a b = join b a := by
  ext x <;> simp [join, Bool.or_comm]

theorem join_assoc (a b c : Store) : join (join a b) c = join a (join b c) := by
  ext x <;> simp [join, Bool.or_assoc]

theorem join_idem (a : Store) : join a a = a := by
  ext x <;> simp [join]

end Store

/-- What one message contributes. A claim that does not verify is refused whole. -/
def admit (m : Msg) : Store :=
  match m.claim with
  | none => ⟨fun x => x == m.id, fun _ => false⟩
  | some ids => if m.sigOk then ⟨fun x => x == m.id, fun x => ids.contains x⟩ else Store.empty

def receive (s : Store) (m : Msg) : Store := s.join (admit m)

def receiveAll (s : Store) (ms : List Msg) : Store := ms.foldl receive s

/-! ## Convergence -/

theorem receiveAll_held (ms : List Msg) (s : Store) (x : Nat) :
    (receiveAll s ms).held x = (s.held x || ms.any fun m => (admit m).held x) := by
  induction ms generalizing s with
  | nil => simp [receiveAll]
  | cons m ms ih =>
    have h := ih (receive s m)
    simp only [receiveAll, List.foldl_cons, List.any_cons] at h ⊢
    rw [h]; simp [receive, Store.join, Bool.or_assoc]

theorem receiveAll_gone (ms : List Msg) (s : Store) (x : Nat) :
    (receiveAll s ms).gone x = (s.gone x || ms.any fun m => (admit m).gone x) := by
  induction ms generalizing s with
  | nil => simp [receiveAll]
  | cons m ms ih =>
    have h := ih (receive s m)
    simp only [receiveAll, List.foldl_cons, List.any_cons] at h ⊢
    rw [h]; simp [receive, Store.join, Bool.or_assoc]

theorem any_congr_mem {a b : List Msg} (h : ∀ m, m ∈ a ↔ m ∈ b) (p : Msg → Bool) :
    a.any p = b.any p := by
  rw [Bool.eq_iff_iff]
  simp only [List.any_eq_true]
  exact ⟨fun ⟨m, hm, hp⟩ => ⟨m, (h m).mp hm, hp⟩, fun ⟨m, hm, hp⟩ => ⟨m, (h m).mpr hm, hp⟩⟩

/-- The store depends only on WHICH messages arrived: not on order, not on repeats. Signed,
unsigned, forged and mutually incomparable records alike. -/
theorem receiveAll_ext (s : Store) {a b : List Msg} (h : ∀ m, m ∈ a ↔ m ∈ b) :
    receiveAll s a = receiveAll s b := by
  ext x
  · rw [receiveAll_held, receiveAll_held, any_congr_mem h]
  · rw [receiveAll_gone, receiveAll_gone, any_congr_mem h]

theorem receiveAll_perm (s : Store) {a b : List Msg} (h : a.Perm b) :
    receiveAll s a = receiveAll s b :=
  receiveAll_ext s fun _ => h.mem_iff

theorem receive_idem (s : Store) (m : Msg) : receive (receive s m) m = receive s m := by
  simp [receive, Store.join_assoc, Store.join_idem]

/-! ## Tighten-only -/

theorem admit_gone_of_unauthorised {m : Msg} (h : m.authorised = false) (x : Nat) :
    (admit m).gone x = false := by
  rcases m with ⟨i, _ | ids, ok⟩
  · rfl
  · cases ok
    · rfl
    · simp [Msg.authorised] at h

/-- Unauthorised messages supersede nothing. -/
theorem unauthorised_gone (s : Store) (ms : List Msg) (h : ∀ m ∈ ms, m.authorised = false) :
    (receiveAll s ms).gone = s.gone := by
  funext x
  rw [receiveAll_gone]
  have : (ms.any fun m => (admit m).gone x) = false := by
    rw [List.any_eq_false]
    intro m hm
    simp [admit_gone_of_unauthorised (h m hm) x]
  simp [this]

/-- Every record in force stays in force, whole, whatever unauthorised messages arrive. -/
theorem unauthorised_keeps_live (s : Store) (ms : List Msg)
    (h : ∀ m ∈ ms, m.authorised = false) (x : Nat) (hx : s.live x = true) :
    (receiveAll s ms).live x = true := by
  simp only [Store.live, Bool.and_eq_true] at hx ⊢
  rw [unauthorised_gone s ms h, receiveAll_held]
  simp [hx.1, hx.2]

/-- The rules in force, for any finite list of candidate ids. `body` maps an id to its rule. -/
def Store.rules (body : Nat → Rule) (ids : List Nat) (s : Store) : List Rule :=
  (ids.filter s.live).map body

theorem filter_sublist_of_imp {p q : Nat → Bool} (h : ∀ x, p x = true → q x = true) :
    ∀ l : List Nat, (l.filter p).Sublist (l.filter q)
  | [] => List.Sublist.slnil
  | x :: l => by
    have ih := filter_sublist_of_imp h l
    by_cases hp : p x = true
    · simp only [List.filter_cons, hp, h x hp, ite_true]; exact ih.cons_cons x
    · by_cases hq : q x = true
      · simp only [List.filter_cons, hp, hq, ite_true]; exact ih.cons x
      · simp only [List.filter_cons, hp, hq]; exact ih

/-- Any order-independent score that never drops when a rule is added never drops from a rule list
to a longer one containing it. -/
theorem sublist_mono (g : List Rule → Nat) (perm : ∀ {a b : List Rule}, a.Perm b → g a = g b)
    (add : ∀ r l, g l ≤ g (r :: l)) {a b : List Rule} (h : a.Sublist b) :
    ∀ ctx, g (ctx ++ a) ≤ g (ctx ++ b) := by
  induction h with
  | slnil => intro ctx; exact Nat.le_refl _
  | cons r _ ih =>
    intro ctx
    rw [perm (List.perm_middle (a := r) (l₁ := ctx))]
    exact Nat.le_trans (ih ctx) (add r _)
  | cons_cons r _ ih =>
    intro ctx
    simpa using ih (ctx ++ [r])

theorem live_rules_sublist (body : Nat → Rule) (ids : List Nat) (s : Store) (ms : List Msg)
    (h : ∀ m ∈ ms, m.authorised = false) :
    (s.rules body ids).Sublist ((receiveAll s ms).rules body ids) :=
  (filter_sublist_of_imp (unauthorised_keeps_live s ms h) ids).map body

/-- **F2.** Without an authorised signature the result is never less strict than what the node
already held: for every request abstraction, every body, any number of messages in any order. -/
theorem unauthorised_never_loosens (humanReq thr : Bool) (body : Nat → Rule) (ids : List Nat)
    (s : Store) (ms : List Msg) (h : ∀ m ∈ ms, m.authorised = false) :
    (evaluate humanReq thr (s.rules body ids)).rank ≤
      (evaluate humanReq thr ((receiveAll s ms).rules body ids)).rank :=
  sublist_mono (fun l => (evaluate humanReq thr l).rank)
    (fun p => by rw [evaluate_perm humanReq thr p]) (add_rule_mono humanReq thr)
    (live_rules_sublist body ids s ms h) []

/-- The same through the gate, with or without an operator exemption for the action: a refusal
never softens (see `gate_grant_erases_warning` for why this is not the full rank). -/
theorem unauthorised_never_loosens_gate (exempt humanReq thr : Bool) (body : Nat → Rule)
    (ids : List Nat) (s : Store) (ms : List Msg) (h : ∀ m ∈ ms, m.authorised = false) :
    (gateFixed exempt humanReq thr (s.rules body ids)).refusal ≤
      (gateFixed exempt humanReq thr ((receiveAll s ms).rules body ids)).refusal :=
  sublist_mono (fun l => (gateFixed exempt humanReq thr l).refusal)
    (fun p => by rw [gateFixed_perm exempt humanReq thr p])
    (gateFixed_add_rule_mono exempt humanReq thr)
    (live_rules_sublist body ids s ms h) []

/-! ## Unsigned records mixed into signed traffic -/

/-- A delivery `mixed` that carries all of `signed` plus any unauthorised messages, interleaved and
repeated in any way, ends as `signed` alone followed by the unauthorised ones. -/
theorem receiveAll_mixed (s : Store) {signed mixed : List Msg} (hsub : ∀ m ∈ signed, m ∈ mixed)
    (hrest : ∀ m ∈ mixed, m ∈ signed ∨ m.authorised = false) :
    receiveAll s mixed =
      receiveAll (receiveAll s signed) (mixed.filter fun m => !m.authorised) := by
  have h : receiveAll s mixed =
      receiveAll s (signed ++ mixed.filter fun m => !m.authorised) := by
    refine receiveAll_ext s fun m => ⟨fun hm => ?_, fun hm => ?_⟩
    · rcases hrest m hm with hs | hu
      · exact List.mem_append_left _ hs
      · exact List.mem_append_right _ (List.mem_filter.mpr ⟨hm, by simp [hu]⟩)
    · rcases List.mem_append.mp hm with hs | hu
      · exact hsub m hs
      · exact (List.mem_filter.mp hu).1
  rw [h]
  simp [receiveAll, List.foldl_append]

/-- Mixing unauthorised records into signed traffic never loosens the result, compared with the
signed traffic alone. -/
theorem mixed_unauthorised_never_loosens (humanReq thr : Bool) (body : Nat → Rule) (ids : List Nat)
    (s : Store) {signed mixed : List Msg} (hsub : ∀ m ∈ signed, m ∈ mixed)
    (hrest : ∀ m ∈ mixed, m ∈ signed ∨ m.authorised = false) :
    (evaluate humanReq thr ((receiveAll s signed).rules body ids)).rank ≤
      (evaluate humanReq thr ((receiveAll s mixed).rules body ids)).rank := by
  rw [receiveAll_mixed s hsub hrest]
  exact unauthorised_never_loosens humanReq thr body ids _ _
    fun m hm => by simpa using (List.mem_filter.mp hm).2

/-- The same through the gate, with or without an operator exemption for the action. -/
theorem mixed_unauthorised_never_loosens_gate (exempt humanReq thr : Bool) (body : Nat → Rule)
    (ids : List Nat) (s : Store) {signed mixed : List Msg} (hsub : ∀ m ∈ signed, m ∈ mixed)
    (hrest : ∀ m ∈ mixed, m ∈ signed ∨ m.authorised = false) :
    (gateFixed exempt humanReq thr ((receiveAll s signed).rules body ids)).refusal ≤
      (gateFixed exempt humanReq thr ((receiveAll s mixed).rules body ids)).refusal := by
  rw [receiveAll_mixed s hsub hrest]
  exact unauthorised_never_loosens_gate exempt humanReq thr body ids _ _
    fun m hm => by simpa using (List.mem_filter.mp hm).2

/-- The hypotheses are satisfiable with a real signed loosening and an unsigned record mixed in. -/
example :
    let strict : Msg := ⟨1, none, false⟩
    let loosen : Msg := ⟨2, some [1], true⟩
    let extra : Msg := ⟨3, none, false⟩
    (∀ m ∈ [strict, loosen], m ∈ [extra, loosen, strict]) ∧
    (∀ m ∈ [extra, loosen, strict], m ∈ [strict, loosen] ∨ m.authorised = false) := by
  simp [Msg.authorised]

/-! ## Records the engine never sees -/

/-- A rule that contributes nothing to any verdict. -/
def Rule.inert : Rule := ⟨.general, .advisory, .none, false, false⟩

/-- The rules in force when `body?` drops some records (inactive, or a selector miss). This is the
mapping `tools/MergeDrtGen.lean` runs; the theorems above use the total `Store.rules`. -/
def Store.rules? (body? : Nat → Option Rule) (ids : List Nat) (s : Store) : List Rule :=
  (ids.filter s.live).filterMap body?

theorem fold_filterMap (thr : Bool) (body? : Nat → Option Rule) (l : List Nat) :
    fold thr (l.filterMap body?) = fold thr (l.map fun i => (body? i).getD Rule.inert) := by
  have inert_bot : contrib thr Rule.inert = Flags.bot := rfl
  induction l with
  | nil => rfl
  | cons x xs ih =>
    cases h : body? x <;> simp [h, fold_cons, inert_bot, Flags.bot_join, ih]

/-- Dropping a record is the same as keeping it as `Rule.inert`, so every theorem stated over
`Store.rules` applies to the filtered mapping the differential test runs. -/
theorem evaluate_rules?_eq (humanReq thr : Bool) (body? : Nat → Option Rule) (ids : List Nat)
    (s : Store) :
    evaluate humanReq thr (s.rules? body? ids) =
      evaluate humanReq thr (s.rules (fun i => (body? i).getD Rule.inert) ids) := by
  simp only [evaluate, Store.rules?, Store.rules, fold_filterMap]

theorem gateFixed_rules?_eq (exempt humanReq thr : Bool) (body? : Nat → Option Rule)
    (ids : List Nat) (s : Store) :
    gateFixed exempt humanReq thr (s.rules? body? ids) =
      gateFixed exempt humanReq thr (s.rules (fun i => (body? i).getD Rule.inert) ids) := by
  unfold gateFixed Store.rules? Store.rules
  rw [fold_filterMap]

/-! ## What an authorised signature can do -/

/-- A signed loosening removes exactly the records it names. Replaying an old one after a later
tightening cannot touch the tightening: its id is not in the old claim. -/
theorem receive_keeps_unnamed (s : Store) (m : Msg) (x : Nat) (hx : s.live x = true)
    (hn : ∀ ids, m.claim = some ids → ids.contains x = false) :
    (receive s m).live x = true := by
  simp only [Store.live, Bool.and_eq_true, Bool.not_eq_true'] at hx
  rcases m with ⟨i, _ | ids, ok⟩
  · simp [receive, admit, Store.join, Store.live, hx.1, hx.2]
  · have := hn ids rfl
    cases ok <;> simp_all [receive, admit, Store.join, Store.live, Store.empty]

/-- Superseded is final: no later message, signed or not, brings that record back. -/
theorem gone_is_final (s : Store) (ms : List Msg) (x : Nat) (hx : s.gone x = true) :
    (receiveAll s ms).live x = false := by
  simp [Store.live, receiveAll_gone, hx]

/-- The authorised path does work: a strict record 1 is replaced by a signed record 2, in both
delivery orders; the same message with a bad signature changes nothing. -/
theorem authorised_can_loosen :
    let strict : Msg := ⟨1, none, false⟩
    let signed : Msg := ⟨2, some [1], true⟩
    let forged : Msg := ⟨2, some [1], false⟩
    ((receiveAll .empty [strict, signed]).live 1, (receiveAll .empty [strict, signed]).live 2,
     (receiveAll .empty [signed, strict]).live 1,
     (receiveAll .empty [strict, forged]).live 1, (receiveAll .empty [strict, forged]).live 2)
      = (false, true, false, true, false) := by
  decide

/-! ## Mutant: keep one record and refuse anything less strict -/

/-- The obvious patch to the old merge: take the remote body only if no field is looser. -/
def naiveMerge (lcl rmt : Rule) : Rule :=
  if (lcl.sev != .blocking || rmt.sev == .blocking) && (!lcl.force || rmt.force) then rmt else lcl

/-- It does not converge: incomparable bodies stay with whoever saw them first. -/
theorem naive_filter_diverges :
    let a : Rule := ⟨.general, .blocking, .none, false, false⟩
    let b : Rule := ⟨.general, .warning, .none, false, true⟩
    naiveMerge a b ≠ naiveMerge b a := by
  decide

end WeftGov
