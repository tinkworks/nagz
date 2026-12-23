//! Functions and what they use: `disallowed_methods`, `exit`, `unused_async`, `unused_async_trait_impl` and `unused_self`. Ported from clippy's source (rust-clippy at `rust-1.100.0`).
//!
//! These are lints of clippy's late passes: they ask what a path resolves to. Here a path is resolved as far as the file's
//! own `use`s and items say ([`super::idioms::resolve`]), and where that doesn't settle it the lint says nothing.

mod disallowed;
mod exit;
mod facts;
pub(crate) mod macros;
pub(crate) mod mentions;
mod paths;
pub(crate) mod unused_async;
mod unused_self;

use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::CALL_EXPR | SyntaxKind::PATH_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::FN)
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match node.kind() {
        SyntaxKind::CALL_EXPR => metered("exit", || exit::check(node, outside, sink)),
        SyntaxKind::PATH_EXPR | SyntaxKind::METHOD_CALL_EXPR => {
            metered("disallowed_methods", || disallowed::check(node, config, outside, sink));
        }
        SyntaxKind::FN if outside.is_none() => {
            metered("unused_async", || unused_async::check(node, sink));
            metered("unused_self", || unused_self::check(node, config, sink));
        }
        _ => {}
    }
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
fn is_plain(attr: &str) -> bool {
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
             crate itself; a path in the arguments of a macro that this doesn't read; a `std::` entry in a package whose lib is `#![no_std]`, silent everywhere in it (clippy finds std only where it is linked: its build script, tests and examples do, the lib may); entries that name nothing are ignored where \
             clippy reports an error (allow-invalid or not)"
        }
        Lint::Exit => {
            "a call in code that a macro writes, such as the body of a `macro_rules!`, and a path through a type alias or a glob that isn't std's"
        }
        Lint::UnusedAsync => {
            "a function that another file may name: any word of its name that is no call in a file of the crate counts as a use \
             as a value (clippy asks what each path resolves to), and so does a word in code that no build has; in a crate that calls a macro in the place of an item, each file \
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
             tree, is in a directory that isn't listed or is none that `path = ..` names, when it is in a file outside of the directory of that package's `lib.rs` (by a `#[path]` or an `include!`), or when it is called under another name (`use ext::m as n`); for a private function in a body, what a macro \
             of another file writes there; a function that a macro or an attribute such as `#[tokio::main]` \
             rewrites; the `.await` in the tokens of a macro counts, wherever the macro puts it"
        }
        Lint::UnusedAsyncTraitImpl => {
            "a parameter of an uninhabited type that isn't written as `!` or `Infallible` or an empty `enum` of the file; a function \
             that a macro or an attribute such as `#[async_trait]` rewrites; the `.await` in the tokens of a macro counts, wherever \
             the macro puts it"
        }
        Lint::UnusedSelf => {
            "a `pub` method of a `pub` type, or of a type that isn't declared in the file, which is silent where clippy knows the type \
             isn't exported; a use of `self` that is only in the tokens of a macro, which counts as a use"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        use crate::{Config, lint_source, work::steps};
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 7] = [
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
            ("method calls", |n| format!("fn f(v: Option<u8>) {{ {} }}\n", "v.take(); ".repeat(n))),
        ];
        let mut config = Config::default();
        config.disallowed_methods = vec![crate::config::DisallowedPath {
            path: "std::option::Option::take".into(),
            reason: None,
            replacement: None,
            allow_invalid: false,
        }];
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
