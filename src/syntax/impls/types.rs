//! What the file says of a type that is written in a signature or an `impl`'s head.

use super::built_in;
use crate::Config;
use crate::source::own_attr_nodes;
use crate::syntax::definitions::from_its_module;
use crate::syntax::scope::{self, Name, Own};
use crate::syntax::std_items::{Std, which};
use ra_ap_syntax::ast::{self, HasGenericArgs, HasGenericParams};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};

/// The primitive types, by name.
const PRIMITIVES: &[&str] =
    &["bool", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8", "usize"];

/// The derives of std's.
const STD_DERIVES: &[&str] = &["Clone", "Copy", "Debug", "Default", "Eq", "Hash", "Ord", "PartialEq", "PartialOrd"];

/// Is `node` a `struct`, an `enum` or a `union`?
pub(super) fn is_adt(node: &SyntaxNode) -> bool {
    matches!(node.kind(), SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION)
}

/// Is there a `struct`, an `enum` or a `union` with the name `name` beside `node`? No node is made for the question.
pub(super) fn has_adt_beside(node: &SyntaxNode, name: &str) -> bool {
    let Some(scope) = node.parent() else { return false };
    let scope = scope.green();
    let mut items = scope.children().filter_map(NodeOrToken::into_node);
    items.any(|item| {
        matches!(SyntaxKind::from(item.kind().0), SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION)
            && item.children().filter_map(NodeOrToken::into_node).any(|n| {
                SyntaxKind::from(n.kind().0) == SyntaxKind::NAME
                    && n.children().filter_map(NodeOrToken::into_token).any(|t| crate::syntax::bare(t.text()) == name)
            })
    })
}

/// `ty` without the parentheses around it.
pub(in crate::syntax) fn unparen(mut ty: ast::Type) -> ast::Type {
    while let ast::Type::ParenType(p) = &ty {
        match p.ty() {
            Some(inner) => ty = inner,
            None => break,
        }
    }
    ty
}

/// The path of a type that is one.
pub(super) fn path_of(ty: &ast::Type) -> Option<ast::Path> {
    match unparen(ty.clone()) {
        ast::Type::PathType(p) => p.path(),
        _ => None,
    }
}

/// The name that `path` is, when it is one name.
pub(super) fn single(path: &ast::Path) -> Option<String> {
    let mut names = scope::segments(path)?;
    names.pop().filter(|_| names.is_empty())
}

/// The item of std that `ty` is, when it is a path to one that is asked about.
pub(in crate::syntax) fn std_type(ty: &ast::Type) -> Option<Std> {
    which(&scope::resolve(&path_of(ty)?))
}

/// The `struct`, `enum` or `union` of the file that `ty` names by itself.
pub(super) fn own_adt(ty: &ast::Type) -> Option<SyntaxNode> {
    let path = path_of(ty)?;
    match scope::own(&single(&path)?, path.syntax()) {
        Own::Item(item) if is_adt(&item) => Some(item),
        _ => None,
    }
}

/// The types of the file that `ty`, the one that `imp` is for, may name by itself: more than one where `cfg`s pick one of them.
pub(super) fn own_adts(imp: &ast::Impl, ty: &ast::Type) -> Vec<SyntaxNode> {
    let all = named(imp, ty);
    if all.iter().all(is_adt) { all } else { Vec::new() }
}

/// As [`own_adts`], where `ty` may also be an alias with no parameters, with the type that the last alias is of. An alias that a `cfg` picks isn't
/// followed.
pub(super) fn aliased_adts(imp: &ast::Impl, ty: ast::Type) -> (Vec<SyntaxNode>, ast::Type) {
    let mut ty = ty;
    for _ in 0..MOST_ALIASES {
        let all = named(imp, &ty);
        let [one] = all.as_slice() else { break };
        let Some(of) = aliased(one) else { break };
        ty = of;
    }
    (own_adts(imp, &ty), ty)
}

/// Is `item`, which is beside `imp`, there whenever `imp` is, as far as the `cfg`s are written alike?
fn is_with(imp: &ast::Impl, item: &SyntaxNode) -> bool {
    let around = super::cfgs_around(imp.syntax());
    super::cfgs(item).iter().all(|cfg| around.contains(cfg))
}

/// Whether what [`aliased_adts`] gives for `ty` is one type that is there whenever `imp` is, by aliases that are there too: no build has
/// another of the name, such as a glob's.
pub(super) fn is_one_with(imp: &ast::Impl, ty: &ast::Type) -> bool {
    let mut ty = ty.clone();
    for _ in 0..=MOST_ALIASES {
        let all = named(imp, &ty);
        let Some(one) = all.first().filter(|one| all.len() == 1 && is_with(imp, one)) else { return false };
        let Some(of) = aliased(one) else { return is_adt(one) };
        ty = of;
    }
    false
}

/// What `item` is an alias of, if it is one with no parameters.
fn aliased(item: &SyntaxNode) -> Option<ast::Type> {
    let alias = ast::TypeAlias::cast(item.clone())?;
    alias.ty().filter(|_| parameters(item).is_empty()).map(unparen)
}

/// The items of the file that `ty`, the type that `imp` is for, may name by itself.
fn named(imp: &ast::Impl, ty: &ast::Type) -> Vec<SyntaxNode> {
    let Some((name, path)) = path_of(ty).and_then(|p| Some((single(&p)?, p))) else { return Vec::new() };
    match scope::own(&name, path.syntax()) {
        Own::Item(item) => vec![item],
        Own::Unclear => {
            // One that is there whenever the `impl` is leaves none for an import or an alias of another build.
            let sure = scope::items_of(&name, path.syntax()).into_iter().find(|item| is_with(imp, item));
            sure.map_or_else(|| scope::picked_by_cfg(&name, path.syntax()), |item| vec![item])
        }
        _ => Vec::new(),
    }
}

/// As [`own_adt`], for each build here: the one without `cfg(test)` and the one with it. A `cfg` may pick one of several with the name.
/// `None` for a build that isn't known to have the one that is meant. An import with the name isn't asked about: rustc takes no two types with one
/// name in one build, so where the item is there the import is not, or is of something else. `ty` may also be an alias of the type, with no parameters.
pub(super) fn aliased_adt_in(ty: &ast::Type, config: &Config) -> [Option<SyntaxNode>; 2] {
    aliased_in(ty, config).map(|found| found.map(|(adt, _)| adt))
}

/// [`aliased_adt_in`], with the type that the last alias is of.
pub(super) fn aliased_in(ty: &ast::Type, config: &Config) -> [Option<(SyntaxNode, ast::Type)>; 2] {
    through_aliases(ty, config, own_items_in)
}

/// [`aliased_adt_in`], where `ty` and each alias may also name the type by an import: `use self::A as B`.
pub(super) fn imported_adt_in(ty: &ast::Type, config: &Config) -> [Option<SyntaxNode>; 2] {
    through_aliases(ty, config, imported_items_in).map(|found| found.map(|(adt, _)| adt))
}

/// The item that a type names, in each build here.
type ItemsIn = fn(&ast::Type, &Config) -> [Option<SyntaxNode>; 2];

/// The type that `ty` is, and the type that the last alias on the way to it is of, where `items_in` says what each name is.
fn through_aliases(ty: &ast::Type, config: &Config, items_in: ItemsIn) -> [Option<(SyntaxNode, ast::Type)>; 2] {
    let items = items_in(ty, config);
    [0, 1].map(|build| {
        let (mut item, mut ty) = (items[build].clone()?, ty.clone());
        // An alias of itself is an error to rustc, and longer chains are rare.
        for _ in 0..MOST_ALIASES {
            let Some(of) = aliased(&item) else { break };
            item = items_in(&of, config)[build].take()?;
            ty = of;
        }
        is_adt(&item).then_some((item, ty))
    })
}

/// How many aliases a type is followed through, and how many imports each name.
const MOST_ALIASES: usize = 8;

/// The item of the file that `ty` names by itself, in each build here.
fn own_items_in(ty: &ast::Type, config: &Config) -> [Option<SyntaxNode>; 2] {
    path_of(ty).and_then(|p| Some(items_at(&single(&p)?, p.syntax(), config))).unwrap_or_default()
}

/// As [`own_items_in`], by an import too.
fn imported_items_in(ty: &ast::Type, config: &Config) -> [Option<SyntaxNode>; 2] {
    path_of(ty).and_then(|p| Some(imported_at(&single(&p)?, p.syntax(), config, MOST_ALIASES))).unwrap_or_default()
}

/// The item of the file that `name` is at `at`, in each build here, through at most `most` imports. One is followed that is the only thing
/// with its name in its scope, and whose path is a name in a module around it: `self::A`, `super::A`.
fn imported_at(name: &str, at: &SyntaxNode, config: &Config, most: usize) -> [Option<SyntaxNode>; 2] {
    let items = items_at(name, at, config);
    if most == 0 || items != [None, None] || !matches!(scope::own(name, at), Own::Unclear) {
        return items;
    }
    let Some((by, path)) = scope::import_of(name, at) else { return items };
    let Some((module, [of])) = from_its_module(&path, &by) else { return items };
    // In a build without the import, a glob may give the name to another type.
    let Some(import) = scope::use_of(name, &by) else { return items };
    let is_there = built_in(&import, config).map(|has| has == Some(true));
    let [without, with] = imported_at(of, &module, config, most - 1);
    [without.filter(|_| is_there[0]), with.filter(|_| is_there[1])]
}

/// The item that `name` is at `at` by itself, in each build here.
fn items_at(name: &str, at: &SyntaxNode, config: &Config) -> [Option<SyntaxNode>; 2] {
    let all = match scope::own(name, at) {
        Own::Item(item) => vec![item],
        Own::Unclear => scope::items_of(name, at),
        _ => return [None, None],
    };
    let has: Vec<[Option<bool>; 2]> = all.iter().map(|item| built_in(item, config)).collect();
    [0, 1].map(|build| {
        // One that may be there, or not, may be the one.
        if has.iter().any(|h| h[build].is_none()) {
            return None;
        }
        let mut there = all.iter().zip(&has).filter(|(_, h)| h[build] == Some(true)).map(|(item, _)| item);
        there.next().cloned().filter(|_| there.next().is_none())
    })
}

/// Is `ty` one of the primitive types?
pub(in crate::syntax) fn is_primitive(ty: &ast::Type) -> bool {
    path_of(ty).is_some_and(|p| {
        single(&p).is_some_and(|n| PRIMITIVES.contains(&n.as_str()) && matches!(scope::own(&n, p.syntax()), Own::Nothing { .. }))
    })
}

/// The last segment's arguments in `<..>`.
pub(in crate::syntax) fn args_of(path: &ast::Path) -> Vec<ast::GenericArg> {
    path.segment().and_then(|s| s.generic_arg_list()).into_iter().flat_map(|l| l.generic_args()).collect()
}

/// Has a type another one in it?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Holds {
    Yes,
    No,
    /// The file doesn't say.
    Unknown,
}

impl Holds {
    /// What a type made of two says: one that is there is there.
    fn or(self, other: Holds) -> Holds {
        match (self, other) {
            (Holds::Yes, _) | (_, Holds::Yes) => Holds::Yes,
            (Holds::Unknown, _) | (_, Holds::Unknown) => Holds::Unknown,
            _ => Holds::No,
        }
    }
}

/// Has `ty` a `Self` in it, or the type `adt` that it is? A `struct` is looked at by its arguments, as clippy does, and not
/// by its fields.
pub(super) fn holds_self(ty: &ast::Type, adt: Option<&SyntaxNode>) -> Holds {
    match ty {
        ast::Type::ParenType(t) => t.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
        ast::Type::RefType(t) => t.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
        ast::Type::PtrType(t) => t.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
        ast::Type::SliceType(t) => t.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
        ast::Type::ArrayType(t) => t.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
        ast::Type::TupleType(t) => t.fields().fold(Holds::No, |found, t| found.or(holds_self(&t, adt))),
        ast::Type::NeverType(_) => Holds::No,
        ast::Type::PathType(t) => t.path().map_or(Holds::Unknown, |p| path_holds_self(&p, adt)),
        _ => Holds::Unknown,
    }
}

fn path_holds_self(path: &ast::Path, adt: Option<&SyntaxNode>) -> Holds {
    let Some(names) = scope::segments(path) else { return Holds::Unknown };
    if names[0] == "Self" {
        // `Self::Item` is some type of the trait's.
        return if names.len() == 1 { Holds::Yes } else { Holds::Unknown };
    }
    let own = scope::own(&names[0], path.syntax());
    let head = match (&own, names.len()) {
        (Own::Item(item), 1) if Some(item) == adt => return Holds::Yes,
        // A parameter that is left out has its default, which may be the type (`struct Builder<T = Thing>(T)`).
        (Own::Item(item), 1) if is_adt(item) => {
            let given = args_of(path).iter().filter(|a| !matches!(a, ast::GenericArg::LifetimeArg(_))).count();
            let all = parameters(item).iter().filter(|p| !p.starts_with('\'')).count();
            if given < all { Holds::Unknown } else { Holds::No }
        }
        (Own::Parameter, 1) => return Holds::No,
        // `T::Item<..>` says nothing of what it is given.
        (Own::Parameter, _) => return Holds::Unknown,
        (Own::Nothing { .. }, 1) if PRIMITIVES.contains(&names[0].as_str()) => return Holds::No,
        _ => match scope::resolve(path) {
            Name::Foreign(at) if matches!(at.first().map(String::as_str), Some("std" | "core" | "alloc")) => Holds::No,
            // An alias may be `<T as Trait>::Item`, which has nothing of its arguments in it.
            _ => return Holds::Unknown,
        },
    };
    if path.segment().is_some_and(|s| s.parenthesized_arg_list().is_some()) {
        return Holds::Unknown;
    }
    args_of(path).iter().fold(head, |found, arg| {
        found.or(match arg {
            ast::GenericArg::TypeArg(a) => a.ty().map_or(Holds::Unknown, |t| holds_self(&t, adt)),
            ast::GenericArg::LifetimeArg(_) | ast::GenericArg::ConstArg(_) => Holds::No,
            ast::GenericArg::AssocTypeArg(_) => Holds::Unknown,
        })
    })
}

/// The names of an item's generic parameters, lifetimes too.
pub(in crate::syntax) fn parameters(item: &SyntaxNode) -> Vec<String> {
    let list = ast::AnyHasGenericParams::cast(item.clone()).and_then(|i| i.generic_param_list());
    let name = |p: ast::GenericParam| match p {
        ast::GenericParam::TypeParam(p) => ast::HasName::name(&p).map(|n| n.text().to_string()),
        ast::GenericParam::ConstParam(p) => ast::HasName::name(&p).map(|n| n.text().to_string()),
        ast::GenericParam::LifetimeParam(p) => p.lifetime().map(|l| l.text().to_string()),
    };
    list.into_iter().flat_map(|l| l.generic_params()).filter_map(name).collect()
}

/// Where the derive `of`, of std's, is on `adt`.
pub(in crate::syntax) fn derives(adt: &SyntaxNode, of: Std) -> Option<TextSize> {
    derives_where(adt, of, false)
}

/// [`derives`], where a glob that may give another derive of the name, as `use super::*` may, is taken not to.
pub(in crate::syntax) fn derives_by_its_name(adt: &SyntaxNode, of: Std) -> Option<TextSize> {
    derives_where(adt, of, true)
}

fn derives_where(adt: &SyntaxNode, of: Std, whatever_globs: bool) -> Option<TextSize> {
    let wanted = format!("{of:?}");
    derived(adt).into_iter().find_map(|(names, start)| {
        let last = names.last()?;
        let std = match names.as_slice() {
            [name] if *name == wanted => match scope::own(name, adt) {
                Own::Nothing { globs } => whatever_globs || !globs,
                _ => which(&scope::in_scope(&names, adt)) == Some(of),
            },
            _ => *last == wanted && which(&scope::in_scope(&names, adt)) == Some(of),
        };
        std.then_some(start)
    })
}

/// The paths in the `#[derive(..)]`s of `adt`, each with where it starts.
fn derived(adt: &SyntaxNode) -> Vec<(Vec<String>, TextSize)> {
    let mut out = Vec::new();
    for attr in own_attr_nodes(adt) {
        let mut tokens = attr.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
        // `#`, `[`, `derive`, `(`.
        if tokens.nth(2).is_none_or(|t| t.text() != "derive") {
            continue;
        }
        let mut path: (Vec<String>, Option<TextSize>) = (Vec::new(), None);
        for token in tokens.skip(1) {
            let start = token.text_range().start();
            match token.kind() {
                SyntaxKind::COMMA | SyntaxKind::R_PAREN => {
                    if let (names, Some(start)) = std::mem::take(&mut path) {
                        out.push((names, start));
                    }
                }
                // `::a`: an empty first name, as [`scope::segments`] gives.
                SyntaxKind::COLON | SyntaxKind::COLON2 => {
                    if path.1.is_none() {
                        path = (vec![String::new()], Some(start));
                    }
                }
                SyntaxKind::R_BRACK => {}
                _ => {
                    path.0.push(super::super::bare(token.text()).to_string());
                    path.1.get_or_insert(start);
                }
            }
        }
    }
    out
}

/// Can a derive or another attribute of `adt` write an `impl` that isn't in the file? The derives of std's and serde's don't
/// write one of `Display`.
pub(super) fn may_be_given_impls(adt: &SyntaxNode) -> bool {
    let known =
        |names: &[String]| names.last().is_some_and(|n| STD_DERIVES.contains(&n.as_str()) || n == "Serialize" || n == "Deserialize");
    !crate::source::own_attrs(adt).all(|a| super::is_no_macro(&a)) || !derived(adt).iter().all(|(names, _)| known(names))
}
