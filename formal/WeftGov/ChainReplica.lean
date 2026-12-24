import WeftGov.ChainGuards

/-!
# WeftGov.ChainReplica — A4: the signed head in front of replication, and what it means

Models `ReplicaProof::verify_batch` (`crates/clawft-kernel/src/chain_replica.rs`),
`ChainManager::append_signed` (`chain.rs`) and the batch loop of
`MeshRuntime::handle_chain_sync_outcome` (`mesh_runtime.rs`).

A proof that verifies establishes, given `Unforgeable` (an explicit hypothesis, never an axiom):
the trusted signer signed this `(chain, sequence, hash)`, and every event of the batch recomputes and
links up to that head (`proof_establishes`), so the batch is fixed in its covered fields
(`proof_fixes_batch`). Once the events are applied, the receiver's whole history is the signer's
(`accepted_history_is_the_signers`).

It does NOT establish: who authored an event; that the events are true or allowed; that the head is
recent (`verifyBatch` has no clock, nonce or receiver argument, so an old proof verifies for ever);
that the batch fits this receiver's chain (only `accept` checks that); that the signer has no other
history (a signer may sign two heads at one sequence, and a receiver keeps the first); or the
sub-second time and idempotency key (`proof_ignores_uncovered_fields`).
-/

namespace WeftGov.Chain

variable {P S : Type} [Payload P]

/-- Result of resolving the signer and checking the signature. -/
inductive SigCheck where
  | ok | unknown | bad
  deriving DecidableEq, Repr

/-- `S` is the signer id with its signature. -/
structure ReplicaProof (S : Type) where
  chainId  : UInt32
  headSeq  : UInt64
  headHash : Hash
  sig      : S

/-- `REPLICA_DOMAIN`: "weftos-chain-replica-v1\0". -/
def replicaDomain : List UInt8 := utf8 "weftos-chain-replica-v1\x00"

/-- `head_message`: the bytes the signature covers. -/
def headMessage (cid : UInt32) (seq : UInt64) (h : Hash) : List UInt8 :=
  replicaDomain ++ (le 4 cid.toNat ++ (le 8 seq.toNat ++ h.toList))

/-- Two different heads never share a message. -/
theorem headMessage_inj {c c' : UInt32} {q q' : UInt64} {h h' : Hash}
    (he : headMessage c q h = headMessage c' q' h') : c = c' ∧ q = q' ∧ h = h' := by
  have h1 := le_append_inj (List.append_cancel_left he)
  have h2 := le_append_inj h1.2
  exact ⟨le32_inj h1.1, le64_inj h2.1, Vector.toList_inj.mp h2.2⟩

/-- Newest first: every event recomputes and links to the one below it. Unlike `Linked` it says
nothing about where the oldest one hangs. -/
def chained (C : Crypto P) : List (Event P) → Bool
  | [] => true
  | [e] => decide (e.Recomputes C)
  | e :: a :: rest =>
    decide (e.Recomputes C) && decide (e.prev = a.hash) &&
      decide (a.seq.toNat + 1 = e.seq.toNat) && chained C (a :: rest)

/-- `verify_batch`, events oldest first. `none` means verified. -/
def verifyBatch (C : Crypto P) (V : S → List UInt8 → SigCheck) (p : ReplicaProof S)
    (es : List (Event P)) : Option Refusal :=
  match es.reverse with
  | [] => some .headMismatch
  | h :: rest =>
    if h.seq ≠ p.headSeq ∨ h.hash ≠ p.headHash ∨ es.any (·.chainId != p.chainId) then
      some .headMismatch
    else if chained C (h :: rest) = false then some .notLinked
    else match V p.sig (headMessage p.chainId p.headSeq p.headHash) with
      | .ok => none
      | .unknown => some .unknownSigner
      | .bad => some .badSignature

/-- `append_signed`. -/
def acceptSigned (C : Crypto P) (V : S → List UInt8 → SigCheck) (s : State P) (p : ReplicaProof S)
    (e : Event P) : Except Refusal (State P) :=
  if e.reserved then .error .reserved else
  if !decide e.NulFree then .error .nulName else
  match verifyBatch C V p [e] with
  | some r => .error r
  | none => accept C s e

/-- How a batch ended: a refusal, or `applied` new events and the sequence of the reserved event it
stopped at, if any. -/
inductive BatchEnd where
  | refused (r : Refusal)
  | done (applied : Nat) (stopped : Option UInt64)
  deriving DecidableEq, Repr

/-- The loop of `handle_chain_sync_outcome` after the proof verified. -/
def applyLoop (C : Crypto P) (s : State P) (n : Nat) : List (Event P) → State P × BatchEnd
  | [] => (s, .done n none)
  | e :: es =>
    match accept C s e with
    | .ok s' => applyLoop C s' (n + 1) es
    | .error .present => applyLoop C s n es
    | .error .reserved => (s, .done n (some e.seq))
    | .error r => (s, .refused r)

/-- `handle_chain_sync_outcome`: an empty batch needs no proof. -/
def applyBatch (C : Crypto P) (V : S → List UInt8 → SigCheck) (s : State P) (p : ReplicaProof S)
    (es : List (Event P)) : State P × BatchEnd :=
  if es.isEmpty then (s, .done 0 none) else
  match verifyBatch C V p es with
  | some r => (s, .refused r)
  | none => applyLoop C s 0 es

/-! ## The proofs of `Chain.lean` carry over -/

/-- The signed door only narrows the unsigned one. -/
theorem acceptSigned_ok {C : Crypto P} {V : S → List UInt8 → SigCheck} {s s' : State P}
    {p : ReplicaProof S} {e : Event P} (h : acceptSigned C V s p e = .ok s') :
    verifyBatch C V p [e] = none ∧ accept C s e = .ok s' := by
  unfold acceptSigned at h
  split at h
  · cases h
  split at h
  · cases h
  split at h
  · cases h
  · exact ⟨by assumption, h⟩

theorem applyLoop_is_run (C : Crypto P) (s : State P) (n : Nat) (es : List (Event P)) :
    ∃ pre, pre <+: es ∧ (applyLoop C s n es).1 = run C s pre := by
  induction es generalizing s n with
  | nil => exact ⟨[], List.nil_prefix, rfl⟩
  | cons e es ih =>
    unfold applyLoop
    split
    · rename_i s' h
      obtain ⟨pre, hp, hr⟩ := ih s' (n + 1)
      exact ⟨e :: pre, List.cons_prefix_cons.mpr ⟨rfl, hp⟩, by simp [run, h, after, hr]⟩
    · rename_i h
      obtain ⟨pre, hp, hr⟩ := ih s n
      exact ⟨e :: pre, List.cons_prefix_cons.mpr ⟨rfl, hp⟩, by simp [run, h, after, hr]⟩
    · exact ⟨[], List.nil_prefix, rfl⟩
    · exact ⟨[], List.nil_prefix, rfl⟩

/-- **A batch does nothing the single-event rule would not**: it is a run over a prefix of it. So
`run_sound`, `run_appends` and `reserved_never_replicated` hold for batches. -/
theorem applyBatch_is_run (C : Crypto P) (V : S → List UInt8 → SigCheck) (s : State P)
    (p : ReplicaProof S) (es : List (Event P)) :
    ∃ pre, pre <+: es ∧ (applyBatch C V s p es).1 = run C s pre := by
  unfold applyBatch
  split
  · exact ⟨[], List.nil_prefix, rfl⟩
  split
  · exact ⟨[], List.nil_prefix, rfl⟩
  · exact applyLoop_is_run C s 0 es

theorem applyBatch_sound {C : Crypto P} {V : S → List UInt8 → SigCheck} {s : State P}
    (hs : Sound C s) (p : ReplicaProof S) (es : List (Event P)) :
    Sound C (applyBatch C V s p es).1 := by
  obtain ⟨pre, -, h⟩ := applyBatch_is_run C V s p es
  exact h ▸ run_sound hs pre

theorem applyBatch_no_reserved (C : Crypto P) (V : S → List UInt8 → SigCheck) (s : State P)
    (p : ReplicaProof S) (es : List (Event P)) :
    ∀ e ∈ (applyBatch C V s p es).1.log, e.reserved = true → e ∈ s.log := by
  obtain ⟨pre, -, h⟩ := applyBatch_is_run C V s p es
  exact h ▸ reserved_never_replicated s pre

/-- **An unverified batch changes nothing.** -/
theorem unverified_batch_changes_nothing {C : Crypto P} {V : S → List UInt8 → SigCheck}
    (s : State P) {p : ReplicaProof S} {es : List (Event P)} {r : Refusal}
    (h : verifyBatch C V p es = some r) : (applyBatch C V s p es).1 = s := by
  unfold applyBatch
  split
  · rfl
  · simp [h]

/-! ## What a proof establishes -/

/-- A signature that verifies was made by the trusted signer over exactly those bytes. An explicit
hypothesis: Ed25519 / ML-DSA-65 and key custody are outside the model. -/
def Unforgeable (V : S → List UInt8 → SigCheck) (Signed : List UInt8 → Prop) : Prop :=
  ∀ sig m, V sig m = .ok → Signed m

omit [Payload P] in
/-- **What a verified proof establishes**: the batch is not empty, ends at the signed head, names the
signed chain throughout, recomputes and links, and the signer signed that head. -/
theorem proof_establishes {C : Crypto P} {V : S → List UInt8 → SigCheck}
    {Signed : List UInt8 → Prop} {p : ReplicaProof S} {es : List (Event P)}
    (hV : Unforgeable V Signed) (h : verifyBatch C V p es = none) :
    ∃ head rest, es.reverse = head :: rest ∧ head.seq = p.headSeq ∧ head.hash = p.headHash ∧
      (∀ e ∈ es, e.chainId = p.chainId) ∧ chained C (head :: rest) = true ∧
      Signed (headMessage p.chainId p.headSeq p.headHash) := by
  unfold verifyBatch at h
  split at h
  · cases h
  rename_i hd rest hrev
  split at h
  · cases h
  rename_i hm
  split at h
  · cases h
  rename_i hc
  split at h
  · rename_i hok
    simp only [not_or, Decidable.not_not, Bool.not_eq_true, List.any_eq_false, bne_iff_ne] at hm
    exact ⟨hd, rest, hrev, hm.1, hm.2.1, hm.2.2, by simpa using hc, hV _ _ hok⟩
  · cases h
  · cases h

omit [Payload P] in
theorem chained_recomputes {C : Crypto P} {e : Event P} {l : List (Event P)}
    (h : chained C (e :: l) = true) : e.Recomputes C := by
  cases l <;> simp_all [chained]

omit [Payload P] in
/-- Two linked runs with one head hash agree as far back as the shorter one goes. -/
theorem chained_same_head {C : Crypto P} {a b : Event P} {as bs : List (Event P)}
    (ha : chained C (a :: as) = true) (hb : chained C (b :: bs) = true)
    (hcr : NoCollision C.H (preimages (a :: as)) (preimages (b :: bs))) (h : a.hash = b.hash)
    (hlen : as.length ≤ bs.length) : preimages (a :: as) <+: preimages (b :: bs) := by
  induction as generalizing a b bs with
  | nil =>
    have hp : a.preimage = b.preimage := hcr _ (by simp [preimages]) _ (by simp [preimages])
      (by rw [← (chained_recomputes ha).2, ← (chained_recomputes hb).2, h])
    simp [preimages, hp]
  | cons a' as ih =>
    have hp : a.preimage = b.preimage := hcr _ (by simp [preimages]) _ (by simp [preimages])
      (by rw [← (chained_recomputes ha).2, ← (chained_recomputes hb).2, h])
    cases bs with
    | nil => simp at hlen
    | cons b' bs =>
      simp only [chained, Bool.and_eq_true, decide_eq_true_eq] at ha hb
      have := ih ha.2 hb.2
        (fun x hx y hy => hcr x (List.mem_cons_of_mem _ hx) y (List.mem_cons_of_mem _ hy))
        (by rw [← ha.1.1.2, ← hb.1.1.2, (preimage_front hp).2.2.1]) (by simpa using hlen)
      simp only [preimages, List.map_cons] at this ⊢
      exact List.cons_prefix_cons.mpr ⟨hp, this⟩

omit [Payload P] in
/-- **A proof fixes its batch**: two batches of equal length that verify under one proof hashed the
same bytes at every position, unless `H` collides between them. -/
theorem proof_fixes_batch {C : Crypto P} {V : S → List UInt8 → SigCheck} {p : ReplicaProof S}
    {as bs : List (Event P)} (ha : verifyBatch C V p as = none) (hb : verifyBatch C V p bs = none)
    (hcr : NoCollision C.H (preimages as) (preimages bs)) (hlen : as.length = bs.length) :
    preimages as = preimages bs := by
  have trivially : Unforgeable V fun _ => True := fun _ _ _ => trivial
  obtain ⟨a, ra, hra, -, hha, -, hca, -⟩ := proof_establishes trivially ha
  obtain ⟨b, rb, hrb, -, hhb, -, hcb, -⟩ := proof_establishes trivially hb
  have la := congrArg List.length hra
  have lb := congrArg List.length hrb
  simp only [List.length_reverse, List.length_cons] at la lb
  have mem {l r : List (Event P)} {x : Event P} (h : l.reverse = x :: r) :
      ∀ y ∈ preimages (x :: r), y ∈ preimages l := by
    intro y hy; rw [← h] at hy; simpa [preimages] using hy
  have := chained_same_head hca hcb
    (fun x hx y hy => hcr x (mem hra x hx) y (mem hrb y hy)) (hha.trans hhb.symm) (by omega)
  have := this.eq_of_length (by simp [preimages]; omega)
  rw [← hra, ← hrb] at this
  simpa [preimages] using this

/-- **After an accepted event the receiver holds the signer's history.** Assume the trusted signer
only signs heads of a linked log of its own. Then our whole log, back to sequence 0, hashed the same
bytes as that log. -/
theorem accepted_history_is_the_signers {C : Crypto P} {V : S → List UInt8 → SigCheck}
    {Signed : List UInt8 → Prop} {s s' : State P} {p : ReplicaProof S} {e : Event P}
    (hs : Sound C s) (hV : Unforgeable V Signed)
    (honest : ∀ m, Signed m → ∃ cid a as, m = headMessage cid a.seq a.hash ∧
      Linked C cid (a :: as) ∧ NoCollision C.H (preimages s'.log) (preimages (a :: as)))
    (h : acceptSigned C V s p e = .ok s') :
    ∃ cid a as, Linked C cid (a :: as) ∧ p.headHash = a.hash ∧
      preimages s'.log = preimages (a :: as) := by
  obtain ⟨hv, hacc⟩ := acceptSigned_ok h
  obtain ⟨hd, rest, hrev, -, hh, -, -, hsig⟩ := proof_establishes hV hv
  obtain ⟨cid, a, as, hm, hl, hcr⟩ := honest _ hsig
  have hha := (headMessage_inj hm).2.2
  have he : e = hd := by simp at hrev; exact hrev.1
  have hs' := (sound_accept hs hacc).linked
  rw [(accepted_extends_tip hacc).1] at hs' hcr ⊢
  exact ⟨cid, a, as, hl, hha, equal_head_equal_preimages hs' hl hcr
    (show e.hash = a.hash by rw [he, hh, hha])⟩

omit [Payload P] in
/-- A run that links up to the head of the signer's log lies in that log: each of its events has the
hash of one the signer holds. -/
theorem chained_in_signed {C : Crypto P} {h a : Event P} {rest as : List (Event P)} {cid : UInt32}
    (hc : chained C (h :: rest) = true) (hl : Linked C cid (a :: as)) (hh : h.hash = a.hash)
    (hcr : NoCollision C.H (preimages (h :: rest)) (preimages (a :: as))) :
    ∀ x ∈ h :: rest, ∃ b bs, (b :: bs) <:+ (a :: as) ∧ x.hash = b.hash ∧ Linked C cid (b :: bs) := by
  induction rest generalizing h a as with
  | nil =>
    intro x hx
    obtain rfl := List.mem_singleton.mp hx
    exact ⟨a, as, List.suffix_refl _, hh, hl⟩
  | cons h' r ih =>
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact ⟨a, as, List.suffix_refl _, hh, hl⟩
    have hp : h.preimage = a.preimage := hcr _ (by simp [preimages]) _ (by simp [preimages])
      (by rw [← (chained_recomputes hc).2, ← hl.head.1.2, hh])
    simp only [chained, Bool.and_eq_true, decide_eq_true_eq] at hc
    obtain ⟨⟨⟨-, hprev⟩, hseq⟩, hc'⟩ := hc
    obtain ⟨hs, -, hpp, -⟩ := preimage_front hp
    cases as with
    | nil =>
      have : a.seq.toNat = 0 := by rw [hl.2.2.1]; rfl
      rw [hs] at hseq
      omega
    | cons a' as =>
      have hh' : h'.hash = a'.hash := by rw [← hprev, hpp, hl.2.2.2.1]
      obtain ⟨b, bs, hsuf, hx', hlb⟩ := ih hc' hl.tail hh'
        (fun u hu v hv => hcr u (List.mem_cons_of_mem _ hu) v (List.mem_cons_of_mem _ hv)) x hx
      exact ⟨b, bs, hsuf.trans (List.suffix_cons _ _), hx', hlb⟩

/-- **A batch that changes anything leaves the receiver on the signer's history.** However it ended
(finished, stopped at a reserved event, or refused part way), the receiver's whole log hashed the same
bytes as the signer's log up to some point. -/
theorem applyBatch_history_is_the_signers_prefix {C : Crypto P} {V : S → List UInt8 → SigCheck}
    {Signed : List UInt8 → Prop} {s : State P} {p : ReplicaProof S} {es : List (Event P)}
    (hs : Sound C s) (hV : Unforgeable V Signed)
    (honest : ∀ m, Signed m → ∃ cid a as, m = headMessage cid a.seq a.hash ∧ Linked C cid (a :: as) ∧
      NoCollision C.H (preimages es ++ preimages (applyBatch C V s p es).1.log) (preimages (a :: as)))
    (h : verifyBatch C V p es = none) (hne : (applyBatch C V s p es).1.log ≠ s.log) :
    ∃ cid a as, Linked C cid (a :: as) ∧ p.headHash = a.hash ∧
      preimages (applyBatch C V s p es).1.log <:+ preimages (a :: as) := by
  obtain ⟨hd, rest, hrev, -, hh, -, hc, hsig⟩ := proof_establishes hV h
  obtain ⟨cid, a, as, hm, hl, hcr⟩ := honest _ hsig
  have hha := (headMessage_inj hm).2.2
  obtain ⟨pre, hpre, hrun⟩ := applyBatch_is_run C V s p es
  obtain ⟨-, new, hlog, hsub⟩ := run_appends (C := C) s pre
  have hfinal := (run_sound hs pre).linked
  rw [hrun, hlog] at hne hcr ⊢
  rw [hlog] at hfinal
  cases new with
  | nil => exact absurd rfl hne
  | cons t new =>
    obtain ⟨y, hy, rfl⟩ : ∃ y ∈ pre, y.stored = t := by
      simpa using hsub.subset (List.mem_reverse.mpr List.mem_cons_self)
    have hyes : y ∈ hd :: rest := by rw [← hrev]; simpa using hpre.subset hy
    have hes : ∀ u ∈ preimages (hd :: rest), u ∈ preimages es := by
      intro u hu; rw [← hrev] at hu; simpa [preimages] using hu
    obtain ⟨b, bs, hsuf, hx, hlb⟩ := chained_in_signed hc hl (hh.trans hha)
      (fun u hu v hv => hcr u (List.mem_append_left _ (hes u hu)) v hv) y hyes
    have hsub' : preimages (b :: bs) <:+ preimages (a :: as) := hsuf.map Event.preimage
    have heq := equal_head_equal_preimages (a := y.stored) (as := new ++ s.log) hfinal hlb
      (fun u hu v hv => hcr u (List.mem_append_right _ hu) v (hsub'.subset hv)) hx
    exact ⟨cid, a, as, hl, hha, heq ▸ hsub'⟩

/-! ## What a proof does not establish -/

omit [Payload P] in
/-- **Findings C1 and C2**: a proof verifies as well for an event whose sub-second time and
idempotency key were replaced on the way. -/
theorem proof_ignores_uncovered_fields {C : Crypto P} {V : S → List UInt8 → SigCheck}
    {p : ReplicaProof S} {e : Event P} (n : Nat) (k : Option Hash)
    (h : verifyBatch C V p [e] = none) :
    verifyBatch C V p [{ e with subsec := n, idem := k }] = none := h

/-! ## Mutants: the theorems notice a missing check -/

/-- `accept` without the `prev_hash` comparison. -/
def acceptNoLink (C : Crypto P) (s : State P) (e : Event P) : Except Refusal (State P) :=
  accept C { s with lastHash := e.prev } e

/-- **Without the `prev_hash` check the log does not stay linked**, so `sound_accept` is false of it. -/
theorem no_link_check_is_unsound : ∃ (C : Crypto Unit) (s s' : State Unit) (e : Event Unit),
    Sound C s ∧ acceptNoLink C s e = .ok s' ∧ ¬ Sound C s' := by
  let one : Hash := Vector.replicate 32 1
  let C : Crypto Unit := ⟨fun _ => one, fun _ => []⟩
  let g : Event Unit := ⟨0, 7, 0, 0, zeroHash, one, zeroHash, "chain", "genesis", none, none, none⟩
  let e : Event Unit := { g with seq := 1, kind := "x" }
  refine ⟨C, ⟨7, [g], one, 1⟩, ⟨7, [e, g], one, 2⟩, e, ?_, ?_, ?_⟩
  · exact ⟨⟨⟨rfl, rfl⟩, rfl, rfl, rfl⟩, rfl, by decide⟩
  · have hr : e.reserved = false := by decide +kernel
    have hz : e.NulFree := by decide +kernel
    simp [acceptNoLink, accept, acceptWith, checks, checkLink, hr, hz, C, g, e, Crypto.payloadHash,
      succSat]
    rfl
  · intro h
    have : zeroHash = one := h.linked.2.2.2.1
    exact absurd this (by decide +kernel)

/-- **Comparing names without trimming would let a padded one in.** The kernel trims. -/
theorem no_trim_misses_a_padded_source :
    isReserved reservedSources "\u00a0auth.token\n" = true ∧
      reservedSources.contains "\u00a0auth.token\n" = false := by
  decide +kernel

end WeftGov.Chain
