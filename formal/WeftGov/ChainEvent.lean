/-!
# WeftGov.ChainEvent — A4: a chain event and the bytes its hash covers

Models `ChainEvent`, `compute_payload_hash` and `compute_event_hash`
(`crates/clawft-kernel/src/chain.rs`), byte for byte: `tools/ChainDrtGen.lean` runs `preimage` under
SHAKE-256 and the Rust test compares the resulting head hash.

The hash function is a parameter `H`. Nothing here assumes it is collision resistant; theorems that
need that take `NoCollision` on the byte strings actually hashed, which a real hash can satisfy
(global injectivity it cannot).

What the hash does NOT cover is in the type: `subsec` and `idem` do not occur in `preimage`.
-/

namespace WeftGov.Chain

abbrev Hash := Vector UInt8 32

def zeroHash : Hash := Vector.replicate 32 0

/-- One event. `P` is the JSON payload type. -/
structure Event (P : Type) where
  seq         : UInt64
  chainId     : UInt32
  /-- `timestamp.timestamp()` as its 64-bit two's complement pattern. -/
  secs        : UInt64
  /-- Sub-second part of the timestamp, in nanoseconds. NOT hashed. -/
  subsec      : Nat
  prev        : Hash
  hash        : Hash
  payloadHash : Hash
  source      : String
  kind        : String
  payload     : Option P
  /-- NOT hashed. -/
  idem        : Option Hash
  ruleHash    : Option Hash

/-- The hash function and the canonical JSON bytes of a payload. -/
structure Crypto (P : Type) where
  H     : List UInt8 → Hash
  canon : P → List UInt8

variable {P : Type}

def utf8 (s : String) : List UInt8 := s.toByteArray.data.toList

/-- `k` little-endian bytes of `n`. -/
def le : Nat → Nat → List UInt8
  | 0, _ => []
  | k + 1, n => UInt8.ofNat n :: le k (n / 256)

/-- `compute_payload_hash`: no payload is the zero hash. -/
def Crypto.payloadHash (C : Crypto P) : Option P → Hash
  | none => zeroHash
  | some p => C.H (C.canon p)

/-- A payload whose canonical JSON is `null` counts as none: what `append_with_key` stores, and how
serde's `Option` read one before C6. -/
def Crypto.dropNull (C : Crypto P) (o : Option P) : Option P := o.filter fun p => C.canon p != utf8 "null"

def ruleBytes : Option Hash → List UInt8
  | none => []
  | some r => 1 :: r.toList

/-- What follows `kind ‖ 0x00`. -/
def Event.tail (e : Event P) : List UInt8 :=
  le 8 e.secs.toNat ++ (e.payloadHash.toList ++ ruleBytes e.ruleHash)

/-- `source ‖ 0x00 ‖ kind`. -/
def Event.name (e : Event P) : List UInt8 := utf8 e.source ++ 0 :: utf8 e.kind

/-- The bytes `compute_event_hash` hashes. -/
def Event.preimage (e : Event P) : List UInt8 :=
  le 8 e.seq.toNat ++ (le 4 e.chainId.toNat ++ (e.prev.toList ++ (e.name ++ 0 :: e.tail)))

/-- Both stored hashes recompute (`chain_replica::recomputes`). -/
def Event.Recomputes (C : Crypto P) (e : Event P) : Prop :=
  e.payloadHash = C.payloadHash e.payload ∧ e.hash = C.H e.preimage

instance (C : Crypto P) (e : Event P) : Decidable (e.Recomputes C) :=
  inferInstanceAs (Decidable (_ ∧ _))

/-- No collision of `H` between the byte strings in `A` and those in `B`. -/
def NoCollision (H : List UInt8 → Hash) (A B : List (List UInt8)) : Prop :=
  ∀ x ∈ A, ∀ y ∈ B, H x = H y → x = y

/-- Neither name contains the separator byte. Replication refuses an event without this and a local
append cannot produce one (`Chain.lean`); a chain stored before that check may still hold one. -/
def Event.NulFree (e : Event P) : Prop := (0 : UInt8) ∉ utf8 e.source ∧ (0 : UInt8) ∉ utf8 e.kind

instance (e : Event P) : Decidable e.NulFree := inferInstanceAs (Decidable (_ ∧ _))

/-- The fields the event hash commits to. -/
structure Covered where
  seq         : UInt64
  chainId     : UInt32
  secs        : UInt64
  prev        : Hash
  payloadHash : Hash
  source      : String
  kind        : String
  ruleHash    : Option Hash
  deriving DecidableEq

def Event.covered (e : Event P) : Covered :=
  ⟨e.seq, e.chainId, e.secs, e.prev, e.payloadHash, e.source, e.kind, e.ruleHash⟩

/-! ## Encoding lemmas -/

theorem le_length (k n : Nat) : (le k n).length = k := by
  induction k generalizing n with
  | zero => rfl
  | succ k ih => simp [le, ih]

theorem le_inj {k n m : Nat} (hn : n < 256 ^ k) (hm : m < 256 ^ k) (h : le k n = le k m) :
    n = m := by
  induction k generalizing n m with
  | zero => simp at hn hm; omega
  | succ k ih =>
    simp only [le, List.cons.injEq] at h
    have hb : n % 256 = m % 256 := by
      have := congrArg UInt8.toNat h.1
      simpa using this
    have hd := ih (n := n / 256) (m := m / 256)
      (by rw [Nat.pow_succ] at hn; exact Nat.div_lt_of_lt_mul (by omega))
      (by rw [Nat.pow_succ] at hm; exact Nat.div_lt_of_lt_mul (by omega)) h.2
    omega

theorem le64_inj {a b : UInt64} (h : le 8 a.toNat = le 8 b.toNat) : a = b :=
  UInt64.toNat_inj.mp (le_inj (by have := a.toNat_lt; omega) (by have := b.toNat_lt; omega) h)

theorem le32_inj {a b : UInt32} (h : le 4 a.toNat = le 4 b.toNat) : a = b :=
  UInt32.toNat_inj.mp (le_inj (by have := a.toNat_lt; omega) (by have := b.toNat_lt; omega) h)

theorem utf8_inj {s t : String} (h : utf8 s = utf8 t) : s = t :=
  String.toByteArray_inj.mp (ByteArray.ext (Array.toList_inj.mp h))

theorem hash_append_inj {a b : Hash} {x y : List UInt8} (h : a.toList ++ x = b.toList ++ y) :
    a = b ∧ x = y := by
  have := List.append_inj h (by simp)
  exact ⟨Vector.toList_inj.mp this.1, this.2⟩

theorem le_append_inj {k n m : Nat} {x y : List UInt8} (h : le k n ++ x = le k m ++ y) :
    le k n = le k m ∧ x = y :=
  List.append_inj h (by simp [le_length])

/-- Splitting at the first separator is unique when neither prefix contains it. -/
theorem split_at_nul {a b x y : List UInt8} (ha : (0 : UInt8) ∉ a) (hb : (0 : UInt8) ∉ b)
    (h : a ++ 0 :: x = b ++ 0 :: y) : a = b ∧ x = y := by
  induction a generalizing b with
  | nil =>
    cases b with
    | nil => simpa using h
    | cons c b => simp at h; simp [← h.1] at hb
  | cons c a ih =>
    cases b with
    | nil => simp at h; simp [h.1] at ha
    | cons d b =>
      simp only [List.cons_append, List.cons.injEq] at h
      have := ih (b := b) (fun m => ha (List.mem_cons_of_mem _ m))
        (fun m => hb (List.mem_cons_of_mem _ m)) h.2
      exact ⟨by rw [h.1, this.1], this.2⟩

theorem ruleBytes_inj {a b : Option Hash} (h : ruleBytes a = ruleBytes b) : a = b := by
  cases a <;> cases b <;> simp_all [ruleBytes, Vector.toList_inj]

/-- The fixed-width front of the preimage is unambiguous with no side condition. -/
theorem preimage_front {a b : Event P} (h : a.preimage = b.preimage) :
    a.seq = b.seq ∧ a.chainId = b.chainId ∧ a.prev = b.prev ∧
      a.name ++ 0 :: a.tail = b.name ++ 0 :: b.tail := by
  have h1 := le_append_inj h
  have h2 := le_append_inj h1.2
  have h3 := hash_append_inj h2.2
  exact ⟨le64_inj h1.1, le32_inj h2.1, h3.1, h3.2⟩

theorem tail_inj {a b : Event P} (h : a.tail = b.tail) :
    a.secs = b.secs ∧ a.payloadHash = b.payloadHash ∧ a.ruleHash = b.ruleHash := by
  have h1 := le_append_inj h
  have h2 := hash_append_inj h1.2
  exact ⟨le64_inj h1.1, h2.1, ruleBytes_inj h2.2⟩

/-- **Same hashed bytes, same covered fields**, when no source or kind contains a NUL. -/
theorem preimage_covered {a b : Event P} (ha : a.NulFree) (hb : b.NulFree)
    (h : a.preimage = b.preimage) : a.covered = b.covered := by
  obtain ⟨hs, hc, hp, hr⟩ := preimage_front h
  simp only [Event.name, List.append_assoc, List.cons_append] at hr
  have h1 := split_at_nul ha.1 hb.1 hr
  have h2 := split_at_nul ha.2 hb.2 h1.2
  obtain ⟨ht, hph, hrh⟩ := tail_inj h2.2
  simp [Event.covered, hs, hc, hp, ht, hph, hrh, utf8_inj h1.1, utf8_inj h2.1]

theorem covered_preimage {a b : Event P} (h : a.covered = b.covered) : a.preimage = b.preimage := by
  simp only [Event.covered, Covered.mk.injEq] at h
  obtain ⟨h1, h2, h3, h4, h5, h6, h7, h8⟩ := h
  simp [Event.preimage, Event.name, Event.tail, h1, h2, h3, h4, h5, h6, h7, h8]

/-! ## The separator is ambiguous without `NulFree` (C3) -/

/-- Two events that differ only in where a NUL-containing name is cut hash the same bytes. -/
theorem nul_moves_the_boundary (e : Event P) :
    let a := { e with source := "a", kind := "b\x00c" }
    let b := { e with source := "a\x00b", kind := "c" }
    a.preimage = b.preimage ∧ a.covered ≠ b.covered := by
  refine ⟨?_, ?_⟩
  · have : utf8 "a" ++ 0 :: utf8 "b\x00c" = utf8 "a\x00b" ++ 0 :: utf8 "c" := by decide +kernel
    simp only [Event.preimage, Event.name, Event.tail, this]
  · intro h
    have := congrArg Covered.source h
    simp [Event.covered] at this

/-- Top byte of the time field. `0x00` or `0xFF` for every `chrono::DateTime` (|secs| < 2^43). -/
def topByte (t : UInt64) : UInt8 := UInt8.ofNat (t.toNat / 256 ^ 7)

theorem le8_split (n : Nat) : le 8 n = le 7 n ++ [UInt8.ofNat (n / 256 ^ 7)] := by
  simp [le, Nat.div_div_eq_div_mul]

/-- The name boundary is the ONLY ambiguity: with a representable time, even names with NULs
cannot move a byte into the time, the payload hash or the presence of the rule hash. -/
theorem only_the_boundary_is_ambiguous {a b : Event P} (ha : topByte a.secs ≠ 1)
    (hb : topByte b.secs ≠ 1) (h : a.preimage = b.preimage) :
    a.name = b.name ∧ a.secs = b.secs ∧ a.payloadHash = b.payloadHash ∧ a.ruleHash = b.ruleHash := by
  have hr := (preimage_front h).2.2.2
  have finish (hl : a.tail.length = b.tail.length) : a.name = b.name ∧ a.tail = b.tail := by
    have := List.append_inj' hr (by simp [hl])
    simpa using this
  -- One side with a rule hash, the other without: the `0x01` tag lands on the time's top byte.
  have mixed {x y : Event P} {r : Hash} (hx : topByte x.secs ≠ 1) (hxn : x.ruleHash = none)
      (hys : y.ruleHash = some r) (hxy : x.name ++ 0 :: x.tail = y.name ++ 0 :: y.tail) : False := by
    have e : (x.name ++ 0 :: le 7 x.secs.toNat) ++ (topByte x.secs :: x.payloadHash.toList) =
        (y.name ++ 0 :: (le 8 y.secs.toNat ++ y.payloadHash.toList)) ++ (1 :: r.toList) := by
      simpa [Event.tail, hxn, hys, ruleBytes, le8_split x.secs.toNat, topByte] using hxy
    have := (List.append_inj' e (by simp)).2
    simp only [List.cons.injEq] at this
    exact hx this.1
  have hl : a.tail.length = b.tail.length := by
    cases har : a.ruleHash with
    | none =>
      cases hbr : b.ruleHash with
      | none => simp [Event.tail, le_length, har, hbr]
      | some r => exact (mixed ha har hbr hr).elim
    | some r =>
      cases hbr : b.ruleHash with
      | none => exact (mixed hb hbr har hr.symm).elim
      | some s => simp [Event.tail, le_length, har, hbr, ruleBytes]
  obtain ⟨hn, ht⟩ := finish hl
  exact ⟨hn, tail_inj ht⟩

end WeftGov.Chain
