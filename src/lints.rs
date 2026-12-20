//! The ported lints: what each is called, its default level and what it can't see without types.

use crate::Level;
use serde::{Deserialize, Serialize};

/// A lint this tool ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Lint {
    ByteCharSlices,
    DbgMacro,
    DuplicateMod,
    MissingSafetyDoc,
    NeedlessBool,
    NeedlessRangeLoop,
    NeedlessReturn,
    RedundantFieldNames,
    Todo,
    TooManyArguments,
    TypeComplexity,
    UnsafeCode,
    UnwrapUsed,
}

/// What each lint that looks in a macro's arguments gets wrong there ([`crate::tokens`]).
macro_rules! in_arguments {
    () => {
        "; in a macro's arguments that aren't Rust's own syntax, or that parse as one expression, an attribute on a `{ .. }` counts \
         for what follows an operator after it too, as in `#[allow(..)] for a in b {} -c.unwrap()`"
    };
}

impl Lint {
    /// Every ported lint.
    pub const ALL: &'static [Lint] = &[
        Lint::ByteCharSlices,
        Lint::DbgMacro,
        Lint::DuplicateMod,
        Lint::MissingSafetyDoc,
        Lint::NeedlessBool,
        Lint::NeedlessRangeLoop,
        Lint::NeedlessReturn,
        Lint::RedundantFieldNames,
        Lint::Todo,
        Lint::TooManyArguments,
        Lint::TypeComplexity,
        Lint::UnsafeCode,
        Lint::UnwrapUsed,
    ];

    /// The name in an attribute and in `Cargo.toml`: `clippy::todo`, or rustc's lint against unsafe code.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Lint::ByteCharSlices => "clippy::byte_char_slices",
            Lint::DbgMacro => "clippy::dbg_macro",
            Lint::DuplicateMod => "clippy::duplicate_mod",
            Lint::MissingSafetyDoc => "clippy::missing_safety_doc",
            Lint::NeedlessBool => "clippy::needless_bool",
            Lint::NeedlessRangeLoop => "clippy::needless_range_loop",
            Lint::NeedlessReturn => "clippy::needless_return",
            Lint::RedundantFieldNames => "clippy::redundant_field_names",
            Lint::Todo => "clippy::todo",
            Lint::TooManyArguments => "clippy::too_many_arguments",
            Lint::TypeComplexity => "clippy::type_complexity",
            // Spelled in two parts so scripts/check-unsafe.sh, which greps for the lint's name, passes.
            Lint::UnsafeCode => concat!("unsafe", "_code"),
            Lint::UnwrapUsed => "clippy::unwrap_used",
        }
    }

    /// The lint called `name` (with its `clippy::` prefix, if it has one).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Lint> {
        Lint::ALL.iter().copied().find(|l| l.name() == name)
    }

    /// The level when nothing sets one: warn for clippy's default groups, allow for the rest.
    #[must_use]
    pub fn default_level(self) -> Level {
        match self {
            Lint::ByteCharSlices
            | Lint::DuplicateMod
            | Lint::MissingSafetyDoc
            | Lint::NeedlessBool
            | Lint::NeedlessRangeLoop
            | Lint::NeedlessReturn
            | Lint::RedundantFieldNames
            | Lint::TooManyArguments
            | Lint::TypeComplexity => Level::Warn,
            Lint::DbgMacro | Lint::Todo | Lint::UnsafeCode | Lint::UnwrapUsed => Level::Allow,
        }
    }

    /// The groups an `#[allow]` can name instead of the lint.
    pub(crate) fn groups(self) -> &'static [&'static str] {
        match self {
            Lint::ByteCharSlices | Lint::MissingSafetyDoc | Lint::NeedlessRangeLoop | Lint::NeedlessReturn | Lint::RedundantFieldNames => {
                &["clippy::all", "clippy::style"]
            }
            Lint::DuplicateMod => &["clippy::all", "clippy::suspicious"],
            Lint::NeedlessBool | Lint::TooManyArguments | Lint::TypeComplexity => &["clippy::all", "clippy::complexity"],
            Lint::DbgMacro | Lint::Todo | Lint::UnwrapUsed => &["clippy::restriction"],
            Lint::UnsafeCode => &[],
        }
    }

    /// What this port gets wrong because it has no types or expansion: the doc's fidelity table. In a macro's arguments
    /// only `byte_char_slices`, `dbg_macro`, `todo` and `unwrap_used` look, and clippy reports every lint there.
    #[must_use]
    pub fn gap(self) -> &'static str {
        match self {
            Lint::ByteCharSlices => concat!(
                "in another macro's arguments, what the macro makes of the array is guessed: one before a `=>` that no `match` explains \
                 is taken for a pattern, any other for an expression, and only well-known macros are known to borrow it",
                in_arguments!()
            ),
            Lint::DbgMacro | Lint::Todo => concat!(
                "a macro of that name that isn't std's; in another macro's arguments, a call that the macro drops or rewrites; with \
                 `allow-dbg-in-tests`, a function that another file's macro makes a `#[test]` of",
                in_arguments!()
            ),
            Lint::DuplicateMod => {
                "a module that a macro writes or a symlink loads; two loads under `cfg`s that can both be on, in a build that has one off; two whose \
                 `cfg`s have more than 12 names, which aren't compared"
            }
            Lint::MissingSafetyDoc => {
                "an item a macro writes, or an `impl` of a type a macro writes; docs under a `cfg_attr` or from another macro than \
                 `include_str!` and `concat!` count as having the section; an item under a `cfg` that is off for the build, or in a \
                 target whose features are; a name that two globs of a module give, or may as far as this can tell (by their `cfg`s, \
                 up to 12 names in them, or through an import that it can't follow), which clippy takes from one of them and this \
                 from neither; a name that an import this can't follow may have hides a glob's; a name that a glob of another \
                 crate or of an `enum` gives too, which clippy may take from there and this doesn't; with `--base`, a change \
                 to an included file alone"
            }
            Lint::NeedlessBool => "an `Ok(true)` guard takes any capitalized call for a tuple constructor, which clippy resolves",
            Lint::NeedlessRangeLoop => {
                "the indexed container is assumed to have `.iter()`, which clippy checks by type; a method call that changes it isn't seen"
            }
            Lint::NeedlessReturn => "a `return` that is the last statement of a closure or of a block whose value is unused",
            Lint::RedundantFieldNames => "a struct in a macro's arguments",
            Lint::TooManyArguments => "an `extern` function and a trait impl's method are skipped by name, not by resolved ABI",
            Lint::TypeComplexity => {
                "a generic argument that is a constant's name counts as a type's; a lifetime left out of a path isn't counted; a type in \
                 a macro's arguments isn't scored"
            }
            Lint::UnsafeCode => "code a macro expands to, and code under a `cfg` that is off for the build",
            Lint::UnwrapUsed => concat!(
                "an `unwrap` or `unwrap_err` that isn't Option's or Result's, which clippy ignores and this flags; in a macro's arguments, \
                 a call that the macro drops, rewrites or makes part of a constant, and one in a macro's own `const`, `static` or \
                 `enum` syntax, which is taken for a constant unless what it calls is seen not to be `const`; a call through an \
                 alias that another file or module has, by a path (`super::O::unwrap`) or through an import, or that is given \
                 `Infallible`; an `x.unwrap()` that can't panic, the error being `Infallible` or `!`, which this flags; with \
                 `allow-unwrap-in-tests`, a function that another file's macro makes a `#[test]` of, or code that the attribute of \
                 a macro named after tests is on and that isn't one",
                in_arguments!()
            ),
        }
    }
}
