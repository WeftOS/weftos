import WeftGov
import WeftGov.DrtCase

/-!
# OverlayDrtGen — test vectors for `governance_overlay::merge` against `WeftGov.merge`

Run from `formal/`:
`lake env lean --run tools/OverlayDrtGen.lean ../crates/clawft-kernel/tests/data/overlay_merge_drt_v1.txt`

A case is a parent policy (up to four rules of every kind, severity and tag, with selectors), an
overlay (some of them invalid) and four requests. The outcome is a text: `refused`, or every merged
rule, the merged limits, and for each request the verdict of the parent alone and of the merge.
The Rust side is `crates/clawft-kernel/tests/overlay_merge_drt.rs`; the tables and the draw order
below are mirrored in `tests/support/overlay_cases.rs`.

Tab-separated lines: `SEED hex`, `CASES n`, `BLOCK_SIZE n`, `GOLD index draws outcome`,
`BLOCK index fnv1a64` over the outcomes of the block.
-/

open WeftGov WeftGov.Drt

deriving instance Inhabited for WeftGov.Sev, WeftGov.Tag

def seed : UInt64 := 0x41334F5645524C59
def blockSize : Nat := 64
def blocks : Nat := 512
def goldCount : Nat := 96

/-! ## Draws, with a trace of every value drawn -/

abbrev Draws := StateM (UInt64 × List Nat)

def pickN (n : Nat) : Draws Nat := do
  let (s, trace) ← get
  let s := s + gamma
  let v := (mix s).toNat % n
  set (s, v :: trace)
  pure v

def pick {α : Type} [Inhabited α] (table : Array α) : Draws α := do
  pure table[← pickN table.size]!

def many {α : Type} (g : Draws α) : Nat → Draws (List α)
  | 0 => pure []
  | n + 1 => do
    let x ← g
    let rest ← many g n
    pure (x :: rest)

/-! ## Tables -/

def str (s : String) : Str := s.toList
def bits (x : Float) : Option Nat := some x.toBits.toNat
def opts (none' : Nat) (l : List String) : Array (Option Str) :=
  (List.replicate none' none ++ l.map (some ∘ str)).toArray

def spawn : String := "tool.agent_spawn"
def binding : String := "soul.binding_thread_intact"

def sevs : Array Sev := #[.advisory, .warning, .blocking, .blocking, .blocking, .blocking]
def tags : Array Tag := #[.none, .none, .deny, .approval, .none]
def parentIds : Array Str :=
  #["p1", "P2 ", spawn, binding, "d1", "overlay.approval[0]", "d2[0]", "x-9",
    "overlay.approval[0]#2"].map str
def parentActions : Array (Option Str) :=
  opts 3 ["", "tool.*", spawn, "workload.place*", "net.fetch", "a*b", "*"]
def tools : Array (Option Str) := opts 4 ["agent_spawn", "sh*"]
def parentPrincipals : Array (Option Str) := opts 3 ["agent-1", "bot*", "no body"]
/-- Mostly good values: three copies of `good`, one of `bad`. -/
def mostly (good bad : Array String) : Array Str := (good ++ good ++ good ++ bad).map str
def overlayIds : Array Str :=
  mostly #["D2", "n.3", "n.4", "n.5", "n.6", "n.7", "q:8"] #["d1", "d2", "p2", "bad id", ""]
def globs : Array Str :=
  mostly #["tool.shell*", spawn, "workload.*", "workload.placement.x", "net.fetch", "x.y*",
    "soul.*", "tool.shell_exec", "x.y.z", "cron.*"] #["*", "a*b", "has space", ""]
def overlayPrincipals : Array (Option Str) := opts 9 ["agent-1", "agent-1", "bot*", "bot*", "b!d"]
def risks : Array (Option Nat) :=
  #[none, none, none, none, bits 0.0, bits 0.25, bits 0.5, bits 0.5, bits 0.7, bits 0.75, bits 0.75,
    bits 1.0, bits 1.0, bits 1.0, bits 1.0, bits 1.5]
def overlayRisks : Array (Option Nat) :=
  #[none, none, none, none, none, none, none, none, bits 0.0, bits 0.0, bits 0.25, bits 0.25, bits 0.5,
    bits 0.75, bits (0.0 / 0.0), bits (-0.5)]
def procs : Array (Option Nat) :=
  #[none, none, none, none, none, none, none, none, some 4, some 4, some 16, some 16, some 16, some 16,
    some 16, some 0]
def spawns : Array (Option Nat) := #[none, none, none, none, none, some 0, some 1, some 8]
def humans : Array (Option Bool) := #[none, some false, some true, some false]
def overlayHumans : Array (Option Bool) := #[none, some true, some true, some false]
def agents : Array Str := #["agent-1", "bot-7"].map str
def actions : Array Str :=
  #[spawn, "tool.shell_exec", "workload.place", "workload.placement.x", binding, "net.fetch",
    "x.y.z"].map str
/-- What `context["tool"]` / `context["gate_action"]` resolve to in the four context shapes. -/
def contexts : Array Str := #["", "agent_spawn", "shell", "shell"].map str
def scores : Array (Option Nat) :=
  #[bits 0.0, bits 0.25, bits 0.5, bits 0.75, bits 1.0, bits 1.5, none]

/-! ## Cases -/

def drawRule : Draws RawRule := do
  let id ← pick parentIds
  let desc ← pick (#["quiet guard", "spawn guard"].map str)
  let kind ← pickN 3
  let sev ← pick sevs
  let active ← pickN 6
  let tag ← pick tags
  let action ← pick parentActions
  let tool ← pick tools
  let principal ← pick parentPrincipals
  let force ← pickN 2
  pure
    { id, desc, sev, tag, action, tool, principal
      kind := match kind with | 0 => .browser | 1 => .binding | _ => .general
      active := active != 0
      force := force == 1 }

def drawActions : Draws (List Str) := do
  let empty ← pickN 24
  let n ← pickN 2
  many (pick globs) (if empty == 0 then 0 else n + 1)

def reasonOr (default' : String) : Draws Str := do
  let given ← pickN 2
  pure (str (if given == 1 then "why" else default'))

def drawDeny : Draws DenyEntry := do
  let id ← pick overlayIds
  let actions ← drawActions
  let reason ← reasonOr "denied by the project overlay"
  let principal ← pick overlayPrincipals
  pure { id, actions, reason, principal }

def drawApproval : Draws ApprovalEntry := do
  let named ← pickN 2
  let id ← pick overlayIds
  let actions ← drawActions
  let reason ← reasonOr "human approval required by the project overlay"
  let principal ← pick overlayPrincipals
  pure { id := if named == 1 then some id else none, actions, reason, principal }

def drawReq : Draws Req := do
  let agent ← pick agents
  let action ← pick actions
  let tool ← pick contexts
  let score ← pick scores
  pure { agent, action, tool, score }

structure Case where
  parent  : Parent
  overlay : Overlay
  reqs    : List Req

def drawCase : Draws Case := do
  let rules ← many drawRule (← pickN 5)
  let pl : Limits :=
    { risk := ← pick risks, procs := ← pick procs, spawn := ← pick spawns, human := ← pick humans }
  let form ← pickN 32
  let deny ← many drawDeny (← pickN 3)
  let approval ← many drawApproval (← pickN 3)
  let ol : Limits :=
    { risk := ← pick overlayRisks, procs := ← pick procs, spawn := ← pick spawns,
      human := ← pick overlayHumans }
  let reqs ← many drawReq 4
  -- 0: unknown schema, 1: a `permit` key, 2: an unknown key
  pure ⟨⟨rules, pl⟩, ⟨2 < form, deny, approval, ol⟩, reqs⟩

def caseAt (i : Nat) : Case × List Nat :=
  let (c, _, trace) := (drawCase.run (mix (seed + i.toUInt64), [])).run
  (c, trace.reverse)

/-- `apply_browser_policy_rule` and `apply_binding_thread_rule` on these requests, all of which come
from a browser and carry a binding-thread mismatch. -/
def pred : Pred := fun kind id desc q =>
  match kind with
  | .browser => q.action == str spawn && desc == str "spawn guard"
  | .binding => q.action == str binding || q.action == id
  | .general => false

/-! ## Outcome text -/

def bit (b : Bool) : String := if b then "1" else "0"

def optStr (s : Option Str) : String :=
  match s with
  | some s => "=" ++ String.ofList s
  | none => "-"

def ruleText (r : RawRule) : String :=
  let kind := match r.kind with | .browser => "w" | .binding => "t" | .general => "g"
  let sev := match r.sev with | .advisory => "a" | .warning => "w" | .blocking => "b"
  let tag := match r.tag with | .none => "n" | .deny => "d" | .approval => "p"
  "|".intercalate [String.ofList r.id, String.ofList r.desc, kind ++ sev ++ tag ++ bit r.active ++
    bit r.force, optStr r.action, optStr r.tool, optStr r.principal]

def optNat (n : Option Nat) : String := (n.map toString).getD "-"

def limitsText (l : Limits) : String :=
  s!"{optNat l.risk},{optNat l.procs},{optNat l.spawn},{(l.human.map bit).getD "-"}"

def Case.pairs (c : Case) (e : Effective) : List (Nat × Nat) :=
  c.reqs.map fun q => (code (c.parent.policy.verdict pred q), code (e.policy.verdict pred q))

def Case.outcome (c : Case) : String :=
  match merge c.parent c.overlay with
  | none => "refused"
  | some e =>
    ";".intercalate (e.rules.map ruleText) ++ "#" ++ limitsText e.limits ++ "#" ++
      ",".intercalate ((c.pairs e).map fun (a, b) => s!"{a}{b}")

def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "usage: OverlayDrtGen <output file>")
  let out ← IO.FS.Handle.mk path .write
  out.putStrLn "# Generated by formal/tools/OverlayDrtGen.lean. Do not edit by hand."
  out.putStrLn s!"SEED\t{hex seed}"
  out.putStrLn s!"CASES\t{blocks * blockSize}"
  out.putStrLn s!"BLOCK_SIZE\t{blockSize}"
  for i in [0:goldCount] do
    let (c, trace) := caseAt i
    out.putStrLn s!"GOLD\t{i}\t{",".intercalate (trace.map toString)}\t{c.outcome}"
  let mut accepted := 0
  let mut raisedCount := 0
  let mut stricter := 0
  let mut looserOld := 0
  for b in [0:blocks] do
    let mut h := fnvInit
    for i in [0:blockSize] do
      let (c, _) := caseAt (b * blockSize + i)
      h := c.outcome.toUTF8.foldl (fun h byte => fnv h byte.toNat) h
      if let some e := merge c.parent c.overlay then
        accepted := accepted + 1
        if raised c.parent c.overlay then raisedCount := raisedCount + 1
        for (p, m) in c.pairs e do
          if p < m then stricter := stricter + 1
          if m < p then
            throw (IO.userError s!"case {b * blockSize + i} contradicts overlay_merge_tightens")
      if let some e := mergeOld c.parent c.overlay then
        looserOld := looserOld + (c.pairs e).countP fun (p, m) => m < p
    out.putStrLn s!"BLOCK\t{b}\t{hex h}"
  IO.println s!"cases={blocks * blockSize} accepted={accepted} raised={raisedCount} \
    verdicts stricter={stricter} looser=0; the merge before card 8c9a26e0: looser={looserOld}"
  if looserOld == 0 then throw (IO.userError "no case separates the merge from the old one")
