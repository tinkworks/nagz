//! The ported lints: what each is called, its group and what it can't see without types.
//!
//! Each has a file in `src/lints/` with its [`Declaration`], named as the lint is. `build.rs` lists the directory and writes
//! [`Lint`] and its tables from it, so adding a lint edits no list.

use crate::Level;
use serde::{Deserialize, Serialize};

include!(concat!(env!("OUT_DIR"), "/lints.rs"));

/// What a lint's file says of it, in `LINT`.
struct Declaration {
    /// The name in an attribute: `clippy::todo`.
    name: &'static str,
    group: Group,
    /// What the port gets wrong: see [`Lint::gap`].
    gap: &'static str,
}

/// The group that clippy has a lint in, which gives its default level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Cargo,
    Complexity,
    Correctness,
    Nursery,
    Pedantic,
    Perf,
    Restriction,
    /// No group of clippy's: one of rustc's lints that are at allow until something sets them.
    RustcAllowed,
    Style,
    Suspicious,
}

impl Group {
    /// Deny for clippy's `correctness`, warn for its other default groups, allow for the rest.
    fn default_level(self) -> Level {
        match self {
            Group::Correctness => Level::Deny,
            Group::Complexity | Group::Perf | Group::Style | Group::Suspicious => Level::Warn,
            Group::Cargo | Group::Nursery | Group::Pedantic | Group::Restriction | Group::RustcAllowed => Level::Allow,
        }
    }

    /// The names an `#[allow]` can give it.
    fn names(self) -> &'static [&'static str] {
        match self {
            Group::Cargo => &["clippy::cargo"],
            Group::Complexity => &["clippy::all", "clippy::complexity"],
            Group::Correctness => &["clippy::all", "clippy::correctness"],
            Group::Nursery => &["clippy::nursery"],
            Group::Pedantic => &["clippy::pedantic"],
            Group::Perf => &["clippy::all", "clippy::perf"],
            Group::Restriction => &["clippy::restriction"],
            Group::RustcAllowed => &[],
            Group::Style => &["clippy::all", "clippy::style"],
            Group::Suspicious => &["clippy::all", "clippy::suspicious"],
        }
    }
}

impl Lint {
    fn declaration(self) -> &'static Declaration {
        &DECLARATIONS[self as usize]
    }

    /// The name in an attribute and in `Cargo.toml`: `clippy::todo`, or rustc's lint against unsafe code.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.declaration().name
    }

    /// The lint called `name` (with its `clippy::` prefix, if it has one).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Lint> {
        Lint::ALL.iter().copied().find(|l| l.name() == name)
    }

    /// The group it is in.
    #[must_use]
    pub fn group(self) -> Group {
        self.declaration().group
    }

    /// The level when nothing sets one, which its group decides.
    #[must_use]
    pub fn default_level(self) -> Level {
        self.group().default_level()
    }

    /// The groups an `#[allow]` can name instead of the lint.
    pub(crate) fn groups(self) -> &'static [&'static str] {
        self.group().names()
    }

    /// What this port gets wrong because it has no types or expansion: the doc's fidelity table. In a macro's arguments
    /// only `byte_char_slices`, `dbg_macro`, `todo`, `unwrap_used` and the lints of `src/syntax/` look (the last in std's macros
    /// alone), and clippy reports every lint there.
    ///
    /// For every lint: a crate of another workspace that loads a file by a `#[path]` isn't seen, and with `--base` neither is
    /// one of a package that the change doesn't reach. A file that a crate has in more than 64 ways, or below more than
    /// 64 others, is an error. Where a file of the package gives one of std's macro names to a macro that others may call, no call of that
    /// name without `std::` is taken for std's, in any of the package's files.
    #[must_use]
    pub fn gap(self) -> &'static str {
        self.declaration().gap
    }
}
