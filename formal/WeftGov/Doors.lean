import WeftGov.ChainNames

/-!
# The caller doors onto the chain

`chain.append`, `chain_bridge` and the project guest let a caller choose an event's `source` and
`kind`. Each refuses `is_caller_reserved_source`, `is_caller_reserved_kind` and `is_local_only`
(`crates/clawft-kernel/src/chain.rs`). The point: a caller may never write what a peer may not.

This is about the names. That each door calls the filters is covered by the Rust tests at the doors,
and that no other path takes caller-chosen names is a reading of the source, not a proof.
-/

namespace WeftGov.Chain

/-- `KERNEL_SOURCES`: refused from callers, not from replication. -/
def kernelSources : List String := ["governance", "project", "project.supervisor", "leaf.admin", "formal"]

/-- `has_nul`. -/
def hasNul (s : String) : Bool := s.toList.contains (Char.ofNat 0)

variable {P : Type} [Payload P]

/-- What a caller door refuses. -/
def Event.callerRefused (e : Event P) : Bool :=
  hasNul e.source || isReserved reservedSources e.source || isReserved kernelSources e.source ||
    hasNul e.kind || isReserved reservedKinds e.kind || e.localOnly

/-- Whatever a door accepts, replication's name check accepts too. -/
theorem door_accepts_only_replicable {e : Event P} (h : e.callerRefused = false) :
    e.reserved = false ∧ hasNul e.source = false ∧ hasNul e.kind = false := by
  simp only [Event.callerRefused, Bool.or_eq_false_iff] at h
  obtain ⟨⟨⟨⟨⟨hs, hr⟩, _⟩, hk⟩, hq⟩, hl⟩ := h
  exact ⟨by simp [Event.reserved, Event.listed, hr, hq, hl], hs, hk⟩

/-- A door that does not look at the payload (`chain.append`) refuses the same events, as long as
the payload it writes has no `tree_root_hash`. -/
theorem blind_door_suffices {e : Event P} (h : e.payload.any Payload.hasTreeRoot = false) :
    ({ e with payload := none } : Event P).callerRefused = e.callerRefused := by
  simp [Event.callerRefused, Event.localOnly, h]

end WeftGov.Chain
