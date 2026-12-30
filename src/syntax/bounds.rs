//! The lints on what a type must implement, written twice: `trait_duplication_in_bounds` and `type_repetition_in_bounds` of clippy's `nursery`.
//!
//! Ported from `trait_bounds.rs` of clippy (rust-clippy at `rust-1.100.0`), a late pass that asks for no type: it compares the paths of traits by
//! what they name, and the types that they are for by how they are written.

use super::calls::has_a;
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::idioms::msrv_allows;
use super::options::facts::facts;
use super::scan::{Demand, wanted};
use super::scope::{Own, own};
use super::{Name, Place, Sink, bare, resolve, segments};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};
use std::collections::HashSet;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::TraitDuplicationInBounds, Lint::TypeRepetitionInBounds];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::ENUM | K::FN | K::IMPL | K::REF_TYPE | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::UNION)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    if node.kind() == SyntaxKind::REF_TYPE {
        if wanted(Lint::TraitDuplicationInBounds) {
            object(node, sink);
        }
        return;
    }
    // Most items have none of them, and those make no node.
    if ![SyntaxKind::GENERIC_PARAM_LIST, SyntaxKind::TYPE_BOUND_LIST, SyntaxKind::WHERE_CLAUSE].iter().any(|kind| has_a(node, *kind)) {
        return;
    }
    let Some(item) = ast::AnyHasGenericParams::cast(node.clone()) else { return };
    let parameters = item.generic_param_list().into_iter().flat_map(|l| l.generic_params());
    let inline: Vec<ast::TypeParam> = parameters
        .filter_map(|p| match p {
            ast::GenericParam::TypeParam(p) if p.type_bound_list().is_some() => Some(p),
            _ => None,
        })
        .collect();
    let predicates: Vec<ast::WherePred> =
        item.where_clause().into_iter().flat_map(|w| w.predicates()).filter(|p| p.ty().is_some()).collect();
    if wanted(Lint::TypeRepetitionInBounds) && !predicates.is_empty() {
        repeated_types(node, &inline, &predicates, config, outside, sink);
    }
    if wanted(Lint::TraitDuplicationInBounds) {
        if !(inline.is_empty() && predicates.is_empty()) {
            repeated_traits(node, &inline, &predicates, sink);
        }
        if let Some(list) = ast::Trait::cast(node.clone()).and_then(|t| t.type_bound_list()) {
            once_each(node, &list, "these bounds contain repeated elements", sink);
        }
        if !predicates.is_empty() {
            of_the_trait_around(node, &predicates, sink);
        }
    }
}

/// A trait in a list of bounds.
struct Bound {
    bound: ast::TypeBound,
    path: ast::Path,
}

impl Bound {
    /// The traits in `list`, without its lifetimes.
    fn all(list: &ast::TypeBoundList) -> Vec<Bound> {
        crate::work::counted(list.bounds())
            .filter_map(|bound| match bound.ty()? {
                ast::Type::PathType(p) => Some(Bound { path: p.path()?, bound }),
                _ => None,
            })
            .collect()
    }

    fn start(&self) -> TextSize {
        self.bound.syntax().text_range().start()
    }

    /// Is it the same trait, with the same arguments and what is before it?
    fn is(&self, other: &Bound) -> bool {
        let before = |b: &ast::TypeBound| {
            let is_not = b.syntax().children_with_tokens().any(|t| t.kind() == SyntaxKind::BANG);
            (b.question_mark_token().is_some(), b.const_token().is_some(), b.l_brack_token().is_some() || b.tilde_token().is_some(), is_not)
        };
        before(&self.bound) == before(&other.bound) && names_the_same(&self.path, &other.path) && has_same_arguments(self, other)
    }
}

/// The traits of the prelude, by their modules in std.
const PRELUDE: &[(&str, &[&str])] = &[
    ("borrow", &["ToOwned"]),
    ("clone", &["Clone"]),
    ("cmp", &["Eq", "Ord", "PartialEq", "PartialOrd"]),
    ("convert", &["AsMut", "AsRef", "From", "Into", "TryFrom", "TryInto"]),
    ("default", &["Default"]),
    ("iter", &["DoubleEndedIterator", "ExactSizeIterator", "Extend", "FromIterator", "IntoIterator", "Iterator"]),
    ("marker", &["Copy", "Send", "Sized", "Sync", "Unpin"]),
    ("ops", &["AsyncFn", "AsyncFnMut", "AsyncFnOnce", "Drop", "Fn", "FnMut", "FnOnce"]),
    ("string", &["ToString"]),
];

/// Do the two paths, written in one item, name the same trait, whatever its arguments?
fn names_the_same(a: &ast::Path, b: &ast::Path) -> bool {
    let std = |path: &ast::Path| match resolve(path) {
        // What the file has no other of is the prelude's.
        Name::Unknown => {
            let of = |name: &String| PRELUDE.iter().find(|(_, traits)| traits.contains(&name.as_str())).map(|(module, _)| *module);
            let name = single_name(path).filter(|name| !facts(path.syntax(), None).declares(name));
            match name.as_ref().and_then(of).zip(name.clone()) {
                Some((module, name)) => Name::Foreign(vec!["std".into(), module.into(), name]),
                None => Name::Unknown,
            }
        }
        Name::Foreign(mut path) => {
            if let Some(first) = path.first_mut().filter(|f| matches!(f.as_str(), "alloc" | "core")) {
                *first = "std".into();
            }
            Name::Foreign(path)
        }
        Name::Here => Name::Here,
    };
    match (std(a), std(b)) {
        (Name::Foreign(a), Name::Foreign(b)) => a == b,
        (Name::Here, Name::Here) | (Name::Unknown, Name::Unknown) => segments(a).is_some_and(|a| segments(b) == Some(a)),
        _ => false,
    }
}

/// Have the two the same lifetimes? One that isn't written, and one that the `for<'a>` beside it gives, is none but itself.
fn has_same_lifetimes(a: (&SyntaxNode, Option<ast::ForBinder>), b: (&SyntaxNode, Option<ast::ForBinder>)) -> bool {
    let all = |(node, binder): (&SyntaxNode, Option<ast::ForBinder>)| -> Option<Vec<String>> {
        let given = binder.map_or_default(|b| b.syntax().text().to_string());
        let mut out = Vec::new();
        for n in crate::work::counted(node.descendants()) {
            if ast::RefType::cast(n.clone()).is_some_and(|r| r.lifetime().is_none()) {
                return None;
            }
            if let Some(lifetime) = ast::Lifetime::cast(n) {
                let name = lifetime.syntax().text().to_string();
                if name == "'_" || given.split(|c: char| c != '\'' && c != '_' && !c.is_alphanumeric()).any(|g| g == name) {
                    return None;
                }
                out.push(name);
            }
        }
        Some(out)
    };
    matches!((all(a), all(b)), (Some(a), Some(b)) if a == b)
}

/// Do the last segments of the two paths have the same arguments?
fn has_same_arguments(a: &Bound, b: &Bound) -> bool {
    if !has_same_lifetimes((a.path.syntax(), a.bound.for_binder()), (b.path.syntax(), b.bound.for_binder())) {
        return false;
    }

    let (Some(a), Some(b)) = (a.path.segment(), b.path.segment()) else { return false };
    let mut eq = Eq::new(true);
    match (a.parenthesized_arg_list(), b.parenthesized_arg_list()) {
        (None, None) => {}
        (Some(la), Some(lb)) => {
            // `Fn(A)` is `Fn(A) -> ()`.
            let returned = |s: &ast::PathSegment| s.ret_type().and_then(|r| r.ty()).filter(|t| t.syntax().text() != "()");
            let (la, lb): (Vec<_>, Vec<_>) =
                (la.type_args().filter_map(|t| t.ty()).collect(), lb.type_args().filter_map(|t| t.ty()).collect());
            return la.len() == lb.len()
                && la.iter().zip(&lb).all(|(a, b)| eq.ty(a, b))
                && match (returned(&a), returned(&b)) {
                    (None, None) => true,
                    (Some(a), Some(b)) => eq.ty(&a, &b),
                    _ => false,
                };
        }
        _ => return false,
    }
    match (a.generic_arg_list(), b.generic_arg_list()) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            // Clippy compares no `Item: Clone`.
            let is_bound = |a: ast::GenericArg| matches!(a, ast::GenericArg::AssocTypeArg(a) if a.ty().is_none());
            !a.generic_args().any(is_bound) && eq.generic_args(&a, &b)
        }
        (Some(only), None) | (None, Some(only)) => only.generic_args().next().is_none(),
    }
}

/// The traits in `list` without those that are in it before, and a finding on `at` where there is one.
fn once_each(at: &SyntaxNode, list: &ast::TypeBoundList, message: &'static str, sink: &mut Sink<'_>) -> Vec<Bound> {
    let all = Bound::all(list);
    let count = all.len();
    let mut out: Vec<Bound> = Vec::with_capacity(count);
    for bound in all {
        crate::work::step(out.len());
        if !out.iter().any(|b| b.is(&bound)) {
            out.push(bound);
        }
    }
    if out.len() < count
        && let Some(first) = list.bounds().next()
    {
        sink(Lint::TraitDuplicationInBounds, at, first.syntax().text_range().start(), message.into());
    }
    out
}

/// The type that `predicate` is for, without the parentheses around it.
fn type_of(predicate: &ast::WherePred) -> Option<ast::Type> {
    let mut ty = predicate.ty()?;
    while let ast::Type::ParenType(p) = &ty {
        ty = p.ty()?;
    }
    Some(ty)
}

/// The name of the type `ty`, when it is written as one name.
fn single(ty: &ast::Type) -> Option<String> {
    let ast::Type::PathType(p) = ty else { return None };
    single_name(&p.path()?)
}

fn single_name(path: &ast::Path) -> Option<String> {
    let segment = path.segment().filter(|_| path.qualifier().is_none())?;
    segment.name_ref().map(|n| bare(n.text()).to_string())
}

fn has_arguments(ty: &ast::Type) -> bool {
    matches!(ty, ast::Type::PathType(p) if p.path().and_then(|p| p.segment()).is_some_and(|s| s.generic_arg_list().is_some()))
}

/// Is `ty` a path that rustc resolves without its types: any but `T::Item` and `<T>::Item`?
fn is_resolved(ty: &ast::Type) -> bool {
    let ast::Type::PathType(p) = ty else { return false };
    let Some(path) = p.path() else { return false };
    let Some(of) = path.qualifier() else { return true };
    if let Some(anchor) = of.segment().and_then(|s| s.type_anchor()) {
        return anchor.as_token().is_some();
    }
    match segments(&of) {
        Some(names) => names.first().is_some_and(|first| first != "Self" && !matches!(own(first, ty.syntax()), Own::Parameter)),
        None => false,
    }
}

/// `T: Clone + Clone`, and `T: Clone` beside `where T: Clone`.
fn repeated_traits(node: &SyntaxNode, inline: &[ast::TypeParam], predicates: &[ast::WherePred], sink: &mut Sink<'_>) {
    let mut in_where = Vec::new();
    for predicate in predicates {
        let (Some(ty), Some(list)) = (type_of(predicate), predicate.type_bound_list()) else { continue };
        if is_resolved(&ty) {
            let traits = once_each(node, &list, "these where clauses contain repeated elements", sink);
            if let Some(name) = single(&ty) {
                in_where.push((name, traits));
            }
        }
    }
    for parameter in inline {
        let (Some(name), Some(list)) = (parameter.name(), parameter.type_bound_list()) else { continue };
        let traits = once_each(node, &list, "these bounds contain repeated elements", sink);
        for (_, others) in in_where.iter().filter(|(n, _)| n == bare(name.text())) {
            crate::work::step(traits.len() * others.len());
        }
        for bound in traits {
            if in_where.iter().any(|(n, others)| n == bare(name.text()) && others.iter().any(|o| o.is(&bound))) {
                let message = "this trait bound is already specified in the where clause";
                sink(Lint::TraitDuplicationInBounds, node, bound.start(), message.into());
            }
        }
    }
}

/// `where Self: Clone` on what is in a trait that has `Clone` for a supertrait.
fn of_the_trait_around(node: &SyntaxNode, predicates: &[ast::WherePred], sink: &mut Sink<'_>) {
    let around = node.parent().and_then(|list| list.parent()).and_then(ast::Trait::cast);
    let Some(supertraits) = around.and_then(|t| t.type_bound_list()) else { return };
    let of_self = |p: &&ast::WherePred| type_of(p).is_some_and(|t| single(&t).is_some_and(|n| n == "Self"));
    let mut above = None;
    for list in predicates.iter().filter(of_self).filter_map(HasTypeBounds::type_bound_list) {
        let above = above.get_or_insert_with(|| Bound::all(&supertraits));
        for bound in Bound::all(&list) {
            crate::work::step(above.len());
            // Of `From<u8> + From<u16>` clippy knows the last.
            let same = above.iter().rev().find(|b| names_the_same(&b.path, &bound.path));
            if same.is_some_and(|b| has_same_arguments(b, &bound)) {
                let message = "this trait bound is already specified in trait declaration";
                sink(Lint::TraitDuplicationInBounds, node, bound.start(), message.into());
            }
        }
    }
}

/// `&(dyn Any + Send + Send)`.
fn object(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(mut ty) = ast::RefType::cast(node.clone()).and_then(|r| r.ty()) else { return };
    while let ast::Type::ParenType(p) = &ty {
        let Some(inner) = p.ty() else { return };
        ty = inner;
    }
    let ast::Type::DynTraitType(object) = ty else { return };
    let Some(list) = object.type_bound_list() else { return };
    let all = Bound::all(&list);
    let [first, _, _, ..] = all.as_slice() else { return };
    crate::work::step(all.len() * all.len());
    let is_repeated = |(i, b): (usize, &Bound)| all[..i].iter().any(|a| names_the_same(&a.path, &b.path));
    if all.iter().enumerate().any(is_repeated) {
        sink(Lint::TraitDuplicationInBounds, node, first.start(), "this trait bound is already specified in trait declaration".into());
    }
}

/// `where T: Clone, T: Copy`.
fn repeated_types(
    node: &SyntaxNode,
    inline: &[ast::TypeParam],
    predicates: &[ast::WherePred],
    config: &Config,
    outside: Option<&Place<'_>>,
    sink: &mut Sink<'_>,
) {
    // `T: Clone + ?Sized` is an error before Rust 1.15.
    let combines = std::cell::LazyCell::new(|| msrv_allows(node, outside, config, 15));
    let is_may_be_sized = |b: &ast::TypeBound| {
        b.question_mark_token().is_some()
            && b.ty().is_some_and(|t| t.syntax().text().to_string().rsplit("::").next().is_some_and(|n| n.trim() == "Sized"))
    };
    let counts = |list: Option<ast::TypeBoundList>| {
        let Some(list) = list else { return false };
        let count = list.bounds().count() as u64;
        count <= config.max_trait_bounds && list.bounds().any(|b| !is_may_be_sized(&b) || *combines)
    };
    let mut names: HashSet<String> =
        inline.iter().filter(|p| counts(p.type_bound_list())).filter_map(|p| Some(bare(p.name()?.text()).to_string())).collect();
    // Those that aren't one name.
    let mut others: Vec<(ast::Type, Option<ast::ForBinder>)> = Vec::new();
    for predicate in predicates {
        let Some(ty) = type_of(predicate).filter(|_| counts(predicate.type_bound_list())) else { continue };
        let is_new = if let Some(name) = single(&ty).filter(|_| !has_arguments(&ty)) {
            names.insert(name)
        } else {
            crate::work::step(others.len());
            let is_new = !others.iter().any(|(other, binder)| {
                Eq::new(true).ty(other, &ty) && has_same_lifetimes((other.syntax(), binder.clone()), (ty.syntax(), predicate.for_binder()))
            });
            if is_new {
                others.push((ty.clone(), predicate.for_binder()));
            }
            is_new
        };
        if !is_new {
            let message = format!("type `{}` has already been used as a bound predicate", ty.syntax().text());
            sink(Lint::TypeRepetitionInBounds, node, predicate.syntax().text_range().start(), message.into());
        }
    }
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::TraitDuplicationInBounds => {
            "two names of one trait where one of them is an import that nagz can't follow, such as one of another file or crate that is handed on under two paths; an argument with a \
             default that only one of the two writes; code under a `cfg` that nagz can't tell to be on here, and code that a macro writes, which clippy leaves alone but for a trait's own bounds and a `dyn`"
        }
        _ => {
            "a type that has a constant in it, which clippy works out and nagz compares as it is written; code under a `cfg` that nagz can't tell to be on here"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    const TRAITS: Lint = Lint::TraitDuplicationInBounds;
    const TYPES: Lint = Lint::TypeRepetitionInBounds;

    const NONE: [u32; 0] = [];

    fn columns(lint: Lint, text: &str) -> Vec<u32> {
        places(lint, text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_trait_that_is_named_twice_is_found() {
        for bounds in [
            "Clone + Clone",
            "Clone + std::clone::Clone",
            "Default + Clone + core::default::Default",
            "From<u8> + From<u8>",
            "Fn(u8) + Fn(u8) -> ()",
            "Fn(&'a u8) + Fn(&'a u8)",
            "'a + Clone + Clone",
            "I<A = u8> + I<A = u8>",
            "(Clone) + Clone",
        ] {
            assert_eq!(columns(TRAITS, &format!("fn f<'a, T: {bounds}>() {{}}")), [13], "{bounds}");
            assert_eq!(columns(TRAITS, &format!("fn f<'a, T>() where T: {bounds} {{}}")), [24], "{bounds}");
        }
        for bounds in [
            "Clone + Copy",
            "From<u8> + From<u16>",
            "From<u8> + From",
            "Fn(u8) + Fn(u8) -> u8",
            "Fn(u8) + Fn(u8, u8)",
            "Fn(&u8) + Fn(&u8)",
            "for<'b> I<&'b u8> + for<'b> I<&'b u8>",
            "Sized + ?Sized",
            "I<A: Clone> + I<A: Clone>",
            "a::Clone + Clone",
            "'a + 'a",
        ] {
            assert_eq!(columns(TRAITS, &format!("fn f<'a, T: {bounds}>() {{}}")), NONE, "{bounds}");
        }
        // One of the file's own, and one under another name.
        assert_eq!(columns(TRAITS, "trait Clone {} fn f<T: Clone + std::clone::Clone>() {}"), NONE);
        assert_eq!(columns(TRAITS, "use std::fmt::Debug as D; fn f<T: D + std::fmt::Debug>() {}"), [35]);
    }

    #[test]
    fn a_bound_that_the_where_clause_has_too_is_found() {
        assert_eq!(columns(TRAITS, "fn f<T: Clone + Copy, U: Copy>() where T: Copy + Clone, U: Clone {}"), [9, 17]);
        assert_eq!(columns(TRAITS, "struct S<T: Clone>(T) where T: Clone;"), [13]);
        assert_eq!(columns(TRAITS, "fn f<T>() where T: Clone, T: Clone {}"), NONE);
        // Only a path that names a type by itself.
        assert_eq!(columns(TRAITS, "fn f<T: I>() where T::A: Clone + Clone, [T]: Copy + Copy {}"), NONE);
        assert_eq!(columns(TRAITS, "fn f<T: I>() where <T as I>::A: Clone + Clone, m::S: Copy + Copy {}"), [33, 54]);
    }

    #[test]
    fn a_supertrait_that_is_asked_for_again_is_found() {
        assert_eq!(columns(TRAITS, "trait A: Clone + Clone {}"), [10]);
        assert_eq!(columns(TRAITS, "trait A: Clone { fn f() where Self: Clone; }"), [37]);
        assert_eq!(columns(TRAITS, "trait A: Clone { type B<T> where Self: Clone; }"), [40]);
        assert_eq!(columns(TRAITS, "trait A: From<u8> + From<u16> { fn f() where Self: From<u8>; fn g() where Self: From<u16>; }"), [81]);
        for text in
            ["trait A: Clone { fn f<T>() where T: Clone; }", "trait A: Clone where Self: Clone {}", "trait A { fn f() where Self: Sized; }"]
        {
            assert_eq!(columns(TRAITS, text), NONE, "{text}");
        }
    }

    #[test]
    fn a_trait_object_behind_a_reference_is_looked_at() {
        assert_eq!(columns(TRAITS, "fn f(a: &(dyn A + Send + Send)) {}"), [15]);
        assert_eq!(columns(TRAITS, "fn f() { let a: &mut (dyn A + Send + Sync + std::marker::Send + 'static); }"), [27]);
        for ty in ["Box<dyn A + Send + Send>", "&(dyn A + Send + Sync)", "&(dyn Send + Send)", "&dyn A"] {
            assert_eq!(columns(TRAITS, &format!("fn f(a: {ty}) {{}}")), NONE, "{ty}");
        }
    }

    #[test]
    fn a_type_with_two_predicates_is_found() {
        assert_eq!(columns(TYPES, "fn f<T: A>() where T: B {}"), [20]);
        assert_eq!(columns(TYPES, "fn f<T>() where T: A, T: B, T: C {}"), [23, 29]);
        assert_eq!(columns(TYPES, "fn f<T: A>() where (T): B {}"), [20]);
        for ty in ["Vec<T>", "[T; 2]", "(T, u8)", "&'a T", "*const T", "T::A", "<T as I>::A", "m::S"] {
            assert_eq!(columns(TYPES, &format!("impl<'a, T> S<T> where {ty}: A, {ty}: B {{}}")).len(), 1, "{ty}");
        }
        for clause in
            ["T: A, U: B", "T: A, Vec<T>: B", "T:, T: A", "for<'b> &'b T: A, for<'b> &'b T: B", "fn(T): A, fn(T): B", "'a: 'b, 'a: 'c"]
        {
            assert_eq!(columns(TYPES, &format!("impl<'a, T, U> S<T> where {clause} {{}}")), NONE, "{clause}");
        }
        assert_eq!(found(TYPES, "fn f<T>() where T: A, T: B {}")[0].2, "type `T` has already been used as a bound predicate");
    }

    #[test]
    fn the_most_bounds_that_are_joined_are_the_option_s() {
        let four = "fn f<T>() where T: A + B + C + D, T: E {}";
        assert_eq!(places(TYPES, four), []);
        let config = |toml: &str| {
            let mut config = Config::default();
            config.apply_clippy_toml(toml).expect("a valid clippy.toml");
            config
        };
        assert_eq!(places_with(TYPES, four, config("max-trait-bounds = 4")).len(), 1);
        assert_eq!(places_with(TYPES, "fn f<T: A + B>() where T: C {}", config("max-trait-bounds = 1")), []);
        // `T: A + ?Sized` is no Rust before 1.15.
        let sized = "fn f<T: ?Sized>() where T: A {}";
        assert_eq!(places_with(TYPES, sized, config("msrv = \"1.14\"")), []);
        assert_eq!(places_with(TYPES, sized, config("msrv = \"1.15\"")).len(), 1);
    }

    /// Twice the code takes about twice the work: predicates by name in any number, and items with a few bounds each.
    #[test]
    fn the_steps_grow_with_the_size() {
        let mut config = Config::default();
        for &lint in super::LINTS {
            config.set(lint, Level::Warn);
        }
        let texts: [fn(usize) -> String; 3] = [
            |n| (0..n).map(|i| format!("fn f{i}<T: A + B>() where T: B + C {{}}\n")).collect(),
            |n| format!("fn f() where {} {{}}", (0..n).map(|i| format!("T{i}: A,")).collect::<String>()),
            |n| format!("fn f({}) {{}}", "a: &(dyn A + Send + Send),".repeat(n)),
        ];
        for text in texts {
            let steps = |n: usize| crate::work::steps(|| drop(lint_source(&text(n), &config)));
            assert!(steps(400) < 5 * steps(100), "{}", &text(1));
        }
    }
}
