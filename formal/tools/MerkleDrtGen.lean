import WeftGov.Merkle

/-!
# MerkleDrtGen — test vectors for `weftos-exo-dag` against `WeftGov.Merkle`

Run from `formal/`:
`lake env lean --run tools/MerkleDrtGen.lean ../crates/exo-dag/tests/data/merkle_drt_v1.txt`

Lines:
* `MMR n shape` — the node built over leaves `0..n-1`: `Li` is a tagged leaf, `(a b)` an interior node.
* `SMT verdict key value | k:v … | k:v …` — a sparse proof (claim, then siblings) checked against
  the tree holding the last list; `verdict` is the model's answer.
-/

open WeftGov.Merkle

def shape : Node → String
  | .leaf d => s!"L{d}"
  | .node l r => "(" ++ shape l ++ " " ++ shape r ++ ")"

def next (s : UInt64) : UInt64 :=
  let s := s ^^^ (s <<< 13)
  let s := s ^^^ (s >>> 7)
  s ^^^ (s <<< 17)

abbrev Gen := StateM UInt64

def draw (n : Nat) : Gen Nat := do
  let s ← get
  set (next s)
  pure (s.toNat % n)

def pairs (es : Entries) : String := " ".intercalate (es.map fun e => s!"{e.1}:{e.2}")

/-- A tree of up to five keys, a claim taken from it, then zero or more defects. -/
def smtCase : Gen String := do
  let mut tree : Entries := []
  for _ in [0:← draw 6] do
    tree := insert (← draw 6) (← draw 4) tree
  let mut key ← draw 6
  let mut value ← draw 4
  if let some e := tree[← draw 6]? then
    key := e.1
    value := e.2
  let mut siblings := tree.filter fun e => e.1 != key
  let real := tree.lookup key
  for _ in [0:← draw 3] do
    match ← draw 6 with
    | 0 => value := (value + 1) % 4
    | 1 => siblings := siblings ++ [(key, real.getD (← draw 4))]
    | 2 => siblings := siblings.drop 1
    | 3 => siblings := siblings ++ [(← draw 6, ← draw 4)]
    | 4 => siblings := siblings ++ siblings.take 1
    | _ => siblings := siblings.reverse
  let verdict := if smtVerify key value siblings tree then 1 else 0
  pure s!"SMT {verdict} {key} {value} | {pairs siblings} | {pairs tree}"

def main (args : List String) : IO Unit := do
  let path := args.headD "../crates/exo-dag/tests/data/merkle_drt_v1.txt"
  let mut lines : Array String := #[]
  for n in [1:66] do
    match root (List.range n) with
    | some r => lines := lines.push s!"MMR {n} {shape r}"
    | none => throw (IO.userError s!"no root for {n} leaves")
  let cases : Gen (List String) := (List.range 4000).mapM fun _ => smtCase
  lines := lines ++ (cases.run' 0x9E3779B97F4A7C15).toArray
  IO.FS.writeFile path ("\n".intercalate lines.toList ++ "\n")
