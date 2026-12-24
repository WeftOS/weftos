import WeftGov.Merkle

/-!
# Delegation chains: authority passes from key to key, and never widens

Models `validate_chain` in `crates/exo-resource-tree/src/delegation.rs`.

**Assumption.** `signer` is the key named in a certificate and `intact` says its signature verifies.
Nobody can make an intact certificate for a key they do not hold.

Theorems, for an accepted chain:

* `chain_signers_named` — every signer is the trust anchor or a key an earlier holder named.
* `chain_hands_on` — each link is signed by the key its parent named for its grantee.
* `chain_within_root` — no certificate reaches outside the root certificate's scope.
* `chain_live` — every certificate is intact, unrevoked and unexpired.
* `message_injective` — the signed message determines every field.

`old_accepts_stranger` and `old_accepts_wider_scope` are what the earlier checks let through.
-/

namespace WeftGov.Delegation

open WeftGov.Merkle (field field_injective)

structure Cert where
  grantor : Nat
  grantee : Nat
  scope : List Char
  expires : Option Nat
  revoked : Bool
  signer : Nat
  /-- Stands for the signature bytes. -/
  sig : Nat
  parent : Option Nat
  granteeKey : Option Nat
  intact : Bool
  deriving Repr

/-! ## Scope -/

def norm (s : List Char) : List Char := if s.getLast? = some '/' then s else s ++ ['/']

/-- `resource_in_scope`. -/
def inScope (req scope : List Char) : Bool :=
  scope == ['/'] || req == scope || (norm scope).isPrefixOf req

theorem prefix_norm (s : List Char) : s <+: norm s := by
  unfold norm
  split
  · exact List.prefix_refl s
  · exact List.prefix_append s ['/']

theorem inScope_trans {a b c : List Char} (hc : c.head? = some '/')
    (hab : inScope a b = true) (hbc : inScope b c = true) : inScope a c = true := by
  simp only [inScope, Bool.or_eq_true, beq_iff_eq, List.isPrefixOf_iff_prefix] at *
  rcases hbc with (hroot | rfl) | hpre
  · exact Or.inl (Or.inl hroot)
  · exact hab
  · rcases hab with (hb | rfl) | hab
    · subst hb
      cases c with
      | nil => simp at hc
      | cons x t =>
        simp only [List.head?_cons, Option.some.injEq] at hc
        subst hc
        have hl := hpre.length_le
        cases t with
        | nil => exact Or.inl (Or.inl rfl)
        | cons y u =>
          unfold norm at hl
          split at hl <;> simp at hl
    · exact Or.inr hpre
    · exact Or.inr (hpre.trans ((prefix_norm b).trans hab))

/-! ## Chains -/

def valid (now : Nat) (c : Cert) : Bool :=
  !c.revoked && c.expires.all (fun e => decide (now ≤ e)) && c.intact

def link (now : Nat) (prev c : Cert) : Bool :=
  valid now c && c.grantor == prev.grantee && prev.granteeKey == some c.signer &&
    inScope c.scope prev.scope && c.parent == some prev.sig

def links (now : Nat) : Cert → List Cert → Bool
  | _, [] => true
  | prev, c :: t => link now prev c && links now c t

/-- `validate_chain`. -/
def validate (anchor now : Nat) : List Cert → Bool
  | [] => false
  | root :: t => root.signer == anchor && valid now root && links now root t

theorem links_adjacent (now : Nat) (prev : Cert) (t : List Cert) (h : links now prev t = true) :
    ∀ p ∈ (prev :: t).zip t, link now p.1 p.2 = true := by
  induction t generalizing prev with
  | nil => simp
  | cons c t ih =>
    simp only [links, Bool.and_eq_true] at h
    intro p hp
    simp only [List.zip_cons_cons, List.mem_cons] at hp
    rcases hp with rfl | hp
    · exact h.1
    · exact ih c h.2 p hp

theorem links_facts (now : Nat) (root : List Char) (hroot : root.head? = some '/')
    (prev : Cert) (t : List Cert) (h : links now prev t = true)
    (hprev : inScope prev.scope root = true) :
    ∀ c ∈ t, valid now c = true ∧ inScope c.scope root = true ∧
      ∃ p ∈ prev :: t, p.granteeKey = some c.signer := by
  induction t generalizing prev with
  | nil => simp
  | cons c t ih =>
    simp only [links, link, Bool.and_eq_true, beq_iff_eq] at h
    obtain ⟨⟨⟨⟨⟨hv, _⟩, hk⟩, hs⟩, _⟩, ht⟩ := h
    have hc := inScope_trans hroot hs hprev
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact ⟨hv, hc, prev, List.mem_cons_self, hk⟩
    · obtain ⟨hv', hs', p, hp, hpk⟩ := ih c ht hc x hx
      exact ⟨hv', hs', p, List.mem_cons_of_mem _ hp, hpk⟩

theorem links_live (now : Nat) (prev : Cert) (t : List Cert) (h : links now prev t = true) :
    ∀ c ∈ t, valid now c = true := by
  induction t generalizing prev with
  | nil => simp
  | cons c t ih =>
    simp only [links, link, Bool.and_eq_true] at h
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact h.1.1.1.1.1
    · exact ih c h.2 x hx

theorem chain_live {anchor now : Nat} {chain : List Cert} (h : validate anchor now chain = true) :
    ∀ c ∈ chain, valid now c = true := by
  cases chain with
  | nil => simp
  | cons root t =>
    simp only [validate, Bool.and_eq_true] at h
    intro c hc
    rcases List.mem_cons.mp hc with rfl | hc
    · exact h.1.2
    · exact links_live now root t h.2 c hc

theorem chain_hands_on {anchor now : Nat} {root : Cert} {t : List Cert}
    (h : validate anchor now (root :: t) = true) :
    ∀ p ∈ (root :: t).zip t,
      p.1.granteeKey = some p.2.signer ∧ p.2.grantor = p.1.grantee := by
  simp only [validate, Bool.and_eq_true] at h
  intro p hp
  have := links_adjacent now root t h.2 p hp
  simp only [link, Bool.and_eq_true, beq_iff_eq] at this
  exact ⟨this.1.1.2, this.1.1.1.2⟩

theorem self_in_scope (s : List Char) : inScope s s = true := by
  simp [inScope]

theorem chain_within_root {anchor now : Nat} {root : Cert} {t : List Cert}
    (h : validate anchor now (root :: t) = true) (hroot : root.scope.head? = some '/') :
    ∀ c ∈ root :: t, inScope c.scope root.scope = true := by
  simp only [validate, Bool.and_eq_true] at h
  intro c hc
  rcases List.mem_cons.mp hc with rfl | hc
  · exact self_in_scope _
  · exact (links_facts now _ hroot root t h.2 (self_in_scope _) c hc).2.1

theorem links_named (now : Nat) (prev : Cert) (t : List Cert) (h : links now prev t = true) :
    ∀ c ∈ t, ∃ p ∈ prev :: t, p.granteeKey = some c.signer := by
  induction t generalizing prev with
  | nil => simp
  | cons c t ih =>
    simp only [links, link, Bool.and_eq_true, beq_iff_eq] at h
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact ⟨prev, List.mem_cons_self, h.1.1.1.2⟩
    · obtain ⟨p, hp, hk⟩ := ih c h.2 x hx
      exact ⟨p, List.mem_cons_of_mem _ hp, hk⟩

theorem chain_signers_named {anchor now : Nat} {root : Cert} {t : List Cert}
    (h : validate anchor now (root :: t) = true) :
    ∀ c ∈ root :: t, c.signer = anchor ∨ ∃ p ∈ root :: t, p.granteeKey = some c.signer := by
  simp only [validate, Bool.and_eq_true, beq_iff_eq] at h
  intro c hc
  rcases List.mem_cons.mp hc with rfl | hc
  · exact Or.inl h.1.1
  · exact Or.inr (links_named now root t h.2 c hc)

/-! ## What the earlier checks let through -/

/-- Names, parent signature and validity, but no key and no scope. -/
def linkOld (now : Nat) (prev c : Cert) : Bool :=
  valid now c && c.grantor == prev.grantee && c.parent == some prev.sig

def honest : Cert :=
  { grantor := 0, grantee := 1, scope := ['/', 'a'], expires := none, revoked := false,
    signer := 0, sig := 0, parent := none, granteeKey := some 1, intact := true }

/-- Signed by key 9, which nobody named. -/
theorem old_accepts_stranger :
    linkOld 0 honest { honest with grantor := 1, signer := 9, sig := 1, parent := some 0 } = true ∧
      link 0 honest { honest with grantor := 1, signer := 9, sig := 1, parent := some 0 } = false := by
  decide

theorem old_accepts_wider_scope :
    linkOld 0 honest
        { honest with grantor := 1, signer := 1, sig := 1, parent := some 0, scope := ['/'] } = true ∧
      link 0 honest
        { honest with grantor := 1, signer := 1, sig := 1, parent := some 0, scope := ['/'] } = false := by
  decide

/-! ## The signed message -/

/-- A field that may be absent: a presence mark, then the length-prefixed bytes. -/
def optField : Option (List Nat) → List Nat → List Nat
  | none, rest => 0 :: rest
  | some a, rest => 1 :: field a rest

def message (fields : List (Option (List Nat))) : List Nat := fields.foldr optField []

theorem optField_injective {a b : Option (List Nat)} {x y : List Nat}
    (h : optField a x = optField b y) : a = b ∧ x = y := by
  cases a <;> cases b <;> simp only [optField, List.cons.injEq] at h
  · exact ⟨rfl, h.2⟩
  · exact absurd h.1 (by decide)
  · exact absurd h.1 (by decide)
  · obtain ⟨ha, hx⟩ := field_injective h.2
    exact ⟨congrArg some ha, hx⟩

theorem message_injective {a b : List (Option (List Nat))} (hl : a.length = b.length)
    (h : message a = message b) : a = b := by
  induction a generalizing b with
  | nil => exact (List.length_eq_zero_iff.mp hl.symm).symm
  | cons x t ih =>
    cases b with
    | nil => simp at hl
    | cons y u =>
      simp only [message, List.foldr_cons] at h
      obtain ⟨hx, ht⟩ := optField_injective h
      simp only [List.length_cons, Nat.add_right_cancel_iff] at hl
      rw [hx, ih hl ht]

/-- The old message joined fields with `|`, so a `|` inside a name moved the boundary. -/
theorem pipe_ambiguous : ([1, 0, 2] ++ 0 :: [3] : List Nat) = [1] ++ 0 :: [2, 0, 3] := rfl

end WeftGov.Delegation
