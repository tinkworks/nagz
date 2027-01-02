//! Functions and what they use: `exit`, `unused_async`, `unused_async_trait_impl`, `unused_self`, `only_used_in_recursion`,
//! `self_only_used_in_recursion` and `pointers_in_nomem_asm_block`, and what a list of clippy.toml's names: the `disallowed_*` lints of
//! methods, types, macros and fields, `await_holding_invalid_type` and `missing_enforced_import_renames`. Ported from clippy's
//! source (rust-clippy at `rust-1.100.0`).
//!
//! These are lints of clippy's late passes: they ask what a path resolves to. Here a path is resolved as far as the file's
//! own `use`s and items say ([`super::idioms::resolve`]), and where that doesn't settle it the lint says nothing.

mod asm_pointers;
mod awaits;
mod disallowed;
mod exit;
mod facts;
mod listed;
pub(crate) mod macros;
pub(crate) mod mentions;
mod paths;
mod recursion;
mod renames;
mod under;
pub(crate) mod unused_async;
pub(crate) mod unused_self;

pub(crate) use paths::is_primitive;

#[cfg(feature = "types")]
pub(crate) use disallowed::say as say_disallowed;
#[cfg(feature = "types")]
pub(crate) use listed::is_trait_of;

use super::arguments::{Inner, OwnMacros};
use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// The lints of [`functions`].
pub(super) const OF_FUNCTIONS: &[Lint] = &[
    Lint::Exit,
    Lint::OnlyUsedInRecursion,
    Lint::SelfOnlyUsedInRecursion,
    Lint::UnusedAsync,
    Lint::UnusedAsyncTraitImpl,
    Lint::UnusedSelf,
];

/// The lints of [`check`].
pub(super) const OF_LISTS: &[Lint] = &[
    Lint::AwaitHoldingInvalidType,
    Lint::DisallowedFields,
    Lint::DisallowedMethods,
    Lint::DisallowedTypes,
    Lint::MissingEnforcedImportRenames,
];

/// The kinds of node that [`functions`] is for.
pub(super) fn wants_functions(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::CALL_EXPR | SyntaxKind::FN)
}

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::PATH_EXPR
            | SyntaxKind::METHOD_CALL_EXPR
            | SyntaxKind::PATH_TYPE
            | SyntaxKind::USE
            | SyntaxKind::USE_TREE
            | SyntaxKind::FIELD_EXPR
            | SyntaxKind::RECORD_PAT
            | SyntaxKind::LET_STMT
            | SyntaxKind::PARAM
    )
}

/// Run the lints on functions and what they do on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn functions(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::CALL_EXPR => metered("exit", || exit::check(node, outside, sink)),
        SyntaxKind::FN if outside.is_none() => {
            metered("unused_async", || unused_async::check(node, sink));
            metered("unused_self", || unused_self::check(node, config, sink));
            metered("only_used_in_recursion", || recursion::check(node, sink));
        }
        _ => {}
    }
}

/// Run the lints on what a list of clippy.toml's names on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::PATH_EXPR | SyntaxKind::METHOD_CALL_EXPR => {
            metered("disallowed_methods", || disallowed::check(node, config, outside, sink));
            metered("disallowed_types", || listed::types(node, config, outside, sink));
        }
        SyntaxKind::PATH_TYPE | SyntaxKind::USE => metered("disallowed_types", || listed::types(node, config, outside, sink)),
        SyntaxKind::USE_TREE => metered("missing_enforced_import_renames", || renames::check(node, config, outside, sink)),
        SyntaxKind::FIELD_EXPR | SyntaxKind::RECORD_PAT => metered("disallowed_fields", || listed::fields(node, config, outside, sink)),
        SyntaxKind::LET_STMT | SyntaxKind::PARAM => {
            metered("await_holding_invalid_type", || awaits::check(node, config, outside, sink));
        }
        _ => {}
    }
}

/// Run the lints that look at a call of a macro, whose arguments are `tree`.
pub(super) fn macro_call(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    own: &OwnMacros<'_>,
    outside: Option<&Place<'_>>,
    sink: &mut Inner<'_>,
) {
    metered("disallowed_macros", || listed::macros(call, (name, tree), config, own, outside, sink));
    if outside.is_none() {
        metered("pointers_in_nomem_asm_block", || asm_pointers::check(call, name, tree, own.year, sink));
    }
}

/// Can one of the lists of clippy.toml's name something in the arguments `tree` of a macro?
pub(super) fn may_find(tree: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, of_file: bool) -> bool {
    listed::may_find(tree, config, own, of_file)
}

/// `node` and what is around it, innermost first. A macro's arguments are parsed apart: the nodes around its call go on
/// from the last of those in the arguments.
fn around(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Vec<SyntaxNode> {
    let mut out: Vec<SyntaxNode> = node.ancestors().collect();
    let mut place = outside;
    while let Some(p) = place {
        // Not the `fn f() {..}` that the arguments were put in, and its file.
        out.truncate(out.len().saturating_sub(2));
        out.extend(p.call.ancestors());
        place = p.outside;
    }
    out
}

/// Is the body `body` a stub: `todo!()` or `unimplemented!()` as its last expression or its last statement?
fn is_stub(body: &ast::BlockExpr) -> bool {
    let last = body.stmt_list().and_then(|list| {
        list.tail_expr().map(|e| e.syntax().clone()).or_else(|| {
            list.statements().last().and_then(|s| match s {
                ast::Stmt::ExprStmt(e) => e.expr().map(|e| e.syntax().clone()),
                _ => None,
            })
        })
    });
    last.is_some_and(|node| {
        let Some(ast::Expr::MacroExpr(m)) = ast::Expr::cast(node) else { return false };
        let Some(path) = m.macro_call().and_then(|c| c.path()) else { return false };
        let qualifier_is_std = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
        qualifier_is_std && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| matches!(n.text(), "todo" | "unimplemented"))
    })
}

/// Is there an attribute on `node` or around it that may rewrite it, such as `#[tokio::main]` or `#[async_trait]`? Clippy
/// sees the code that it writes, and this doesn't.
fn is_rewritten(node: &SyntaxNode) -> bool {
    node.ancestors().flat_map(|n| crate::source::own_attrs(&n).collect::<Vec<_>>()).any(|a| !is_plain(&a))
}

/// Is an attribute (as [`crate::modtree::attr_text`] gives it) one of those that leave the code as it is?
pub(in crate::syntax) fn is_plain(attr: &str) -> bool {
    let name = attr.split(['(', '=']).next().unwrap_or_default();
    match name {
        "allow"
        | "warn"
        | "deny"
        | "forbid"
        | "expect"
        | "cfg"
        | "doc"
        | "inline"
        | "must_use"
        | "deprecated"
        | "track_caller"
        | "cold"
        | "no_mangle"
        | "export_name"
        | "target_feature"
        | "automatically_derived"
        | "non_exhaustive"
        | "test"
        | "ignore"
        | "should_panic"
        | "stable"
        | "unstable"
        | "rustc_const_stable"
        | "rustc_const_unstable"
        | "diagnostic::on_unimplemented" => true,
        "cfg_attr" => attr.strip_prefix("cfg_attr(").is_some_and(|rest| {
            // `cfg_attr(predicate, a, b)`: what follows the predicate must be plain too.
            let mut depth = 0;
            let mut parts = vec![String::new()];
            for c in rest.trim_end_matches(')').chars() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    ',' if depth == 0 => {
                        parts.push(String::new());
                        continue;
                    }
                    _ => {}
                }
                if let Some(p) = parts.last_mut() {
                    p.push(c);
                }
            }
            parts.iter().skip(1).all(|p| is_plain(p))
        }),
        _ => name.starts_with("clippy::") || name.starts_with("rustfmt::") || name.starts_with("rustc_"),
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::DisallowedMethods => {
            "a method call, unless the receiver's type is on the page (a literal, `Type::new()` of std, a binding or parameter of \
             a written type) and the method is the type's own; a path through a type alias or a macro's expansion; paths of the \
             crate itself (`crate::Instant::now`, where the root has `pub use std::time::Instant`); a path that starts in another crate and that \
             the crate's `pub use` or type alias makes std's, where the crate's source doesn't say so for sure: by a `cfg` that the common hosts \
             don't agree on or a feature of a crate outside of the tree, a macro, a type alias, a third crate, or as the source isn't there (the run \
             names such a call as unchecked, exit 4, but not one of a type under another name in a crate without a source, or of a function that a \
             crate outside of the tree renames); without a word, one in a package of edition 2015, \
             by a glob of the package's (`use clock::*`), by a `use self::a::B` of what the crate imports from std by itself, \
             or any where the package has a module, an import or an `as` of the library's name; the type of a receiver, or of `<Type>::method`, by such a path; a path in the arguments of a macro that this doesn't read; a `std::` entry in a package whose lib is `#![no_std]`, silent everywhere in it (clippy finds std only where it is linked: its build script, tests and examples do, the lib may); entries that name nothing are ignored where \
             clippy reports an error (allow-invalid or not). Where a glob of another crate gives a module of such a library's name, \
             it is taken for the library: a false finding. With `--types` it is as clippy has it, but for what std's macros and `derive`s call"
        }
        Lint::DisallowedTypes => {
            "a type in code that a macro writes, or in the arguments of a macro that this doesn't read; a type of the crate itself, one that a \
             glob that isn't std's gives, and a path other than the configured one that a crate re-exports it by; the `Future` of an \
             `async fn`; `Type::function` of a type that isn't one of the well known ones of std (it may be a trait), and the type in a \
             pattern; a `use` of a name that isn't written like a type's (`c_int`); in a `#![no_std]` package a `std::` entry; an entry \
             that names nothing, or something other than a type, isn't told"
        }
        Lint::DisallowedMacros => {
            "a macro that isn't one of std's at its root, or is `file!`, `line!` or `column!`; a derive; one that another of std's calls \
             (`format_args!` in `format!`); a call that is a format string, or in what another macro writes, or in the arguments of one that \
             this doesn't read; one by a new name (`use std::vec as v`) unless it is a print's, `dbg!` or `todo!`; a macro of another crate that a `#[macro_use]` gives the name of std's is \
             taken for std's; in a `#![no_std]` package a `std::` entry; an entry that names nothing isn't told"
        }
        Lint::DisallowedFields => {
            "`value.field` where the type of the value isn't on the page (a range that is written out, a binding or parameter of a written \
             type) or isn't std's, or is reached through a smart pointer; a field of a struct of the crate itself; in a `#![no_std]` package a `std::` entry; \
             an entry that names nothing isn't told"
        }
        Lint::AwaitHoldingInvalidType => {
            "a variable whose type isn't written and isn't a constructor's of std, and any type but the well known ones of std and the \
             guards of `tracing`'s spans; one that is held only because it was borrowed before, or that only a macro uses after; what comes after \
             a statement that may not return (a call of a function other than `drop`, a macro but the common ones of std); an \
             `.await` in a branch, a loop or a macro, or more than 64 statements later; a value that has no variable"
        }
        Lint::MissingEnforcedImportRenames => {
            "a path that starts at the crate itself or at a name that another `use` gives; a path other than the configured one that a \
             crate re-exports the item by; in a `#![no_std]` package a `std::` entry; an entry that names nothing isn't told"
        }
        Lint::PointersInNomemAsmBlock => {
            "a value whose type isn't on the page (a cast, `&raw`, a binding or parameter of a written type, `as_ptr` of a string or a \
             `Vec`), and what comes after it in the call; an `asm!` in the arguments of a macro or with a `cfg` in it"
        }
        Lint::OnlyUsedInRecursion | Lint::SelfOnlyUsedInRecursion => {
            "a function of an `impl` of a trait, and of a trait or a function in one that has generics; a call of the function by a path other \
             than `f` or `Self::f`, or as a method on anything but `self`; a parameter that is in the arguments of a macro, in a block or \
             a branch on its way to the call, or in an operator whose operands aren't both written with a primitive type; a value more than 8 operators from the call; a field of a \
             parameter that isn't a tuple; a function with a `cfg` in it"
        }
        Lint::Exit => {
            "a call that a macro that nagz can't expand writes, or that a macro writes without the function around it, and a path through a type alias or a glob that isn't std's"
        }
        Lint::UnusedAsync => {
            "a function that another file may name: any word of its name that is no call in a file of the crate counts as a use \
             as a value (clippy asks what each path resolves to), in the builds that may have it; in a crate that calls a macro in the place of an item, each file \
             beside the crate's counts, one that another crate loads too, as a macro may load it; a string of an attribute that is its name counts too, but for one \
             that says it is a text (`name = ..`, `help = ..`), and so does each name that `paste!` may put together from the parts that \
             are written (each name at all, in a file with very many); a crate is silent when it has an `include!`, a `#[path]` in a \
             body, a macro that has a `path = ..` or a file that can't be read, or when it calls a macro in the place of an item and has a \
             directory beside its files that isn't listed (a link, `src/target/`), a file in such a directory, or one beside them that may name \
             a file by its path; or when it calls a macro of its own, or of a package that it depends on by a path, that may load one from \
             anywhere; a function that such a macro may name counts as named, by the macro's name alone (also when the one of that name is in the package's tests), and so does one whose call is given to a \
             macro that may take it apart or give it on to one that does (`m!(f ())`) and one that words beside each other in a call make, where they meet with a `_` \
             (`cat!(load_ a)`), whether the macro puts them together or not; a crate is silent too when it lacks the file of a `mod`, under a `cfg` that is off as well; not seen, and the function is reported: a name that a macro \
             puts together in another way (`cat!(load a)`), a string elsewhere that a macro makes a path of, what a macro writes by itself when its package isn't in the \
             tree, is in a directory that isn't listed or is none that `path = ..` names, when it is in a file outside of the directory of that package's `lib.rs` (by a `#[path]` or an `include!`), or when it is called under another name (`use ext::m as n`); for a private function in a body, or one that a macro \
             of another file or a library writes, what a macro of another file writes beside it; a function that a macro or an attribute such as `#[tokio::main]` \
             rewrites; the `.await` in the tokens of a macro counts, wherever the macro puts it"
        }
        Lint::UnusedAsyncTraitImpl => {
            "a parameter of an uninhabited type that isn't written as `!` or `Infallible` or an empty `enum` of the file; a function \
             that a macro or an attribute such as `#[async_trait]` rewrites; the `.await` in the tokens of a macro counts, wherever \
             the macro puts it"
        }
        Lint::UnusedSelf => {
            "a `pub` method of a type that a macro may export, that isn't found in the crate or of another file than its `impl` in \
             a body, or in a file that no `mod` reaches; a use of `self` that is only in the tokens of a macro, which counts \
             as a use"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::config::DisallowedPath;
    use crate::{Config, Level, Lint, lint_source};

    /// The entry `path` of a list, with nothing beside it.
    pub(super) fn entry(path: &str) -> DisallowedPath {
        DisallowedPath { path: path.to_string(), reason: None, replacement: None, allow_invalid: false }
    }

    /// The places of `lint` alone in `text`, with what `set` puts in the configuration.
    pub(super) fn with(lint: Lint, text: &str, set: impl FnOnce(&mut Config)) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        set(&mut config);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column)).collect()
    }

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        use crate::work::steps;
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 16] = [
            ("methods that don't use self", |n| format!("struct S;\nimpl S {{\n{}}}\n", "fn m(&self) {}\n".repeat(n))),
            ("async functions", |n| "async fn f() {}\n".repeat(n)),
            ("async functions that are named", |n| format!("{}fn main() {{ f(); }}\n", "async fn f() {}\n".repeat(n))),
            ("exported methods that don't use self", |n| {
                format!("mod m {{ pub struct S; {}impl S {{\n{}}} }}\n", "pub use a::S;\n".repeat(n), "pub fn m(&self) {}\n".repeat(n))
            }),
            ("async methods with parameters", |n| {
                format!("enum E {{}}\nstruct S;\nimpl S {{\n{}}}\n", "async fn m(e: E) -> u8 { 1 }\n".repeat(n))
            }),
            ("calls of a path", |n| format!("use std::process::exit;\nfn f() {{ {} }}\n", "exit(1); std::env::var_os(\"A\"); ".repeat(n))),
            ("types", |n| format!("fn f() {{ {} }}\n", "let v: Vec<u8> = Vec::new(); ".repeat(n))),
            ("variables before an await", |n| {
                format!("async fn f() {{ {} g().await; }}\n", "{ let v = Vec::new(); } let w = 1; ".repeat(n))
            }),
            ("held variables", |n| {
                let lets: String = (0..n).map(|i| format!("let v{i}: Vec<u8> = Vec::new(); ")).collect();
                format!("async fn f() {{ {lets} g().await; }}\n")
            }),
            ("imports", |n| format!("use std::{{{}}};\n", "fmt, ".repeat(n))),
            ("own calls", |n| format!("fn f(x: u8, y: u8) {{ {} }}\n", "f(x + 1, y); ".repeat(n))),
            ("macros", |n| format!("fn f() {{ {} }}\n", "println!(\"{}\", (1..2).start); ".repeat(n))),
            ("method calls in macros", |n| format!("fn f(v: Option<u8>) {{ {} }}\n", "assert!(v.take() == v); ".repeat(n))),
            ("method calls in one macro", |n| format!("fn f(v: Option<u8>) {{ vec![{}]; }}\n", "v.take(), ".repeat(n))),
            ("method calls in macros in a macro", |n| {
                format!("fn f(v: Option<u8>) {{ vec![{{ {} }}]; }}\n", "assert!(v.take() == v); ".repeat(n))
            }),
            ("method calls", |n| format!("fn f(v: Option<u8>) {{ {} }}\n", "v.take(); ".repeat(n))),
        ];
        let mut config = Config::default();
        config.disallowed_methods = vec![entry("std::option::Option::take")];
        config.disallowed_types = vec![entry("std::vec::Vec")];
        config.disallowed_macros = vec![entry("std::println")];
        config.disallowed_fields = vec![entry("std::ops::Range::start")];
        config.await_holding_invalid_types = vec![entry("std::vec::Vec")];
        config.enforced_import_renames = vec![crate::config::ImportRename { path: "std::fmt".into(), rename: "f".into() }];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }

    #[test]
    fn a_module_with_no_findings_has_none() {
        assert_eq!(places(Lint::Exit, "fn main() {}\n").len(), 0);
    }
}
