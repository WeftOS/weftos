/-!
# The workload gate

Models `WorkloadGate::check` and `check_teardown`
(`crates/clawft-kernel/src/workload_governance/gate.rs`), the gate every
`workload.*` action passes through. The order of checks is the Rust order:
known action, readable revocation list, a name to look up, not revoked,
secrets only on a pinned node, a matching permit, then the effect ceiling.

Effect scores are kept in tenths, so the ceiling `magnitude > 0.8` is
`sum of squares > 64`. `formal/tools/WorkloadDrtGen.lean` compares this model
with the Rust gate case by case.

Not modelled: parsing and validation of the request, distributed rules other
than the two defaults, project scoping of permits, rate limits and the chain
record.
-/

namespace WeftGov.Workload

/-- Package provenance, least trusted first. -/
inductive Trust where
  | unsigned | adopted | controller | projectCert | signedUnpinned | attested | pinnedSigner
  deriving DecidableEq, Repr

def Trust.rank : Trust → Nat
  | .unsigned => 0 | .adopted => 1 | .controller => 2 | .projectCert => 3
  | .signedUnpinned => 4 | .attested => 5 | .pinnedSigner => 6

inductive Tier where
  | discovered | paired | pinned
  deriving DecidableEq, Repr

def Tier.rank : Tier → Nat
  | .discovered => 0 | .paired => 1 | .pinned => 2

inductive Net where
  | closed | lan | egress
  deriving DecidableEq, Repr

def Net.rank : Net → Nat
  | .closed => 0 | .lan => 1 | .egress => 2

inductive Action where
  | install | place | load | start | stop | unload | forget | migrate | revoke | nodeBind | unknown
  deriving DecidableEq, Repr

def Action.known : Action → Bool
  | .unknown => false
  | _ => true

/-- Actions that carry a package and so must name it (`NEEDS_REFS`). -/
def Action.needsRefs : Action → Bool
  | .install | .place | .load | .start | .migrate => true
  | _ => false

/-- Actions `check_teardown` accepts (`TEARDOWN_ACTIONS`). -/
def Action.teardown : Action → Bool
  | .stop | .unload | .load => true
  | _ => false

structure Effect where
  kind : Nat
  trust : Trust
  tier : Tier
  net : Net
  secrets : Bool
  emulated : Bool
  accel : Option Nat
  /-- Resource cost in tenths, `0..10`. -/
  cost : Nat
  deriving DecidableEq, Repr

/-- What the revocation check sees of one request. -/
structure Refs where
  /-- The request names a package, signer key or artifact hash. -/
  present : Bool
  /-- One of those names is on the list. -/
  revoked : Bool
  /-- The list could be read. -/
  listReadable : Bool
  deriving DecidableEq, Repr

structure Permit where
  /-- The selector `workload.*`. -/
  anyAction : Bool
  actions : List Action
  anyKind : Bool
  kinds : List Nat
  /-- Empty: any principal. -/
  principals : List Nat
  minTrust : Trust
  minTier : Tier
  maxNet : Net
  allowSecrets : Bool
  allowEmulated : Bool
  accels : List Nat
  maxCost : Nat
  deriving DecidableEq, Repr

def Permit.matches (p : Permit) (a : Action) (e : Effect) (who : Nat) : Bool :=
  (p.principals.isEmpty || p.principals.contains who)
  && (p.anyAction || p.actions.contains a)
  && (p.anyKind || p.kinds.contains e.kind)
  && e.accel.all p.accels.contains
  && decide (p.minTrust.rank ≤ e.trust.rank)
  && decide (p.minTier.rank ≤ e.tier.rank)
  && decide (e.net.rank ≤ p.maxNet.rank)
  && (p.allowSecrets || !e.secrets)
  && (p.allowEmulated || !e.emulated)
  && decide (e.cost ≤ p.maxCost)

/-! ## The effect ceiling -/

def trustRisk : Trust → Nat
  | .unsigned => 9 | .adopted => 5 | .controller => 3 | .projectCert => 2
  | .signedUnpinned => 6 | .attested => 3 | .pinnedSigner => 1

def risk (e : Effect) : Nat := min (trustRisk e.trust + if e.emulated then 1 else 0) 10

def fairness (e : Effect) : Nat := min e.cost 10

def privacy (e : Effect) : Nat :=
  min ((if e.secrets then 5 else 0) + if e.net = .egress then 2 else 0) 10

def novelty (e : Effect) : Nat :=
  min ((if e.emulated then 4 else 0) + if e.accel.isSome then 2 else 0) 10

def security (e : Effect) : Nat :=
  min ((match e.tier with | .discovered => 8 | .paired => 3 | .pinned => 1) +
    (match e.net with | .closed => 0 | .lan => 1 | .egress => 3)) 10

/-- The effect vector's length is over `0.8`. -/
def overCeiling (e : Effect) : Bool :=
  decide (64 < risk e * risk e + fairness e * fairness e + privacy e * privacy e +
    novelty e * novelty e + security e * security e)

/-! ## The decision -/

inductive Why where
  | unknownAction | unreadable | noRefs | revoked | secretsNeedPin | noPermit | ceiling
  | notTeardown
  deriving DecidableEq, Repr

inductive Verdict where
  | permit
  | defer
  | deny (why : Why)
  deriving DecidableEq, Repr

structure Gate where
  permits : List Permit
  /-- A blocked request is referred to a person instead of denied. -/
  human : Bool
  /-- `false` for a gate built with `exempt`, and for the teardown re-check. -/
  checksRevocation : Bool

/-- The revocation step: `none` lets the request through. -/
def revocationRefusal (g : Gate) (a : Action) (r : Refs) : Option Why :=
  if !g.checksRevocation then none
  else if !r.listReadable then some .unreadable
  else if a.needsRefs && !r.present then some .noRefs
  else if r.revoked then some .revoked
  else none

def check (g : Gate) (a : Action) (e : Effect) (r : Refs) (who : Nat) : Verdict :=
  if !a.known then .deny .unknownAction
  else match revocationRefusal g a r with
    | some why => .deny why
    | none =>
      if e.secrets && decide (e.tier ≠ .pinned) then .deny .secretsNeedPin
      else if !g.permits.any (·.matches a e who) then .deny .noPermit
      else if overCeiling e then (if g.human then .defer else .deny .ceiling)
      else .permit

/-- `check_teardown`: a denial is waived when the same request would pass on a
pinned node with the revocation list set aside. -/
def checkTeardown (g : Gate) (a : Action) (e : Effect) (r : Refs) (who : Nat) : Verdict :=
  if !a.teardown then .deny .notTeardown
  else match check g a e r who with
    | .deny why =>
      if check { g with checksRevocation := false } a { e with tier := .pinned } r who = .permit
      then .permit
      else .deny why
    | v => v

/-! ## Theorems -/

/-- Everything a permit from `check` implies. -/
theorem permit_only_if {g : Gate} {a : Action} {e : Effect} {r : Refs} {who : Nat}
    (h : check g a e r who = .permit) :
    a.known = true ∧ revocationRefusal g a r = none ∧ (e.secrets = true → e.tier = .pinned) ∧
      (∃ p ∈ g.permits, p.matches a e who = true) ∧ overCeiling e = false := by
  unfold check at h
  split at h
  · exact Verdict.noConfusion h
  next hk =>
    split at h
    · exact Verdict.noConfusion h
    next hr =>
      split at h
      · exact Verdict.noConfusion h
      next hs =>
        split at h
        · exact Verdict.noConfusion h
        next hp =>
          split at h
          · split at h <;> exact Verdict.noConfusion h
          next hc =>
            refine ⟨by simpa using hk, hr, ?_, ?_, by simpa using hc⟩
            · intro hsec
              simp [hsec] at hs
              exact hs
            · simpa using hp

/-- With no permit rule, nothing is permitted. -/
theorem no_permits_never_permits {g : Gate} (hg : g.permits = []) (a : Action) (e : Effect)
    (r : Refs) (who : Nat) : check g a e r who ≠ .permit := by
  intro h
  obtain ⟨_, _, _, ⟨p, hp, _⟩, _⟩ := permit_only_if h
  simp [hg] at hp

/-- A gate that checks revocation never permits a revoked package, or one it
cannot look up, or anything while the list is unreadable. -/
theorem revocation_holds {g : Gate} {a : Action} {e : Effect} {r : Refs} {who : Nat}
    (hg : g.checksRevocation = true) (h : check g a e r who = .permit) :
    r.listReadable = true ∧ r.revoked = false ∧ (a.needsRefs = true → r.present = true) := by
  obtain ⟨_, hr, _⟩ := permit_only_if h
  unfold revocationRefusal at hr
  simp only [hg, Bool.not_true, Bool.false_eq_true, ite_false] at hr
  split at hr
  · cases hr
  next hl =>
    split at hr
    · cases hr
    next hn =>
      split at hr
      · cases hr
      next hv =>
        refine ⟨by simpa using hl, by simpa using hv, ?_⟩
        intro need
        simpa [need] using hn

/-- A permit rule never lifts the effect ceiling. -/
theorem ceiling_beats_permit {g : Gate} {a : Action} {e : Effect} {r : Refs} {who : Nat}
    (hc : overCeiling e = true) : check g a e r who ≠ .permit := by
  intro h
  obtain ⟨_, _, _, _, ho⟩ := permit_only_if h
  simp [hc] at ho

/-- The order permit rules are listed in does not change the verdict. -/
theorem permit_order_irrelevant {g : Gate} {ps : List Permit} (h : g.permits.Perm ps)
    (a : Action) (e : Effect) (r : Refs) (who : Nat) :
    check { g with permits := ps } a e r who = check g a e r who := by
  have : ps.any (·.matches a e who) = g.permits.any (·.matches a e who) := by
    rw [Bool.eq_iff_iff]
    simp only [List.any_eq_true]
    exact ⟨fun ⟨p, hp, m⟩ => ⟨p, h.mem_iff.mpr hp, m⟩,
      fun ⟨p, hp, m⟩ => ⟨p, h.mem_iff.mp hp, m⟩⟩
  simp only [check, this, revocationRefusal]

/-- Taking something down still needs a permit rule that matches it, and still
obeys the ceiling; only the node tier and the revocation list are waived. -/
theorem teardown_permit_only_if {g : Gate} {a : Action} {e : Effect} {r : Refs} {who : Nat}
    (h : checkTeardown g a e r who = .permit) :
    a.teardown = true ∧ ∃ t, (t = e.tier ∨ t = .pinned) ∧
      (∃ p ∈ g.permits, p.matches a { e with tier := t } who = true) ∧
      overCeiling { e with tier := t } = false := by
  unfold checkTeardown at h
  split at h
  · exact Verdict.noConfusion h
  next ht =>
    refine ⟨by simpa using ht, ?_⟩
    split at h
    · split at h
      next hraised =>
        obtain ⟨_, _, _, hp, hc⟩ := permit_only_if hraised
        exact ⟨.pinned, Or.inr rfl, hp, hc⟩
      · exact Verdict.noConfusion h
    next hfirst =>
      obtain ⟨_, _, _, hp, hc⟩ := permit_only_if h
      exact ⟨e.tier, Or.inl rfl, hp, hc⟩

/-- `check_teardown` cannot be used to start, place or install anything. -/
theorem teardown_refuses_other_actions {g : Gate} {a : Action} {e : Effect} {r : Refs}
    {who : Nat} (h : a.teardown = false) : checkTeardown g a e r who = .deny .notTeardown := by
  simp [checkTeardown, h]

/-- `workload.load` counts as teardown (it re-attaches a running instance), so
the same revoked package is refused by `check` and permitted by
`check_teardown`. Callers must use `check_teardown` for `load` only when
re-attaching. -/
theorem teardown_load_waives_revocation :
    ∃ (g : Gate) (e : Effect) (r : Refs),
      check g .load e r 0 = .deny .revoked ∧ checkTeardown g .load e r 0 = .permit := by
  refine ⟨⟨[⟨true, [], true, [], [], .pinnedSigner, .paired, .lan, false, false, [], 10⟩],
    false, true⟩, ⟨0, .pinnedSigner, .paired, .lan, false, false, none, 0⟩,
    ⟨true, true, true⟩, ?_, ?_⟩ <;> decide

end WeftGov.Workload
