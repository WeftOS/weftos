import WeftGov.Verdict

/-!
# WeftGov.DrtCase — input generation shared by the differential-test vector tools

Used by `tools/DrtGen.lean` and `tools/MergeDrtGen.lean`; nothing here is a claim about the engine.
Mirrored in Rust by `crates/clawft-kernel/tests/support/drt_rules.rs`.
-/

namespace WeftGov.Drt

open WeftGov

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

def drawRule : Gen Drawn := do
  let kind ← draw 3
  let sev ← draw 8
  let tag ← draw 4
  let pred ← draw 2
  let force ← draw 2
  let sel ← draw 16
  let active ← draw 8
  pure ⟨kind, sev, tag, pred, force, sel, active⟩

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

def Drawn.enc (d : Drawn) : String :=
  s!"{d.kind}{d.sev}{d.tag}{d.pred}{d.force}.{d.sel}.{d.active}"

/-! ## Digests -/

def fnvInit : UInt64 := 0xCBF29CE484222325

def fnv (h : UInt64) (b : Nat) : UInt64 := (h ^^^ b.toUInt64) * 0x100000001B3

def hex (n : UInt64) : String := String.ofList (Nat.toDigits 16 n.toNat)

end WeftGov.Drt
