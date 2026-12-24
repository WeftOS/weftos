import WeftGov.Merkle

/-!
# Bid scoring and settlement, specified ahead of any code

"Cardano" is Girolamo Cardano, *Liber de Ludo Aleae*, not the blockchain. Sources: LDA-ADR-003 (house
edge), LDA-ADR-004 (ruin), LDA-ADR-005 (remaining work) and
`docs/plans/networking-edge-offload-cardano-plan-2026-11-01.md`. **No Rust implements this.** The
theorems are conditions a future ledger must meet.

Credits are whole numbers. A probability is `faces` out of `sides`; a price is `win` credits of profit
for `stake` risked; a ratio is a numerator and a denominator.

* `edge`: zero on a fair price, positive on a short one, never more than the stake.
* `exposure_within_window`: admitting only what fits never exposes more than the window.
* `strict_rule_starves_window_one`: the other reading of the ruin rule admits nothing there.
* `split_conserves`: settlement by remaining work creates and destroys no credit.
* `total_conserved`, `replay_refused`, `spent_once`: one ledger taking receipts in order.
* `receipts_do_not_commute`, `two_replicas_overspend`: receipts merged without order are not safe.
* `epoch_root_commits`: a root over sorted receipt digests fixes the multiset.
-/

namespace WeftGov.Cardano

/-! ## House edge (LDA-ADR-003) -/

/-- Expected loss per unit staked, as `(numerator, denominator)`: `-EV / stake` when EV is negative,
and zero otherwise. -/
def edge (faces sides win stake : Nat) : Nat × Nat :=
  ((sides - faces) * stake - faces * win, sides * stake)

/-- The canonical table: a fair six paying 4:1 has edge 1/6, and paying 5:1 has none. -/
theorem canonical_edge : edge 1 6 4 1 = (1, 6) ∧ (edge 1 6 5 1).1 = 0 := by decide

theorem fair_has_no_edge {faces sides win stake : Nat}
    (fair : faces * win = (sides - faces) * stake) : (edge faces sides win stake).1 = 0 := by
  simp [edge, fair]

theorem short_price_has_edge {faces sides win stake : Nat}
    (short : faces * win < (sides - faces) * stake) : 0 < (edge faces sides win stake).1 := by
  simp only [edge]
  omega

theorem edge_at_most_one (faces sides win stake : Nat) :
    (edge faces sides win stake).1 ≤ (edge faces sides win stake).2 :=
  Nat.le_trans (Nat.sub_le _ _) (Nat.mul_le_mul_right _ (Nat.sub_le _ _))

/-! ## Ruin (LDA-ADR-004)

The plan states the rule twice, differently: "a bid that puts the peer's whole credit window on one
call is refused" (§ mapping) and "refusing a bid whose stake exceeds the peer's remaining credit
window" (open decision 6). They differ exactly when the stake equals what is left. -/

/-- Refuse what exceeds the remaining window. -/
def fits (window outstanding stake : Nat) : Bool := decide (outstanding + stake ≤ window)

/-- Also refuse what would use all of it. -/
def fitsStrict (window outstanding stake : Nat) : Bool := decide (outstanding + stake < window)

def admit (window outstanding stake : Nat) : Nat :=
  if fits window outstanding stake then outstanding + stake else outstanding

theorem exposure_within_window (window : Nat) (stakes : List Nat) (outstanding : Nat)
    (h : outstanding ≤ window) : stakes.foldl (admit window) outstanding ≤ window := by
  induction stakes generalizing outstanding with
  | nil => exact h
  | cons s t ih =>
    refine ih _ ?_
    unfold admit fits
    split
    · next hf => exact of_decide_eq_true hf
    · exact h

/-- The review's small device has a window of one. Under the strict reading it can never serve. -/
theorem strict_rule_starves_window_one (stake : Nat) (h : 0 < stake) :
    fitsStrict 1 0 stake = false := by
  simp only [fitsStrict, decide_eq_false_iff_not]
  omega

/-! ## Settlement by remaining work (LDA-ADR-005) -/

/-- Split `pot` in the ratio of work finished (`done` of `total`): `(server, caller)`. The share
rounds down to the server, so the caller keeps the remainder. -/
def split (pot done total : Nat) : Nat × Nat :=
  (pot * done / total, pot - pot * done / total)

theorem server_share_le_pot {pot done total : Nat} (h : done ≤ total) : pot * done / total ≤ pot :=
  Nat.div_le_of_le_mul (Nat.mul_comm total pot ▸ Nat.mul_le_mul_left pot h)

theorem split_conserves {pot done total : Nat} (h : done ≤ total) :
    (split pot done total).1 + (split pot done total).2 = pot := by
  simp only [split]
  exact Nat.add_sub_cancel' (server_share_le_pot h)

/-- A missed deadline or a dropped peer finished nothing: the whole stake returns to the caller. -/
theorem nothing_done_pays_nothing (pot total : Nat) : split pot 0 total = (0, pot) := by
  simp [split]

theorem all_done_pays_all {pot total : Nat} (h : 0 < total) : split pot total total = (pot, 0) := by
  simp [split, Nat.mul_div_cancel _ h]

theorem more_work_never_pays_less {pot total done more : Nat} (h : done ≤ more) :
    (split pot done total).1 ≤ (split pot more total).1 :=
  Nat.div_le_div_right (Nat.mul_le_mul_left pot h)

/-! ## A ledger of receipts -/

structure Receipt where
  id : Nat
  payer : Nat
  payee : Nat
  amount : Nat

structure Ledger where
  balance : Nat → Nat
  spent : List Nat

def set' (f : Nat → Nat) (i v : Nat) : Nat → Nat := fun j => if j = i then v else f j

def accepts (l : Ledger) (r : Receipt) : Bool :=
  !l.spent.contains r.id && decide (r.amount ≤ l.balance r.payer)

def transfer (f : Nat → Nat) (r : Receipt) : Nat → Nat :=
  let debited := set' f r.payer (f r.payer - r.amount)
  set' debited r.payee (debited r.payee + r.amount)

def apply (l : Ledger) (r : Receipt) : Ledger :=
  if accepts l r then { balance := transfer l.balance r, spent := r.id :: l.spent } else l

def total (f : Nat → Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => total f n + f n

theorem total_set (f : Nat → Nat) (i v n : Nat) :
    total (set' f i v) n + (if i < n then f i else 0) = total f n + (if i < n then v else 0) := by
  induction n with
  | zero => simp [total]
  | succ n ih =>
    simp only [total]
    by_cases h : n = i
    · subst h
      have hs : set' f n v n = v := by simp [set']
      simp only [Nat.lt_irrefl, ite_false, Nat.add_zero] at ih
      simp only [hs, Nat.lt_succ_self, ite_true]
      omega
    · have hs : set' f i v n = f n := by simp [set', h]
      have hlt : (i < n + 1) ↔ (i < n) := by omega
      simp only [hs, hlt]
      omega

theorem total_apply (l : Ledger) (r : Receipt) (n : Nat) (hp : r.payer < n) (hq : r.payee < n) :
    total (apply l r).balance n = total l.balance n := by
  unfold apply
  split
  · next h =>
    simp only [accepts, Bool.and_eq_true, decide_eq_true_eq] at h
    have h1 := total_set l.balance r.payer (l.balance r.payer - r.amount) n
    have h2 := total_set (set' l.balance r.payer (l.balance r.payer - r.amount)) r.payee
      (set' l.balance r.payer (l.balance r.payer - r.amount) r.payee + r.amount) n
    simp only [hp, hq, ite_true] at h1 h2
    simp only [transfer]
    have := h.2
    omega
  · rfl

/-- No run of receipts between known accounts creates or destroys credit. -/
theorem total_conserved (n : Nat) (rs : List Receipt) (l : Ledger)
    (h : ∀ r ∈ rs, r.payer < n ∧ r.payee < n) :
    total (rs.foldl apply l).balance n = total l.balance n := by
  induction rs generalizing l with
  | nil => rfl
  | cons r t ih =>
    obtain ⟨hr, ht⟩ := List.forall_mem_cons.mp h
    rw [List.foldl_cons, ih (apply l r) ht, total_apply l r n hr.1 hr.2]

theorem replay_refused (l : Ledger) (r : Receipt) : apply (apply l r) r = apply l r := by
  by_cases h : accepts l r = true
  · have e : apply l r = { balance := transfer l.balance r, spent := r.id :: l.spent } := by
      simp [apply, h]
    rw [e]
    simp [apply, accepts]
  · have e : apply l r = l := by simp [apply, h]
    rw [e, e]

theorem spent_once (rs : List Receipt) (l : Ledger) (h : l.spent.Nodup) :
    (rs.foldl apply l).spent.Nodup := by
  induction rs generalizing l with
  | nil => exact h
  | cons r t ih =>
    refine ih _ ?_
    unfold apply
    split
    · next ha =>
      simp only [accepts, Bool.and_eq_true, Bool.not_eq_true', List.contains_eq_mem,
        decide_eq_false_iff_not] at ha
      exact List.nodup_cons.mpr ⟨ha.1, h⟩
    · exact h

/-! ### Merging without order

The plan's phase 8 is a "credit ledger as a CRDT of countersigned receipts". A CRDT needs the order of
arrival not to matter. It does. -/

def one : Ledger := { balance := fun a => if a = 0 then 1 else 0, spent := [] }
def toFirst : Receipt := { id := 1, payer := 0, payee := 1, amount := 1 }
def toSecond : Receipt := { id := 2, payer := 0, payee := 2, amount := 1 }

theorem receipts_do_not_commute :
    (apply (apply one toFirst) toSecond).balance 1 ≠ (apply (apply one toSecond) toFirst).balance 1 := by
  decide

/-- Each replica rightly accepts its own receipt; together they spend two credits where there was one. -/
theorem two_replicas_overspend :
    accepts one toFirst = true ∧ accepts one toSecond = true ∧
      accepts (apply one toFirst) toSecond = false ∧
      one.balance 0 < toFirst.amount + toSecond.amount := by
  decide

/-! ## Epoch root -/

/-- The root a node publishes for an epoch: the mountain range over the sorted receipt digests. -/
def epochRoot (digests : List Nat) : Option WeftGov.Merkle.Node := WeftGov.Merkle.root digests.mergeSort

theorem epoch_root_commits {a b : List Nat} (h : epochRoot a = epochRoot b) : a.Perm b := by
  have hs := WeftGov.Merkle.mmr_root_injective h
  exact (List.mergeSort_perm a _).symm.trans (hs ▸ List.mergeSort_perm b _)

end WeftGov.Cardano
