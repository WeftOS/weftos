import WeftGov.Doors

/-!
# DoorsDrtGen — what a caller door refuses, per `WeftGov.Doors`

Run from `formal/`:
`lake env lean --run tools/DoorsDrtGen.lean ../crates/clawft-kernel/tests/data/doors_drt_v1.txt`

One line per case, `refused source kind root`: names as hex UTF-8 (`-` when empty), `root` says
whether the payload has a `tree_root_hash` key. Every pair of the names below.
-/

open WeftGov.Chain

structure HasRoot where
  root : Bool

instance : Payload HasRoot := ⟨HasRoot.root⟩

def nul : String := String.singleton (Char.ofNat 0)

/-- Each name, and the forms a caller might try to slip past a comparison. -/
def variants (names : List String) : List String :=
  names.flatMap fun n =>
    [n, n ++ " ", " " ++ n, "\t" ++ n ++ "\n", "\u00a0" ++ n, n ++ nul, n.toUpper, n ++ "x", n ++ "."]

def sources : List String :=
  variants (reservedSources ++ kernelSources ++ localSources ++ ["tree", "placement"]) ++
    ["", " ", nul, "agent", "soul", "graphify"]

def kinds : List String :=
  variants (reservedKinds ++ localKinds ++ localPairs.map Prod.snd) ++
    ["", " ", nul, "log.info", "soul.promote"]

def hex (s : String) : String :=
  let digit (n : Nat) : Char := "0123456789abcdef".toList[n]?.getD '0'
  if s.isEmpty then "-"
  else String.ofList (s.toUTF8.toList.flatMap fun b => [digit (b.toNat / 16), digit (b.toNat % 16)])

def flag (b : Bool) : String := if b then "1" else "0"

def main (args : List String) : IO Unit := do
  let path := args.headD "../crates/clawft-kernel/tests/data/doors_drt_v1.txt"
  let mut lines : Array String := #[]
  for source in sources.eraseDups do
    for kind in kinds.eraseDups do
      for root in [false, true] do
        let e : Event HasRoot :=
          { seq := 0, chainId := 0, secs := 0, subsec := 0, prev := default, hash := default,
            payloadHash := default, source, kind, payload := some ⟨root⟩, idem := none,
            ruleHash := none }
        lines := lines.push s!"{flag e.callerRefused} {hex source} {hex kind} {flag root}"
  IO.FS.writeFile path ("\n".intercalate lines.toList ++ "\n")
