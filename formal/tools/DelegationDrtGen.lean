import WeftGov.Delegation

/-!
# DelegationDrtGen — test vectors for `validate_chain` against `WeftGov.Delegation`

Run from `formal/`:
`lake env lean --run tools/DelegationDrtGen.lean ../crates/exo-resource-tree/tests/data/delegation_drt_v1.txt`

One line per case: `verdict anchor now ; cert ; cert …`, each cert
`grantor grantee scope expires revoked signer parent granteeKey intact`, `-` for absent.
`parent` is the place in the chain of the certificate whose signature it quotes.
-/

open WeftGov.Delegation

def next (s : UInt64) : UInt64 :=
  let s := s ^^^ (s <<< 13)
  let s := s ^^^ (s >>> 7)
  s ^^^ (s <<< 17)

abbrev Gen := StateM UInt64

def draw (n : Nat) : Gen Nat := do
  let s ← get
  set (next s)
  pure (s.toNat % n)

def scopes : List String :=
  ["/", "/apps", "/apps/", "/apps/secret", "/apps/secret/x", "/apps-other", "/kernel"]

def anyScope : Gen (List Char) := do
  pure ((scopes[← draw scopes.length]?.getD "/").toList)

/-- A scope within `outer`, drawn from the table. -/
def narrower (outer : List Char) : Gen (List Char) := do
  let fit := scopes.filter fun s => inScope s.toList outer
  pure ((fit[← draw fit.length]?.getD "/").toList)

/-- A chain that should pass: key `i` signs certificate `i` and it names key `i + 1`. -/
def goodChain (len : Nat) : Gen (List Cert) := do
  let mut chain : Array Cert := #[]
  let mut scope ← anyScope
  for i in [0:len] do
    if i > 0 then scope ← narrower scope
    let expires := [none, some 10, some 11][← draw 3]?.getD none
    let last := i + 1 = len
    let open' := last && (← draw 2) = 0
    chain := chain.push
      { grantor := i, grantee := i + 1, scope, expires, revoked := false, signer := i, sig := i,
        parent := if i = 0 then none else some (i - 1),
        granteeKey := if open' then none else some (i + 1), intact := true }
  pure chain.toList

def damage (c : Cert) : Gen Cert := do
  match ← draw 9 with
  | 0 => pure { c with signer := ← draw 6 }
  | 1 => pure { c with granteeKey := none }
  | 2 => pure { c with granteeKey := some (← draw 6) }
  | 3 => pure { c with scope := ← anyScope }
  | 4 => pure { c with grantor := ← draw 6 }
  | 5 =>
    let other ← draw 5
    pure { c with parent := if (← draw 2) = 0 then none else some other }
  | 6 => pure { c with expires := some 9 }
  | 7 => pure { c with revoked := true }
  | _ => pure { c with intact := false }

def opt (o : Option Nat) : String := o.elim "-" toString

/-- The parent is written as that certificate's place in the final chain; 99 is none of them. -/
def show' (chain : List Cert) (c : Cert) : String :=
  let flag (b : Bool) := if b then "1" else "0"
  let parent := c.parent.map fun s => (chain.findIdx? (·.sig == s)).getD 99
  s!"{c.grantor} {c.grantee} {String.ofList c.scope} {opt c.expires} {flag c.revoked} \
    {c.signer} {opt parent} {opt c.granteeKey} {flag c.intact}"

def chainCase : Gen String := do
  let mut chain ← goodChain (1 + (← draw 4))
  for _ in [0:← draw 3] do
    match ← draw 8 with
    | 0 => chain := chain.drop 1
    | 1 => chain := chain.reverse
    | 2 => chain := chain.eraseIdx 1
    | _ =>
      let i ← draw chain.length
      if let some c := chain[i]? then chain := chain.set i (← damage c)
  let anchor := if (← draw 10) = 0 then 1 else 0
  let verdict := if validate anchor 10 chain then 1 else 0
  pure (" ; ".intercalate (s!"{verdict} {anchor} 10" :: chain.map (show' chain)))

def main (args : List String) : IO Unit := do
  let path := args.headD "../crates/exo-resource-tree/tests/data/delegation_drt_v1.txt"
  let cases : Gen (List String) := (List.range 3000).mapM fun _ => chainCase
  IO.FS.writeFile path ("\n".intercalate (cases.run' 0x9E3779B97F4A7C15) ++ "\n")
