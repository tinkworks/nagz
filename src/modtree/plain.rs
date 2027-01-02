//! What others see of a file's summary: each list whole, as it was before the crate itself shared them ([`crate::trail`]).
//!
//! The crate reads the types of the same names in [`super`]. What its cache writes is of this form, a declaration at a time.

use super::{Inline, Loaders};
use crate::syntax::arguments::StdNames;
use serde::{Deserialize, Serialize};

/// What a file inherits from the modules above it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Inherited {
    /// The attributes above the file, outermost first, as `allow(clippy::x)` (no `#`, brackets or
    /// spaces), and `cfg(all(test,..))`: those that set the level of a lint nagz knows or leave it out of a build. The file's own inner attributes aren't here: the file has those.
    pub attrs: Vec<String>,
    /// The file is compiled only for tests, where a `cfg_attr(test, ..)` applies: it is an integration test's, or a
    /// module above it has a `#[cfg(..)]` that needs `test`.
    pub test: bool,
    /// The file is what clippy calls test code, which `allow-unwrap-in-tests` and the like are about: a module above it
    /// has a `#[cfg(test)]` and nothing more in that `cfg`, or its crate is in the workspace's own `tests` directory.
    pub test_code: bool,
    /// A module above the file has a `#[cfg(test)]` and nothing more in that `cfg`, wherever its crate is.
    pub cfg_test: bool,
}

impl Inherited {
    /// Whether nothing is inherited.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.attrs.is_empty() && !self.test && !self.test_code
    }
}

/// One `mod name;` in a file: where it is and what it hands down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModDecl {
    /// The inline modules around it, outermost first.
    pub inline: Vec<String>,
    /// The `#[path]` of each of them that has one, at its place in `inline`: the directory of its modules.
    #[serde(default)]
    pub inline_paths: Vec<Option<String>>,
    pub name: String,
    /// `#[path = ".."]`, if it has one.
    pub path: Option<String>,
    /// The paths that a `cfg_attr` may give it, each with the predicate that gives it.
    pub cfg_paths: Vec<(String, String)>,
    /// The kept attributes of the inline modules around it and of the declaration itself.
    pub above: Inherited,
    /// How many of the last in `above` are the declaration's own.
    pub own: usize,
    /// It is `pub`, or an inline module around it is.
    pub public: bool,
    /// It or an inline module around it has a `#[macro_use]`: the file's macros reach what follows it.
    pub macro_use: bool,
    /// The predicates of every `cfg` on it and on the inline modules around it, `#![cfg(..)]`s in them included.
    #[serde(default)]
    pub cfgs: Vec<String>,
    /// It and every inline module around it is plain `pub`, or handed on by a `pub use name::*;`: nothing in it is private to
    /// a module of this file.
    #[serde(default)]
    pub open: bool,
    /// The declaration has `#[doc(hidden)]`, or a `cfg_attr` that may give it: clippy reads the declaration's attributes and the
    /// file's inner docs as one list, and skips the docs of what is hidden.
    #[serde(default)]
    pub hidden: bool,
}

/// What other files need of one file: its kept inner attributes, its `mod name;`s and the names of std's macros that it
/// gives to its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// What the file's own `#![..]`s hand down to its modules, and say of its `mod` in another file.
    pub inner: Inherited,
    /// The predicates of the file's own `#![cfg(..)]`s.
    #[serde(default)]
    pub cfgs: Vec<String>,
    pub mods: Vec<ModDecl>,
    /// The `mod name;`s written among the tokens of the macros called or defined where items are, as `cfg_if!` has them. Where
    /// each is counts, and the levels written on it: nobody knows what the macro makes of the rest, so nothing else is handed down.
    ///
    /// It has no `serde(default)`: a build that doesn't know the field writes a cache back without it, and such a cache must not
    /// answer that there are none.
    pub in_macros: Vec<ModDecl>,
    /// Each `include!` of a file in `OUT_DIR` where items are, as a `mod` with no name in its place: a build script may write
    /// `mod`s there ([`crate::generated`]). It has no `serde(default)` for the reason above.
    pub made: Vec<ModDecl>,
    pub macros: StdNames,
    /// It has no `serde(default)` for the reason above.
    pub loaders: Loaders,
    /// The text has a `macro_rules!`, which a file that renames a macro of std's may not know the names of.
    pub has_rules: bool,
    /// Where its `macro_rules!` and its `mod`s are among its items ([`crate::shared_macros`]). A change of these alone reaches no other
    /// file by itself. It has no `serde(default)` for the reason above.
    pub scopes: Scopes,
    /// Not every `mod` is here: the file's inline modules have more paths by their `cfg_attr`s than nagz follows. A
    /// [`Cache`](crate::Cache) doesn't keep such a summary, so that each run says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// The macros and the modules that a file has among its items, in their order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scopes {
    /// The file has a `#![macro_use]`, in a `cfg_attr` too: its `mod` hands its macros on.
    pub macro_use: bool,
    pub items: Vec<Scoped>,
}

/// One of [`Scopes`]. Places are in bytes. `sure` is whether every build that has the file has it, as far as the `cfg`s on it say.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scoped {
    /// A `macro_rules!`, without its attributes.
    Rules {
        name: String,
        at: std::ops::Range<u32>,
        sure: bool,
        /// It has a `#[macro_export]`, in a `cfg_attr` too: the crate's root has it by its path.
        exported: bool,
    },
    /// What a `use` that others may name it by gives a name to: its path as it is written, and the name. `None` for a `*`. Not one with
    /// a capital, as few macros have one and most types do.
    Use {
        path: Vec<String>,
        name: Option<String>,
        sure: bool,
    },
    /// What a `use` without a visibility gives a name to, in a module where a `*` with one is: the name comes before what the `*` has, here
    /// and in the modules below.
    Hidden {
        name: String,
    },
    /// The `mod name;` at this place in [`Summary::mods`].
    File {
        module: usize,
        end: u32,
        macro_use: bool,
        sure: bool,
    },
    /// `mod name {`, whose items follow up to its [`Scoped::Close`].
    Open {
        name: String,
        macro_use: bool,
        sure: bool,
    },
    Close {
        end: u32,
    },
}

impl From<&Inherited> for super::Inherited {
    fn from(of: &Inherited) -> Self {
        let Inherited { attrs, test, test_code, cfg_test } = of.clone();
        super::Inherited { attrs: attrs.into(), test, test_code, cfg_test }
    }
}

impl From<&super::Inherited> for Inherited {
    fn from(of: &super::Inherited) -> Self {
        let super::Inherited { attrs, test, test_code, cfg_test } = of;
        Inherited { attrs: attrs.iter().cloned().collect(), test: *test, test_code: *test_code, cfg_test: *cfg_test }
    }
}

impl From<ModDecl> for super::ModDecl {
    fn from(of: ModDecl) -> Self {
        let ModDecl { inline, inline_paths, name, path, cfg_paths, above, own, public, macro_use, cfgs, open, hidden } = of;
        let mut paths = inline_paths.into_iter();
        let mut inline: Vec<Inline> =
            inline.into_iter().map(|name| Inline { name, path: paths.next().flatten(), by_path: false }).collect();
        inline.iter_mut().fold(false, |by_path, one| {
            one.by_path = by_path || one.path.is_some();
            one.by_path
        });
        let unsaid = super::unsaid(&cfgs, above.attrs.iter());
        super::ModDecl {
            inline: inline.into(),
            name,
            path,
            cfg_paths,
            above: (&above).into(),
            own,
            public,
            macro_use,
            cfgs: cfgs.into(),
            unsaid,
            open,
            hidden,
        }
    }
}

impl From<super::ModDecl> for ModDecl {
    fn from(of: super::ModDecl) -> Self {
        let super::ModDecl { inline, name, path, cfg_paths, above, own, public, macro_use, cfgs, unsaid: _, open, hidden } = of;
        let by_path = inline.last().is_some_and(|one| one.by_path);
        ModDecl {
            inline: inline.iter().map(|one| one.name.clone()).collect(),
            inline_paths: if by_path { inline.iter().map(|one| one.path.clone()).collect() } else { Vec::new() },
            name,
            path,
            cfg_paths,
            above: (&above).into(),
            own,
            public,
            macro_use,
            cfgs: cfgs.iter().cloned().collect(),
            open,
            hidden,
        }
    }
}

impl From<Scoped> for super::Scoped {
    fn from(of: Scoped) -> Self {
        match of {
            Scoped::Rules { name, at, sure, exported } => super::Scoped::Rules { name, at, sure, exported },
            Scoped::Use { path, name, sure } => super::Scoped::Use { path: path.into(), name, sure },
            Scoped::Hidden { name } => super::Scoped::Hidden { name },
            Scoped::File { module, end, macro_use, sure } => super::Scoped::File { module, end, macro_use, sure },
            Scoped::Open { name, macro_use, sure } => super::Scoped::Open { name, macro_use, sure },
            Scoped::Close { end } => super::Scoped::Close { end },
        }
    }
}

impl From<super::Scoped> for Scoped {
    fn from(of: super::Scoped) -> Self {
        match of {
            super::Scoped::Rules { name, at, sure, exported } => Scoped::Rules { name, at, sure, exported },
            super::Scoped::Use { path, name, sure } => Scoped::Use { path: path.iter().cloned().collect(), name, sure },
            super::Scoped::Hidden { name } => Scoped::Hidden { name },
            super::Scoped::File { module, end, macro_use, sure } => Scoped::File { module, end, macro_use, sure },
            super::Scoped::Open { name, macro_use, sure } => Scoped::Open { name, macro_use, sure },
            super::Scoped::Close { end } => Scoped::Close { end },
        }
    }
}

fn all<A, B: From<A>>(of: Vec<A>) -> Vec<B> {
    of.into_iter().map(B::from).collect()
}

impl From<Summary> for super::Summary {
    fn from(of: Summary) -> Self {
        let Summary { inner, cfgs, mods, in_macros, made, macros, loaders, has_rules, scopes: Scopes { macro_use, items }, cut } = of;
        super::Summary {
            inner: (&inner).into(),
            cfgs: cfgs.into(),
            mods: all(mods),
            in_macros: all(in_macros),
            made: all(made),
            macros,
            loaders,
            has_rules,
            scopes: super::Scopes { macro_use, items: all(items) },
            cut,
        }
    }
}

impl From<super::Summary> for Summary {
    fn from(of: super::Summary) -> Self {
        let super::Summary { inner, cfgs, mods, in_macros, made, macros, loaders, has_rules, scopes, cut } = of;
        Summary {
            inner: (&inner).into(),
            cfgs: cfgs.iter().cloned().collect(),
            mods: all(mods),
            in_macros: all(in_macros),
            made: all(made),
            macros,
            loaders,
            has_rules,
            scopes: Scopes { macro_use: scopes.macro_use, items: all(scopes.items) },
            cut,
        }
    }
}

/// The [`Summary`] of a file's text. A file with no `mod name;`, no `include!`, no `#![..]` that sets a level, no macro of one of std's
/// names and no word `macro_rules`, in a comment or a string too, needs no parse. One that nests too deep to be parsed
/// ([`Report::too_deep`](crate::Report::too_deep)) has an empty summary, whatever it declares. Of one whose inline modules have more paths
/// by their `cfg_attr`s than nagz follows, not every `mod` is there ([`Summary::cut`]), and its loaders say that it may load any file.
#[must_use]
pub fn summarize(text: &str) -> Summary {
    super::summarize(text).into()
}
