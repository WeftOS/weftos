import WeftGov.ChainEvent

/-!
# WeftGov.Chain — A4: which replicated events a node accepts

Models `ChainManager::append_replica_verified` (`crates/clawft-kernel/src/chain.rs`): the same checks
in the same order, on the same state fields (`last_hash` and the next sequence are stored, not
derived, as in `LocalChain`). `WeftGov/ChainReplica.lean` adds the signed proof in front of it.

The log is kept newest first; the Rust `Vec` is newest last.
-/

namespace WeftGov.Chain

variable {P : Type}

/-! ## Reserved names -/

/-- `RESERVED_SOURCES`. -/
def reservedSources : List String := ["user.projects", "project.anchor", "auth.token"]

/-- `RESERVED_KINDS`. -/
def reservedKinds : List String := ["governance.overlay.applied", "workload.journal", "pq.cutover"]

/-- Unicode `White_Space`, which Rust `str::trim` strips. -/
def isSpace (c : Char) : Bool :=
  let n := c.toNat
  (9 ≤ n && n ≤ 13) || n == 0x20 || n == 0x85 || n == 0xA0 || n == 0x1680 ||
    (0x2000 ≤ n && n ≤ 0x200A) || n == 0x2028 || n == 0x2029 || n == 0x202F || n == 0x205F ||
    n == 0x3000

def trim (s : List Char) : List Char := ((s.dropWhile isSpace).reverse.dropWhile isSpace).reverse

def isReserved (names : List String) (s : String) : Bool :=
  names.any fun r => r.toList == trim s.toList

def Event.reserved (e : Event P) : Bool :=
  isReserved reservedSources e.source || isReserved reservedKinds e.kind

/-! ## The local chain and the acceptance rule -/

structure State (P : Type) where
  chainId  : UInt32
  /-- Newest first. -/
  log      : List (Event P)
  lastHash : Hash
  /-- The next expected sequence. -/
  next     : UInt64

/-- `u64::saturating_add(1)`. -/
def succSat (n : UInt64) : UInt64 := if n = 0xFFFFFFFFFFFFFFFF then n else n + 1

inductive Refusal where
  | reserved | present | fork | chainId | gap | prevHash | payloadHash | eventHash
  | headMismatch | notLinked | unknownSigner | badSignature | nulName
  deriving DecidableEq, Repr

/-- What a replicated event is stored as: the idempotency key is unsigned, so it is dropped. -/
def Event.stored (e : Event P) : Event P := { e with idem := none }

/-- The checks of the rule that a mutant can change, and what it stores. -/
structure Checks (P : Type) where
  reserved : Event P → Bool
  nulName : Event P → Bool
  stored : Event P → Event P

/-- What the kernel does. -/
def checks : Checks P := ⟨Event.reserved, fun e => !decide e.NulFree, Event.stored⟩

/-- Position, linkage and both hashes. `find?` runs oldest first, as the Rust iterator does. -/
def checkLink (C : Crypto P) (s : State P) (e : Event P) : Option Refusal :=
  match s.log.reverse.find? (·.seq == e.seq) with
  | some a => some (if a.hash = e.hash then .present else .fork)
  | none =>
    if e.chainId ≠ s.chainId then some .chainId else
    if e.seq < s.next then some .fork else
    if s.next < e.seq then some .gap else
    if e.prev ≠ s.lastHash then some .prevHash else
    if e.payloadHash ≠ C.payloadHash e.payload then some .payloadHash else
    if e.hash ≠ C.H e.preimage then some .eventHash else none

def acceptWith (k : Checks P) (C : Crypto P) (s : State P) (e : Event P) : Except Refusal (State P) :=
  if k.reserved e then .error .reserved else
  if k.nulName e then .error .nulName else
  match checkLink C s e with
  | some r => .error r
  | none => .ok { s with log := k.stored e :: s.log, lastHash := e.hash, next := succSat e.seq }

/-- `append_replica_verified`. -/
def accept (C : Crypto P) (s : State P) (e : Event P) : Except Refusal (State P) :=
  acceptWith checks C s e

/-- The state after an attempt: a refusal changes nothing. -/
def after (s : State P) (r : Except Refusal (State P)) : State P :=
  match r with
  | .ok s' => s'
  | .error _ => s

/-- Any sequence of attempts, accepted or not. -/
def run (C : Crypto P) (s : State P) (es : List (Event P)) : State P :=
  es.foldl (fun s e => after s (accept C s e)) s

/-! ## What a sound log is -/

/-- Newest first: every event recomputes, names this chain, and links to the one below it with the
next sequence; the oldest is sequence 0 with a zero `prev_hash`. -/
def Linked (C : Crypto P) (cid : UInt32) : List (Event P) → Prop
  | [] => True
  | [g] => g.Recomputes C ∧ g.chainId = cid ∧ g.seq = 0 ∧ g.prev = zeroHash
  | e :: a :: rest =>
    e.Recomputes C ∧ e.chainId = cid ∧ e.seq.toNat = a.seq.toNat + 1 ∧ e.prev = a.hash ∧
      Linked C cid (a :: rest)

/-- A sound chain: a linked log and stored tip fields that describe it. -/
structure Sound (C : Crypto P) (s : State P) : Prop where
  linked : Linked C s.chainId s.log
  tip    : s.lastHash = (s.log.head?.map (·.hash)).getD zeroHash
  next   : s.next = (s.log.head?.map (succSat ·.seq)).getD 0

theorem Linked.tail {C : Crypto P} {cid : UInt32} {e : Event P} {l : List (Event P)}
    (h : Linked C cid (e :: l)) : Linked C cid l := by
  cases l with
  | nil => trivial
  | cons a r => exact h.2.2.2.2

theorem Linked.head {C : Crypto P} {cid : UInt32} {e : Event P} {l : List (Event P)}
    (h : Linked C cid (e :: l)) : e.Recomputes C ∧ e.chainId = cid := by
  cases l with
  | nil => exact ⟨h.1, h.2.1⟩
  | cons a r => exact ⟨h.1, h.2.1⟩

theorem Linked.mem {C : Crypto P} {cid : UInt32} {l : List (Event P)} (h : Linked C cid l) :
    ∀ e ∈ l, e.Recomputes C ∧ e.chainId = cid := by
  induction l with
  | nil => simp
  | cons a l ih =>
    intro e he
    rcases List.mem_cons.mp he with rfl | he
    · exact h.head
    · exact ih h.tail e he

/-- The tip's sequence is the number of events below it, so nothing is missing or repeated. -/
theorem Linked.seq_eq {C : Crypto P} {cid : UInt32} {e : Event P} {l : List (Event P)}
    (h : Linked C cid (e :: l)) : e.seq.toNat = l.length := by
  induction l generalizing e with
  | nil => simp [h.2.2.1]
  | cons a l ih => rw [h.2.2.1, ih h.2.2.2.2]; simp

theorem Linked.seq_lt {C : Crypto P} {cid : UInt32} {l : List (Event P)} (h : Linked C cid l) :
    ∀ e ∈ l, e.seq.toNat < l.length := by
  induction l with
  | nil => simp
  | cons a l ih =>
    intro e he
    rcases List.mem_cons.mp he with rfl | he
    · simp [h.seq_eq]
    · have := ih h.tail e he
      simp; omega

/-- Sequences in a linked log are unique. -/
theorem Linked.seq_unique {C : Crypto P} {cid : UInt32} {l : List (Event P)} (h : Linked C cid l) :
    ∀ a ∈ l, ∀ b ∈ l, a.seq = b.seq → a = b := by
  induction l with
  | nil => simp
  | cons x l ih =>
    have hx := h.seq_eq
    have hlt := h.tail.seq_lt
    intro a ha b hb hab
    rcases List.mem_cons.mp ha with ha' | ha' <;> rcases List.mem_cons.mp hb with hb' | hb'
    · rw [ha', hb']
    · have := hlt b hb'; rw [← hab, ha'] at this; omega
    · have := hlt a ha'; rw [hab, hb'] at this; omega
    · exact ih h.tail a ha' b hb' hab

/-! ## Theorem 1: an accepted event extends the tip -/

theorem checkLink_none {C : Crypto P} {s : State P} {e : Event P} (h : checkLink C s e = none) :
    (∀ a ∈ s.log, a.seq ≠ e.seq) ∧ e.chainId = s.chainId ∧ e.seq = s.next ∧ e.prev = s.lastHash ∧
      e.Recomputes C := by
  unfold checkLink at h
  split at h
  · cases h
  rename_i hf
  split at h
  · cases h
  rename_i hc
  split at h
  · cases h
  rename_i h1
  split at h
  · cases h
  rename_i h2
  split at h
  · cases h
  rename_i hp
  split at h
  · cases h
  rename_i hph
  split at h
  · cases h
  rename_i hh
  refine ⟨?_, by simpa using hc, ?_, by simpa using hp, ⟨by simpa using hph, by simpa using hh⟩⟩
  · intro a ha
    have := List.find?_eq_none.mp hf a (by simpa using ha)
    simpa using this
  · rw [UInt64.lt_iff_toNat_lt] at h1 h2
    exact UInt64.toNat_inj.mp (by omega)

theorem accept_ok {C : Crypto P} {s s' : State P} {e : Event P} (h : accept C s e = .ok s') :
    e.reserved = false ∧ (∀ a ∈ s.log, a.seq ≠ e.seq) ∧ e.chainId = s.chainId ∧ e.seq = s.next ∧
      e.prev = s.lastHash ∧ e.Recomputes C ∧
      s' = { s with log := e.stored :: s.log, lastHash := e.hash, next := succSat e.seq } := by
  unfold accept acceptWith at h
  split at h
  · cases h
  rename_i hr
  split at h
  · cases h
  split at h
  · cases h
  rename_i hl
  obtain ⟨hnew, hc, hs, hp, hrc⟩ := checkLink_none hl
  exact ⟨by simpa [checks] using hr, hnew, hc, hs, hp, hrc, by injection h with h; exact h.symm⟩

theorem accept_nulFree {C : Crypto P} {s s' : State P} {e : Event P} (h : accept C s e = .ok s') :
    e.NulFree := by
  unfold accept acceptWith at h
  split at h
  · cases h
  split at h
  · cases h
  rename_i hn
  simpa [checks] using hn

/-- **An accepted event extends the tip**: the next sequence, this chain's id, the tip's hash as
`prev_hash`, both hashes recomputing. It is appended without its key and nothing else moves. -/
theorem accepted_extends_tip {C : Crypto P} {s s' : State P} {e : Event P}
    (h : accept C s e = .ok s') :
    s'.log = e.stored :: s.log ∧ s'.chainId = s.chainId ∧ s'.lastHash = e.hash ∧
      e.seq = s.next ∧ e.chainId = s.chainId ∧ e.prev = s.lastHash ∧ e.Recomputes C := by
  obtain ⟨-, -, hc, hs, hp, hr, rfl⟩ := accept_ok h
  exact ⟨rfl, rfl, rfl, hs, hc, hp, hr⟩

/-! ## Theorem 2: the log stays linked -/

/-- The step replication and local appends share. -/
def State.push (s : State P) (e : Event P) : State P :=
  { s with log := e :: s.log, lastHash := e.hash, next := succSat e.seq }

theorem sound_push {C : Crypto P} {s : State P} {e : Event P} (hs : Sound C s)
    (hnew : ∀ a ∈ s.log, a.seq ≠ e.seq) (hc : e.chainId = s.chainId) (hseq : e.seq = s.next)
    (hp : e.prev = s.lastHash) (hr : e.Recomputes C) : Sound C (s.push e) := by
  have ht := hs.tip
  have hn := hs.next
  have hl := hs.linked
  refine ⟨?_, by simp [State.push], by simp [State.push]⟩
  show Linked C s.chainId (e :: s.log)
  cases hlog : s.log with
  | nil =>
    simp only [hlog] at ht hn
    exact ⟨hr, hc, by simpa [hn] using hseq, by simpa [ht] using hp⟩
  | cons a rest =>
    simp only [hlog, List.head?_cons, Option.map_some, Option.getD_some] at ht hn
    rw [hlog] at hl
    refine ⟨hr, hc, ?_, by rw [hp, ht], hl⟩
    have hne : a.seq ≠ e.seq := hnew a (by simp [hlog])
    rw [hseq, hn] at hne ⊢
    unfold succSat at hne ⊢
    split
    · rename_i hmax; simp [hmax] at hne
    · rename_i hmax
      have : a.seq.toNat ≠ 0xFFFFFFFFFFFFFFFF := fun hx => hmax (UInt64.toNat_inj.mp (by simpa using hx))
      have hlt := a.seq.toNat_lt
      rw [UInt64.toNat_add]
      simp
      omega

theorem sound_accept {C : Crypto P} {s s' : State P} {e : Event P} (hs : Sound C s)
    (h : accept C s e = .ok s') : Sound C s' := by
  obtain ⟨-, hnew, hc, hseq, hp, hr, rfl⟩ := accept_ok h
  exact sound_push hs hnew hc hseq hp hr

theorem sound_after {C : Crypto P} {s : State P} (hs : Sound C s) (e : Event P) :
    Sound C (after s (accept C s e)) := by
  cases h : accept C s e with
  | ok s' => exact sound_accept hs h
  | error r => exact hs

/-- **A log stays internally linked** under any sequence of replicated events, hostile or not. -/
theorem run_sound {C : Crypto P} {s : State P} (hs : Sound C s) (es : List (Event P)) :
    Sound C (run C s es) := by
  induction es generalizing s with
  | nil => exact hs
  | cons e es ih => exact ih (sound_after hs e)

/-- `without_nul`: a local append cannot fail, so a NUL in a name becomes U+FFFD. -/
def scrub (s : String) : String := String.ofList (s.toList.map fun c => if c = '\x00' then '\uFFFD' else c)

/-- `LocalChain::append_with_key`: the node fills in the position and the hashes of its own event,
and stores a `null` payload as none. -/
def localAppend (C : Crypto P) (s : State P) (e : Event P) : State P :=
  let payload := C.dropNull e.payload
  let placed := { e with
    seq := s.next, chainId := s.chainId, prev := s.lastHash, payload := payload
    payloadHash := C.payloadHash payload, source := scrub e.source, kind := scrub e.kind }
  s.push { placed with hash := C.H placed.preimage }

/-- **Local appends keep the log linked too**, so any mix of local and replicated events does. The
last `u64` sequence is excluded: the Rust adds 1 to it unchecked. -/
theorem sound_localAppend {C : Crypto P} {s : State P} (hs : Sound C s) (e : Event P)
    (hmax : s.next ≠ 0xFFFFFFFFFFFFFFFF) : Sound C (localAppend C s e) := by
  refine sound_push hs ?_ rfl rfl rfl ⟨rfl, rfl⟩
  intro a ha heq
  have hlt := hs.linked.seq_lt a ha
  have heq : a.seq = s.next := heq
  cases hlog : s.log with
  | nil => simp [hlog] at ha
  | cons t l =>
    have hn := hs.next
    have hl := hs.linked
    rw [hlog] at hl hlt
    simp only [hlog, List.head?_cons, Option.map_some, Option.getD_some, succSat] at hn
    split at hn
    · rename_i h; exact hmax (hn.trans h)
    · rename_i h
      have : t.seq.toNat ≠ 0xFFFFFFFFFFFFFFFF := fun hx => h (UInt64.toNat_inj.mp (by simpa using hx))
      have ht := t.seq.toNat_lt
      have hts := hl.seq_eq
      rw [heq, hn, UInt64.toNat_add] at hlt
      simp at hlt
      omega

/-- **Append only**: the old log is a suffix of the new one, and what was added is a sublist of what
was delivered, in delivery order. -/
theorem run_appends {C : Crypto P} (s : State P) (es : List (Event P)) :
    (run C s es).chainId = s.chainId ∧
      ∃ new, (run C s es).log = new ++ s.log ∧ new.reverse.Sublist (es.map Event.stored) := by
  induction es generalizing s with
  | nil => exact ⟨rfl, [], by simp [run]⟩
  | cons e es ih =>
    show (run C (after s (accept C s e)) es).chainId = _ ∧ ∃ new, (run C _ es).log = _ ∧ _
    obtain ⟨hid, new, hn, hsub⟩ := ih (after s (accept C s e))
    cases h : accept C s e with
    | error r =>
      simp only [h, after] at hid hn ⊢
      exact ⟨hid, new, hn, hsub.cons e.stored⟩
    | ok s' =>
      simp only [h, after] at hid hn ⊢
      obtain ⟨hl, hc, -⟩ := accepted_extends_tip h
      exact ⟨hid.trans hc, new ++ [e.stored], by simp [hn, hl], by simpa using hsub.cons_cons e.stored⟩

/-! ## Theorem 3: forks -/

/-- **An occupied sequence never changes**, whatever the event says and whatever the hash does. -/
theorem occupied_sequence_unchanged {C : Crypto P} {s : State P} {a e : Event P}
    (ha : a ∈ s.log) (hseq : a.seq = e.seq) : after s (accept C s e) = s := by
  cases h : accept C s e with
  | error r => rfl
  | ok s' => exact absurd hseq ((accept_ok h).2.1 a ha)

/-- **A different hash at an existing sequence is refused as a fork** (unless it is refused as
reserved first). -/
theorem fork_refused {C : Crypto P} {s : State P} {a e : Event P} (hs : Sound C s)
    (hr : e.reserved = false) (hz : e.NulFree) (ha : a ∈ s.log) (hseq : a.seq = e.seq) (hne : a.hash ≠ e.hash) :
    accept C s e = .error .fork := by
  unfold accept acceptWith
  rw [ite_eq_right (by simp [checks, hr]), ite_eq_right (by simp [checks, hz])]
  unfold checkLink
  cases hf : s.log.reverse.find? (·.seq == e.seq) with
  | none => exact absurd (List.find?_eq_none.mp hf a (by simpa using ha)) (by simp [hseq])
  | some b =>
    have hb : b.seq = e.seq := by simpa using List.find?_some hf
    have hbm : b ∈ s.log := by simpa using List.mem_of_find?_eq_some hf
    obtain rfl := hs.linked.seq_unique b hbm a ha (hb.trans hseq.symm)
    simp [hne]

/-- The same in terms of content: an event that recomputes and differs from the held one in a
covered field is a fork, unless `H` collides on those two. -/
theorem different_content_is_a_fork {C : Crypto P} {s : State P} {a e : Event P} (hs : Sound C s)
    (hr : e.reserved = false) (ha : a ∈ s.log) (hseq : a.seq = e.seq) (he : e.Recomputes C)
    (hne : a.covered ≠ e.covered) (hna : a.NulFree) (hnf : e.NulFree)
    (hcr : NoCollision C.H [a.preimage] [e.preimage]) : accept C s e = .error .fork := by
  refine fork_refused hs hr hnf ha hseq fun hh => hne (preimage_covered hna hnf ?_)
  exact hcr _ (by simp) _ (by simp) (by rw [← (hs.linked.mem a ha).1.2, ← he.2, hh])

/-! ## Theorem 5: the head hash fixes the history -/

/-- The bytes hashed for a log's events. -/
def preimages (l : List (Event P)) : List (List UInt8) := l.map Event.preimage

/-- **Equal head hash, equal hashed history**: same length, and the same bytes hashed at every
position. The only assumption is that `H` does not collide between these two logs. -/
theorem equal_head_equal_preimages {C : Crypto P} {cid cid' : UInt32} {a b : Event P}
    {as bs : List (Event P)} (ha : Linked C cid (a :: as)) (hb : Linked C cid' (b :: bs))
    (hcr : NoCollision C.H (preimages (a :: as)) (preimages (b :: bs))) (h : a.hash = b.hash) :
    preimages (a :: as) = preimages (b :: bs) := by
  induction as generalizing a b bs with
  | nil =>
    have hp : a.preimage = b.preimage :=
      hcr _ (by simp [preimages]) _ (by simp [preimages]) (by rw [← ha.head.1.2, ← hb.head.1.2, h])
    have hl : bs.length = 0 := by rw [← hb.seq_eq, ← (preimage_front hp).1, ha.seq_eq]; rfl
    simp [preimages, List.length_eq_zero_iff.mp hl, hp]
  | cons a' as ih =>
    have hp : a.preimage = b.preimage :=
      hcr _ (by simp [preimages]) _ (by simp [preimages]) (by rw [← ha.head.1.2, ← hb.head.1.2, h])
    obtain ⟨hs, -, hprev, -⟩ := preimage_front hp
    cases bs with
    | nil =>
      have := ha.seq_eq
      rw [hs, hb.seq_eq] at this
      simp at this
    | cons b' bs =>
      have := ih ha.2.2.2.2 hb.2.2.2.2
        (fun x hx y hy => hcr x (List.mem_cons_of_mem _ hx) y (List.mem_cons_of_mem _ hy))
        (by rw [← ha.2.2.2.1, ← hb.2.2.2.1, hprev])
      simp only [preimages, List.map_cons, List.cons.injEq] at this ⊢
      exact ⟨hp, this⟩

/-- **Equal head hash, equal history** in every covered field, when no name contains a NUL. -/
theorem equal_head_equal_history {C : Crypto P} {cid cid' : UInt32} {a b : Event P}
    {as bs : List (Event P)} (ha : Linked C cid (a :: as)) (hb : Linked C cid' (b :: bs))
    (hcr : NoCollision C.H (preimages (a :: as)) (preimages (b :: bs)))
    (hna : ∀ e ∈ a :: as, e.NulFree) (hnb : ∀ e ∈ b :: bs, e.NulFree) (h : a.hash = b.hash) :
    (a :: as).map Event.covered = (b :: bs).map Event.covered := by
  have hp := equal_head_equal_preimages ha hb hcr h
  generalize a :: as = la at hp hna
  generalize b :: bs = lb at hp hnb
  clear ha hb hcr h
  induction la generalizing lb with
  | nil => cases lb <;> simp_all [preimages]
  | cons x la ih =>
    cases lb with
    | nil => simp [preimages] at hp
    | cons y lb =>
      simp only [preimages, List.map_cons, List.cons.injEq] at hp ⊢
      exact ⟨preimage_covered (hna x (by simp)) (hnb y (by simp)) hp.1,
        ih (fun e he => hna e (by simp [he])) lb hp.2 (fun e he => hnb e (by simp [he]))⟩

/-- Payloads too, when `compute_payload_hash` does not collide on them. That needs the canonical
JSON to determine the value, `H` not to collide on it, and no payload to hash to zero. -/
theorem equal_covered_equal_payload {C : Crypto P} {a b : Event P} (ha : a.Recomputes C)
    (hb : b.Recomputes C) (h : a.covered = b.covered)
    (hcr : C.payloadHash a.payload = C.payloadHash b.payload → a.payload = b.payload) :
    a.payload = b.payload :=
  hcr (by rw [← ha.1, ← hb.1]; exact congrArg Covered.payloadHash h)

/-! ## Findings C1 and C2: what the head hash does not fix -/

/-- **The sub-second time and the idempotency key are free.** Whatever the chain accepts, it also
accepts with those two fields replaced, and ends at the same head hash; the time is stored as sent,
the key is not stored. So the word "covered" in
`equal_head_equal_history` cannot be dropped, for any hash function. -/
theorem uncovered_fields_are_free {C : Crypto P} {s s' : State P} {e : Event P} (n : Nat)
    (k : Option Hash) (h : accept C s e = .ok s') :
    ∃ s'', accept C s { e with subsec := n, idem := k } = .ok s'' ∧ s''.lastHash = s'.lastHash ∧
      s''.log = { e with subsec := n, idem := none } :: s.log := by
  obtain ⟨hr, hnew, hc, hs, hp, ⟨hph, hh⟩, rfl⟩ := accept_ok h
  let e' : Event P := { e with subsec := n, idem := k }
  refine ⟨{ s with log := e'.stored :: s.log, lastHash := e.hash, next := succSat e.seq }, ?_, rfl, rfl⟩
  have hf : s.log.reverse.find? (·.seq == e.seq) = none :=
    List.find?_eq_none.mpr fun a ha => by simpa using hnew a (by simpa using ha)
  have hr' : Event.reserved { e with subsec := n, idem := k } = false := hr
  have hz' : Event.NulFree { e with subsec := n, idem := k } := (accept_nulFree h : e.NulFree)
  have hh' : e.hash = C.H (Event.preimage { e with subsec := n, idem := k }) := hh
  have hlt : ¬ s.next < s.next := by rw [UInt64.lt_iff_toNat_lt]; omega
  have hl : checkLink C s e' = none := by
    unfold checkLink
    simp only [e', hf]
    rw [ite_eq_right (by simp [hc]), ite_eq_right (by rw [hs]; exact hlt),
      ite_eq_right (by rw [hs]; exact hlt), ite_eq_right (by simp [hp]),
      ite_eq_right (by simp [← hph]), ite_eq_right (by simp [← hh'])]
  unfold accept acceptWith
  rw [ite_eq_right (by simp [checks, hr']), ite_eq_right (by simp [checks, hz']), hl]
  rfl

end WeftGov.Chain
