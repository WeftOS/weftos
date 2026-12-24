/-!
# Merkle commitments of `weftos-exo-dag`: what a proof can and cannot vouch for

Models `crates/exo-dag/src/{mmr,smt,dag}.rs`.

**Assumption.** Hashing is modelled as a free term algebra: two digests are equal only when they
were built the same way from the same parts. That is collision resistance, stated as a model
choice. Nothing here is a claim about BLAKE3.

Theorems:

* `mmr_root_injective`, `mmr_sound`, `mmr_complete` — with tagged leaves the root determines the
  leaf list, so an inclusion proof is accepted only for a real leaf.
* `mmr_untagged_confusable` — without the tag two leaves and one interior hash share a root.
* `smt_sound` — a sparse proof whose siblings omit the claimed key is accepted only for the
  committed value.
* `smt_raw_forgeable` — without that check a value the tree does not hold is accepted.
* `event_bytes_injective`, `event_bytes_nul_ambiguous` — length-prefixed event fields decode one
  way; NUL-separated ones did not.
-/

namespace WeftGov.Merkle

/-! ## Mountain range -/

/-- A digest: a tagged leaf (`blake3(0x00 ‖ data)`) or an interior node (`blake3(0x01 ‖ l ‖ r)`). -/
inductive Node where
  | leaf (data : Nat)
  | node (l r : Node)
  deriving DecidableEq, Repr

/-- The peak stack, newest first, each with its height. -/
abbrev Stack := List (Node × Nat)

/-- `merge_peaks`: join the two newest peaks while their heights match. -/
def merge : Stack → Stack
  | (h1, e1) :: (h0, e0) :: rest =>
    if e0 = e1 then merge ((.node h0 h1, e0 + 1) :: rest) else (h1, e1) :: (h0, e0) :: rest
  | s => s
  termination_by s => s.length

def push (s : Stack) (n : Node) : Stack := merge ((n, 0) :: s)

/-- `root`: fold the peaks oldest to newest. `none` is the all-zero root of an empty range. -/
def bag (s : Stack) : Option Node :=
  match s.reverse with
  | [] => none
  | p :: ps => some (ps.foldl (fun acc q => .node acc q.1) p.1)

/-- The root over pushed node hashes, taken as they come. -/
def rootOfNodes (ns : List Node) : Option Node := bag (ns.foldl push [])

/-- The root the code computes: every leaf is tagged before it is pushed. -/
def root (ls : List Nat) : Option Node := rootOfNodes (ls.map .leaf)

/-- `MerkleMountainRange::verify`: the proof carries the whole leaf list. -/
def verify (x index : Nat) (proofLeaves : List Nat) (r : Option Node) : Bool :=
  proofLeaves[index]? == some x && root proofLeaves == r

/-- The leaf data under a digest, left to right. -/
def Node.flat : Node → List Nat
  | .leaf d => [d]
  | .node l r => l.flat ++ r.flat

def stackFlat (s : Stack) : List Nat := s.reverse.flatMap (·.1.flat)

theorem stackFlat_cons (p : Node × Nat) (s : Stack) :
    stackFlat (p :: s) = stackFlat s ++ p.1.flat := by
  simp [stackFlat, List.flatMap_append]

theorem merge_flat (s : Stack) : stackFlat (merge s) = stackFlat s := by
  fun_induction merge s with
  | case1 => simp_all [stackFlat_cons, Node.flat, List.append_assoc]
  | case2 => rfl
  | case3 => rfl

theorem foldl_push_flat (ls : List Nat) (s : Stack) :
    stackFlat ((ls.map Node.leaf).foldl push s) = stackFlat s ++ ls := by
  induction ls generalizing s with
  | nil => simp
  | cons x t ih =>
    simp only [List.map_cons, List.foldl_cons]
    rw [ih, push, merge_flat, stackFlat_cons]
    simp [Node.flat, List.append_assoc]

theorem foldl_bag_flat (ps : Stack) (n : Node) :
    (ps.foldl (fun acc q => .node acc q.1) n).flat = n.flat ++ ps.flatMap (·.1.flat) := by
  induction ps generalizing n with
  | nil => simp
  | cons q t ih => simp [ih, Node.flat, List.append_assoc]

/-- The leaves under a root are exactly the leaves that were pushed. -/
theorem bag_flat (s : Stack) : (bag s).elim [] Node.flat = stackFlat s := by
  unfold bag stackFlat
  split
  · next h => simp [h]
  · next p ps h => simp [h, foldl_bag_flat]

theorem root_flat (ls : List Nat) : (root ls).elim [] Node.flat = ls := by
  rw [root, rootOfNodes, bag_flat, foldl_push_flat]
  simp [stackFlat]

theorem mmr_root_injective {a b : List Nat} (h : root a = root b) : a = b := by
  rw [← root_flat a, ← root_flat b, h]

theorem mmr_sound {x i : Nat} {proofLeaves ls : List Nat}
    (h : verify x i proofLeaves (root ls) = true) : ls[i]? = some x := by
  simp only [verify, Bool.and_eq_true, beq_iff_eq] at h
  rw [← mmr_root_injective h.2]
  exact h.1

theorem mmr_complete {x i : Nat} {ls : List Nat} (h : ls[i]? = some x) :
    verify x i ls (root ls) = true := by
  simp [verify, h]

/-- What the untagged code allowed: a node offered as a leaf. -/
theorem mmr_untagged_confusable :
    rootOfNodes [.leaf 1, .leaf 2] = rootOfNodes [.node (.leaf 1) (.leaf 2)] := by
  simp [rootOfNodes, push, merge, bag]

/-! ## Sparse tree -/

/-- The committed map, kept sorted by key as `BTreeMap` keeps it. The root is the hash of this
list's fixed-width encoding, so under the assumption above root equality is list equality. -/
abbrev Entries := List (Nat × Nat)

def insert (k v : Nat) : Entries → Entries
  | [] => [(k, v)]
  | (k', v') :: t =>
    if k < k' then (k, v) :: (k', v') :: t
    else if k = k' then (k, v) :: t
    else (k', v') :: insert k v t

def build (es : Entries) (start : Entries) : Entries :=
  es.foldl (fun m e => insert e.1 e.2 m) start

/-- The tree `verify` rebuilds: the claim first, then the siblings. -/
def rebuild (key value : Nat) (siblings : Entries) : Entries := build siblings (insert key value [])

/-- `SparseMerkleTree::verify` as it was. -/
def verifyRaw (key value : Nat) (siblings tree : Entries) : Bool := rebuild key value siblings == tree

/-- `SparseMerkleTree::verify` as it is: no sibling may repeat the claimed key. -/
def smtVerify (key value : Nat) (siblings tree : Entries) : Bool :=
  siblings.all (fun s => s.1 != key) && verifyRaw key value siblings tree

theorem lookup_cons_eq (j k v : Nat) (t : Entries) :
    ((k, v) :: t).lookup j = if j = k then some v else t.lookup j := by
  by_cases h : j = k
  · simp [h]
  · have hb : (j == k) = false := by simp [h]
    simp [List.lookup_cons, hb, h]

theorem lookup_insert (j k v : Nat) (m : Entries) :
    (insert k v m).lookup j = if j = k then some v else m.lookup j := by
  induction m with
  | nil => rw [insert, lookup_cons_eq]
  | cons e t ih =>
    obtain ⟨k', v'⟩ := e
    unfold insert
    split
    · rw [lookup_cons_eq]
    · split
      · next heq => subst heq; simp only [lookup_cons_eq]; split <;> rfl
      · next hne =>
        rw [lookup_cons_eq, ih, lookup_cons_eq]
        by_cases h : j = k'
        · have : j ≠ k := fun hjk => hne (hjk.symm.trans h)
          have hk : ¬k' = k := fun hk => hne hk.symm
          subst h
          simp [hk]
        · simp [h]

theorem lookup_build_of_absent (key : Nat) (siblings start : Entries)
    (h : siblings.all (fun s => s.1 != key) = true) :
    (build siblings start).lookup key = start.lookup key := by
  induction siblings generalizing start with
  | nil => rfl
  | cons s t ih =>
    simp only [List.all_cons, Bool.and_eq_true, bne_iff_ne] at h
    simp only [build, List.foldl_cons] at ih ⊢
    rw [ih (insert s.1 s.2 start) h.2, lookup_insert, ite_eq_right (fun hk => h.1 hk.symm)]

theorem smt_sound {key value : Nat} {siblings tree : Entries}
    (h : smtVerify key value siblings tree = true) : tree.lookup key = some value := by
  simp only [smtVerify, verifyRaw, Bool.and_eq_true, beq_iff_eq] at h
  rw [← h.2, rebuild, lookup_build_of_absent key siblings _ h.1, lookup_insert, ite_eq_left rfl]

/-- What the unchecked verifier allowed: value 99 proved under a tree that holds 11. -/
theorem smt_raw_forgeable :
    verifyRaw 1 99 [(2, 12), (1, 11)] [(1, 11), (2, 12)] = true ∧
      [(1, 11), (2, 12)].lookup 1 ≠ some 99 := by
  decide

/-! ## Event content ids -/

/-- A length-prefixed field followed by the rest of the event. -/
def field (a rest : List Nat) : List Nat := a.length :: (a ++ rest)

/-- `DagEvent::canonical_bytes` after the fixed-width clock stamp. Parents are fixed width. -/
def eventBytes (source kind payload parents : List Nat) : List Nat :=
  field source (field kind (field payload parents))

theorem field_injective {a b x y : List Nat} (h : field a x = field b y) : a = b ∧ x = y := by
  simp only [field, List.cons.injEq] at h
  exact List.append_inj h.2 h.1

theorem event_bytes_injective {s k p ps s' k' p' ps' : List Nat}
    (h : eventBytes s k p ps = eventBytes s' k' p' ps') : s = s' ∧ k = k' ∧ p = p' ∧ ps = ps' := by
  obtain ⟨hs, h⟩ := field_injective h
  obtain ⟨hk, h⟩ := field_injective h
  obtain ⟨hp, h⟩ := field_injective h
  exact ⟨hs, hk, hp, h⟩

/-- The old layout: `source ‖ 0 ‖ kind ‖ 0`, so a NUL inside a name moved the boundary. -/
theorem event_bytes_nul_ambiguous :
    ([1, 0, 2] ++ 0 :: [3] : List Nat) = [1] ++ 0 :: [2, 0, 3] := rfl

end WeftGov.Merkle
