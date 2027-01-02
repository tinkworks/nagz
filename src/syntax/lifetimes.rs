//! `needless_lifetimes`, `elidable_lifetime_names` and `extra_unused_lifetimes`.
//!
//! Ported from clippy's `lifetimes.rs` (1.100.1), which reads the HIR: a lifetime there is resolved, and so are the paths
//! that hide one (`Ref<u8>` is `Ref<'_, u8>`). Here a path is looked up in the file and among std's well-known names
//! ([`decls`]); where that gives no answer and the answer decides, a lint says nothing.

mod decls;
mod elision;
mod function;
mod implementation;
mod refs;

use super::{Place, Sink};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericParams};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::HashMap;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN | SyntaxKind::IMPL | SyntaxKind::TYPE_BOUND)
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() || !declares_a_lifetime(node) || rewritten(node) {
        return;
    }
    match node.kind() {
        SyntaxKind::FN => function::check(node, config, sink),
        SyntaxKind::IMPL => implementation::check(node, sink),
        _ => unused_binder_lifetimes(node, sink),
    }
}

/// Does `node` declare a lifetime of its own, which every one of these lints is about: a function or an `impl` with one among
/// its generics, or a bound with a `for<'a>`? Where it doesn't, none of them has anything to say, and the rest of the checks
/// are not needed.
fn declares_a_lifetime(node: &SyntaxNode) -> bool {
    let among = |list: Option<ast::GenericParamList>| list.is_some_and(|l| l.lifetime_params().next().is_some());
    match node.kind() {
        SyntaxKind::FN => ast::Fn::cast(node.clone()).is_some_and(|f| among(f.generic_param_list())),
        SyntaxKind::IMPL => ast::Impl::cast(node.clone()).is_some_and(|i| among(i.generic_param_list())),
        SyntaxKind::TYPE_BOUND => {
            ast::TypeBound::cast(node.clone()).and_then(|b| b.for_binder()).is_some_and(|b| among(b.generic_param_list()))
        }
        _ => false,
    }
}

/// Does an attribute that isn't rustc's or clippy's, a macro that may rewrite the code, sit on `node`, or on the `impl`, `trait` or
/// function around it? clippy reads what the macro wrote, and skips what `is_from_proc_macro` says it made.
fn rewritten(node: &SyntaxNode) -> bool {
    thread_local! {
        /// What was said of the items asked about last: a function's bounds each ask about the function.
        static ASKED: RefCell<HashMap<SyntaxNode, bool>> = RefCell::new(HashMap::new());
    }
    node.ancestors().filter(|n| matches!(n.kind(), SyntaxKind::FN | SyntaxKind::IMPL | SyntaxKind::TRAIT)).any(|n| {
        ASKED.with(|asked| {
            let mut asked = asked.borrow_mut();
            if asked.len() > 64 {
                asked.clear();
            }
            *asked.entry(n.clone()).or_insert_with(|| own_attrs(&n).any(|a| !known_attribute(&a)))
        })
    })
}

/// An attribute of rustc's or clippy's, as [`own_attrs`] gives it: one that doesn't rewrite what it is on.
fn known_attribute(text: &str) -> bool {
    const BUILTIN: &[&str] = &[
        "allow",
        "expect",
        "warn",
        "deny",
        "forbid",
        "cfg",
        "inline",
        "cold",
        "must_use",
        "deprecated",
        "track_caller",
        "test",
        "no_mangle",
        "export_name",
        "link_name",
        "target_feature",
        "automatically_derived",
        "doc",
        "unsafe",
        "stable",
        "unstable",
        "rustc_diagnostic_item",
        "cfg_hide",
        "rustfmt::skip",
        "rustfmt::skip::macros",
        "diagnostic::on_unimplemented",
        "diagnostic::do_not_recommend",
    ];
    if let Some((_, attrs)) = crate::source::cfg_attr(text) {
        return attrs.into_iter().all(known_attribute);
    }
    let name = text.split(['(', '=']).next().unwrap_or_default();
    BUILTIN.contains(&name) || name.starts_with("clippy::")
}

/// `for<'a> Trait`, where `'a` isn't in the trait.
fn unused_binder_lifetimes(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(bound) = ast::TypeBound::cast(node.clone()) else { return };
    let (Some(binder), Some(ty)) = (bound.for_binder(), bound.ty()) else { return };
    for param in binder.generic_param_list().iter().flat_map(ast::GenericParamList::lifetime_params) {
        let Some(lifetime) = param.lifetime() else { continue };
        let used = ty
            .syntax()
            .descendants_with_tokens()
            .any(|e| matches!(e, NodeOrToken::Token(t) if t.kind() == SyntaxKind::LIFETIME_IDENT && t.text() == lifetime.text()));
        if !used {
            sink(Lint::ExtraUnusedLifetimes, node, lifetime.syntax().text_range().start(), "this lifetime isn't used in the type".into());
        }
    }
}

/// An item, which has generics of its own.
fn is_item(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    matches!(
        node.kind(),
        K::FN
            | K::STRUCT
            | K::ENUM
            | K::UNION
            | K::TRAIT
            | K::IMPL
            | K::TYPE_ALIAS
            | K::CONST
            | K::STATIC
            | K::MODULE
            | K::EXTERN_BLOCK
            | K::MACRO_RULES
            | K::MACRO_DEF
    )
}

/// Does the `msrv` that holds at `node`, which the innermost `#[clippy::msrv = ".."]` and then the crate's gives, include Rust
/// 1.`since`?
fn msrv_allows(node: &SyntaxNode, config: &Config, since: u32) -> bool {
    let attribute = node.ancestors().flat_map(|n| own_attrs(&n).collect::<Vec<_>>()).find_map(|a| {
        let version = a.strip_prefix("clippy::msrv=\"")?.strip_suffix('"')?;
        Some(crate::config::parse_version(version))
    });
    attribute.unwrap_or_else(|| config.msrv()).is_none_or(|msrv| msrv >= (1, u64::from(since), 0))
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::NeedlessLifetimes | Lint::ElidableLifetimeNames => {
            "clippy reads resolved lifetimes, nagz the text: a path that may hide a lifetime parameter (`Ref<u8>` is `Ref<'_, u8>`) is known \
             only from the file's own types and traits, its `use`s and std's well-known names, and nagz says nothing where that decides \
             (a type of another file or crate); nor does it for a name that a glob of another file \
             of the crate may give (`use super::*`), or where a `macro_rules!` of the file writes a lifetime, on an item under a macro \
             attribute, or with a `use<..>` bound; a function or an `impl` that a macro that nagz can't expand writes or gets is missed, and \
             so is a function that a `macro_rules!` and its call write together (`fn $n<'a>(..)`), and for `elidable_lifetime_names` one that is all the definition's"
        }
        Lint::ExtraUnusedLifetimes => {
            "clippy reads resolved lifetimes, nagz the text: a lifetime that code a macro writes may use is known for the `macro_rules!` \
             of the file only, and an `impl` that holds a call of another macro is left alone; so is a name that a glob of another \
             file of the crate may give (`use super::*`); nothing is said of an item under a macro \
             attribute, and nagz doesn't look into expansions, so it lints no function that a macro writes, where clippy does"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::syntax::tests::found;

    /// The columns of what `lint` finds in `text`, which is on one line.
    fn cols(lint: Lint, text: &str) -> Vec<u32> {
        found(lint, text).into_iter().map(|(_, column, _)| column).collect()
    }

    /// No finding.
    const NONE: [u32; 0] = [];

    fn needless(text: &str) -> bool {
        !cols(Lint::NeedlessLifetimes, text).is_empty()
    }

    fn elidable(text: &str) -> bool {
        !cols(Lint::ElidableLifetimeNames, text).is_empty()
    }

    fn unused(text: &str) -> Vec<u32> {
        cols(Lint::ExtraUnusedLifetimes, text)
    }

    #[test]
    fn a_reference_is_elided_when_it_is_the_only_one_or_not_in_the_output() {
        assert!(needless("fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("fn f<'a>(x: &'a u8) {}"));
        assert!(needless("fn f<'a, 'b>(x: &'a u8, y: &'b u8) -> &'b u8 { y }"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: &'a u8) -> &'a u8 { x }"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: &u8) -> &'a u8 { x }"));
        assert!(!needless("fn f<'a>() -> &'a u8 { &0 }"));
        assert!(!needless("fn f<'a>(x: Option<&'a u8>, y: &'a u8) {}"));
    }

    #[test]
    fn the_message_names_the_elidable_lifetimes_and_the_place_is_the_first() {
        let found = found(Lint::NeedlessLifetimes, "fn f<'a, 'b, 'c>(x: &'a u8, y: &'b u8, z: &'c u8) -> &'c u8 { z }");
        assert_eq!(found, vec![(1, 6, "the following explicit lifetimes could be elided: 'a, 'b".to_string())]);
    }

    #[test]
    fn a_lifetime_in_a_path_is_the_other_lint() {
        assert!(elidable("fn f<'a>(x: Holder<'a>) {}"));
        assert!(!needless("fn f<'a>(x: Holder<'a>) {}"));
        assert!(elidable("fn f<'a>(x: &'a u8) -> Holder<'a> { todo!() }"));
        assert!(elidable("fn f<'a>(x: &'a [u8]) -> impl Iterator<Item = u8> + 'a { todo!() }"));
        assert!(needless("fn f<'a>(x: &'a Vec<u8>) -> Option<&'a u8> { None }"));
    }

    #[test]
    fn a_named_lifetime_in_a_nested_function_type_stops_it() {
        assert!(!needless("fn f<'a>(x: &'a u8, f: fn(&'a u8)) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, f: Box<dyn Fn(&'a u8)>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, f: impl Fn(&'a u8)) {}"));
        assert!(needless("fn f<'a>(x: &'a u8, f: Box<dyn Fn(&u8)>) {}"));
        assert!(needless("fn f<'a>(x: &'a u8, f: fn(&u8) -> &u8) {}"));
        assert!(needless("fn f<'a>(x: &'a u8, f: Box<dyn for<'b> Fn(&'b u8)>) {}"));
    }

    #[test]
    fn a_trait_object_with_a_lifetime_of_its_own_stops_it() {
        assert!(!needless("fn f<'a>(x: &'a u8, y: Box<dyn Tr + 'a>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: Box<dyn Tr + 'static>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: Box<dyn Tr + '_>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8) -> Box<dyn Iterator<Item = &'a u8> + 'a> { todo!() }"));
        assert!(needless("fn f<'a>(x: &'a u8, y: Box<dyn std::any::Any>) {}"));
        // In a bound, and in the arguments of a `Fn(..)`, but not in those of a `fn(..)`.
        for object in ["dyn Tr + '_", "dyn Tr + 'static"] {
            assert!(!needless(&format!("fn f<'a, F>(x: &'a u8, f: F) where F: Fn(Box<{object}>) {{}}")), "{object}");
            assert!(!needless(&format!("fn f<'a>(x: &'a u8, f: impl Fn(Box<{object}>)) {{}}")), "{object}");
            assert!(!needless(&format!("fn f<'a>(x: &'a u8, f: &dyn Fn(Box<{object}>)) {{}}")), "{object}");
            assert!(needless(&format!("fn f<'a>(x: &'a u8, f: fn(Box<{object}>)) {{}}")), "{object}");
        }
        assert!(!needless("fn f<'a, F: Into<Box<dyn Tr + 'static>>>(x: &'a u8, f: F) {}"));
        assert!(!needless("fn f<'a, F>(x: &'a u8, f: F) where Box<dyn Tr + 'static>: Into<F> {}"));
        assert!(needless("fn f<'a, F: Fn() -> Box<dyn std::any::Any>>(x: &'a u8, f: F) {}"));
    }

    #[test]
    fn impl_trait_in_an_argument_is_a_parameter_with_its_own_bounds() {
        assert!(needless("fn f<'a>(x: &'a u8, y: impl std::fmt::Display) {}"));
        assert!(needless("fn f<'a>(x: &'a u8, y: impl Iterator<Item = &'static u8>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: impl Iterator<Item = &'a u8>) {}"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: impl Iterator<Item = &u8>) {}"));
        // In a return type it is a type with its lifetimes.
        assert!(needless("fn f<'a>(x: &'a [u8]) -> impl Iterator<Item = &'a u8> { todo!() }"));
        assert!(elidable("fn f<'a>(x: &'a [u8]) -> impl Iterator<Item = &'a u8> + 'a { todo!() }"));
    }

    #[test]
    fn bounds_and_where_clauses_with_a_lifetime_stop_it() {
        assert!(!needless("fn f<'a, T: 'a>(x: &'a T) {}"));
        assert!(!needless("fn f<'a, T>(x: &'a T) where T: 'a {}"));
        assert!(!needless("fn f<'a, T: Lt<'a>>(x: &'a T) {}"));
        assert!(!needless("fn f<'a, 'b: 'a>(x: &'a u8, y: &'b u8) {}"));
        assert!(!needless("fn f<'a, 'b>(x: &'a u8, y: &'b u8) where 'b: 'a {}"));
        assert!(!needless("fn f<'a, T>(x: &'a T) where &'a T: Debug {}"));
        assert!(!needless("fn f<'a, T>(x: &'a T) where T: for<'b> Lt<'b> + 'a {}"));
        // `'static` and a binder's lifetimes are no one's to name.
        assert!(needless("fn f<'a, T: 'static>(x: &'a T) {}"));
        assert!(needless("fn f<'a, T>(x: &'a T) where T: 'static {}"));
        assert!(needless("fn f<'a, T: Lt<'static>>(x: &'a T) {}"));
        assert!(!needless("fn f<'a, T>(x: &'a T) where T: for<'b> Lt<'b> {}"));
        assert!(!needless("fn f<'a, T: for<'b> Lt<'b>>(x: &'a T) {}"));
    }

    #[test]
    fn a_lifetime_named_in_the_body_stops_it() {
        assert!(!needless("fn f<'a>(x: &'a u8) { let y: &'a u8 = x; }"));
        assert!(!needless("fn f<'a>(x: &'a u8) { let g = |y: &'a u8| y; }"));
        assert!(needless("fn f<'a>(x: &'a u8) { let y: &'static u8 = &0; }"));
        assert!(needless("fn f<'a>(x: &'a u8) { let y: &'_ u8 = x; }"));
        assert!(needless("fn f<'a>(x: &'a u8) { 'outer: loop { break 'outer; } }"));
        assert!(needless("fn f<'a>(x: &'a u8) { fn g<'b>(y: &'b u8) {} }"));
        assert!(!needless("fn f<'a>(x: &'a u8) { dbg!(Option::<&'a u8>::None); }"));
    }

    #[test]
    fn a_lifetime_of_an_outer_item_is_not_the_functions() {
        assert!(!needless("impl<'o> S<'o> { fn f<'a>(x: &'a u8, y: &'o u8) {} }"));
        assert!(needless("impl<'o> S<'o> { fn f<'a>(x: &'a u8) -> &'a u8 { x } }"));
        assert!(!needless("impl<'o> S<'o> { fn f<'a>(x: &'o u8, y: &'a u8) {} }"));
    }

    #[test]
    fn self_takes_the_lifetime_of_the_output() {
        assert!(needless("impl S { fn f<'a>(&'a self) -> &'a u8 { &0 } }"));
        assert!(!needless("impl S { fn f<'a>(&'a self, x: &u8) -> &'a u8 { &0 } }"));
        assert!(needless("impl S { fn f<'a>(&self, x: &'a u8) {} }"));
        assert!(!needless("impl S { fn f<'a>(&self, x: &'a u8) where Self: 'a {} }"));
    }

    #[test]
    fn an_explicit_self_type_needs_rust_1_81() {
        assert!(needless("impl S { fn f<'a>(self: &'a Self) -> &'a u8 { &0 } }"));
        assert!(!needless("#[clippy::msrv = \"1.80\"] impl S { fn f<'a>(self: &'a Self) -> &'a u8 { &0 } }"));
        assert!(needless("#[clippy::msrv = \"1.81\"] impl S { fn f<'a>(self: &'a Self) -> &'a u8 { &0 } }"));
        // `&'a self` is no explicit type.
        assert!(needless("#[clippy::msrv = \"1.80\"] impl S { fn f<'a>(&'a self) -> &'a u8 { &0 } }"));
        // A function of a trait without a body looks at its parameters' names as clippy gives them.
        assert!(!needless("#[clippy::msrv = \"1.80\"] trait T { fn f<'a>(self: &'a Self) -> &'a u8; }"));
    }

    #[test]
    fn what_the_signature_hides_decides_where_the_file_says() {
        let file = "struct H<'a>(&'a u8); struct P(u8); type A<'a> = H<'a>; type B = P; trait L<'a> {} trait N {} ";
        let case = |text: &str| needless(&format!("{file}{text}"));
        assert!(!case("fn f<'a>(x: &'a u8, y: H) -> &'a u8 { x }"));
        assert!(!case("fn f<'a>(x: &'a u8, y: A) -> &'a u8 { x }"));
        assert!(!case("fn f<'a>(x: &'a u8, y: &dyn L) -> &'a u8 { x }"));
        assert!(!case("fn f<'a>(x: &'a u8, y: std::cell::Ref<u8>) -> &'a u8 { x }"));
        assert!(!case("fn f<'a>(x: &'a u8, y: &mut std::fmt::Formatter) -> &'a u8 { x }"));
        assert!(case("fn f<'a>(x: &'a u8, y: P) -> &'a u8 { x }"));
        assert!(case("fn f<'a>(x: &'a u8, y: B) -> &'a u8 { x }"));
        assert!(case("fn f<'a>(x: &'a u8, y: H<'_>) {}"));
        assert!(case("fn f<'a>(x: &'a u8, y: &dyn N) {}"));
        assert!(!case("fn f<'a>(x: &'a u8, y: &dyn N) -> &'a u8 { x }"));
        assert!(case("fn f<'a>(x: &'a u8, y: String, z: Vec<Option<u8>>) -> &'a u8 { x }"));
        // Hidden but unused by the output, the lifetime of `x` is still the one.
        assert!(case("fn f<'a>(x: &'a u8, y: H) {}"));
    }

    #[test]
    fn what_the_file_does_not_say_is_not_guessed() {
        // `Foo` may be a type with a lifetime, and then the output's lifetime is `x`'s or `y`'s: clippy says one thing for each.
        assert!(!needless("fn f<'a>(x: &'a u8, y: Foo) -> &'a u8 { x }"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: m::Foo) -> &'a u8 { x }"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: Box<Foo>) -> &'a u8 { x }"));
        assert!(!needless("fn f<'a>(x: &'a u8, y: m!()) -> &'a u8 { x }"));
        assert!(!needless("use m::*; fn f<'a>(x: &'a u8, y: Foo) -> &'a u8 { x }"));
        // `Self` and the parameters of the generics hide nothing.
        assert!(needless("impl S { fn f<'a>(x: &'a u8, y: Self) -> &'a u8 { x } }"));
        assert!(needless("fn f<'a, T>(x: &'a u8, y: T) -> &'a u8 { x }"));
        assert!(needless("fn f<'a, T: Tr>(x: &'a u8, y: T::Item) -> &'a u8 { x }"));
        assert!(needless("fn f<'a, T: Iterator>(x: &'a u8, y: <T as Iterator>::Item) -> &'a u8 { x }"));
    }

    #[test]
    fn a_name_is_looked_up_in_the_module_that_uses_it() {
        let h = "mod a { pub struct H<'a>(pub &'a u8); pub struct P(pub u8); } ";
        let case = |text: &str| needless(&format!("{h}{text}"));
        assert!(case("use a::P; fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(case("use self::a::P; fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(case("use crate::a::P; fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(case("fn f<'x>(x: &'x u8, y: a::P) -> &'x u8 { x }"));
        assert!(case("fn f<'x>(x: &'x u8, y: crate::a::P) -> &'x u8 { x }"));
        assert!(!case("use a::H; fn f<'x>(x: &'x u8, y: H) -> &'x u8 { x }"));
        assert!(!case("fn f<'x>(x: &'x u8, y: a::H) -> &'x u8 { x }"));
        // A name of another module isn't in scope: it may come from anywhere.
        assert!(!case("fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(!case("mod b { fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x } }"));
        assert!(case("mod b { use super::a::P; fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x } }"));
        // `super` of the file's root is another file.
        assert!(!needless("use super::P; struct P(u8); fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(!needless("use other::P; struct P(u8); fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(!needless("use a::P as Q; struct P(u8); fn f<'x>(x: &'x u8, y: Q) -> &'x u8 { x }"));
        // What a function's body, or a glob, may bring in decides nothing about the signature's names.
        assert!(!needless("struct P(u8); fn g() { struct P<'a>(&'a u8); } fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(!needless("use other::*; fn f<'x>(x: &'x u8, y: Vec<u8>, z: Foo) -> &'x u8 { x }"));
        assert!(needless("use other::*; fn f<'x>(x: &'x u8, y: u8) -> &'x u8 { x }"));
        assert!(!needless("use other::*; fn f<'x>(x: &'x u8, y: Vec<u8>) -> &'x u8 { x }"));
        assert!(needless("use std::*; fn f<'x>(x: &'x u8, y: Vec<u8>) -> &'x u8 { x }"));
        // Two things of one name in a module, that differ, aren't known.
        assert!(!needless("struct P; struct P<'a>(&'a u8); fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"));
        assert!(!needless(
            "mod a { pub struct P<'a>(pub &'a u8); } mod b { pub struct P; } use a::P; fn f<'x>(x: &'x u8, y: P) -> &'x u8 { x }"
        ));
    }

    #[test]
    fn std_names_are_known_by_their_module() {
        assert!(needless("use std::fmt::Display; fn f<'x>(x: &'x u8, y: &dyn Display) {}"));
        assert!(needless("use std::fmt; fn f<'x>(x: &'x u8, y: &dyn fmt::Display) {}"));
        assert!(!needless("use std::path::Display; fn f<'x>(x: &'x u8, y: Display) -> &'x u8 { x }"));
        assert!(!needless("use std::io::Lines; fn f<'x>(x: &'x u8, y: Lines<u8>) -> &'x u8 { x }"));
        assert!(!needless("use std::str::Chars; fn f<'x>(x: &'x u8, y: Chars) -> &'x u8 { x }"));
        assert!(needless("use std::str::Chars; fn f<'x>(x: &'x u8, y: Chars<'_>) {}"));
        assert!(needless("fn f<'x>(x: &'x u8, y: std::collections::HashMap<u8, u8>) -> &'x u8 { x }"));
        // A module or a function that a `use` gives a primitive's name leaves the primitive, and a C type has no lifetime.
        assert!(needless("use std::fmt as u8; fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("use std::mem::swap as u8; fn f<'x>(x: &'x str, y: u8) -> &'x str { x }"));
        assert!(needless("use std::ffi::c_int; fn f<'x>(x: &'x u8, y: c_int) -> &'x u8 { x }"));
        assert!(!needless("use std::fmt::Formatter as u8; fn f<'x>(x: &'x str, y: &mut u8) -> &'x str { x }"));
        assert!(!needless("use other::fmt as u8; fn f<'x>(x: &'x str, y: u8) -> &'x str { x }"));
        // A name that shadows the prelude's.
        assert!(!needless("struct Vec<'a>(&'a u8); fn f<'x>(x: &'x u8, y: Vec) -> &'x u8 { x }"));
    }

    #[test]
    fn items_under_a_macro_attribute_are_left_alone() {
        assert!(!needless("#[async_trait] impl T for S { fn f<'a>(x: &'a u8) -> &'a u8 { x } }"));
        assert!(!needless("#[tracing::instrument] fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(!needless("#[async_trait] trait T { fn f<'a>(x: &'a u8) -> &'a u8; }"));
        assert!(!needless("#[cfg_attr(feature = \"x\", wasm_bindgen)] fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("#[inline] #[must_use] #[cfg_attr(test, allow(dead_code))] fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("#[doc = \"a\"] #[clippy::msrv = \"1.70\"] fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert_eq!(unused("#[wasm_bindgen] fn f<'a>() {}"), NONE);
        assert_eq!(unused("#[async_trait] impl<'a> T for S {}"), NONE);
    }

    #[test]
    fn async_and_the_other_qualifiers_are_functions_too() {
        assert!(needless("async fn f<'a>(x: &'a u8) {}"));
        assert!(needless("const fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("unsafe fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        assert!(needless("extern \"C\" fn f<'a>(x: &'a u8) -> &'a u8 { x }"));
        // The functions of an `extern` block aren't.
        assert!(!needless("extern \"C\" { fn f<'a>(x: &'a u8) -> &'a u8; }"));
    }

    #[test]
    fn trait_items_and_the_methods_of_impls() {
        assert!(needless("trait T { fn f<'a>(&'a self) -> &'a u8; }"));
        assert!(needless("trait T { fn f<'a>(&'a self) -> &'a u8 { &0 } }"));
        assert!(needless("impl T for S { fn f<'a>(&'a self) -> &'a u8 { &0 } }"));
        assert!(!needless("trait T<'t> { fn f(&self, x: &'t u8) -> &'t u8; }"));
    }

    #[test]
    fn levels_are_the_functions_and_the_items_around() {
        assert!(!needless("#[allow(clippy::needless_lifetimes)] fn f<'a>(x: &'a u8) {}"));
        assert!(!needless("#[allow(clippy::needless_lifetimes)] mod m { fn f<'a>(x: &'a u8) {} }"));
        assert!(!needless("#[expect(clippy::needless_lifetimes)] fn f<'a>(x: &'a u8) {}"));
        assert!(needless("mod m { fn f<'a>(x: &'a u8) {} }"));
        assert!(needless("fn outer() { fn f<'a>(x: &'a u8) {} }"));
    }

    #[test]
    fn the_place_is_the_first_declared_of_the_lifetimes_that_are_elided() {
        // clippy sorts its spans: `'a` is first though `'b`'s input comes before it.
        let text = "impl S { fn f<'a, 'b>(self: &Self, p: H<'b>, q: [&'a u8; 2]) {} }";
        assert_eq!(cols(Lint::ElidableLifetimeNames, text), vec![15]);
    }

    #[test]
    fn the_places_are_the_first_lifetime_declared_and_a_line_a_function() {
        assert_eq!(cols(Lint::NeedlessLifetimes, "pub fn f<'a>(x: &'a u8) {}"), vec![10]);
        let multi = "fn f<\n    'a,\n>(x: &'a u8) {}";
        assert_eq!(found(Lint::NeedlessLifetimes, multi).first().map(|f| (f.0, f.1)), Some((2, 5)));
    }

    #[test]
    fn a_lifetime_a_function_does_not_use_is_extra() {
        assert_eq!(unused("fn f<'a>() {}"), vec![6]);
        assert_eq!(unused("fn f<'a, 'b>(x: &'b u8) {}"), vec![6]);
        assert_eq!(unused("fn f<'a>(x: u8) { let y: &'a u8 = &0; }"), vec![6]);
        assert_eq!(unused("fn f<'a>(x: &'a u8) {}"), NONE);
        assert_eq!(unused("fn f<'a>() -> &'a u8 { &0 }"), NONE);
        assert_eq!(unused("fn f<'a, T: 'a>(x: T) {}"), NONE);
        assert_eq!(unused("fn f<'a, T>(x: T) where T: Lt<'a> {}"), NONE);
        assert_eq!(unused("fn f<'a, T>(x: T) where Option<&'a u8>: Debug {}"), NONE);
        assert_eq!(unused("fn f<'a>(x: impl Lt<'a>) {}"), NONE);
        assert_eq!(unused("fn f<'a>(x: Box<dyn Fn(&'a u8)>) {}"), NONE);
        let msg = found(Lint::ExtraUnusedLifetimes, "fn f<'a>() {}");
        assert_eq!(msg[0].2, "this lifetime isn't used in the function definition");
    }

    #[test]
    fn a_lifetime_used_only_in_where_predicates_about_itself_is_extra() {
        // A function with a lifetime in a `where` clause is skipped, whatever it says.
        assert_eq!(unused("fn f<'a, 'b: 'a>(x: &'b u8) {}"), NONE);
        assert_eq!(unused("fn f<'a>(x: u8) where u8: 'a {}"), NONE);
        assert_eq!(unused("impl<'a, 'b: 'a> S<'b> {}"), vec![6]);
        assert_eq!(unused("impl<'a> S where S: 'a {}"), vec![6]);
        assert_eq!(unused("impl<'a, T> Tr for T where T: Lt<'a> {}"), NONE);
    }

    #[test]
    fn methods_of_a_trait_impl_are_not_checked_for_extra_lifetimes() {
        assert_eq!(unused("impl T for S { fn f<'a>(&self) {} }"), NONE);
        assert_eq!(unused("impl S { fn f<'a>(&self) {} }"), vec![15]);
        assert_eq!(unused("trait T { fn f<'a>(&self); }"), vec![16]);
        assert_eq!(unused("trait T { fn f<'a>(&self) {} }"), vec![16]);
    }

    #[test]
    fn impl_lifetimes_count_what_the_whole_impl_says() {
        assert_eq!(unused("impl<'a> S {}"), vec![6]);
        assert_eq!(unused("impl<'a> T for S {}"), vec![6]);
        assert_eq!(unused("impl<'a, 'b> S {}"), vec![6, 10]);
        assert_eq!(unused("impl<'a> S<'a> {}"), NONE);
        assert_eq!(unused("impl<'a> S { fn f(&self, x: &'a u8) {} }"), NONE);
        assert_eq!(unused("impl<'a> S { fn f(&self) { let x: Option<&'a u8> = None; } }"), NONE);
        assert_eq!(unused("impl<'a> S { const C: Option<&'a u8> = None; }"), NONE);
        assert_eq!(unused("impl<'a> S { fn f(&self) { let g = |x: &'a u8| x; } }"), NONE);
        // A label isn't a lifetime.
        assert_eq!(unused("impl<'a> S { fn f(&self) { 'a: { break 'a; } } }"), vec![6]);
        // A function of the impl that declares its own `'a` is another's.
        assert_eq!(unused("impl<'a> S { fn f() { fn g<'a>(x: &'a u8) {} } }"), vec![6]);
        let msg = found(Lint::ExtraUnusedLifetimes, "impl<'a> S {}");
        assert_eq!(msg[0].2, "this lifetime isn't used in the impl");
    }

    #[test]
    fn a_macro_may_use_the_impl_s_lifetime() {
        assert_eq!(unused("impl<'a> S { other!(); }"), NONE);
        assert_eq!(unused("impl<'a> S { m!(); } macro_rules! m { () => { fn f(&self, x: &'a u8) {} }; }"), NONE);
        assert_eq!(unused("impl<'a> S { m!(); } macro_rules! m { () => { fn f(&self) {} }; }"), vec![6]);
        assert_eq!(unused("impl<'a> S { fn f(&self) { m!(&'a u8); } }"), NONE);
    }

    #[test]
    fn an_impl_s_lifetime_used_once_is_elidable() {
        assert!(elidable("impl<'a> Debug for H<'a> {}"));
        assert!(elidable("impl<'a, 'b> Debug for P<'a, 'b> {}"));
        assert!(!needless("impl<'a> Debug for H<'a> {}"));
        assert!(!elidable("impl<'a> Lt<'a> for H<'a> {}"));
        assert!(!elidable("impl<'a> Debug for H<'a> where H<'a>: Sized {}"));
        assert!(!elidable("impl<'a> S { fn f(x: Holder<'a>) {} }"));
        assert!(elidable("impl<'a> S { fn f(&self) { let x: Holder<'a> = todo!(); } }"));
        let msg = found(Lint::ElidableLifetimeNames, "impl<'a, 'b> Debug for P<'a, 'b> {}");
        assert_eq!(msg, vec![(1, 6, "the following explicit lifetimes could be elided: 'a, 'b".to_string())]);
    }

    #[test]
    fn an_impl_s_reference_is_needless_not_elidable() {
        assert!(needless("impl<'a> S { const C: &'a u8 = &0; }"));
        assert!(!elidable("impl<'a> S { const C: &'a u8 = &0; }"));
    }

    #[test]
    fn a_binder_that_the_trait_object_does_not_use_is_extra() {
        assert_eq!(unused("fn f(x: &dyn for<'b> Tr) {}"), vec![18]);
        assert_eq!(unused("fn f<T: for<'b> Tr>(x: T) {}"), vec![13]);
        assert_eq!(unused("fn f<T>(x: T) where T: for<'b> Tr {}"), vec![28]);
        assert_eq!(unused("fn f(x: &dyn for<'b> Lt<'b>) {}"), NONE);
        assert_eq!(unused("fn f<T>(x: T) where for<'b> &'b T: Debug {}"), NONE);
        assert_eq!(unused("fn f<T>(x: T) where for<'b> T: Tr {}"), NONE);
    }

    #[test]
    fn a_macro_of_the_file_that_writes_a_lifetime_may_use_the_functions() {
        let m = "macro_rules! m { () => { let _x: Option<&'a u8> = None; } } ";
        assert!(!needless(&format!("{m}fn f<'a>(x: &'a u8) {{ m!(); }}")));
        assert!(!needless(&format!("fn f<'a>(x: &'a u8) {{ m!(); }} {m}")));
        assert!(!needless("fn f<'a>(x: &'a u8) { macro_rules! k { () => { let _y: &'a u8 = &0; } } k!(); }"));
        // One that writes none, or `'static`, doesn't, and nor does one of another file.
        assert!(needless("macro_rules! m { () => { let _x: &'static u8 = &0; } } fn f<'a>(x: &'a u8) { m!(); }"));
        assert!(needless("fn f<'a>(x: &'a u8) { other::m!(); println!(\"{}\", x); }"));
        assert_eq!(unused(&format!("{m}impl<'a> S {{ fn g(&self) {{ m!(); }} }}")), NONE);
        assert_eq!(unused("macro_rules! m { () => { let _x: &'static u8 = &0; } } impl<'a> S { fn g(&self) { m!(); } }"), [61]);
    }

    #[test]
    fn code_a_macro_writes_is_not_seen() {
        assert!(!needless("macro_rules! m { () => { fn f<'a>(x: &'a u8) {} }; }"));
        assert_eq!(unused("macro_rules! m { () => { fn f<'a>() {} }; }"), NONE);
        assert!(!needless("m!(fn f<'a>(x: &'a u8) {});"));
    }
}
