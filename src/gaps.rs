//! What each port of this family gets wrong, for [`Lint::gap`](crate::Lint::gap).

use crate::Lint;

/// What every lint that waits for the crate's exports gets wrong about macros.
macro_rules! exports {
    () => {
        "; an item that a `use` or a `mod` in a macro's tokens names has no finding, whether the macro exports it or not, and a \
         call of a `macro_rules!` that writes a `use` or a `mod`, or calls one that does, counts all its words the same, even \
         when the macro is never called or writes `pub(crate) use`; an item that a macro exports in another way is reported as \
         not exported: a proc macro's, a `macro_rules!` of another crate of the workspace, one imported under another name \
         (`use ex as ey`), or a file that `include!` loads; an item that a glob exports beside a name under a `cfg` that \
         shadows it in some builds (`pub use inner::*;` and `#[cfg(windows)] struct E;`) is answered for the builds here, and \
         has no finding where the `cfg` isn't known (`target_feature`, a name that a build script may set, a target of \
         `CARGO_BUILD_TARGET` that differs from this machine in it) or with `check-cfg-off`"
    };
}

/// The gap of one of the lints that say what an exported item lacks.
pub(crate) fn of_exported(lint: Lint) -> &'static str {
    match lint {
        Lint::ExhaustiveEnums | Lint::ExhaustiveStructs => {
            concat!(
                "an item that a proc macro writes, or a `macro_rules!` whose call isn't expanded, or one that starts with a `$vis` or a `$name` that the call gives (`$v fn f()`), or one with an argument in it that a call in another macro writes; one that an attribute may rewrite; a private field under a `cfg` that is off, which counts here; a `non_exhaustive` that a `cfg_attr` gives under a predicate that isn't known here (`target_feature`, a name that a build script may set) counts; a `pub` item in a file that no `mod` \
             reaches has no finding",
                exports!()
            )
        }
        Lint::MissingErrorsDoc => {
            concat!(
                "a function that a proc macro writes, or a `macro_rules!` whose call isn't expanded, or whose docs an attribute macro may give or change; an alias of `Result` that has another name, and a function that returns a future of one \
             without being an `async fn`; a type `Result` of another crate, or one that a macro writes, is taken for std's or an alias of it; with `check-private-items`, a function that nothing can export and that returns a \
             `Result` which its file alone doesn't show to be std's; a `pub` item in a file that no `mod` reaches has no finding",
                exports!()
            )
        }
        Lint::MissingInlineInPublicItems => {
            concat!(
                "a function that a proc macro writes, or a `macro_rules!` whose call isn't expanded, or one that starts with a `$vis` or a `$name` that the call gives (`$v fn f()`), or one with an argument in it that a call in another macro writes; one that an attribute may rewrite, and one in an `impl` in a function's body; an `inline` that a `cfg_attr` gives under a predicate that isn't known here (`target_feature`, a name that a build script may set) counts; an `impl` of a trait for a type that such a macro \
             writes; a `pub` item in a file that no `mod` reaches has no finding",
                exports!()
            )
        }
        _ => "",
    }
}

/// The gap of one of the lints that name items, their names or their `impl`s.
pub(crate) fn of(lint: Lint) -> &'static str {
    match lint {
        Lint::BoxCollection => {
            concat!(
                "a `Box` in a type that another lint of clippy's pass over types stops at (`Vec<Box<T>>` when the size of `T` is small, \
             `Rc<Box<T>>` when it is sized), which this takes for none, or leaves out when it can't tell; an alias, or a name that a \
             path into the crate leads to; a file with a glob of the crate (`use super::*`) has none, since the glob may give the \
             name of the type, which this doesn't look for; a `pub` item in a file that no `mod` reaches has no finding; a file that `include!` loads in another crate, a build script, where its `pub` items aren't exported",
                exports!()
            )
        }
        Lint::RcBuffer | Lint::RcMutex => {
            concat!(
                "an alias, or a name that a path into the crate or an import by another name leads to; a file with a glob of the crate (`use super::*`) has none, \
             since the glob may give the name of the type; a type in another that this can't tell of, at which another lint of clippy's pass over types may stop; a `pub` item in a \
             file that no `mod` reaches has no finding; a file that `include!` loads in another crate, a build script, where its `pub` items aren't exported",
                exports!()
            )
        }
        Lint::DisallowedNames => {
            "a name in a macro's arguments or that a macro writes; an identifier pattern that is a constant or a unit or tuple struct of \
             another file or module, or that a glob or an import brings in, which clippy takes for no binding"
        }
        Lint::DuplicateUnderscoreArgument => {
            "a function that a macro writes, and that in a `macro_rules!`, which clippy reports where it is written"
        }
        Lint::EnumVariantNames | Lint::UpperCaseAcronyms => {
            concat!(
                "a `pub` item that a proc macro writes, or a `macro_rules!` whose call isn't expanded, or one in a module that a definition writes, and one in a `macro_rules!`, which clippy reports where it is written; a `pub` item in a file \
             that no `mod` reaches (one a macro declares) is taken for one the crate exports, and has no finding; a file that `include!` loads in another crate, a build script, where its `pub` items aren't exported",
                exports!()
            )
        }
        Lint::ExtraUnusedTypeParameters => {
            concat!(
                "a function that a macro writes, and one in a `macro_rules!`, which clippy reports where it is written; a body of macros that \
             may expand to nothing is taken for an empty one; more than eight unused parameters with a trait that may be the crate's, one of them private, leave the whole function out; a bound by a trait of the crate that a glob or a re-export of std's leads \
             to, whose exports this can't settle, keeps the parameter from being reported",
                exports!()
            )
        }
        Lint::ItemsAfterTestModule => {
            "an item that a macro writes after the module, which clippy takes for a reason to say nothing (a macro call there makes this say \
             nothing too, whatever it writes); a module under a `cfg` for a `feature` that is off, which makes this say nothing; a `cfg_attr` that \
             gives a test under a predicate that isn't known here, which does too: `target_feature`, a `feature` that only \
             some builds of the package have, a target of `CARGO_BUILD_TARGET` that differs from this machine in it; a module whose \
             `cfg(test)` a `cfg_attr` gives under such a predicate, which makes this say nothing of it and of a later test module; a test module \
             under a `cfg` with such a predicate, which makes this say nothing of a later one that is clippy's first where the build here leaves the \
             other out; and an item that \
             such a predicate leaves out, which is a finding all the same"
        }
        Lint::MainRecursion => {
            "a program whose root says `no_std` or `no_main` under a `cfg_attr` that settles it either way; an alias of `main` that a \
             `pub use` of another file gives; a call in a macro's arguments other than std's; a block that has a name `main` of its own \
             anywhere in it is left alone for the whole of it"
        }
        Lint::ManualNonExhaustive => {
            concat!(
                "an enum whose hidden variant is built where this can't see: a macro's tokens, an import of it under another name, an \
             unqualified use of one of that name (of any enum), or a derive that isn't std's, which are all taken for building it; \
             a crate that has, outside tests, an `include!`, a `#[path]` in a body, or a macro called in the place of an item that \
             has a `path = ..`, or may load a file that isn't there or isn't listed (behind a link, in `src/target/`), has no finding, and with such a macro each file beside the crate's counts as one of it, a test's too; a crate that lacks the file of a `mod` has no finding, under a `cfg` that is off as well; what a macro \
             of another package writes by itself (the variant, of any enum, an `include!`, a `mod`) counts when a `path = ..` names that package and it is in the tree, \
             also when only a macro of that name in the package's tests does; \
             else, and in a file outside of the directory of that package's `lib.rs`, it isn't seen, and the enum is reported; \
             `rust-version` in Cargo.toml and `#![clippy::msrv]` before 1.40; a `pub` item in a file that no `mod` reaches (one a macro \
             declares) has no finding; a file that `include!` loads in another crate, a build script, where its `pub` items aren't exported",
                exports!()
            )
        }
        Lint::ModuleInception => {
            "a module that a call gives a macro and that has a file of its own, or that it gives a proc macro or a `macro_rules!` whose call isn't expanded; a `mod` in a function's \
             body that loads a file"
        }
        Lint::MutFromRef => {
            "a lifetime that a path leaves out (`Ref<T>`), which the compiler counts among the parameters' and this doesn't; a macro of the \
             crate that writes the `unsafe` block, and one in an `async fn`'s or an `impl Trait`'s result"
        }
        Lint::PartialeqNeImpl | Lint::ToStringTraitImpl => {
            "an `impl` that a macro writes, and one in a `macro_rules!`, which clippy reports where it is written; for `partialeq_ne_impl` one that a \
             `cfg_attr` may give `automatically_derived` where nagz can't tell whether the run here has it; a trait that a glob \
             of the crate (`use super::*`) or a path into the crate (`use crate::prelude::ToString`) leads to, which this takes for \
             another: a file with a glob of the crate has no finding, since the glob may give the name"
        }
        Lint::SerdeApiMisuse => {
            "an `impl` that a macro writes; `Visitor` by a path into the crate, or a dependency that renames serde; a file with a glob of the crate (`use super::*`) \
             has no finding, since the glob may give the name; clippy needs serde \
             among the crate's dependencies, and this doesn't read them"
        }
        Lint::SuspiciousArithmeticImpl | Lint::SuspiciousOpAssignImpl => {
            "a method that has a macro in it, whose expansion may have more operators (clippy counts what it expands to); an `impl` \
             that a macro writes; an operator trait that a path into the crate leads to"
        }
        Lint::ToplevelRefArg => {
            "code that a macro writes, and that in a `macro_rules!`, which clippy reports where it is written; a pattern in a macro's \
             arguments; `ref_patterns` turned on by a `--force-warn`"
        }
        _ => "",
    }
}
