import WeftGov

/-!
# DrtGen — test vectors for differential testing of the Rust engine against the model

Run from `formal/`:
`lake env lean --run tools/DrtGen.lean ../crates/clawft-kernel/tests/data/governance_drt_v1.txt`

Every engine verdict in the file comes from `WeftGov.evaluate` and every gate verdict from
`WeftGov.gateFixed`. The Rust side (`crates/clawft-kernel/tests/governance_drt.rs` and
`governance_gate_drt.rs`) rebuilds the same inputs and compares.
The PRNG, the draw order and the case encoding must stay identical on both sides; the
`GOLD` lines pin that.

Lines: `SEED hex`, `CASES n`, `BLOCK_SIZE n`, `G0 set human request engine granted`,
`GOLD index encoding engine gate`, `BLOCK index engineFnv1a64 gateFnv1a64`. `granted` is the gate
with the request action exempted; `gate` uses the case's own exempt bit.
Verdict digits: 0 permit, 1 permitWarn, 2 escalate, 3 deny.
-/

open WeftGov

def seed : UInt64 := 0x57454654474F5601
def blockSize : Nat := 4096
def blocks : Nat := 256
def goldCount : Nat := 64

def code : Verdict → Nat
  | .permit => 0
  | .permitWarn => 1
  | .escalate => 2
  | .deny => 3

/-! ## SplitMix64 -/

def gamma : UInt64 := 0x9E3779B97F4A7C15

def mix (z0 : UInt64) : UInt64 :=
  let z1 := (z0 ^^^ (z0 >>> 30)) * 0xBF58476D1CE4E5B9
  let z2 := (z1 ^^^ (z1 >>> 27)) * 0x94D049BB133111EB
  z2 ^^^ (z2 >>> 31)

abbrev Gen := StateM UInt64

def draw (n : Nat) : Gen Nat := do
  let s := (← get) + gamma
  set s
  pure ((mix s).toNat % n)

/-! ## Random cases -/

structure Drawn where
  kind   : Nat
  sev    : Nat
  tag    : Nat
  pred   : Nat
  force  : Nat
  sel    : Nat
  active : Nat

structure Case where
  human  : Nat
  effect : Nat
  exempt : Nat
  rules  : List Drawn

def drawRule : Gen Drawn := do
  let kind ← draw 3
  let sev ← draw 8
  let tag ← draw 4
  let pred ← draw 2
  let force ← draw 2
  let sel ← draw 16
  let active ← draw 8
  pure ⟨kind, sev, tag, pred, force, sel, active⟩

def drawRules : Nat → Gen (List Drawn)
  | 0 => pure []
  | n + 1 => do
    let r ← drawRule
    let rest ← drawRules n
    pure (r :: rest)

def drawCase : Gen Case := do
  let human ← draw 2
  let effect ← draw 3
  let exempt ← draw 2
  let n ← draw 9
  let rules ← drawRules n
  pure ⟨human, effect, exempt, rules⟩

/-- Case `i` has its own stream, so any block can be regenerated on its own. -/
def caseAt (i : Nat) : Case := (drawCase.run' (mix (seed + i.toUInt64))).run

/-- `sev` 0-2 advisory, 3-5 warning, 6 blocking, 7 critical (merged into blocking).
`tag` 3 is an unrelated SOP category, which the engine reads as no tag.
A rule the engine never sees (inactive, or selector miss when `sel < 3`) is dropped. -/
def Drawn.toRule? (d : Drawn) : Option Rule :=
  if d.active == 0 || d.sel < 3 then none else
  some
    { kind := match d.kind with | 0 => .browser | 1 => .binding | _ => .general
      sev := if d.sev < 3 then .advisory else if d.sev < 6 then .warning else .blocking
      tag := match d.tag with | 1 => .deny | 2 => .approval | _ => .none
      pred := d.pred == 1
      force := d.force == 1 }

def Case.model (c : Case) : List Rule := c.rules.filterMap Drawn.toRule?

/-- Effect variant 0 below, 1 exactly at, 2 above the threshold; only 2 exceeds it. -/
def Case.thr (c : Case) : Bool := c.effect == 2

def Case.verdict (c : Case) : Verdict := evaluate (c.human == 1) c.thr c.model

def Case.gate (c : Case) : Verdict := gateFixed (c.exempt == 1) (c.human == 1) c.thr c.model

def Drawn.enc (d : Drawn) : String :=
  s!"{d.kind}{d.sev}{d.tag}{d.pred}{d.force}.{d.sel}.{d.active}"

def Case.enc (c : Case) : String :=
  s!"{c.human}{c.effect}{c.exempt}:" ++ ",".intercalate (c.rules.map Drawn.enc)

/-! ## Digests -/

def fnvInit : UInt64 := 0xCBF29CE484222325

def fnv (h : UInt64) (b : Nat) : UInt64 := (h ^^^ b.toUInt64) * 0x100000001B3

def hex (n : UInt64) : String := String.ofList (Nat.toDigits 16 n.toNat)

/-! ## G0 domain: the rule sets and requests of `g0_rule_order_reverify.rs`

The abstraction below is hand written: for each rule and request, whether the rule is selected
and whether its browser / binding predicate fires. -/

inductive Req where
  | spawnLow | spawnHigh | nativeHigh | nativeLow | binding
  deriving DecidableEq

def Req.all : List (String × Req) :=
  [("browser_spawn_low", .spawnLow), ("browser_spawn_high", .spawnHigh),
   ("native_high", .nativeHigh), ("native_low", .nativeLow), ("binding_mismatch", .binding)]

def Req.thr : Req → Bool
  | .spawnHigh | .nativeHigh | .binding => true
  | _ => false

def Req.isSpawn : Req → Bool
  | .spawnLow | .spawnHigh => true
  | _ => false

inductive G0 where
  | spawnApproval | warnBp | bp1 (s : Sev) | bt (s : Sev)
  | gen (s : Sev) | ovlApprove | ovlDeny

def G0.abstract (q : Req) : G0 → Option Rule
  -- selectors `tool.agent_spawn` / `agent_spawn`
  | .spawnApproval => if q.isSpawn then some ⟨.general, .blocking, .none, false, true⟩ else none
  -- spawn description: fires on a browser spawn
  | .warnBp => some ⟨.browser, .warning, .none, q.isSpawn, false⟩
  -- BP-001 is the topic rule: no request here publishes or subscribes
  | .bp1 s => some ⟨.browser, s, .none, false, false⟩
  | .bt s => some ⟨.binding, s, .none, q == .binding, false⟩
  | .gen s => some ⟨.general, s, .none, false, false⟩
  | .ovlApprove => some ⟨.general, .blocking, .approval, false, true⟩
  | .ovlDeny => some ⟨.general, .blocking, .deny, false, true⟩

def g0Sets : List (String × List G0) :=
  [ ("mixed_blocking",
      [.spawnApproval, .warnBp, .bp1 .blocking, .bt .blocking, .gen .blocking, .gen .warning,
       .gen .advisory, .ovlApprove]),
    ("soft_only",
      [.warnBp, .bp1 .warning, .bt .warning, .gen .warning, .gen .advisory, .ovlApprove,
       .spawnApproval]),
    ("warnings_only",
      [.warnBp, .bp1 .warning, .bt .warning, .gen .warning, .gen .warning, .gen .advisory,
       .gen .advisory]),
    ("overlay_deny_vs_approval",
      [.ovlApprove, .ovlDeny, .warnBp, .bt .warning, .gen .warning, .gen .advisory,
       .gen .blocking]) ]

def inserts {α} (a : α) : List α → List (List α)
  | [] => [[a]]
  | b :: l => (a :: b :: l) :: (inserts a l).map (b :: ·)

def perms {α} : List α → List (List α)
  | [] => [[]]
  | a :: l => (perms l).flatMap (inserts a)

/-! ## Main -/

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "usage: DrtGen <output file>")
  let out ← IO.FS.Handle.mk path .write
  out.putStrLn "# Generated by formal/tools/DrtGen.lean. Do not edit by hand."
  out.putStrLn s!"SEED {hex seed}"
  out.putStrLn s!"CASES {blocks * blockSize}"
  out.putStrLn s!"BLOCK_SIZE {blockSize}"
  let mut g0Evals := 0
  for (setName, set) in g0Sets do
    let orders := perms set
    for human in [false, true] do
      for (reqName, q) in Req.all do
        let v := evaluate human q.thr (set.filterMap (G0.abstract q))
        let w := gateFixed true human q.thr (set.filterMap (G0.abstract q))
        for p in orders do
          let rs := p.filterMap (G0.abstract q)
          if evaluate human q.thr rs != v || gateFixed true human q.thr rs != w then
            throw (IO.userError s!"model is order dependent: {setName} {reqName}")
          g0Evals := g0Evals + 1
        out.putStrLn s!"G0 {setName} {if human then 1 else 0} {reqName} {code v} {code w}"
  for i in [0:goldCount] do
    let c := caseAt i
    out.putStrLn s!"GOLD {i} {c.enc} {code c.verdict} {code c.gate}"
  let mut hist : Array Nat := #[0, 0, 0, 0]
  let mut granted := 0
  let mut stood := 0
  for b in [0:blocks] do
    let mut h := fnvInit
    let mut hg := fnvInit
    for i in [0:blockSize] do
      let c := caseAt (b * blockSize + i)
      let v := code c.verdict
      let w := code c.gate
      h := fnv h v
      hg := fnv hg w
      hist := hist.modify v (· + 1)
      if v != w then granted := granted + 1
      if c.exempt == 1 && v == 3 && w == 3 then stood := stood + 1
    out.putStrLn s!"BLOCK {b} {hex h} {hex hg}"
  IO.println s!"g0 evaluations={g0Evals} random cases={blocks * blockSize} histogram={hist} grantsApplied={granted} exemptHardDenials={stood}"
