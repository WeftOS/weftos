import WeftGov.Admission

/-!
# AdmissionDrtGen — every case of `WeftGov.Admission`, for `CryptoGate`

Run from `formal/`:
`lake env lean --run tools/AdmissionDrtGen.lean ../crates/clawft-kernel/tests/data/admission_drt_v1.txt`

`V mode genesisOk revoked declared verdict | result` and `U mode class | result`, where a result is
`refuse code` or `admit limits class admitted trustScope observed`.
-/

open WeftGov.Admission

def Mode.name : Mode → String
  | .off => "off" | .observe => "observe" | .enforce => "enforce"

def Class.name : Class → String
  | .node => "node" | .leaf => "leaf" | .legacy => "legacy"

def Verdict.name : Verdict → String
  | .permit => "permit" | .permitAs c => "as-" ++ Class.name c
  | .deny => "deny" | .unavailable => "unavailable"

def Code.name : Code → String
  | .genesis => "wrong_genesis" | .revoked => "revoked" | .denied => "verdict_denied"
  | .unavailable => "verdict_unavailable" | .unverified => "hello_missing"

def flag (b : Bool) : String := if b then "1" else "0"

def Result.name : Result → String
  | .refuse c => "refuse " ++ Code.name c
  | .admit g =>
    let limits := if g.limits = .leaf then "leaf" else "none"
    s!"admit {limits} {Class.name g.cls} {flag g.admitted} {flag g.trustScope} \
      {g.observed.elim "-" Code.name}"

def modes : List Mode := [.off, .observe, .enforce]
def classes : List Class := [.node, .leaf, .legacy]
def verdicts : List Verdict :=
  [.permit, .permitAs .node, .permitAs .leaf, .permitAs .legacy, .deny, .unavailable]

def main (args : List String) : IO Unit := do
  let path := args.headD "../crates/clawft-kernel/tests/data/admission_drt_v1.txt"
  let mut lines : Array String := #[]
  for mode in modes do
    for genesisOk in [true, false] do
      for revoked in [false, true] do
        for declared in classes do
          for verdict in verdicts do
            let r := admit mode { genesisOk, revoked, declared, verdict }
            lines := lines.push s!"V {Mode.name mode} {flag genesisOk} {flag revoked} \
              {Class.name declared} {Verdict.name verdict} | {Result.name r}"
  for mode in modes do
    for c in classes do
      lines := lines.push s!"U {Mode.name mode} {Class.name c} | {Result.name (admitUnverified mode c)}"
  IO.FS.writeFile path ("\n".intercalate lines.toList ++ "\n")
