import Lean
import WeftGov

/-! Axiom audit, decided inside Lean from the environment (no hand-written theorem list).

It takes every declaration that lives in a `WeftGov` module or namespace (theorems, definitions,
private and generated ones alike) and fails if
* the project declares an `axiom`,
* any of them depends on an axiom other than `propext`, `Quot.sound`, `Classical.choice`
  (so `sorryAx`, `Lean.ofReduceBool` and the `native_decide` auxiliary axioms all fail),
* a `.lean` file under `WeftGov/` is not imported, and so would go unchecked,
* no theorem is found at all.

Run through `tools/axiom-audit.sh`, which builds first: this reads the compiled `.olean` files. -/

open Lean Elab Command

private def permitted : List Name := [``propext, ``Quot.sound, ``Classical.choice]

/-- Module names of every `.lean` source of the library, from the files on disk. -/
private partial def sourceModules (dir : System.FilePath) (pre : Name) : IO (Array Name) := do
  let mut out := #[]
  for e in ← dir.readDir do
    if ← e.path.isDir then
      out := out ++ (← sourceModules e.path (.str pre e.fileName))
    else if e.path.extension == some "lean" then
      out := out.push (.str pre (e.path.fileStem.getD e.fileName))
  pure out

run_cmd do
  let env ← getEnv
  let mods := env.header.moduleNames
  let mut failures : Array MessageData := #[]
  for m in ← sourceModules "WeftGov" `WeftGov do
    unless mods.contains m do
      failures := failures.push m!"source module {m} is not imported by WeftGov.lean: unchecked"
  let inProject (n : Name) : Bool :=
    match env.getModuleIdxFor? n with
    | some i => (mods[i.toNat]!).getRoot == `WeftGov
    | none => false
  let targets := env.constants.fold (init := (#[] : Array Name)) fun acc n _ =>
    if inProject n || (`WeftGov).isPrefixOf n then acc.push n else acc
  let mut theorems : Array Name := #[]
  let mut used : Array Name := #[]
  for n in targets.qsort Name.lt do
    match env.find? n with
    | some (.axiomInfo _) => failures := failures.push m!"project declares an axiom: {n}"
    | some (.thmInfo _) =>
      -- count only theorems written in the sources, not compiler-generated lemmas
      if !n.isInternalDetail && (← liftCoreM <| findDeclarationRanges? n).isSome then
        theorems := theorems.push n
    | _ => pure ()
    let axioms ← liftCoreM <| collectAxioms n
    used := used ++ axioms.filter (!used.contains ·)
    let bad := axioms.filter (!permitted.contains ·)
    unless bad.isEmpty do
      failures := failures.push m!"{n} depends on forbidden axioms: {bad.toList}"
  if theorems.isEmpty then
    failures := failures.push m!"found zero theorems: the audit is looking at nothing"
  unless failures.isEmpty do
    throwError "AXIOM AUDIT FAILED\n{MessageData.joinSep failures.toList "\n"}"
  for n in theorems do
    logInfo m!"theorem {n}"
  for n in used.qsort Name.lt do
    logInfo m!"axiom {n}"
  logInfo m!"AUDIT OK: {theorems.size} theorems, {targets.size} declarations, \
    only {permitted} used"
