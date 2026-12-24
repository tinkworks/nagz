/-
What holds of `src/levels.rs`, whose translation by Aeneas is `Levels.lean`: for any number of settings, where the tests in
`src/levels.rs` try all of up to five. Written by hand, and checked by `scripts/proofs.sh`.

A translated function gives a `Result`: `= ok x` says that it returns `x`, and so that it neither panics nor runs forever.
-/
import Levels
open Aeneas Aeneas.Std Result

namespace levels

deriving instance DecidableEq for Level

/-- The setting is a `forbid`, of a group or of the lint. -/
def Set.forbids (s : Set) : Bool :=
  match s.level with
  | .Forbid => true
  | _ => false

@[simp] theorem is_forbid_eq (s : Set) : is_forbid s.level = ok s.forbids := by
  unfold is_forbid Set.forbids; cases s.level <;> rfl

/-- One attribute: `held` stays only when it is a `forbid` of the lint by its name and `next` is no `forbid`. -/
theorem after_attribute_eq (held next : Set) :
    after_attribute held next = ok (if held.forbids && !held.by_group && !next.forbids then held else next) := by
  unfold after_attribute
  cases h : held.forbids <;> cases g : held.by_group <;> cases n : next.forbids <;> simp [h, n]

/-- One flag: `held` stays when it is a `forbid`. -/
theorem after_flag_eq (held next : Set) : after_flag held next = ok (if held.forbids then held else next) := by
  unfold after_flag
  cases h : held.forbids <;> simp [h]

/-- Of attributes the last holds, unless the last `forbid` names the lint itself: then that one does. -/
theorem attributes (first : Set) (rest : List Set) :
    rest.foldlM after_attribute first =
      ok (match (first :: rest).reverse.find? Set.forbids with
        | some forbid => if forbid.by_group then rest.getLastD first else forbid
        | none => rest.getLastD first) := by
  induction rest generalizing first with
  | nil => cases f : first.forbids <;> simp [f, pure]
  | cons next rest ih =>
    rw [List.foldlM_cons, after_attribute_eq, bind_tc_ok, ih]
    -- What the settings after `next` say is the same on both sides; then it is `next`, then `first`.
    cases r : rest.reverse.find? Set.forbids with
    | some forbid =>
      have last (a b : Set) : rest.getLastD a = rest.getLastD b := by
        cases rest with
        | nil => simp at r
        | cons third rest => simp [List.getLast?_cons]
      simp only [List.reverse_cons, List.append_assoc, List.find?_append, r, Option.some_or]
      rw [last _ next]
      simp [List.getLast?_cons]
    | none =>
      cases f : first.forbids <;> cases g : first.by_group <;> cases n : next.forbids <;>
        simp [List.find?_append, List.getLast?_cons, r, f, g, n]

/-- Of flags the first `forbid` holds, and else the last flag. -/
theorem flags (first : Set) (rest : List Set) :
    rest.foldlM after_flag first = ok (((first :: rest).find? Set.forbids).getD (rest.getLastD first)) := by
  induction rest generalizing first with
  | nil => cases f : first.forbids <;> simp [f, pure]
  | cons next rest ih =>
    rw [List.foldlM_cons, after_flag_eq, bind_tc_ok, ih]
    cases f : first.forbids <;> simp [List.getLast?_cons, f]

/-- `-D warnings` raises what is below deny to deny, and nothing else changes the level of `warnings`. -/
theorem warnings_level_eq (set : Level) (deny_warnings : Bool) :
    warnings_level set deny_warnings =
      ok (if deny_warnings && (set = .Allow || set = .Warn) then .Deny else set) := by
  cases set <;> cases deny_warnings <;> simp [warnings_level]

/-- A lint at warn is reported at the level of `warnings`, and any other at its own. -/
theorem reported_eq (own warnings : Level) :
    reported own warnings = ok (if own = .Warn then warnings else own) := by
  cases own <;> simp [reported]

/-! What the proofs assume: the axioms of Lean's own library, and so neither `sorry` nor a statement taken for granted. -/

/-- info: 'levels.attributes' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms attributes
/-- info: 'levels.flags' depends on axioms: [propext, Classical.choice, Quot.sound] -/
#guard_msgs in #print axioms flags
/-- info: 'levels.warnings_level_eq' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms warnings_level_eq
/-- info: 'levels.reported_eq' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in #print axioms reported_eq

end levels
