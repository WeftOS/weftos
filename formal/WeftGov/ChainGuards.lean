import WeftGov.Chain

/-!
# What the checks of `append_replica_verified` protect

Each theorem comes with the rule as it was before the fix, and the run it admitted.
-/

namespace WeftGov.Chain

variable {P : Type} [Payload P]

/-! ### Theorem 4: reserved names -/

/-- **A reserved source or kind is refused** before anything else is looked at. -/
theorem reserved_refused {C : Crypto P} (s : State P) {e : Event P} (h : e.reserved = true) :
    accept C s e = .error .reserved := by
  simp [accept, acceptWith, checks, h]

/-- **No reserved event enters by replication**: one in the log was there before. -/
theorem reserved_never_replicated {C : Crypto P} (s : State P) (es : List (Event P)) :
    ∀ e ∈ (run C s es).log, e.reserved = true → e ∈ s.log := by
  induction es generalizing s with
  | nil => exact fun e he _ => he
  | cons x es ih =>
    intro e he hr
    have he' := ih (after s (accept C s x)) e he hr
    cases h : accept C s x with
    | error r => simpa [h, after] using he'
    | ok s' =>
      simp only [h, after, (accepted_extends_tip h).1, List.mem_cons] at he'
      rcases he' with rfl | he'
      · have hx : x.stored.reserved = false := (accept_ok h).1
        rw [hx] at hr
        cases hr
      · exact he'

/-! ### The ADR-129 cutover marker (C4) -/

/-- `chain_pq::is_cutover_event`, what `cutover_in_events` folds. -/
def Event.isCutover (e : Event P) : Bool := e.source == "chain" && e.kind == "pq.cutover"

/-- `encode_rvf`: a node without an ML-DSA-65 key may not save a chain that holds the marker. -/
def canSave (hasPqKey : Bool) (log : List (Event P)) : Bool := hasPqKey || !log.any Event.isCutover

theorem isCutover_reserved {e : Event P} (h : e.isCutover = true) : e.reserved = true := by
  simp only [Event.isCutover, Bool.and_eq_true, beq_iff_eq] at h
  have : isReserved reservedKinds "pq.cutover" = true := by decide +kernel
  simp [Event.reserved, Event.listed, h.2, this]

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
def checksWithoutCutover : Checks P where
  reserved e := isReserved reservedSources e.source ||
    isReserved ["governance.overlay.applied", "workload.journal"] e.kind || e.localOnly
  nulName := checks.nulName
  stored := checks.stored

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
    have hn : (checksWithoutCutover (P := Unit)).nulName e = false := by decide +kernel
    simp [acceptWith, checkLink, hr, hn, C, g, e, Crypto.payloadHash, succSat]
    rfl

/-! ### NUL in a name (C3) -/

/-- Replication never stores a name with a NUL, so a history that starts without one stays so. -/
theorem run_nulFree {C : Crypto P} (s : State P) (es : List (Event P))
    (h : ∀ e ∈ s.log, e.NulFree) : ∀ e ∈ (run C s es).log, e.NulFree := by
  induction es generalizing s with
  | nil => exact h
  | cons x es ih =>
    refine ih (after s (accept C s x)) ?_
    cases hx : accept C s x with
    | error r => simpa [after] using h
    | ok s' =>
      simp only [after, (accepted_extends_tip hx).1, List.mem_cons]
      rintro e (rfl | he)
      · exact accept_nulFree hx
      · exact h e he

theorem utf8EncodeChar_ne_zero {c : Char} (h : c ≠ '\x00') : (0 : UInt8) ∉ String.utf8EncodeChar c := by
  have hv : c.val.toNat ≠ 0 := fun hz => h (Char.ext (UInt32.toNat_inj.mp hz))
  intro hm
  unfold String.utf8EncodeChar at hm
  dsimp only at hm
  repeat' split at hm
  all_goals
    simp only [List.mem_cons, List.not_mem_nil, or_false, ← UInt8.toNat_inj, UInt8.toNat_zero,
      UInt8.toNat_ofNat'] at hm
    omega

theorem scrub_nulFree (s : String) : (0 : UInt8) ∉ utf8 (scrub s) := by
  simp only [utf8, scrub, String.toByteArray_ofList, List.utf8Encode, List.data_toByteArray,
    List.toList_toArray, List.mem_flatMap, List.mem_map, not_exists, not_and]
  rintro c ⟨d, -, rfl⟩
  apply utf8EncodeChar_ne_zero
  split
  · decide
  · assumption

omit [Payload P] in
/-- What a local append stores has no NUL, whatever it was given. -/
theorem localAppend_nulFree (C : Crypto P) (s : State P) (e : Event P) :
    ∀ x ∈ (localAppend C s e).log, x ∈ s.log ∨ x.NulFree := by
  intro x hx
  simp only [localAppend, State.push, List.mem_cons] at hx
  rcases hx with rfl | hx
  · exact .inr ⟨scrub_nulFree _, scrub_nulFree _⟩
  · exact .inl hx

/-- The rule before C3 was fixed. -/
def checksWithoutNul : Checks P where
  reserved := Event.reserved
  nulName _ := false
  stored := checks.stored

omit [Payload P] in
/-- The first event of an empty chain 7 passes every linkage check. -/
theorem checkLink_first (C : Crypto P) (e : Event P) (hs : e.seq = 0) (hc : e.chainId = 7)
    (hp : e.prev = zeroHash) (hpl : e.payload = none) (hph : e.payloadHash = zeroHash)
    (hh : e.hash = C.H e.preimage) : checkLink C ⟨7, [], zeroHash, 0⟩ e = none := by
  simp [checkLink, hs, hc, hp, hpl, hph, ← hh, Crypto.payloadHash]

/-- **Without the check one hash, so one signature, covers two events**: a node that was sent `a` and
a node that was sent `b` report the same head and hold different sources and kinds. -/
theorem nul_splits_one_head (C : Crypto Unit) :
    ∃ (s sa sb : State Unit) (a b : Event Unit),
      Sound C s ∧ acceptWith checksWithoutNul C s a = .ok sa ∧
        acceptWith checksWithoutNul C s b = .ok sb ∧ sa.lastHash = sb.lastHash ∧ a.source ≠ b.source := by
  let a0 : Event Unit := ⟨0, 7, 0, 0, zeroHash, zeroHash, zeroHash, "a", "b\x00c", none, none, none⟩
  let a : Event Unit := { a0 with hash := C.H a0.preimage }
  let b : Event Unit := { a with source := "a\x00b", kind := "c" }
  have hab : a.preimage = b.preimage := (nul_moves_the_boundary a).1
  have ha : a.hash = C.H a.preimage := rfl
  have hb : b.hash = C.H b.preimage := by rw [← hab]; rfl
  have hra : (checksWithoutNul (P := Unit)).reserved a = false := by
    show a0.reserved = false
    decide +kernel
  have hrb : (checksWithoutNul (P := Unit)).reserved b = false := by
    show Event.reserved ({ a0 with source := "a\x00b", kind := "c" } : Event Unit) = false
    decide +kernel
  refine ⟨⟨7, [], zeroHash, 0⟩, ⟨7, [a], a.hash, 1⟩, ⟨7, [b], b.hash, 1⟩, a, b,
    ⟨trivial, rfl, rfl⟩, ?_, ?_, ?_, ?_⟩
  · unfold acceptWith
    rw [ite_eq_right (by simp [hra]), ite_eq_right (by simp [checksWithoutNul]),
      checkLink_first C a rfl rfl rfl rfl rfl ha]
    rfl
  · unfold acceptWith
    rw [ite_eq_right (by simp [hrb]), ite_eq_right (by simp [checksWithoutNul]),
      checkLink_first C b rfl rfl rfl rfl rfl hb]
    rfl
  · show a.hash = b.hash
    rfl
  · show "a" ≠ "a\x00b"
    decide +kernel

/-! ### What a node folds from its own chain -/

/-- **Nothing a node folds enters by replication**: a local-only event in the log was there before. -/
theorem local_only_never_replicated {C : Crypto P} (s : State P) (es : List (Event P)) :
    ∀ e ∈ (run C s es).log, e.localOnly = true → e ∈ s.log :=
  fun e he h => reserved_never_replicated s es e he (by simp [Event.reserved, h])

/-- The reserved names alone, before those folds were covered. -/
def checksListedOnly : Checks P where
  reserved := Event.listed
  nulName := checks.nulName
  stored := checks.stored

/-- **The two lists were not enough**: one replicated event put a client-store grant in the log. -/
theorem listed_names_admit_a_store_grant : ∃ (C : Crypto Unit) (s s' : State Unit) (e : Event Unit),
    Sound C s ∧ e.localOnly = true ∧ acceptWith checksListedOnly C s e = .ok s' := by
  let e0 : Event Unit :=
    ⟨0, 7, 0, 0, zeroHash, zeroHash, zeroHash, "store.client", "store.client.gate.grant", none, none, none⟩
  let one : Hash := Vector.replicate 32 1
  let C : Crypto Unit := ⟨fun _ => one, fun _ => []⟩
  let e : Event Unit := { e0 with hash := one }
  have hl : e.localOnly = true := by
    show e0.localOnly = true
    decide +kernel
  have hr : (checksListedOnly (P := Unit)).reserved e = false := by
    show e0.listed = false
    decide +kernel
  have hz : (checksListedOnly (P := Unit)).nulName e = false := by
    have : e.NulFree := by
      show e0.NulFree
      decide +kernel
    simp [checksListedOnly, checks, this]
  refine ⟨C, ⟨7, [], zeroHash, 0⟩, ⟨7, [e], one, 1⟩, e, ⟨trivial, rfl, rfl⟩, hl, ?_⟩
  unfold acceptWith
  rw [ite_eq_right (by simp [hr]), ite_eq_right (by simp [hz]),
    checkLink_first C e rfl rfl rfl rfl rfl rfl]
  rfl

/-! ### The idempotency key (C2) -/

/-- `IDEMPOTENCY_LOOKBACK`. -/
def idempotencyLookback : Nat := 1000

/-- `append_idempotent` with a key: if a recent event holds it, nothing is appended. -/
def appendIdempotent (C : Crypto P) (s : State P) (e : Event P) (k : Hash) : State P :=
  if (s.log.take idempotencyLookback).any (·.idem == some k) then s
  else localAppend C s { e with idem := some k }

/-- Nothing replicated carries a key. -/
theorem replicated_events_have_no_key {C : Crypto P} (s : State P) (es : List (Event P)) :
    ∀ x ∈ (run C s es).log, x ∈ s.log ∨ x.idem = none := by
  intro x hx
  obtain ⟨-, new, hl, hsub⟩ := run_appends (C := C) s es
  rw [hl, List.mem_append] at hx
  rcases hx with hx | hx
  · obtain ⟨y, -, rfl⟩ := List.mem_map.mp (hsub.subset (List.mem_reverse.mpr hx))
    exact .inr rfl
  · exact .inl hx

/-- **No replicated event can swallow a local append**: a key the node had not used itself is still
unused after any run of them. -/
theorem replication_cannot_swallow_an_append {C : Crypto P} (s : State P) (es : List (Event P))
    (e : Event P) (k : Hash) (h : ∀ x ∈ s.log, x.idem ≠ some k) :
    appendIdempotent C (run C s es) e k = localAppend C (run C s es) { e with idem := some k } := by
  unfold appendIdempotent
  rw [ite_eq_right]
  simp only [List.any_eq_true, beq_iff_eq, not_exists, not_and]
  intro x hx
  rcases replicated_events_have_no_key s es x (List.mem_of_mem_take hx) with hs | hn
  · exact h x hs
  · simp [hn]

/-- The rule before C2 was fixed: the event was stored as the peer sent it. -/
def checksKeepingKey : Checks P where
  reserved := Event.reserved
  nulName := checks.nulName
  stored := id

/-- **A peer could make the node drop its own append**: it planted a key on an event, which the hash
and so the signature do not cover. -/
theorem planted_key_swallows_an_append (C : Crypto Unit) :
    ∃ (s s' : State Unit) (e x : Event Unit) (k : Hash),
      Sound C s ∧ (∀ y ∈ s.log, y.idem ≠ some k) ∧ acceptWith checksKeepingKey C s e = .ok s' ∧
        appendIdempotent C s' x k = s' := by
  let k : Hash := Vector.replicate 32 5
  let e0 : Event Unit := ⟨0, 7, 0, 0, zeroHash, zeroHash, zeroHash, "mesh", "peer.join", none, none, none⟩
  let e : Event Unit := { e0 with hash := C.H e0.preimage, idem := some k }
  have hr : (checksKeepingKey (P := Unit)).reserved e = false := by
    show e0.reserved = false
    decide +kernel
  have hz0 : e0.NulFree := by decide +kernel
  have hz : (checksKeepingKey (P := Unit)).nulName e = false := by
    have : e.NulFree := hz0
    simp [checksKeepingKey, checks, this]
  refine ⟨⟨7, [], zeroHash, 0⟩, ⟨7, [e], e.hash, 1⟩, e, e0, k, ⟨trivial, rfl, rfl⟩,
    by simp, ?_, ?_⟩
  · unfold acceptWith
    rw [ite_eq_right (by simp [hr]), ite_eq_right (by simp [hz]),
      checkLink_first C e rfl rfl rfl rfl rfl rfl]
    rfl
  · simp [appendIdempotent, idempotencyLookback, e]

/-! ### A `null` payload (C6) -/

/-- How a stored or replicated event was read before C6. It is now read as it was written, so the
rule above takes events unchanged. -/
def readNullAsNone (C : Crypto P) (e : Event P) : Event P := { e with payload := C.dropNull e.payload }

omit [Payload P] in
/-- **The old reading was unsound**: an event that recomputes with a `null` payload stops doing so,
unless `H` sends `null` to zero. -/
theorem null_read_as_none_breaks_recompute {C : Crypto P} {e : Event P} {p : P}
    (h : e.Recomputes C) (hp : e.payload = some p) (hn : C.canon p = utf8 "null")
    (hz : C.H (utf8 "null") ≠ zeroHash) : ¬ (readNullAsNone C e).Recomputes C := by
  intro h'
  have h1 : e.payloadHash = zeroHash := by
    simpa [readNullAsNone, Crypto.dropNull, hp, hn, Option.filter_some, Crypto.payloadHash] using h'.1
  have h2 : e.payloadHash = C.H (utf8 "null") := by simpa [hp, hn, Crypto.payloadHash] using h.1
  exact hz (h2.symm.trans h1)

/-- **So an honest event was refused**: the rule takes it as written, and refuses what the old
reading handed it. -/
theorem old_null_read_refuses_an_honest_event : ∃ (C : Crypto Unit) (s s' : State Unit) (e : Event Unit),
    Sound C s ∧ accept C s e = .ok s' ∧ accept C s (readNullAsNone C e) = .error .payloadHash := by
  let one : Hash := Vector.replicate 32 1
  let C : Crypto Unit := ⟨fun _ => one, fun _ => utf8 "null"⟩
  let e : Event Unit := ⟨0, 7, 0, 0, zeroHash, one, one, "mesh", "peer.join", some (), none, none⟩
  have hr : Event.reserved e = false := by decide +kernel
  have hz : e.NulFree := by decide +kernel
  have hr' : Event.reserved (readNullAsNone C e) = false := hr
  have hz' : (readNullAsNone C e).NulFree := hz
  have hread : readNullAsNone C e = { e with payload := none } := by
    have : C.dropNull e.payload = none := by decide +kernel
    simp only [readNullAsNone, this]
  have hne : one ≠ zeroHash := by decide +kernel
  refine ⟨C, ⟨7, [], zeroHash, 0⟩, ⟨7, [e], one, 1⟩, e, ⟨trivial, rfl, rfl⟩, ?_, ?_⟩
  · have hl : checkLink C ⟨7, [], zeroHash, 0⟩ e = none := by
      simp [checkLink, e, C, Crypto.payloadHash]
    unfold accept acceptWith
    rw [ite_eq_right (by simp [checks, hr]), ite_eq_right (by simp [checks, hz]), hl]
    rfl
  · have hl : checkLink C ⟨7, [], zeroHash, 0⟩ { e with payload := none } = some .payloadHash := by
      simp [checkLink, e, Crypto.payloadHash, hne]
    have hr' : Event.reserved ({ e with payload := none } : Event Unit) = false := hr
    have hz' : Event.NulFree ({ e with payload := none } : Event Unit) := hz
    rw [hread]
    unfold accept acceptWith
    rw [ite_eq_right (by simp [checks, hr']), ite_eq_right (by simp [checks, hz']), hl]

omit [Payload P] in
/-- **What a local append stores reads the same either way**, so a node still on the old reading can
take it. -/
theorem localAppend_old_read (C : Crypto P) (s : State P) (e : Event P) :
    ∀ x ∈ (localAppend C s e).log, x ∈ s.log ∨ readNullAsNone C x = x := by
  intro x hx
  simp only [localAppend, State.push, List.mem_cons] at hx
  rcases hx with rfl | hx
  · have : C.dropNull (C.dropNull e.payload) = C.dropNull e.payload := by
      simp [Crypto.dropNull, Option.filter_filter]
    exact .inr (by simp only [readNullAsNone, this])
  · exact .inl hx

end WeftGov.Chain
