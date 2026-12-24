/-!
# WeftGov.Glob — selectors and globs

Model of `selector_matches` (`crates/clawft-kernel/src/governance.rs`) and `globs_overlap`
(`governance_overlay.rs`): an exact string, or a prefix followed by ONE trailing `*`. Any other `*`
is an ordinary character, as in Rust. Strings are lists of characters; Rust compares UTF-8 bytes,
which gives the same prefixes and equalities for valid UTF-8.
-/

namespace WeftGov

abbrev Str := List Char

/-- `strip_suffix('*')`. -/
def stem? (g : Str) : Option Str :=
  if g.getLast? = some '*' then some g.dropLast else none

/-- `selector_matches`: the empty selector matches everything. -/
def selMatches (sel x : Str) : Bool :=
  sel.isEmpty ||
    match stem? sel with
    | some p => p.isPrefixOf x
    | none => sel == x

/-- `globs_overlap`. Unlike `selMatches` it has no case for the empty selector. -/
def globsOverlap (a b : Str) : Bool :=
  match stem? a, stem? b with
  | some pa, some pb => pb.isPrefixOf pa || pa.isPrefixOf pb
  | some pa, none => pa.isPrefixOf b
  | none, some pb => pb.isPrefixOf a
  | none, none => a == b

/-- For non-empty globs, `globs_overlap` is exact: it holds precisely when some string matches both. -/
theorem globsOverlap_iff {a b : Str} (ha : a ≠ []) (hb : b ≠ []) :
    globsOverlap a b = true ↔ ∃ x, selMatches a x = true ∧ selMatches b x = true := by
  have ea : a.isEmpty = false := by simpa using ha
  have eb : b.isEmpty = false := by simpa using hb
  unfold globsOverlap selMatches
  rw [ea, eb]
  cases stem? a with
  | none =>
    cases stem? b with
    | none => simpa using eq_comm
    | some pb => simp
  | some pa =>
    cases stem? b with
    | none => simp
    | some pb =>
      simp only [Bool.or_eq_true, Bool.false_or, List.isPrefixOf_iff_prefix]
      constructor
      · rintro (h | h)
        · exact ⟨pa, List.prefix_rfl, h⟩
        · exact ⟨pb, h, List.prefix_rfl⟩
      · rintro ⟨x, h₁, h₂⟩
        exact (List.prefix_or_prefix_of_prefix h₁ h₂).symm

/-- It is NOT exact for an empty selector, which the engine reads as "any action". -/
theorem globsOverlap_misses_empty :
    globsOverlap ['x'] [] = false ∧ selMatches ['x'] ['x'] = true ∧ selMatches [] ['x'] = true := by
  decide

end WeftGov
