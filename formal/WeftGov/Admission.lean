/-!
# Mesh admission: what `CryptoGate` grants, and to whom

Models `CryptoGate::admit` and `admit_unverified` in
`crates/clawft-kernel/src/mesh_admit_gate.rs`, after the hello has been verified.

The verdict is an input, so every theorem holds whatever the verdict cache holds: the genesis pin and
the revocation list are read before it.

Not here: the hello's cryptography (`mesh_admit.rs`), the nested-peer ceiling, key pinning in
`mesh_serve`.
-/

namespace WeftGov.Admission

inductive Mode where
  | off | observe | enforce
  deriving DecidableEq, Repr

inductive Class where
  | node | leaf | legacy
  deriving DecidableEq, Repr

inductive Verdict where
  | permit
  | permitAs (c : Class)
  | deny
  | unavailable
  deriving DecidableEq, Repr

inductive Code where
  | genesis | revoked | denied | unavailable | unverified
  deriving DecidableEq, Repr

inductive Limits where
  | none | leaf
  deriving DecidableEq, Repr

structure Grant where
  limits : Limits
  cls : Class
  admitted : Bool
  trustScope : Bool
  observed : Option Code
  deriving DecidableEq, Repr

inductive Result where
  | refuse (code : Code)
  | admit (grant : Grant)
  deriving DecidableEq, Repr

/-- A verified hello, as the gate sees it. -/
structure Peer where
  genesisOk : Bool
  revoked : Bool
  declared : Class
  verdict : Verdict
  deriving DecidableEq, Repr

def open' (c : Class) : Grant :=
  { limits := .none, cls := c, admitted := false, trustScope := false, observed := .none }

/-- `finish`: refuse under `enforce`, otherwise serve without membership and record why. -/
def finish (mode : Mode) (c : Class) (code : Code) : Result :=
  if mode = .enforce then .refuse code else .admit { open' c with observed := some code }

def granted (mode : Mode) (c : Class) : Result :=
  let enforce := decide (mode = .enforce)
  .admit
    { limits := if enforce && decide (c = .leaf) then .leaf else .none
      cls := c, admitted := enforce, trustScope := enforce && decide (c = .node), observed := .none }

def admit (mode : Mode) (p : Peer) : Result :=
  if mode = .off then .admit (open' p.declared)
  else if !p.genesisOk then finish mode p.declared .genesis
  else if p.revoked then finish mode p.declared .revoked
  else
    match p.verdict with
    | .permit => granted mode p.declared
    | .permitAs c => granted mode (if mode = .enforce then c else p.declared)
    | .deny => finish mode p.declared .denied
    | .unavailable => finish mode p.declared .unavailable

def admitUnverified (mode : Mode) (c : Class) : Result :=
  if mode = .off then .admit (open' c) else finish mode c .unverified

def Passes (p : Peer) : Prop :=
  p.genesisOk = true ∧ p.revoked = false ∧ (p.verdict = .permit ∨ ∃ c, p.verdict = .permitAs c)

/-- Membership is claimed only under `enforce`, for the pinned cluster, unrevoked and permitted. -/
theorem admitted_only_if {mode : Mode} {p : Peer} {g : Grant} (h : admit mode p = .admit g)
    (ha : g.admitted = true) : mode = .enforce ∧ Passes p := by
  obtain ⟨genesisOk, revoked, declared, verdict⟩ := p
  cases mode <;> cases genesisOk <;> cases revoked <;> cases verdict <;>
    simp [admit, finish, granted, open', Passes] at h ⊢ <;> subst h <;> simp at ha

/-- Under `enforce` there is no third outcome: a served peer is a member that passed every check. -/
theorem enforce_serves_only_members {p : Peer} {g : Grant} (h : admit .enforce p = .admit g) :
    g.admitted = true ∧ Passes p := by
  obtain ⟨genesisOk, revoked, declared, verdict⟩ := p
  cases genesisOk <;> cases revoked <;> cases verdict <;>
    simp [admit, finish, granted, Passes] at h ⊢ <;> subst h <;> rfl

theorem enforce_refuses_unverified (c : Class) :
    admitUnverified .enforce c = .refuse .unverified := by
  simp [admitUnverified, finish]

/-- A peer's scope is trusted only for an admitted full node. -/
theorem scope_trusted_only_for_members {mode : Mode} {p : Peer} {g : Grant}
    (h : admit mode p = .admit g) (ht : g.trustScope = true) :
    g.admitted = true ∧ g.cls = .node := by
  obtain ⟨genesisOk, revoked, declared, verdict⟩ := p
  cases mode <;> cases genesisOk <;> cases revoked <;> cases verdict <;>
    simp [admit, finish, granted, open'] at h <;> subst h <;> simp_all

theorem unverified_never_member {mode : Mode} {c : Class} {g : Grant}
    (h : admitUnverified mode c = .admit g) : g.admitted = false ∧ g.trustScope = false := by
  cases mode <;> simp [admitUnverified, finish, open'] at h <;> subst h <;> simp

theorem enforce_leaf_is_limited {p : Peer} {g : Grant} (h : admit .enforce p = .admit g)
    (hl : g.cls = .leaf) : g.limits = .leaf ∧ g.trustScope = false := by
  obtain ⟨genesisOk, revoked, declared, verdict⟩ := p
  cases genesisOk <;> cases revoked <;> cases verdict <;>
    simp [admit, finish, granted] at h <;> subst h <;> simp_all

end WeftGov.Admission
