import WeftGov.Workload

/-!
# WorkloadDrtGen — test vectors for `WorkloadGate` against `WeftGov.Workload`

Run from `formal/`:
`lake env lean --run tools/WorkloadDrtGen.lean ../crates/clawft-kernel/tests/data/workload_drt_v1.txt`

One line per case:
`verdict ; op human checks action who ; effect ; refs ; permit ; permit`.
The first section is every effect under a permit that allows everything, so the
effect ceiling is compared at each point. The rest is drawn at random.
-/

open WeftGov.Workload

def next (s : UInt64) : UInt64 :=
  let s := s ^^^ (s <<< 13)
  let s := s ^^^ (s >>> 7)
  s ^^^ (s <<< 17)

abbrev Gen := StateM UInt64

def draw (n : Nat) : Gen Nat := do
  let s ← get
  set (next s)
  pure (s.toNat % n)

/-- True one time in `n`. -/
def rarely (n : Nat) : Gen Bool := do
  pure ((← draw n) = 0)

def pick {α : Type} [Inhabited α] (xs : List α) : Gen α := do
  pure (xs[← draw xs.length]?.getD default)

instance : Inhabited Trust := ⟨.unsigned⟩
instance : Inhabited Tier := ⟨.discovered⟩
instance : Inhabited Net := ⟨.closed⟩
instance : Inhabited Action := ⟨.unknown⟩

def trusts : List Trust :=
  [.unsigned, .adopted, .controller, .projectCert, .signedUnpinned, .attested, .pinnedSigner]
def tiers : List Tier := [.discovered, .paired, .pinned]
def nets : List Net := [.closed, .lan, .egress]
def actions : List Action :=
  [.install, .place, .load, .start, .stop, .unload, .forget, .migrate, .revoke, .nodeBind, .unknown]
def teardowns : List Action := [.stop, .unload, .load]

def Trust.name : Trust → String
  | .unsigned => "unsigned" | .adopted => "adopted_unverified" | .controller => "controller_order"
  | .projectCert => "project_cert" | .signedUnpinned => "signed_unpinned"
  | .attested => "operator_attested" | .pinnedSigner => "pinned_signer"

def Tier.name : Tier → String
  | .discovered => "discovered" | .paired => "paired" | .pinned => "pinned"

def Net.name : Net → String
  | .closed => "none" | .lan => "lan" | .egress => "egress"

def Action.name : Action → String
  | .install => "workload.install" | .place => "workload.place" | .load => "workload.load"
  | .start => "workload.start" | .stop => "workload.stop" | .unload => "workload.unload"
  | .forget => "workload.forget" | .migrate => "workload.migrate" | .revoke => "workload.revoke"
  | .nodeBind => "workload.node.bind" | .unknown => "workload.bogus"

def Why.name : Why → String
  | .unknownAction => "unknownAction" | .unreadable => "unreadable" | .noRefs => "noRefs"
  | .revoked => "revoked" | .secretsNeedPin => "secretsNeedPin" | .noPermit => "noPermit"
  | .ceiling => "ceiling" | .notTeardown => "notTeardown"

def Verdict.name : Verdict → String
  | .permit => "permit" | .defer => "defer" | .deny why => Why.name why

def flag (b : Bool) : String := if b then "1" else "0"

def list (xs : List String) : String := if xs.isEmpty then "-" else ",".intercalate xs

def Effect.line (e : Effect) : String :=
  s!"{e.kind} {Trust.name e.trust} {Tier.name e.tier} {Net.name e.net} {flag e.secrets} \
    {flag e.emulated} {e.accel.elim "-" toString} {e.cost}"

def Permit.line (p : Permit) : String :=
  let acts := if p.anyAction then "*" else list (p.actions.map Action.name)
  let kinds := if p.anyKind then "*" else list (p.kinds.map toString)
  s!"{acts} {kinds} {list (p.principals.map toString)} {Trust.name p.minTrust} \
    {Tier.name p.minTier} {Net.name p.maxNet} {flag p.allowSecrets} {flag p.allowEmulated} \
    {list (p.accels.map toString)} {p.maxCost}"

def caseLine (teardown : Bool) (g : Gate) (a : Action) (e : Effect) (r : Refs) (who : Nat) : String :=
  let v := if teardown then checkTeardown g a e r who else check g a e r who
  let op := if teardown then "teardown" else "check"
  let head := s!"{Verdict.name v} ; {op} {flag g.human} {flag g.checksRevocation} {Action.name a} {who} ; \
    {Effect.line e} ; {flag r.present} {flag r.revoked} {flag r.listReadable}"
  g.permits.foldl (fun acc p => acc ++ " ; " ++ Permit.line p) head

def everything : Permit :=
  { anyAction := true, actions := [], anyKind := true, kinds := [], principals := [0],
    minTrust := .unsigned, minTier := .discovered, maxNet := .egress, allowSecrets := true,
    allowEmulated := true, accels := [0, 1], maxCost := 10 }

/-- Every effect, so the ceiling is compared at each point. -/
def ceilingCases : List String := Id.run do
  let mut out : Array String := #[]
  let gate : Gate := { permits := [everything], human := false, checksRevocation := false }
  for trust in trusts do
    for tier in tiers do
      for net in nets do
        for secrets in [false, true] do
          for emulated in [false, true] do
            for accel in [none, some 0] do
              for cost in [0:11] do
                let e : Effect := { kind := 0, trust, tier, net, secrets, emulated, accel, cost }
                out := out.push (caseLine false gate .place e ⟨true, false, true⟩ 0)
  pure out.toList

def effect : Gen Effect := do
  pure
    { kind := ← draw 3, trust := ← pick trusts, tier := ← pick tiers, net := ← pick nets,
      secrets := ← rarely 4, emulated := ← rarely 5,
      accel := ← (do if ← rarely 4 then pure (some (← draw 2)) else pure none),
      cost := ← (do if ← rarely 3 then draw 11 else draw 4) }

/-- A permit that usually passes `e`, with each condition tightened now and then.
`with_permit` refuses a selector that names no governed action, so a permit here
never names `.unknown`. -/
def permit (a : Action) (e : Effect) (who : Nat) : Gen Permit := do
  let anyAction ← (do pure !(← rarely 3))
  let anyKind ← (do pure !(← rarely 3))
  let minTrust ← (do if ← rarely 4 then pick trusts else pure .unsigned)
  let named ← rarely 4
  let principals ←
    (do if minTrust = .unsigned || named then
          pure [if ← rarely 5 then 1 - who else who]
        else pure [])
  pure
    { anyAction,
      actions := ← (do
        let named := if a = .unknown then .place else a
        if anyAction then pure [] else pure [← pick [named, named, .stop, .place]]),
      anyKind, kinds := ← (do if anyKind then pure [] else pure [← pick [e.kind, e.kind, 1, 2]]),
      principals, minTrust,
      minTier := ← (do if ← rarely 3 then pick tiers else pure .discovered),
      maxNet := ← (do if ← rarely 4 then pick nets else pure .egress),
      allowSecrets := ← (do pure !(← rarely 4)),
      allowEmulated := ← (do pure !(← rarely 4)),
      accels := ← (do if ← rarely 4 then pure [← draw 2] else pure [0, 1]),
      maxCost := ← (do if ← rarely 4 then draw 11 else pure 10) }

def randomCase : Gen String := do
  let teardown ← rarely 3
  let a ← (do if teardown then pick teardowns else pick actions)
  let e ← effect
  let who ← draw 2
  let revoked ← rarely 5
  let noName ← rarely 8
  let r : Refs :=
    { present := revoked || !noName, revoked, listReadable := !(← rarely 10) }
  let count ← (do if ← rarely 6 then pure 0 else pure (1 + (← draw 2)))
  let mut permits : Array Permit := #[]
  for _ in [0:count] do
    permits := permits.push (← permit a e who)
  let gate : Gate :=
    { permits := permits.toList, human := ← rarely 4, checksRevocation := !(← rarely 10) }
  pure (caseLine teardown gate a e r who)

def randomCases (n : Nat) : Gen (List String) := do
  let mut out : Array String := #[]
  for _ in [0:n] do
    out := out.push (← randomCase)
  pure out.toList

def main (args : List String) : IO Unit := do
  let path := args.headD "../crates/clawft-kernel/tests/data/workload_drt_v1.txt"
  let random : List String := (randomCases 4000).run' 0x9E3779B97F4A7C15
  IO.FS.writeFile path ("\n".intercalate (ceilingCases ++ random) ++ "\n")
