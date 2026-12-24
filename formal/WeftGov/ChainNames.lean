import WeftGov.ChainEvent

/-!
# What replication refuses by name

`refuse_replicated_names` (`crates/clawft-kernel/src/chain.rs`): the reserved sources and kinds, and
what a node folds from its own chain (`is_local_only`).
-/

namespace WeftGov.Chain

/-- What a fold reads from a payload under any source: whether it has a `tree_root_hash` key. -/
class Payload (P : Type) where
  hasTreeRoot : P → Bool

instance : Payload Unit := ⟨fun _ => false⟩

variable {P : Type} [Payload P]

/-- `RESERVED_SOURCES`. -/
def reservedSources : List String := ["user.projects", "project.anchor", "auth.token"]

/-- `RESERVED_KINDS`. -/
def reservedKinds : List String := ["governance.overlay.applied", "workload.journal", "pq.cutover"]

/-- `LOCAL_ONLY_SOURCES`. -/
def localSources : List String := ["store.client", "spatial_bvh"]

/-- `LOCAL_ONLY_KINDS`. -/
def localKinds : List String := ["identity.key_rotation", "project.genesis"]

/-- `LOCAL_ONLY_PAIRS`. -/
def localPairs : List (String × String) :=
  [("tree", "tree.checkpoint"), ("tree", "checkpoint"), ("placement", "config.set")]

/-- Unicode `White_Space`, which Rust `str::trim` strips. -/
def isSpace (c : Char) : Bool :=
  let n := c.toNat
  (9 ≤ n && n ≤ 13) || n == 0x20 || n == 0x85 || n == 0xA0 || n == 0x1680 ||
    (0x2000 ≤ n && n ≤ 0x200A) || n == 0x2028 || n == 0x2029 || n == 0x202F || n == 0x205F ||
    n == 0x3000

def trim (s : List Char) : List Char := ((s.dropWhile isSpace).reverse.dropWhile isSpace).reverse

def isReserved (names : List String) (s : String) : Bool :=
  names.any fun r => r.toList == trim s.toList

/-- A reserved source or kind. -/
def Event.listed (e : Event P) : Bool :=
  isReserved reservedSources e.source || isReserved reservedKinds e.kind

/-- `is_local_only`. -/
def Event.localOnly (e : Event P) : Bool :=
  isReserved localSources e.source || isReserved localKinds e.kind ||
    localPairs.any (fun p => isReserved [p.1] e.source && isReserved [p.2] e.kind) ||
    e.payload.any Payload.hasTreeRoot

/-- What replication refuses as `ReservedSource`. -/
def Event.reserved (e : Event P) : Bool := e.listed || e.localOnly

end WeftGov.Chain
