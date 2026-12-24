//! How the levels that name a lint combine: which one of a manifest's, the command line's and the attributes' holds.
//!
//! [`crate::Config`] finds what each flag and attribute says of a lint, in their order, and takes one step here for each. The
//! module uses nothing outside of `core`, no closures and no strings, so that Aeneas can translate it on its own
//! (`charon rustc src/levels.rs`): the attributes under `not(aeneas)` are for the rest of nagz, and no step uses them.

/// What a lint does when it fires.
#[derive(Clone, Copy)]
#[cfg_attr(not(aeneas), derive(Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize))]
#[cfg_attr(not(aeneas), serde(rename_all = "lowercase"))]
pub enum Level {
    Allow,
    Warn,
    Deny,
    /// Like deny, and a nearer `#[allow]` can't lower it.
    Forbid,
}

/// A level that a manifest or an attribute sets, and whether it names a group rather than the lint.
#[derive(Clone, Copy)]
#[cfg_attr(not(aeneas), derive(Debug, PartialEq, Eq))]
pub(crate) struct Set {
    pub(crate) level: Level,
    pub(crate) by_group: bool,
}

fn is_forbid(level: Level) -> bool {
    matches!(level, Level::Forbid)
}

/// The setting after the attribute setting `next`, where `held` was: nothing lowers a `forbid` of the lint by its name, and
/// rustc only warns (`forbidden_lint_groups`) about what lowers a group's. The last of two `forbid`s is the one that says
/// which it is.
pub(crate) fn after_attribute(held: Set, next: Set) -> Set {
    if is_forbid(held.level) && !held.by_group && !is_forbid(next.level) { held } else { next }
}

/// The setting after the flag `next` of clippy's command line, where `held` was. A manifest's levels are such flags too. No flag
/// changes a `forbid`, one of a group's neither: the first says whether an attribute may lower it.
pub(crate) fn after_flag(held: Set, next: Set) -> Set {
    if is_forbid(held.level) { held } else { next }
}

/// The level of `warnings` before any attribute: what a manifest or a flag says, and at least deny under `-D warnings`.
pub(crate) fn warnings_level(set: Level, deny_warnings: bool) -> Level {
    match set {
        Level::Allow | Level::Warn if deny_warnings => Level::Deny,
        _ => set,
    }
}

/// The level that a lint at `own` is reported at: one at warn has that of `warnings`.
pub(crate) fn reported(own: Level, warnings: Level) -> Level {
    match own {
        Level::Warn => warnings,
        _ => own,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    const LEVELS: [Level; 4] = [Level::Allow, Level::Warn, Level::Deny, Level::Forbid];

    /// Every sequence of up to `most` settings, none left out: a level by a group's name or by the lint's.
    fn sequences(most: usize) -> Vec<Vec<Set>> {
        let one: Vec<Set> = LEVELS.iter().flat_map(|&level| [true, false].map(|by_group| Set { level, by_group })).collect();
        let mut all: Vec<Vec<Set>> = one.iter().map(|&s| vec![s]).collect();
        let mut last = all.clone();
        for _ in 1..most {
            last = last.iter().flat_map(|before| one.iter().map(|&s| [&before[..], &[s]].concat())).collect();
            all.extend_from_slice(&last);
        }
        all
    }

    /// The rule in one sentence, for one to five settings: the last setting holds, unless the last `forbid` names the lint itself.
    #[test]
    fn of_attributes_the_last_holds_but_for_a_forbid_of_the_lint() {
        for all in sequences(5) {
            let held = all[1..].iter().fold(all[0], |held, &next| after_attribute(held, next));
            let forbid = all.iter().rfind(|s| s.level == Level::Forbid).filter(|s| !s.by_group);
            assert_eq!(Some(&held), forbid.or(all.last()), "{all:?}");
        }
    }

    #[test]
    fn of_flags_the_first_forbid_holds_and_else_the_last() {
        for all in sequences(5) {
            let held = all[1..].iter().fold(all[0], |held, &next| after_flag(held, next));
            assert_eq!(Some(&held), all.iter().find(|s| s.level == Level::Forbid).or(all.last()), "{all:?}");
        }
    }

    #[test]
    fn warnings_is_for_what_is_at_warn_alone() {
        for level in LEVELS {
            assert_eq!(warnings_level(level, false), level);
            assert_eq!(warnings_level(level, true), level.max(Level::Deny));
            for warnings in LEVELS {
                assert_eq!(reported(level, warnings), if level == Level::Warn { warnings } else { level });
            }
        }
    }

    fn sha256(text: &str) -> String {
        let mut hash = String::new();
        for byte in ring::digest::digest(&ring::digest::SHA256, text.as_bytes()).as_ref() {
            let _ = write!(hash, "{byte:02x}");
        }
        hash
    }

    /// `proofs/levels/Levels.lean` is Aeneas's translation of the code above. Without a new one, what is said of it is said of
    /// other code.
    #[test]
    fn the_translation_is_of_this_code() {
        let code = include_str!("levels.rs").split("\n#[cfg(test)]\n").next().unwrap_or_default();
        let pinned = include_str!("../proofs/levels/levels.rs.sha256").trim();
        assert_eq!(pinned, sha256(code), "src/levels.rs changed: run `scripts/proofs.sh update`");
    }

    /// Lean isn't run here: `scripts/proofs.sh` writes these hashes once Lean has checked the proofs against the translation.
    #[test]
    fn the_proofs_are_the_ones_that_lean_checked() {
        let translation = sha256(include_str!("../proofs/levels/Levels.lean"));
        let proofs = sha256(include_str!("../proofs/levels/Proofs.lean"));
        let pinned = include_str!("../proofs/levels/lean.sha256");
        let found = format!("{translation}  Levels.lean\n{proofs}  Proofs.lean\n");
        assert_eq!(pinned, found, "a file of proofs/levels/ changed: run `scripts/proofs.sh update`");
    }
}
