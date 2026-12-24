import WeftGov.Chain

/-!
# What the name checks of `append_replica_verified` protect

Each theorem comes with the rule as it was before the fix, and the run it admitted.
-/

namespace WeftGov.Chain

variable {P : Type}

/-! ### The ADR-129 cutover marker (C4) -/

/-- `chain_pq::is_cutover_event`, what `cutover_in_events` folds. -/
def Event.isCutover (e : Event P) : Bool := e.source == "chain" && e.kind == "pq.cutover"

/-- `encode_rvf`: a node without an ML-DSA-65 key may not save a chain that holds the marker. -/
def canSave (hasPqKey : Bool) (log : List (Event P)) : Bool := hasPqKey || !log.any Event.isCutover

theorem isCutover_reserved {e : Event P} (h : e.isCutover = true) : e.reserved = true := by
  simp only [Event.isCutover, Bool.and_eq_true, beq_iff_eq] at h
  have : isReserved reservedKinds "pq.cutover" = true := by decide +kernel
  simp [Event.reserved, h.2, this]

/-- **No replicated event can take a node's ability to save**: if it could save before any run of
them, it can after. -/
theorem replication_cannot_stop_saves {C : Crypto P} (s : State P) (es : List (Event P))
    (hasPqKey : Bool) (h : canSave hasPqKey s.log = true) :
    canSave hasPqKey (run C s es).log = true := by
  cases hasPqKey with
  | true => rfl
  | false =>
    simp only [canSave, Bool.false_or, Bool.not_eq_true', List.any_eq_false,
      Bool.not_eq_true] at h ⊢
    intro e he
    cases hc : e.isCutover with
    | false => rfl
    | true =>
      have := h e (reserved_never_replicated s es e he (isCutover_reserved hc))
      rw [hc] at this
      cases this

/-- The reserved names before C4 was fixed. -/
def checksWithoutCutover : Checks P :=
  ⟨fun e => isReserved reservedSources e.source ||
    isReserved ["governance.overlay.applied", "workload.journal"] e.kind⟩

/-- **The old lists were unsound**: one replicated event stopped an Ed25519-only node saving. -/
theorem unreserved_cutover_stops_saves : ∃ (C : Crypto Unit) (s s' : State Unit) (e : Event Unit),
    Sound C s ∧ canSave false s.log = true ∧ acceptWith checksWithoutCutover C s e = .ok s' ∧
      canSave false s'.log = false := by
  let one : Hash := Vector.replicate 32 1
  let C : Crypto Unit := ⟨fun _ => one, fun _ => []⟩
  let g : Event Unit := ⟨0, 7, 0, 0, zeroHash, one, zeroHash, "chain", "genesis", none, none, none⟩
  let e : Event Unit := { g with seq := 1, prev := one, kind := "pq.cutover" }
  refine ⟨C, ⟨7, [g], one, 1⟩, ⟨7, [e, g], one, 2⟩, e, ?_, by decide +kernel, ?_, by decide +kernel⟩
  · exact ⟨⟨⟨rfl, rfl⟩, rfl, rfl, rfl⟩, rfl, by decide⟩
  · have hr : (checksWithoutCutover (P := Unit)).reserved e = false := by decide +kernel
    simp [acceptWith, checkLink, hr, C, g, e, Crypto.payloadHash, succSat]

end WeftGov.Chain
