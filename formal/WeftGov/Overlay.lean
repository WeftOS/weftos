import WeftGov.Verdict
import WeftGov.Glob

/-!
# WeftGov.Overlay — model of the project-overlay merge (A3)

Models `governance_overlay::merge` (`crates/clawft-kernel/src/governance_overlay.rs`) together with
the pure merge it calls (`crates/clawft-types/src/config/overlay.rs`), and what a project kernel does
with the result (`overlay_runtime.rs`: rules, threshold and human-approval flag go to the engine).
Definitions only; the theorems are in `OverlayTighten.lean` and `OverlayHash.lean`.

Abstractions (see `formal/SPEC-GAPS.md`):
* a threshold is the IEEE-754 bit pattern of a non-negative `f64`, on which the order of the numbers
  is the order of `Nat`. NaN and negative overlay values have a bit pattern above `one`, so the range
  check refuses them as Rust does (`-0.0` is the exception; read it as `0.0`);
* a request's score is `none` when it is unreadable or not finite, which the engine counts as over
  every threshold (card `664c81f2`);
* whether a browser or binding-thread rule fires is an arbitrary function `Pred` of the rule's kind,
  id and description and the request: everything those two Rust functions read;
* a refusal is `none`: which error is reported, and in which order, is not modelled.
-/

namespace WeftGov

/-! ## Rules, requests, policies -/

/-- `GovernanceRule`, minus `branch` and `reference_url`, which nothing here reads. -/
structure RawRule where
  id        : Str
  desc      : Str
  kind      : Kind
  sev       : Sev
  active    : Bool
  tag       : Tag
  action    : Option Str
  tool      : Option Str
  principal : Option Str
  force     : Bool
  deriving DecidableEq, Repr

structure Req where
  agent  : Str
  action : Str
  /-- `context["tool"]`, else `context["gate_action"]`, else empty. -/
  tool   : Str
  score  : Option Nat

abbrev Pred := Kind → Str → Str → Req → Bool

/-- Bits of `1.0`. -/
def one : Nat := 0x3FF0000000000000

/-- Bits of `DEFAULT_RISK_THRESHOLD` (0.7). -/
def defaultRisk : Nat := 0x3FE6666666666666

def exceeds (q : Req) (risk : Nat) : Bool :=
  match q.score with
  | some s => decide (risk < s)
  | none => true

def idChar (c : Char) : Bool :=
  c.isAlphanum || c == '.' || c == '_' || c == '-' || c == ':'

/-- `valid_principal_selector`. A valid selector is ASCII, so its length in bytes is its length. -/
def validPrincipal (s : Str) : Bool :=
  !s.isEmpty && s.length ≤ 128 && ((stem? s).getD s).all fun c => idChar c || c == '@'

/-- The principal test of `selectors_match`: an unreadable selector matches everyone. -/
def principalMatches (sel : Option Str) (agent : Str) : Bool :=
  match sel with
  | some s => !validPrincipal s || selMatches s agent
  | none => true

def optMatches (sel : Option Str) (x : Str) : Bool :=
  match sel with
  | some s => selMatches s x
  | none => true

/-- `rule.active && rule.selectors_match(request)`. -/
def RawRule.selects (q : Req) (r : RawRule) : Bool :=
  r.active && principalMatches r.principal q.agent && optMatches r.action q.action &&
    optMatches r.tool q.tool

def RawRule.toRule (pred : Pred) (q : Req) (r : RawRule) : Rule :=
  ⟨r.kind, r.sev, r.tag, pred r.kind r.id r.desc q, r.force⟩

/-- The rules the engine loop sees for this request. -/
def visible (pred : Pred) (q : Req) (rs : List RawRule) : List Rule :=
  (rs.filter (·.selects q)).map (·.toRule pred q)

/-- What a `GovernanceEngine` is built from. -/
structure Policy where
  rules : List RawRule
  risk  : Nat
  human : Bool

/-- `GovernanceEngine::evaluate` on a policy: selectors, threshold and verdict together. -/
def Policy.verdict (pred : Pred) (P : Policy) (q : Req) : Verdict :=
  evaluate P.human (exceeds q P.risk) (visible pred q P.rules)

/-! ## Inputs of the merge -/

structure Limits where
  risk  : Option Nat
  procs : Option Nat
  spawn : Option Nat
  human : Option Bool
  deriving DecidableEq, Repr

structure Parent where
  rules  : List RawRule
  limits : Limits

/-- One `[[deny]]` entry. `reason` is already defaulted. -/
structure DenyEntry where
  id        : Str
  actions   : List Str
  reason    : Str
  principal : Option Str
  deriving DecidableEq

/-- One `[[require_approval]]` entry. -/
structure ApprovalEntry where
  id        : Option Str
  actions   : List Str
  reason    : Str
  principal : Option Str
  deriving DecidableEq

structure Overlay where
  /-- `schema == 1` and no key the format does not define (`permit`, `deactivate`, ...). -/
  wellFormed : Bool
  deny       : List DenyEntry
  approval   : List ApprovalEntry
  limits     : Limits

structure Effective where
  rules  : List RawRule
  limits : Limits

/-- The engine a kernel builds from rules and limits (`Effective::risk_threshold`,
`Effective::human_approval`, with the runtime's defaults). -/
def policyOf (rules : List RawRule) (l : Limits) : Policy :=
  ⟨rules, l.risk.getD defaultRisk, l.human.getD false⟩

def Parent.policy (p : Parent) : Policy := policyOf p.rules p.limits
def Effective.policy (e : Effective) : Policy := policyOf e.rules e.limits

/-! ## Validation -/

/-- `char::is_whitespace` (Unicode White_Space). -/
def isSpace (c : Char) : Bool :=
  let n := c.toNat
  (9 ≤ n && n ≤ 13) || n == 0x20 || n == 0x85 || n == 0xA0 || n == 0x1680 ||
    (0x2000 ≤ n && n ≤ 0x200A) || n == 0x2028 || n == 0x2029 || n == 0x202F || n == 0x205F ||
    n == 0x3000

def trim (s : Str) : Str := ((s.dropWhile isSpace).reverse.dropWhile isSpace).reverse

/-- `norm_id`. -/
def normId (s : Str) : Str := (trim s).map Char.toLower

/-- `check_id`. Its alphabet has no whitespace, so the `id == id.trim()` test adds nothing. -/
def validId (s : Str) : Bool := !s.isEmpty && s.all idChar

def validGlob (g : Str) : Bool :=
  !g.isEmpty && !((stem? g).getD g).contains '*' && !g.any isSpace

def actionsOk (l : List Str) : Bool := !l.isEmpty && l.all validGlob

def principalOk (p : Option Str) : Bool :=
  match p with
  | some s => validPrincipal s
  | none => true

def riskOk (r : Option Nat) : Bool :=
  match r with
  | some x => decide (x ≤ one)
  | none => true

/-- `tighten_num` accepts: the overlay does not raise a number the parent set. -/
def fits (p o : Option Nat) : Bool :=
  match p, o with
  | some p, some o => decide (o ≤ p)
  | _, _ => true

/-- Parent threshold with the engine default filled in, as `merge` does before comparing. -/
def Parent.risk (p : Parent) : Nat := p.limits.risk.getD defaultRisk

def limitsOk (p : Parent) (o : Limits) : Bool :=
  riskOk p.limits.risk && riskOk o.risk && fits (some p.risk) o.risk &&
    fits p.limits.procs o.procs && fits p.limits.spawn o.spawn &&
    !(p.limits.human == some true && o.human == some false) &&
    (o.procs <|> p.limits.procs) != some 0

def mergeLimits (p : Parent) (o : Limits) : Limits where
  risk := some (o.risk.getD p.risk)
  procs := o.procs <|> p.limits.procs
  spawn := o.spawn <|> p.limits.spawn
  human := match p.limits.human, o.human with
    | none, none => none
    | a, b => some (a.getD false || b.getD false)

/-! ## The rules an overlay adds -/

def nat (n : Nat) : Str := (toString n).toList

/-- `selector_rule`: a general blocking rule that fires on the action alone. -/
def selectorRule (id glob reason : Str) (tag : Tag) (principal : Option Str) : RawRule where
  id := id
  desc := reason
  kind := .general
  sev := .blocking
  active := true
  tag := tag
  action := some glob
  tool := none
  principal := principal
  force := true

def globId (base : Str) (count n : Nat) : Str :=
  if count == 1 then base else base ++ ['['] ++ nat n ++ [']']

/-- `expand`: one rule per glob; the id is `base`, or `base[n]` when there are several. -/
def expand (base : Str) (actions : List Str) (reason : Str) (tag : Tag) (principal : Option Str) :
    List RawRule :=
  actions.zipIdx.map fun (g, n) =>
    selectorRule (globId base actions.length n) g reason tag principal

def DenyEntry.rules (d : DenyEntry) : List RawRule :=
  expand d.id d.actions d.reason .deny d.principal

/-- The `k`-th candidate base id of the `i`-th approval entry: `overlay.approval[i]`, then `…#2`,
`…#3`. -/
def approvalId (i k : Nat) : Str :=
  "overlay.approval[".toList ++ nat i ++ [']'] ++ (if k == 0 then [] else '#' :: nat (k + 1))

/-- `unnamed_approval_id`: the first candidate whose rule ids the parent does not hold. The Rust
loops; `taken.length + 1` candidates are enough because no two share a rule id. The fallback is
therefore never used (not proved), and the collision check would refuse it. -/
def freeApprovalId (taken : List Str) (i count : Nat) : Str :=
  (((List.range (taken.length + 1)).map (approvalId i)).find? fun base =>
    (List.range count).all fun n => !taken.contains (normId (globId base count n))).getD
      (approvalId i 0)

/-- `taken` is the parent's rule ids, which only an entry without an id looks at. -/
def ApprovalEntry.rules (taken : List Str) (a : ApprovalEntry) (i : Nat) : List RawRule :=
  expand (a.id.getD (freeApprovalId taken i a.actions.length)) a.actions a.reason .approval
    a.principal

def Overlay.added (o : Overlay) (taken : List Str) : List RawRule :=
  o.deny.flatMap DenyEntry.rules ++ o.approval.zipIdx.flatMap fun (a, i) => a.rules taken i

/-! ## The merge -/

def Parent.ids (p : Parent) : List Str := p.rules.map fun r => normId r.id

/-- The parent denies `parent_view` sees: active, blocking, `force_on_match`, general, no tool
selector, an action selector, and not tagged as an approval. The principal is ignored. -/
def RawRule.denyGlob? (r : RawRule) : Option Str :=
  if r.active && r.sev == .blocking && r.force && r.kind == .general && r.tool.isNone &&
      r.tag != .approval
  then r.action else none

def Parent.denyGlobs (p : Parent) : List Str := p.rules.filterMap RawRule.denyGlob?

def Overlay.ids (o : Overlay) : List Str :=
  o.deny.map (·.id) ++ o.approval.filterMap (·.id)

def Overlay.approvalGlobs (o : Overlay) : List Str := o.approval.flatMap (·.actions)

/-- Checks on the overlay alone. -/
def Overlay.shapeOk (o : Overlay) : Bool :=
  o.wellFormed && o.ids.all validId && decide (o.ids.map normId).Nodup &&
    o.deny.all (fun d => actionsOk d.actions && principalOk d.principal) &&
    o.approval.all (fun a => actionsOk a.actions && principalOk a.principal)

/-- Checks of the overlay and its rules against the parent's rules. -/
def Overlay.fitsRules (o : Overlay) (p : Parent) : Bool :=
  o.ids.all (fun i => !p.ids.contains (normId i)) &&
    decide ((o.added p.ids).map fun r => normId r.id).Nodup &&
    (o.added p.ids).all (fun r => !p.ids.contains (normId r.id)) &&
    o.approvalGlobs.all fun g => p.denyGlobs.all fun d => !globsOverlap g d

def accepts (p : Parent) (o : Overlay) : Bool :=
  o.shapeOk && o.fitsRules p && limitsOk p o.limits

/-- The overlay turned the engine-wide human-approval flag on; the parent had it off. -/
def raised (p : Parent) (o : Overlay) : Bool :=
  (mergeLimits p o.limits).human == some true && p.limits.human != some true

/-- What `merge` does to each parent rule when the flag is raised: every blocking rule becomes a
hard deny, except a GENERAL approval rule. The engine never reads the approval tag on a browser or
binding-thread rule; there it is an ordinary block. -/
def hardenFixed (r : RawRule) : RawRule :=
  if r.sev == .blocking && !(r.tag == .approval && r.kind == .general) then
    { r with tag := .deny }
  else r

/-- The hardening step before card `8c9a26e0`, which did not look at the rule KIND. Kept as the
documented hazard (`overlay_mergeOld_can_loosen`); nothing in the Rust does this now. -/
def hardenOld (r : RawRule) : RawRule :=
  if r.sev == .blocking && r.tag != .approval then { r with tag := .deny } else r

/-- The merge, with the hardening step as a parameter so that variants can be compared. -/
def mergeWith (h : RawRule → RawRule) (p : Parent) (o : Overlay) : Option Effective :=
  if accepts p o then
    some ⟨(if raised p o then p.rules.map h else p.rules) ++ o.added p.ids, mergeLimits p o.limits⟩
  else none

/-- `governance_overlay::merge` as it is in the Rust. -/
def merge : Parent → Overlay → Option Effective := mergeWith hardenFixed

/-- The merge before card `8c9a26e0`. -/
def mergeOld : Parent → Overlay → Option Effective := mergeWith hardenOld

end WeftGov
