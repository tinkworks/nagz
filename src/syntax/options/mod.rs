//! Option chains and `OpenOptions`: `map_unwrap_or` and the open-options lints. Ported from clippy's source (rust-clippy at `rust-1.100.0`).
//!
//! clippy asks the compiler for the type of a receiver. The default build has no type engine, so [`ty`] reads it from what is
//! written, and where that doesn't settle it a lint is silent.

mod facts;
mod map_unwrap_or;
mod open_options;
mod permissions;
mod ty;
mod uses;

use super::{Place, Sink};
use crate::{Config, Lint};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if node.kind() == SyntaxKind::METHOD_CALL_EXPR {
        map_unwrap_or::check(node, config, outside, sink);
        open_options::check(node, outside, sink);
        permissions::check(node, outside, sink);
    }
}

/// Can the identifier `name`, in a macro's arguments, be the method that a lint of this module looks for?
pub(super) fn may_matter(name: &str) -> bool {
    matches!(name, "unwrap_or" | "unwrap_or_else" | "open" | "set_readonly")
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::MapUnwrapOr => {
            "reports only where what is written settles that the receiver of `map` is an `Option` or a `Result`: a literal `Some(..)`, `Ok(..)` or \
             `Err(..)`, a binding or a parameter with a written type or a `let` of such a value, a function or a method of the same file with a \
             written return type, a field of a struct of the same file with a written type, and the chains of `Option`'s and `Result`'s own methods \
             from those. A receiver of any other type (an iterator's `next()`, a `get` on a collection, a function of another file) is missed, \
             and so is a `Copy` argument that is not a literal; where it can't tell that the suggestion compiles (a local the receiver used and \
             `unwrap_or` moves, a local that `unwrap_or_else`'s closure and the receiver both use and one may mutate), it is silent"
        }
        Lint::NonsensicalOpenOptions | Lint::SuspiciousOpenOptions => {
            "follows the chain from `OpenOptions::new()` and `File::options()` of std (by the file's `use`s) to `.open(..)`, as clippy does; an \
             `OpenOptions` of tokio, an alias of the type, and one that is made by another function are missed"
        }
        Lint::IneffectiveOpenOptions => {
            "reports a chain that starts at `OpenOptions::new()` or `File::options()` of std, or at a binding or a parameter of the type written \
             as `OpenOptions` or made by those; an `OpenOptions` from another function, an alias of the type and a tokio one are missed"
        }
        Lint::PermissionsSetReadonlyFalse => {
            "reports a `Permissions` that is a binding or a parameter of the written type, or comes from `.permissions()` on a `Metadata` of \
             `fs::metadata(..)`, `File::metadata()` or the like; the `Permissions` of `Path::metadata()` and of any other function are missed"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    #[test]
    fn a_map_of_a_literal_option_is_found_where_the_chain_starts() {
        let src = "fn f() {\n    let a = Some(1)\n        .map(|x| x + 1)\n        .unwrap_or(0);\n}\n";
        assert_eq!(places(Lint::MapUnwrapOr, src), [(2, 13)]);
    }

    #[test]
    fn open_options_are_found() {
        let src = "use std::fs::OpenOptions;\nfn f() {\n    OpenOptions::new().read(true).read(true).open(\"a\");\n}\n";
        assert_eq!(places(Lint::NonsensicalOpenOptions, src), [(3, 37)]);
    }
}
