//! `self_named_constructors`, `new_ret_no_self`, `inherent_to_string` and `inherent_to_string_shadow_display`: what a method
//! is called and what it gives.

use super::super::std_items::Std;
use super::super::{OneBuild, Sink};
use super::conversions::candidate;
use super::types::{
    Holds, aliased_adt_in, aliased_adts, aliased_in, holds_self, is_adt, is_one_with, may_be_given_impls, own_adt, parameters, std_type,
    unparen,
};
use super::{bare, built_in, implements, may_be_rewritten, scope};
use crate::gated::{Asks, Candidate, Elsewhere, Implemented, TYPE, Via, When, in_modules};
use crate::modtree::squeeze;
use crate::source::{cfg_attr, head_start, is_test, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::collections::HashMap;

/// Run `self_named_constructors` and `new_ret_no_self` on a function.
pub(super) fn check(function: &ast::Fn, sink: &mut Sink<'_>) {
    let node = function.syntax();
    let Some(holder) = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST).and_then(|p| p.parent()) else { return };
    let Some(name) = function.name() else { return };
    let name = bare(name.text());
    // What an `async fn` gives is a type that the compiler writes.
    if function.async_token().is_some() || function.gen_token().is_some() {
        return;
    }
    let result = function.ret_type().and_then(|r| r.ty());
    let message = "methods called `new` usually return `Self`";
    if holder.kind() == SyntaxKind::TRAIT {
        if name == "new" && result.as_ref().map_or(Holds::No, |t| holds_self(t, None)) == Holds::No && !may_be_rewritten(node) {
            sink(Lint::NewRetNoSelf, node, head_start(node), message.into());
        }
        return;
    }
    let Some(imp) = ast::Impl::cast(holder).filter(|i| i.trait_().is_none()) else { return };
    let Some(self_ty) = imp.self_ty() else { return };
    // The name is asked first: few methods have one that matters.
    let last = super::types::path_of(&self_ty).and_then(|p| p.segment()).and_then(|s| s.name_ref());
    let is_named_after = last.is_some_and(|ty| {
        let ty = || bare(ty.text()).chars().flat_map(char::to_lowercase);
        ty().eq(name.chars()) || ty().eq(name.chars().filter(|&c| c != '_'))
    });
    if name != "new" && !is_named_after {
        return;
    }
    let Some(adt) = own_adt(&self_ty) else { return };
    let holds = result.as_ref().map_or(Holds::No, |t| holds_self(t, Some(&adt)));
    if name == "new" && holds == Holds::No && !may_be_rewritten(node) {
        sink(Lint::NewRetNoSelf, node, head_start(node), message.into());
    }
    if is_named_after && holds == Holds::Yes && !has_implicit_self(function) && !may_be_rewritten(node) {
        let message = format!("constructor `{name}` has the same name as the type");
        sink(Lint::SelfNamedConstructors, node, head_start(node), message.into());
    }
}

/// Does a method take `self`, `&self` or `&mut self`? One with a type of its own (`self: Box<Self>`) isn't that to clippy.
fn has_implicit_self(function: &ast::Fn) -> bool {
    function.param_list().and_then(|l| l.self_param()).is_some_and(|p| p.ty().is_none())
}

/// The methods of `imp`, an inherent `impl`, that are a `to_string` as `Display` gives one, each with what its `String` is.
fn methods(imp: &ast::Impl) -> impl Iterator<Item = (ast::Fn, Gives)> {
    imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()).filter_map(|item| match item {
        ast::AssocItem::Fn(f) if f.name().is_some_and(|n| n.text() == "to_string") => {
            let gives = gives_a_string_of_self(&f)?;
            (!may_be_rewritten(f.syntax())).then_some((f, gives))
        }
        _ => None,
    })
}

/// The type of `imp` as it is written, for the messages.
fn written(self_ty: &ast::Type) -> String {
    super::type_name(self_ty).unwrap_or_else(|| squeeze(self_ty.syntax()))
}

fn shadows_a_display(self_ty: &ast::Type) -> String {
    shadows_one(&written(self_ty))
}

fn shadows_one(ty: &str) -> String {
    format!("type `{ty}` implements inherent method `to_string(&self) -> String` which shadows the implementation of `Display`")
}

fn lacks_a_display(self_ty: &ast::Type) -> String {
    lacks_one(&written(self_ty))
}

fn lacks_one(ty: &str) -> String {
    format!("implementation of inherent method `to_string(&self) -> String` for type `{ty}`")
}

/// What a file says of the types in its modules by one name, all of them, for an `impl` that is in another module.
pub(crate) struct Told {
    /// Whether a derive or another attribute may write an `impl` for one.
    pub(crate) may_be_given_impls: bool,
    /// Whether each is known to have a `Display` beside it in the build, as far as the file says.
    pub(crate) has_a_display: bool,
}

/// The types and the aliases in the modules of a file, read once for all that is asked of them.
#[derive(Default)]
pub(crate) struct Types {
    /// By name.
    all: HashMap<String, Vec<SyntaxNode>>,
    /// The `impl`s of a trait, by the scope that they are in and the name that they are for.
    impls: HashMap<(SyntaxNode, String), Vec<ast::Impl>>,
}

impl Types {
    pub(crate) fn of(file: &SyntaxNode) -> Types {
        let mut out = Types::default();
        let mut todo = vec![file.clone()];
        while let Some(scope) = todo.pop() {
            for item in scope.children() {
                if let Some(imp) = ast::Impl::cast(item.clone()).filter(|imp| imp.trait_().is_some()) {
                    let path = imp.self_ty().and_then(|ty| super::types::path_of(&ty));
                    if let Some(name) = path.and_then(|path| super::types::single(&path)) {
                        out.impls.entry((scope.clone(), name)).or_default().push(imp);
                    }
                } else if let Some(module) = ast::Module::cast(item.clone()) {
                    todo.extend(module.item_list().map(|list| list.syntax().clone()));
                } else if (is_adt(&item) || item.kind() == SyntaxKind::TYPE_ALIAS)
                    && let Some(name) = ast::AnyHasName::cast(item.clone()).and_then(|n| n.name())
                {
                    out.all.entry(bare(name.text()).to_string()).or_default().push(item);
                }
            }
        }
        out
    }

    /// What is said of those by the name `name` that the build with `cfg(test)`, or without it, as `test` says, may have. `None` where there is
    /// none, an alias by the name, or one with parameters: whether the `Display` of that is for what the `impl` is for isn't known, and nor is how
    /// rustc writes it.
    pub(crate) fn told(&self, name: &str, config: &Config, test: bool) -> Option<Told> {
        let build = usize::from(test);
        let may_be_there = |node: &&SyntaxNode| built_in(node, config)[build] != Some(false);
        let all: Vec<&SyntaxNode> = self.all.get(name)?.iter().filter(may_be_there).collect();
        if all.is_empty() || !all.iter().all(|node| is_adt(node) && parameters(node).is_empty()) {
            return None;
        }
        let is_a_display = |imp: &ast::Impl| {
            implements(imp, Std::Display) && !may_be_rewritten(imp.syntax()) && built_with_tests(imp.syntax(), config)[build] == Some(true)
        };
        let has = |adt: &SyntaxNode| {
            let beside = adt.parent().and_then(|scope| self.impls.get(&(scope, name.to_string())));
            beside.is_some_and(|impls| impls.iter().any(is_a_display))
        };
        Some(Told { may_be_given_impls: all.iter().any(|adt| may_be_given_impls(adt)), has_a_display: all.iter().all(|adt| has(adt)) })
    }
}

/// The `impl`s of std's `Display` for `adt` beside `imp`.
fn displays(imp: &ast::Impl, adt: &SyntaxNode) -> Vec<ast::Impl> {
    let Some(name) = ast::AnyHasName::cast(adt.clone()).and_then(|n| n.name()) else { return Vec::new() };
    let mut all = scope::impls(imp.syntax(), "Display", bare(name.text()));
    all.retain(|d| implements(d, Std::Display));
    all
}

/// Is `imp`, which isn't beside the type, an `impl` of std's `Display` for `adt` in the build that `build` says?
fn is_display_of(imp: &ast::Impl, adt: &SyntaxNode, config: &Config, build: usize) -> bool {
    imp.self_ty().is_some_and(|ty| aliased_adt_in(&unparen(ty), config)[build].as_ref() == Some(adt))
        && implements(imp, Std::Display)
        && !may_be_rewritten(imp.syntax())
}

/// The methods of `imp`, in a module, that wait to hear in which builds the crate has a `Display` for the type, and in which it has none.
pub(super) fn to_string(imp: &ast::Impl, out: &mut Vec<Candidate>) {
    if !in_modules(imp.syntax()) {
        return;
    }
    for (function, gives) in methods(imp) {
        let Some(self_ty) = imp.self_ty().map(unparen) else { continue };
        let path = crate::outline::type_path(Some(self_ty.clone()).filter(|ty| matches!(ty, ast::Type::PathType(_))));
        let named = self_ty.clone();
        let (adts, self_ty) = aliased_adts(imp, self_ty);
        let asks = || (gives == Gives::Unsettled).then(|| Box::new(Asks::Prelude("String".to_string())));
        let adt = adts.first();
        // `Types::told` says nothing of a type with parameters, so one of the module goes by its name, as it does with std's `String`: but not where
        // a build may have the glob's in its place.
        let by_name = gives == Gives::String || (adt.is_some_and(|adt| !parameters(adt).is_empty()) && is_one_with(imp, &named));
        if !path.is_empty() && (adt.is_none() || gives == Gives::Unsettled) {
            let of = |lint, message, has| {
                let via = Via::Elsewhere(Elsewhere { path: path.clone(), has });
                Candidate { asks: asks(), ..candidate(lint, function.syntax(), message, When::Always, via) }
            };
            if adt.is_none() || !by_name {
                out.push(of(Lint::InherentToString, lacks_one(TYPE), false));
            }
            out.push(of(Lint::InherentToStringShadowDisplay, shadows_one(TYPE), true));
        }
        let Some(adt) = adt.filter(|_| by_name) else { continue };
        // One that is there whenever the method is settles it.
        if displays(imp, adt).iter().any(|d| super::cfgs(d.syntax()).is_empty()) {
            continue;
        }
        let Some(name) = ast::AnyHasName::cast(adt.clone()).and_then(|n| n.name()) else { continue };
        let what = || Implemented { of: "Display".to_string(), ty: bare(name.text()).to_string() };
        if !adts.iter().any(may_be_given_impls) {
            let message = lacks_a_display(&self_ty);
            let lacks = candidate(Lint::InherentToString, function.syntax(), message, When::Always, Via::Lacks(what()));
            out.push(Candidate { asks: asks(), ..lacks });
        }
        // With parameters, whether these are such as `Display` is for isn't known.
        if gives == Gives::String && adts.len() == 1 && parameters(adt).is_empty() {
            let message = shadows_a_display(&self_ty);
            out.push(candidate(Lint::InherentToStringShadowDisplay, function.syntax(), message, When::Always, Via::Has(what())));
        }
    }
}

/// [`built_in`], where a `#[test]` on `node` or around it counts as a `cfg(test)`: rustc leaves such a function out of any other build.
fn built_with_tests(node: &SyntaxNode, config: &Config) -> [Option<bool>; 2] {
    let [without, with] = built_in(node, config);
    let may_give_a_test = |a: &str| is_test(a) || cfg_attr(a).is_some_and(|(_, given)| given.into_iter().any(is_test));
    // Whether a `cfg_attr` gives it isn't asked: then the build without tests isn't known to have it.
    let in_a_test = without == Some(true) && node.ancestors().any(|n| own_attrs(&n).any(|a| may_give_a_test(&a)));
    [without.filter(|_| !in_a_test), with]
}

/// What the file says by itself of the methods of `imp`, in each build: that a `Display` beside it, or in a body, is shadowed, and in a body, where nothing
/// else sees the type, that there is none too.
pub(super) fn to_string_here(imp: &ast::Impl, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    for (function, _) in methods(imp).filter(|(_, gives)| *gives == Gives::String) {
        let Some(self_ty) = imp.self_ty().map(unparen) else { continue };
        let (adts, has) = (aliased_in(&self_ty, config), built_with_tests(function.syntax(), config));
        let in_build = |build: usize| {
            let (adt, self_ty) = adts[build].as_ref().filter(|_| has[build] == Some(true))?;
            let said = |lint, message: String| Some((lint, function.syntax().clone(), head_start(function.syntax()), message.into()));
            let is_there = |d: &ast::Impl| built_with_tests(d.syntax(), config)[build] == Some(true);
            if displays(imp, adt).iter().any(is_there)
                || scope::displays_in_bodies(imp.syntax()).iter().any(|d| is_there(d) && is_display_of(d, adt, config, build))
            {
                // With parameters, whether these are such as `Display` is for isn't known.
                return parameters(adt).is_empty().then(|| said(Lint::InherentToStringShadowDisplay, shadows_a_display(self_ty)))?;
            }
            if in_modules(imp.syntax()) || may_be_given_impls(adt) {
                return None;
            }
            let list = adt.parent().filter(|list| imp.syntax().parent().as_ref() == Some(list))?;
            let name = ast::AnyHasName::cast(adt.clone())?.name()?;
            let body = scope::written(&list);
            let under = body.under("Display", bare(name.text()), &super::Renamed::new());
            let is_there = under.iter().any(|cfgs| super::may_be_there(cfgs, build == 1, config));
            if is_there { None } else { said(Lint::InherentToString, lacks_a_display(self_ty)) }
        };
        one_build.report([0, 1].map(in_build), sink);
    }
}

/// What the `String` is that a method gives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gives {
    /// Std's.
    String,
    /// The prelude's, or what a glob gives by the name: the crate says.
    Unsettled,
}

/// What `function` gives if it is safe, of Rust's ABI, with a `self` and no other parameter but lifetimes, and that may be a `String`.
fn gives_a_string_of_self(function: &ast::Fn) -> Option<Gives> {
    let is_plain = function.unsafe_token().is_none() && function.async_token().is_none() && function.abi().is_none();
    let mut generics = function.generic_param_list().into_iter().flat_map(|l| l.generic_params());
    let is_one = is_plain
        && has_implicit_self(function)
        && function.param_list().is_some_and(|l| l.params().next().is_none())
        && generics.all(|p| matches!(p, ast::GenericParam::LifetimeParam(_)));
    let ty = function.ret_type().filter(|_| is_one)?.ty()?;
    if std_type(&ty) == Some(Std::String) {
        return Some(Gives::String);
    }
    let path = super::types::path_of(&ty)?;
    let is_bare = super::types::single(&path).is_some_and(|name| name == "String");
    (is_bare && matches!(scope::own("String", path.syntax()), scope::Own::Nothing { globs: true })).then_some(Gives::Unsettled)
}
