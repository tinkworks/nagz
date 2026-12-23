//! What a pattern binds: `disallowed_names`, `duplicate_underscore_argument` and `toplevel_ref_arg`.
//!
//! Ported from clippy 1.100.1's `disallowed_names.rs`, `functions/duplicate_underscore_argument.rs` and
//! `toplevel_ref_arg.rs`. They look at what is written, so none of them sees a pattern in a macro's arguments.

use super::{Place, Sink, bare};
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR | SyntaxKind::IDENT_PAT | SyntaxKind::LET_STMT)
}

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() {
        return;
    }
    match node.kind() {
        SyntaxKind::FN => {
            duplicate_underscore_argument(node, config, sink);
            ref_parameters(node, config, sink);
        }
        SyntaxKind::CLOSURE_EXPR => duplicate_underscore_argument(node, config, sink),
        SyntaxKind::IDENT_PAT => disallowed_names(node, config, sink),
        SyntaxKind::LET_STMT => ref_let(node, config, sink),
        _ => {}
    }
}

/// `fn f(a: u8, _a: u8)`: the parameter with the underscore says the earlier one has a twin, and the finding is on the
/// earlier one. Closures too, and a function that has no body.
fn duplicate_underscore_argument(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let list = match node.kind() {
        SyntaxKind::FN => ast::Fn::cast(node.clone()).and_then(|f| f.param_list()),
        _ => ast::ClosureExpr::cast(node.clone()).and_then(|c| c.param_list()),
    };
    let mut registered: HashMap<String, TextSize> = HashMap::new();
    for param in list.iter().flat_map(ast::ParamList::params) {
        let Some(ast::Pat::IdentPat(pat)) = param.pat() else { continue };
        if pat.pat().is_some() {
            continue;
        }
        let Some(name) = pat.name().map(|n| as_printed(n.text(), config.edition).to_string()) else { continue };
        if let Some(rest) = name.strip_prefix('_') {
            if let Some(at) = registered.get(rest) {
                let message = format!(
                    "`{rest}` already exists, having another argument having almost the same name makes code comprehension and \
                     documentation more difficult"
                );
                sink(Lint::DuplicateUnderscoreArgument, node, *at, message.into());
            }
        } else {
            registered.insert(name, head_start(pat.syntax()));
        }
    }
}

/// An identifier as rustc prints it: `r#a` is `a`, and a keyword of the edition `year` keeps its `r#`.
fn as_printed(text: &str, year: u16) -> &str {
    match text.strip_prefix("r#") {
        Some(rest) if SyntaxKind::from_keyword(rest, crate::nesting::edition(year)).is_none() => rest,
        _ => text,
    }
}

/// The names that the items of a scope (a block, a module or a file) give to a constant, a static or a unit or tuple struct,
/// by scope; the memo is the last file's, kept with its root so that no other file can be taken for it.
type Constants = (SyntaxNode, HashMap<SyntaxNode, Rc<HashSet<String>>>);

/// Does a scope around `node`, up to its module, have a constant, a static or a unit or tuple struct called `name`, which an
/// identifier pattern means instead of a new binding? A module doesn't see the names around it.
fn names_a_constant(node: &SyntaxNode, name: &str) -> bool {
    thread_local! {
        static LAST: RefCell<Option<Constants>> = const { RefCell::new(None) };
    }
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if last.as_ref().is_none_or(|(known, _)| *known != root) {
            *last = Some((root, HashMap::new()));
        }
        let Some((_, scopes)) = last.as_mut() else { return false };
        for scope in
            node.ancestors().filter(|a| matches!(a.kind(), SyntaxKind::STMT_LIST | SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST))
        {
            let names = scopes.entry(scope.clone()).or_insert_with(|| Rc::new(constants_in(&scope)));
            if names.contains(name) {
                return true;
            }
            if scope.kind() != SyntaxKind::STMT_LIST {
                break;
            }
        }
        false
    })
}

fn constants_in(scope: &SyntaxNode) -> HashSet<String> {
    let value = |child: &SyntaxNode| match child.kind() {
        SyntaxKind::CONST | SyntaxKind::STATIC => true,
        SyntaxKind::STRUCT => {
            ast::Struct::cast(child.clone()).is_some_and(|s| !matches!(s.field_list(), Some(ast::FieldList::RecordFieldList(_))))
        }
        _ => false,
    };
    scope.children().filter(value).filter_map(|n| ast::AnyHasName::cast(n)?.name()).map(|n| bare(n.text()).to_string()).collect()
}

/// A binding with a name from `disallowed-names`, outside the tests.
fn disallowed_names(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(pat) = ast::IdentPat::cast(node.clone()) else { return };
    let Some(name) = pat.name() else { return };
    let text = bare(name.text());
    if !config.items.disallowed_names.iter().any(|n| n == text) {
        return;
    }
    // A parameter that no body holds (a trait's, an extern block's, a function pointer's) isn't a pattern to clippy.
    let owner = node.ancestors().find(|n| n.kind() == SyntaxKind::PARAM).and_then(|p| p.parent()?.parent());
    if let Some(owner) = owner
        && !(owner.kind() == SyntaxKind::CLOSURE_EXPR || ast::Fn::cast(owner).is_some_and(|f| f.body().is_some()))
    {
        return;
    }
    // Another name for what an identifier pattern may be: a constant or a unit struct.
    if names_a_constant(node, text) {
        return;
    }
    sink(Lint::DisallowedNames, node, name.syntax().text_range().start(), format!("use of a disallowed/placeholder name `{text}`").into());
}

/// Is the lint `ref_patterns`, which `toplevel_ref_arg` leaves its sites to, at a level other than allow around `node`?
/// `expect` is a level of its own to clippy, and not allow.
fn ref_patterns_on(node: &SyntaxNode, config: &Config) -> bool {
    let mut on = config.items.ref_patterns_on;
    let root_attrs = config.crate_levels().iter().cloned();
    let chain: Vec<SyntaxNode> = node.ancestors().collect();
    let attrs = chain.iter().rev().flat_map(own_attrs);
    for text in root_attrs.chain(attrs) {
        on = ref_patterns_after(&text, on);
    }
    on
}

/// Whether `ref_patterns` is on after the attribute `text`.
fn ref_patterns_after(text: &str, before: bool) -> bool {
    if let Some((when, attrs)) = crate::source::cfg_attr(text) {
        // A predicate that isn't settled holds in no build that is looked at.
        let holds = crate::cfg::holds(when, false) == Some(true);
        return attrs.into_iter().filter(|_| holds).fold(before, |on, a| ref_patterns_after(a, on));
    }
    let Some((word, args)) = text.split_once('(') else { return before };
    let on = match word {
        "allow" => false,
        "expect" | "warn" | "deny" | "forbid" => true,
        _ => return before,
    };
    let names = args.trim_end_matches(')').split(',').map(str::trim);
    if names.filter(|n| !n.starts_with("reason")).any(|n| matches!(n, "clippy::ref_patterns" | "clippy::restriction")) {
        on
    } else {
        before
    }
}

/// `fn f(ref x: u8)`: a function that has a body, and not a closure. In an `async fn` the parameter is a `let` of the
/// function's body, which is the other message and has no `ref a @ b`.
fn ref_parameters(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    if f.body().is_none() {
        return;
    }
    for param in f.param_list().iter().flat_map(ast::ParamList::params) {
        let Some(ast::Pat::IdentPat(pat)) = param.pat() else { continue };
        if pat.ref_token().is_none() || ref_patterns_on(param.syntax(), config) {
            continue;
        }
        if f.async_token().is_none() {
            sink(Lint::ToplevelRefArg, param.syntax(), head_start(pat.syntax()), IN_PARAMETER.into());
        } else if pat.pat().is_none() {
            sink(Lint::ToplevelRefArg, param.syntax(), head_start(pat.syntax()), IN_LET.into());
        }
    }
}

const IN_PARAMETER: &str = "`ref` directly on a function parameter does not prevent taking ownership of the passed argument. Consider using a reference type instead";
const IN_LET: &str = "`ref` on an entire `let` pattern is discouraged, take a reference with `&` instead";

/// `let ref x = y;`
fn ref_let(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return };
    let Some(ast::Pat::IdentPat(pat)) = stmt.pat() else { return };
    if pat.ref_token().is_some() && pat.pat().is_none() && stmt.initializer().is_some() && !ref_patterns_on(node, config) {
        sink(Lint::ToplevelRefArg, node, head_start(pat.syntax()), IN_LET.into());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    #[test]
    fn a_name_is_a_binding_where_a_body_has_it() {
        let text = "trait T { fn a(foo: u8); fn b(foo: u8) {} }\nextern \"C\" { fn c(foo: u8); }\nfn d(f: fn(foo: u8)) {}\nfn e(foo: u8) {}\nfn g() { let _ = |foo: u8| foo; }\n";
        assert_eq!(places(Lint::DisallowedNames, text), [(1, 31), (4, 6), (5, 19)]);
    }

    #[test]
    fn a_name_the_file_gives_to_a_constant_is_no_binding() {
        assert_eq!(places(Lint::DisallowedNames, "fn f(foo: u8) {}\n"), [(1, 6)]);
        assert_eq!(places(Lint::DisallowedNames, "const foo: u8 = 1;\nfn f(foo: u8) {}\n"), []);
        assert_eq!(places(Lint::DisallowedNames, "struct baz;\nfn f() { let baz = 1; let foo = 2; }\n"), [(2, 27)]);
        // Only where it is in scope: another function's, another module's, and not a record struct.
        let text = "fn a() { const foo: u8 = 1; }\nfn b(foo: u8) {}\nmod m { static quux: u8 = 1; }\nfn c(quux: u8) {}\nstruct baz {}\nfn d(baz: u8) {}\n";
        assert_eq!(places(Lint::DisallowedNames, text), [(2, 6), (4, 6), (6, 6)]);
        assert_eq!(places(Lint::DisallowedNames, "fn a() { const foo: u8 = 1; let foo = 2; }\n"), []);
        // A module doesn't see what is around it.
        assert_eq!(places(Lint::DisallowedNames, "const foo: u8 = 1;\nmod m { fn f() { let foo = 2; } }\n"), [(2, 22)]);
    }

    #[test]
    fn a_shorthand_field_pattern_and_a_raw_name_are_bindings() {
        assert_eq!(places(Lint::DisallowedNames, "fn f(S { foo, bar: baz }: S) {}\n"), [(1, 10), (1, 20)]);
        assert_eq!(places(Lint::DisallowedNames, "fn f(r#foo: u8) {}\n"), [(1, 6)]);
    }

    #[test]
    fn tests_are_skipped() {
        assert_eq!(places(Lint::DisallowedNames, "#[test]\nfn t(foo: u8) {}\n#[cfg(test)]\nmod m { fn f() { let foo = 1; } }\n"), []);
        assert_eq!(places(Lint::DisallowedNames, "#[cfg(not(test))]\nfn t(foo: u8) {}\n"), [(2, 6)]);
    }

    #[test]
    fn an_underscore_name_points_at_the_earlier_twin() {
        let text = "fn f(mut a: u8, _a: u8, b: u8, _c: u8, _b: u8, __a: u8) {}\nfn g(self_: u8) { let h = |ref x: u8, _x: u8| 1; }\n";
        assert_eq!(places(Lint::DuplicateUnderscoreArgument, text), [(1, 6), (1, 25), (2, 28)]);
        assert_eq!(places(Lint::DuplicateUnderscoreArgument, "fn f(_a: u8, a: u8, a @ 1: u8, _a @ 2: u8) {}\n"), []);
        // `gen` is a keyword from 2024 and `async` from 2018: elsewhere rustc prints the raw name without its `r#`.
        let text = "fn f(r#gen: u8, _gen: u8, r#async: u8, _async: u8) {}\n";
        for (edition, columns) in [(2015, &[6, 27][..]), (2018, &[6]), (2021, &[6]), (2024, &[])] {
            let mut config = crate::Config::default();
            config.edition = edition;
            config.set(Lint::DuplicateUnderscoreArgument, crate::Level::Warn);
            let found: Vec<u32> = crate::lint_source(text, &config).iter().map(|f| f.column).collect();
            assert_eq!(found, columns, "{edition}");
        }
        // rustc prints a raw name without its `r#` unless it is a keyword.
        assert_eq!(places(Lint::DuplicateUnderscoreArgument, "fn f(r#a: u8, _a: u8, r#type: u8, _type: u8) {}\n"), [(1, 6)]);
    }

    #[test]
    fn ref_on_a_parameter_or_a_whole_let() {
        let text = "fn f(ref a: u8, ref mut b: u8, c: &u8, ref d @ 1: u8) { let ref x = 1; let ref mut y: u8 = 2; let ref z @ 3 = 3; let ref w; let (ref v, _) = (1, 2); }\n";
        assert_eq!(places(Lint::ToplevelRefArg, text), [(1, 6), (1, 17), (1, 40), (1, 61), (1, 76)]);
        assert_eq!(places(Lint::ToplevelRefArg, "trait T { fn f(ref a: u8); }\nfn g() { let _ = |ref a: u8| 1; }\n"), []);
    }

    #[test]
    fn ref_patterns_takes_the_sites_of_toplevel_ref_arg() {
        let on = |attr: &str| places(Lint::ToplevelRefArg, &format!("{attr}\nfn f(ref a: u8) {{}}\n")).is_empty();
        assert!(on("#![warn(clippy::ref_patterns)]"));
        assert!(on("#![expect(clippy::ref_patterns)]"));
        assert!(on("#![warn(clippy::restriction)]"));
        assert!(!on("#![warn(clippy::restriction)]\n#![allow(clippy::ref_patterns)]"));
        assert!(!on("#![allow(clippy::ref_patterns)]"));
        assert!(!on("#![warn(clippy::style)]"));
        assert!(on("#![cfg_attr(not(docsrs), warn(clippy::ref_patterns))]"));
        let mut config = crate::Config::default();
        config.apply_manifest("[lints.clippy]\nref_patterns = \"warn\"\n", false).expect("valid");
        assert_eq!(crate::lint_source("fn f(ref a: u8) {}\n", &config).len(), 0);
    }
}
