//! Lints on the head of an `impl` or a function: which trait is implemented for which type, and what a function's signature
//! says. Ported from clippy's file of each name (rust-clippy at `rust-1.100.0`).
//!
//! clippy asks the compiler for a type. Here a type is what the file writes, as far as its own items and `use`s say what the
//! names mean ([`types`]); where they don't, the lint says nothing. What another file of the crate may add, an `impl` of
//! `Display` or an `impl<T> From<T>`, is for the crate's pass ([`crate::gated::Gate::Lacks`]).

mod constructors;
mod conversions;
mod derives;
mod functions;
mod names;
pub(super) mod types;
mod written;

#[cfg(test)]
mod tests;

pub(crate) use constructors::{Told, Types};
pub(crate) use names::{HERE, raw, type_name};
pub(crate) use written::{Renamed, Written, names_of};

use super::restrictions::may_leave_out;
use super::scope;
use super::{OneBuild, Place, Sink, bare};
use crate::gated::{self, Candidate, Implemented};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericArgs};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::IMPL | SyntaxKind::FN)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, one_build: &OneBuild, sink: &mut Sink<'_>) {
    if outside.is_some() || !matches!(node.kind(), SyntaxKind::IMPL | SyntaxKind::FN) {
        return;
    }
    let mut sink = |lint, at: &SyntaxNode, start, message| {
        if is_built(at, config) {
            sink(lint, at, start, message);
        }
    };
    if let Some(imp) = ast::Impl::cast(node.clone()) {
        let Some(name) = trait_name(&imp) else { return };
        if may_be_rewritten(node) {
            return;
        }
        match name {
            "PartialEq" | "PartialOrd" | "Ord" => derives::check(&imp, config, one_build, &mut sink),
            "Borrow" => derives::hash_and_borrow(&imp, config, one_build, &mut sink),
            "TryFrom" => conversions::infallible_try_from(&imp, &mut sink),
            _ => {}
        }
    } else if let Some(function) = ast::Fn::cast(node.clone()) {
        functions::check(&function, config, &mut sink);
        constructors::check(&function, &mut sink);
    }
}

/// The findings of `item` that wait for the crate: those that an `impl` in another file takes away, or makes.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let Some(imp) = ast::Impl::cast(item.clone()) else { return };
    if imp.trait_().is_some() {
        if trait_name(&imp).is_some_and(|n| n == "Into") && !may_be_rewritten(item) {
            conversions::from_over_into(&imp, out);
        }
    } else {
        constructors::to_string(&imp, out);
    }
}

/// The methods of `item`, an inherent `impl`, that are a `to_string` and that a macro's call gives. What that writes doesn't show whether the `String` is
/// the prelude's, so the crate says.
pub(crate) fn to_string_by_a_call(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    let Some(imp) = ast::Impl::cast(item.clone()).filter(|i| i.trait_().is_none()) else { return };
    let before = out.len();
    constructors::to_string(&imp, out);
    for candidate in &mut out[before..] {
        candidate.asks = Some(Box::new(gated::Asks::Prelude("String".to_string())));
    }
}

/// The findings of `item` as far as its file says in which builds the type has the `impl` that takes them away, or makes them: the methods
/// of an inherent `impl` that are a `to_string`, and an `impl` of `Into` in a body. What waits for the crate is a candidate.
pub(super) fn here(item: &SyntaxNode, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    let Some(imp) = ast::Impl::cast(item.clone()) else { return };
    if imp.trait_().is_none() {
        constructors::to_string_here(&imp, config, one_build, sink);
    } else if !gated::in_modules(item) && trait_name(&imp).is_some_and(|n| n == "Into") && !may_be_rewritten(item) {
        // Where the `impl` is comes first: most are in a module, and a name costs more.
        conversions::from_over_into_here(&imp, config, one_build, sink);
    }
}

/// The name of the type that `imp`, which is for no trait, is for: that of the type itself where it is written as an alias.
pub(crate) fn implementing(imp: &ast::Impl) -> Option<String> {
    type_name(&types::aliased_adts(imp, types::unparen(imp.self_ty()?)).1)
}

/// Is `lint` one that [`candidates`] gives?
pub(crate) fn has(lint: Lint) -> bool {
    matches!(lint, Lint::FromOverInto | Lint::InherentToString | Lint::InherentToStringShadowDisplay)
}

/// The `impl` of `Display`, or the `impl<T> From<T>`, that `imp` is, for the findings that wait to hear that there is none.
pub(crate) fn implemented(imp: &ast::Impl) -> Option<Implemented> {
    let of = trait_name(imp).filter(|n| matches!(*n, "Display" | "From"))?;
    let ast::Type::PathType(of_trait) = imp.trait_()? else { return None };
    if of == "From" && !conversions::is_from_anything(imp, &of_trait.path()?) {
        return None;
    }
    let ty = crate::outline::type_path(imp.self_ty()).pop()?;
    Some(Implemented { of: of.to_string(), ty })
}

/// The path of the type that `imp`, in a module, is surely an `impl` of std's `Display` for, from that module. Empty where that isn't sure, and
/// for one beside its type, which the file sees by itself.
pub(crate) fn displayed(imp: &ast::Impl) -> Vec<String> {
    let path = crate::outline::type_path(imp.self_ty().map(types::unparen));
    // This is first: most are beside it, and what a name means is read of the whole scope.
    let is_beside = matches!(path.as_slice(), [name] if types::has_adt_beside(imp.syntax(), name));
    if is_beside || !gated::in_modules(imp.syntax()) || !implements(imp, super::Std::Display) || may_be_rewritten(imp.syntax()) {
        return Vec::new();
    }
    path
}

/// The types that a `macro_rules!` may implement `Display` or `From` for by itself: the names after a `for`.
pub(crate) fn written_by(rules: &ast::MacroRules) -> Vec<Implemented> {
    let tokens = || rules.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
    let mut out = Vec::new();
    for of in ["Display", "From"] {
        if !super::any_token(rules.syntax(), |k, text| k == SyntaxKind::IDENT as u16 && text == of) {
            continue;
        }
        // A path's last name is what counts, so each name up to a `{` or a `<` is taken.
        let mut after_for = false;
        for token in tokens() {
            match token.kind() {
                SyntaxKind::FOR_KW => after_for = true,
                SyntaxKind::L_CURLY | SyntaxKind::L_ANGLE => after_for = false,
                SyntaxKind::IDENT if after_for => {
                    out.push(Implemented { of: of.to_string(), ty: bare(token.text()).to_string() });
                }
                _ => {}
            }
        }
    }
    out
}

/// The traits that a lint of this module is about.
const TRAITS: &[&str] = &["PartialEq", "PartialOrd", "Ord", "Borrow", "TryFrom", "Into", "Display", "From"];

/// The name that the trait of `imp` has where it is defined, if it is one of [`TRAITS`] by its name or by the one that a `use`
/// of the file gives it. Whether it is std's is not asked yet.
fn trait_name(imp: &ast::Impl) -> Option<&'static str> {
    let ast::Type::PathType(ty) = imp.trait_()? else { return None };
    let segment = ty.path()?.segment()?.name_ref()?;
    let written = bare(segment.text());
    if let Some(name) = TRAITS.iter().find(|name| **name == written) {
        return Some(name);
    }
    if !scope::renames_one_of(imp.syntax(), written, TRAITS) {
        return None;
    }
    TRAITS.iter().find(|name| scope::renames_one_of(imp.syntax(), written, &[name])).copied()
}

/// Is the trait of `imp` the one of std's that `of` is?
fn implements(imp: &ast::Impl, of: super::Std) -> bool {
    imp.excl_token().is_none() && imp.trait_().is_some_and(|t| types::std_type(&t) == Some(of))
}

/// Is a bare `From` std's in the place of the trait of `imp`?
pub(crate) fn gives_from(imp: &ast::Impl) -> bool {
    super::which(&scope::in_scope(&["From".to_string()], imp.syntax())) == Some(super::Std::From)
}

/// What a type is, as far as an `impl` of a trait of std's for it asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heads {
    /// A generic parameter, a type of one or a reference to one: no crate may have an `impl` for those.
    Parameter,
    /// An item of the file.
    Own,
    Primitive,
    Other,
}

pub(crate) fn heads_of(ty: &ast::Type) -> Heads {
    match types::unparen(ty.clone()) {
        ast::Type::RefType(ty) if ty.ty().is_some_and(|ty| heads_of(&ty) == Heads::Parameter) => Heads::Parameter,
        ast::Type::PathType(path) => {
            let Some(names) = path.path().and_then(|p| scope::segments(&p)) else { return Heads::Parameter };
            match scope::own(&names[0], path.syntax()) {
                scope::Own::Parameter => Heads::Parameter,
                scope::Own::Item(_) if names.len() == 1 => Heads::Own,
                _ if types::is_primitive(ty) => Heads::Primitive,
                // As a reference is to `impl From<..> for Box<T>`.
                _ if types::std_type(ty) == Some(super::Std::Box) && is_of_a_parameter(ty) => Heads::Parameter,
                _ => Heads::Other,
            }
        }
        _ => Heads::Other,
    }
}

fn is_of_a_parameter(ty: &ast::Type) -> bool {
    let args = types::path_of(ty).map_or_default(|path| types::args_of(&path));
    args.iter().any(|arg| matches!(arg, ast::GenericArg::TypeArg(arg) if arg.ty().is_some_and(|ty| heads_of(&ty) == Heads::Parameter)))
}

/// The type that is the one argument of the trait of `imp`, if it has one.
fn trait_argument(imp: &ast::Impl) -> Option<ast::Type> {
    let ast::Type::PathType(ty) = imp.trait_()? else { return None };
    let args = ty.path()?.segment()?.generic_arg_list()?;
    let mut args = args.generic_args();
    match (args.next(), args.next()) {
        (Some(ast::GenericArg::TypeArg(a)), None) => a.ty(),
        _ => None,
    }
}

/// The predicates of the `#[cfg(..)]`s of `node` itself.
fn cfgs(node: &SyntaxNode) -> Vec<String> {
    own_attrs(node).filter_map(|a| crate::source::predicate(&a).map(str::to_string)).collect()
}

/// Those of `node` and of what it is in, in its file.
fn cfgs_around(node: &SyntaxNode) -> Vec<String> {
    node.ancestors().flat_map(|n| cfgs(&n)).collect()
}

/// [`cfgs_around`], with a `test` for each `#[test]` on `node` or around it: rustc leaves such a function out of any other build.
fn builds_around(node: &SyntaxNode) -> Vec<String> {
    let of = |a: String| crate::source::predicate(&a).map(str::to_string).or_else(|| test_when(&a));
    node.ancestors().flat_map(|n| own_attrs(&n)).filter_map(of).collect()
}

/// The predicate that `attribute` puts what it is on under by a `#[test]`, which a `cfg_attr` may give: only where its own predicate holds.
fn test_when(attribute: &str) -> Option<String> {
    if crate::source::is_test(attribute) {
        return Some("test".to_string());
    }
    let (when, given) = crate::source::cfg_attr(attribute)?;
    let test = given.into_iter().find_map(test_when)?;
    Some(format!("any({test},not({when}))"))
}

/// May the build here with `cfg(test)`, or without it, as `test` says, have what is under all of `cfgs`? A feature or a name that something
/// else may set is one that it may have.
pub(crate) fn may_be_there(cfgs: &[String], test: bool, config: &Config) -> bool {
    cfgs.iter().all(|when| config.surely_here(when, test) != Some(false))
}

/// Is `node` known to be in a build here? What is under a `cfg` that is off, or that isn't known, may be code that clippy doesn't
/// see.
pub(crate) fn is_built(node: &SyntaxNode, config: &Config) -> bool {
    built_in(node, config).contains(&Some(true))
}

/// Is `node` in the build here without `cfg(test)`, and in the one with it, as far as its file says? `None` where that isn't known.
pub(super) fn built_in(node: &SyntaxNode, config: &Config) -> [Option<bool>; 2] {
    built_under(std::iter::once(node), config)
}

/// [`built_in`], of what is in all of `nodes`, which may be of more than one tree.
pub(super) fn built_under<'a>(nodes: impl Iterator<Item = &'a SyntaxNode>, config: &Config) -> [Option<bool>; 2] {
    let attrs = nodes.flat_map(SyntaxNode::ancestors).flat_map(|n| own_attrs(&n));
    kept_by(&attrs.filter(|a| may_leave_out(a)).collect::<Vec<_>>(), config)
}

/// Do the attributes of `nodes` themselves leave what is under all of them in those builds?
pub(super) fn kept_by_its_own<'a>(nodes: impl Iterator<Item = &'a SyntaxNode>, config: &Config) -> [Option<bool>; 2] {
    kept_by(&nodes.flat_map(own_attrs).filter(|a| may_leave_out(a)).collect::<Vec<_>>(), config)
}

/// Do the attributes `cfgs` leave what is under all of them in the build here without `cfg(test)`, and in the one with it?
fn kept_by(cfgs: &[String], config: &Config) -> [Option<bool>; 2] {
    [false, true].map(|test| {
        let mut is_known = true;
        for kept in cfgs.iter().map(|a| config.keeps(a, test)) {
            if kept == Some(false) {
                return kept;
            }
            is_known &= kept.is_some();
        }
        is_known.then_some(true)
    })
}

/// Has the build here without `cfg(test)` `other` where it has `node`, and has the one with it? `None` where that isn't known.
pub(super) fn there_with_in(other: &SyntaxNode, node: &SyntaxNode, config: &Config) -> [Option<bool>; 2] {
    let shared = other.ancestors().find(|a| a.text_range().contains_range(node.text_range()));
    let apart = other.ancestors().take_while(|a| Some(a) != shared.as_ref());
    kept_by(&apart.flat_map(|n| own_attrs(&n)).filter(|a| may_leave_out(a)).collect::<Vec<_>>(), config)
}

/// Can an attribute on `node` or around it be a macro that writes other code than the file has? One of a file's own is no
/// macro: `#![no_std]`, `#![feature(..)]`.
pub(crate) fn may_be_rewritten(node: &SyntaxNode) -> bool {
    node.ancestors().filter(|n| n.kind() != SyntaxKind::SOURCE_FILE).any(|n| has_a_macro(&n))
}

/// Can an attribute on `node` itself be such a macro?
pub(crate) fn has_a_macro(node: &SyntaxNode) -> bool {
    own_attrs(node).any(|a| !is_no_macro(&a))
}

/// Is `attribute` one of the compiler's or a tool's, or what a derive of serde's reads? `#[unsafe(..)]` holds only the compiler's.
pub(crate) fn is_no_macro(attribute: &str) -> bool {
    let name = attribute.split(['(', '=']).next().unwrap_or_default();
    matches!(name, "derive" | "repr" | "serde" | "macro_use" | "path" | "unsafe")
        || ["clippy::", "rustfmt::", "diagnostic::"].iter().any(|tool| name.starts_with(tool))
        || super::uses::is_plain(attribute)
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::DerivedHashWithManualEq | Lint::DeriveOrdXorPartialOrd => {
            "a type that another file has, or an alias of one, or one with parameters by an alias; a type or the trait's argument by a path (`self::A`), or by an import that leads through a module (`use m::A as B`), has no `self`, `super` or `crate` in front, or shares its name with another item under a `cfg`; a derive in a `cfg_attr`; a type or an `impl` under a `cfg` \
             that isn't known to be on or off here; a type with the name of the derive (`struct Hash`); an \
             `impl` whose generic parameters aren't named as the type's are; an `impl` that a macro writes; either under an attribute that may be a macro"
        }
        Lint::ImplHashBorrowWithStrAndBytes => {
            "the `impl`s of `Borrow<str>`, `Borrow<[u8]>` and `Hash` have to be in one module of a file with the type, which has no \
             generic parameters; one of them or the type under a `cfg` that isn't known to be on or off here; an `impl` that a macro writes"
        }
        Lint::FromOverInto => {
            "an `impl` for a type that isn't a primitive, a reference, a tuple, an array, `String`, `Vec` or a type of the file; one with a \
             macro among its items; one that a macro writes; a type with the last name of one that has an `impl<T> From<T>`, or that a \
             macro of the crate names, which is left alone, as is one whose `impl<T> From<T>` is under a `cfg` that isn't known to be on or off here; a name that a glob of another file of the crate may give (`use super::*`); a crate with a file that isn't found, or whose macros may load one from anywhere"
        }
        Lint::InfallibleTryFrom => {
            "an `impl` that an attribute may rewrite; an error that has no value but isn't written as `Infallible`, `!` or an `enum` of the file with no variants: an alias, a `struct` \
             with such a field, a tuple; an `impl` under a `cfg` that isn't known to be on here; an `impl` that a macro writes"
        }
        Lint::InherentToString | Lint::InherentToStringShadowDisplay => {
            "a type of another module that has parameters, that a macro writes, or of whose name its file has an alias too; an alias of `String`; a \
             `String` where a glob may give the name: one of another crate, or of a module that has one or calls a macro in the place of an item, but for a `macro_rules!` of its file that is seen to write no type and no `use`; a type with a derive that isn't std's or serde's, or an attribute that may \
             be a macro, which may give it a `Display`; a type whose `Display` is in a body of another module, or is written by a macro; a method in an `impl` for an alias that has parameters; an `impl` in a body for a type outside of it; one in a body where a glob may give the name `String`, whatever it gives; a type with parameters beside such a glob, where it or an alias that leads to it is under a `cfg` that the `impl` isn't under; a type under a `cfg` whose name an import has too, with the `Display` beside it; one that has generic \
             parameters and a `Display`; a type or a `Display` under a `cfg` that isn't known to be on or off here; a type with the last name of one that has a `Display` elsewhere in the crate, or that a call of a macro names, but for a `macro_rules!` of its file where neither that nor the call names the trait or calls another macro; a method that a call gives a macro of another file or crate; a crate with a \
             file that isn't found, or whose macros may load one from anywhere"
        }
        Lint::ManualAsyncFn => {
            "before edition 2024, a function with more than one lifetime, or with a type that may hide one, and in any edition such a function with a `use<..>`; \
             a function that an attribute may rewrite or a macro writes"
        }
        Lint::MustUseUnit => {
            "a `must_use` in a `cfg_attr`; a function under a `cfg` that isn't known to be on here; a function that an attribute may rewrite or a macro writes"
        }
        Lint::NewRetNoSelf => {
            "a result with a type in it that the file doesn't settle: an import that isn't of std, an alias, `impl Trait`, `dyn Trait`, \
             an associated type, what an `async fn` gives; a type of the file whose parameter is left out for its default; an `impl` for a type that another file or module has, or for an alias of it; one under a `cfg` that isn't known to be on here; a function that an attribute may rewrite \
             or a macro writes"
        }
        _ => {
            "a type that another file has, or an alias of it; a result that has it in a `dyn Trait`, an `fn` type or an alias; a function that \
             an attribute may rewrite or a macro writes"
        }
    }
}
