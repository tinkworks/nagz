//! Lints on items and their parts: `builtin_type_shadow`, `let_with_type_underscore`, `multiple_bound_locations`,
//! `needless_arbitrary_self_type`, `needless_pub_self`, `redundant_static_lifetimes`, `tabs_in_doc_comments` and
//! `unsafe_removed_from_name`.

use super::{Sink, bare};
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasGenericParams, HasName, HasTypeBounds};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode, TextSize};
use std::cell::OnceCell;

/// `const A: &'static str`. The version before which that was needed, Rust 1.17, is the one clippy asks about.
pub(super) fn static_lifetimes(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let (message, ty) = if let Some(item) = ast::Const::cast(node.clone()) {
        ("constants have by default a `'static` lifetime", item.ty())
    } else if let Some(item) = ast::Static::cast(node.clone()) {
        ("statics have by default a `'static` lifetime", item.ty())
    } else {
        return;
    };
    // An associated constant needs the lifetime, and a foreign static is no item of clippy's here.
    if node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST)) {
        return;
    }
    let mut found = Vec::new();
    if let Some(ty) = ty {
        static_references(&ty, &mut found);
    }
    if !found.is_empty() && !config.elides_no_static && !node.ancestors().flat_map(|n| own_attrs(&n)).any(|a| is_old(&a)) {
        for at in found {
            sink(Lint::RedundantStaticLifetimes, node, at, message.into());
        }
    }
}

/// `clippy::msrv="1.16"`.
fn is_old(attr: &str) -> bool {
    attr.strip_prefix("clippy::msrv=").is_some_and(|v| crate::config::is_before(v.trim_matches('"'), 17))
}

fn static_references(ty: &ast::Type, found: &mut Vec<TextSize>) {
    let mut inside = |ty: Option<ast::Type>| {
        if let Some(ty) = ty {
            static_references(&ty, found);
        }
    };
    match ty {
        ast::Type::ArrayType(t) => inside(t.ty()),
        ast::Type::SliceType(t) => inside(t.ty()),
        ast::Type::TupleType(t) => t.fields().for_each(|t| inside(Some(t))),
        ast::Type::RefType(t) => {
            let elides = matches!(
                t.ty(),
                Some(ast::Type::PathType(_) | ast::Type::SliceType(_) | ast::Type::ArrayType(_) | ast::Type::TupleType(_))
            );
            if let Some(lifetime) = t.lifetime().filter(|l| elides && l.text() == "'static") {
                found.push(lifetime.syntax().text_range().start());
            }
            if let Some(ty) = t.ty() {
                static_references(&ty, found);
            }
        }
        _ => {}
    }
}

/// The visibility written on an item or a field.
pub(super) fn visibility(node: &SyntaxNode) -> Option<ast::Visibility> {
    // What is before the item's name and not the rest of it, which can be long.
    let first = std::iter::successors(node.first_child(), SyntaxNode::next_sibling)
        .find(|n| !matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    first.and_then(ast::Visibility::cast)
}

/// Is `node` in an `impl`, a trait or an `extern` block, where clippy doesn't take it for an item?
pub(super) fn is_no_item(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST))
}

pub(super) fn pub_self(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(vis) = visibility(node) else { return };
    let Some(inner) = vis.visibility_inner() else { return };
    if is_no_item(node) {
        return;
    }
    if inner.path().is_some_and(|p| p.syntax().text() == "self") {
        let before = if inner.in_token().is_some() { "in " } else { "" };
        sink(Lint::NeedlessPubSelf, node, head_start(vis.syntax()), format!("unnecessary `pub({before}self)`").into());
    }
}

/// `use a::UnsafeB as C`, reported at the whole `use`.
pub(super) fn unsafe_removed(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let is_unsafe = |name: &str| name.contains("unsafe") || name.contains("Unsafe");
    let Some(tree) = ast::Use::cast(node.clone()).and_then(|u| u.use_tree()) else { return };
    let mut todo = vec![tree];
    while let Some(tree) = todo.pop() {
        if let (Some(old), Some(new)) = (tree.path().and_then(|p| p.segment()), tree.rename().and_then(|r| r.name())) {
            let (old, new) = (old.syntax().text().to_string(), new.text().to_string());
            let (old, new) = (bare(&old), bare(&new));
            if is_unsafe(old) && !is_unsafe(new) {
                let message = format!("removed `unsafe` from the name of `{old}` in use as `{new}`");
                sink(Lint::UnsafeRemovedFromName, node, head_start(node), message.into());
            }
        }
        // In source order.
        let mut inner: Vec<_> = tree.use_tree_list().into_iter().flat_map(|l| l.use_trees()).collect();
        inner.reverse();
        todo.extend(inner);
    }
}

const BUILTIN: &[&str] = &[
    "bool", "char", "f128", "f16", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "isize", "str", "u128", "u16", "u32", "u64", "u8",
    "usize",
];

pub(super) fn builtin_type_shadow(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if let Some(name) = ast::TypeParam::cast(node.clone()).and_then(|p| p.name())
        && let Some(builtin) = BUILTIN.iter().find(|b| **b == bare(name.text()))
    {
        let message = format!("this generic shadows the built-in type `{builtin}`");
        // The level is the item's: an attribute on the parameter sets none.
        let item = node.parent().and_then(|list| list.parent());
        sink(Lint::BuiltinTypeShadow, item.as_ref().unwrap_or(node), name.syntax().text_range().start(), message.into());
    }
}

/// `fn f<A: B>() where A: C`.
pub(super) fn bound_locations(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    let (Some(params), Some(clause)) = (f.generic_param_list(), f.where_clause()) else { return };
    let mut bounded: Vec<(String, TextSize)> = Vec::new();
    for param in params.generic_params() {
        let (name, bounds) = match &param {
            ast::GenericParam::TypeParam(p) => (p.name().map(|n| n.syntax().clone()), p.type_bound_list()),
            ast::GenericParam::LifetimeParam(p) => (p.lifetime().map(|l| l.syntax().clone()), p.type_bound_list()),
            ast::GenericParam::ConstParam(_) => continue,
        };
        if let Some(name) = name
            && bounds.is_some_and(|b| b.bounds().next().is_some())
        {
            bounded.push((name.text().to_string(), name.text_range().start()));
        }
    }
    for pred in clause.predicates() {
        let has_bounds = pred.type_bound_list().is_some_and(|b| b.bounds().next().is_some());
        let (name, counts) = match (pred.lifetime(), pred.ty()) {
            (Some(lifetime), _) => (lifetime.syntax().text().to_string(), has_bounds),
            (None, Some(ty)) => (ty.syntax().text().to_string(), has_bounds || pred.for_binder().is_some()),
            (None, None) => continue,
        };
        if let Some((_, at)) = bounded.iter().find(|(n, _)| counts && *n == name) {
            sink(Lint::MultipleBoundLocations, node, *at, "bound is defined in more than one place".into());
        }
    }
}

/// `self: Self`, `self: &Self` and `self: &mut Self`.
pub(super) fn arbitrary_self_type(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(param) = ast::SelfParam::cast(node.clone()) else { return };
    let ty = match param.ty() {
        Some(ast::Type::RefType(r)) if param.mut_token().is_none() => r.ty(),
        Some(ty @ ast::Type::PathType(_)) => Some(ty),
        _ => return,
    };
    if matches!(&ty, Some(ast::Type::PathType(t)) if t.syntax().text() == "Self") {
        let message = "the type of the `self` parameter does not need to be arbitrary";
        sink(Lint::NeedlessArbitrarySelfType, node, head_start(node), message.into());
    }
}

/// `let a: _ = 1;`
pub(super) fn underscore_type(node: &SyntaxNode, sink: &mut Sink<'_>) {
    if matches!(ast::LetStmt::cast(node.clone()).and_then(|l| l.ty()), Some(ast::Type::InferType(_))) {
        sink(Lint::LetWithTypeUnderscore, node, head_start(node), "variable declared with type underscore".into());
    }
}

/// Each run of tabs in a doc comment, and in those that follow it without an attribute between: what they are on is
/// looked at once.
pub(super) fn tabs(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let is_docs = |n: &SyntaxNode| n.kind() == SyntaxKind::DOC_COMMENT;
    let Some(of) = node.parent().filter(|_| !node.prev_sibling().is_some_and(|n| is_docs(&n))) else { return };
    let gone = OnceCell::new();
    let gone = || *gone.get_or_init(|| is_a_macro_s(&of) || of.ancestors().any(|n| may_be_rewritten(&n)));
    let docs = std::iter::successors(Some(node.clone()), SyntaxNode::next_sibling).take_while(is_docs);
    for comment in docs.flat_map(|n| n.children_with_tokens()).filter_map(NodeOrToken::into_token) {
        let text = comment.text();
        if !text.contains('\t') || gone() {
            continue;
        }
        let mut last = None;
        for (at, _) in text.match_indices('\t') {
            if last.is_none_or(|l| l + 1 != at)
                && let Ok(at) = u32::try_from(at)
            {
                let at = comment.text_range().start() + TextSize::from(at);
                sink(Lint::TabsInDocComments, &of, at, "using tabs in doc comments is not recommended".into());
            }
            last = Some(at);
        }
    }
}

/// Is `node` a macro's call, perhaps as a statement, whose docs are gone when it is expanded?
pub(super) fn is_a_macro_s(node: &SyntaxNode) -> bool {
    let is_call = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR);
    is_call(node) || (node.kind() == SyntaxKind::EXPR_STMT && node.children().any(|n| is_call(&n)))
}

/// Can an attribute of `node` be a macro that gets its tokens? A doc comment in them is a `#[doc = ".."]`. Only an item
/// can have one.
pub(super) fn may_be_rewritten(node: &SyntaxNode) -> bool {
    ast::Item::can_cast(node.kind()) && own_attrs(node).any(|a| super::empty_lines::kind(&a).may_be_a_macro())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn a_crate_for_a_rust_before_1_17_needs_the_lifetime() {
        let text = "const A: &'static str = \"\";\n";
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::RedundantStaticLifetimes, Level::Warn);
        assert_eq!(lint_source(text, &config).len(), 1);
        for (version, count) in [("1.16.0", 0), ("1.17", 1), ("1.100", 1)] {
            let mut config = config.clone();
            config.apply_clippy_toml(&format!("msrv = \"{version}\"")).expect("valid");
            assert_eq!(lint_source(text, &config).len(), count, "{version}");
            let attribute = format!("#![clippy::msrv = \"{version}\"]\n{text}");
            assert_eq!(places(Lint::RedundantStaticLifetimes, &attribute).len(), count, "{version}");
        }
    }

    #[test]
    fn a_bound_is_reported_at_the_parameter_for_each_place() {
        let got = places(Lint::MultipleBoundLocations, "fn f<'a: 'b, 'b, T: A>(t: &'a T) where T: B, 'a: 'b, T: C {}");
        assert_eq!(got, [(1, 6), (1, 18), (1, 18)]);
    }

    #[test]
    fn each_run_of_tabs_is_found() {
        assert_eq!(places(Lint::TabsInDocComments, "/// é\ta\t\tb\nfn f() {}\n/**\n\t*/\nfn g() {}\n"), [(1, 6), (1, 8), (4, 1)]);
        // `instrument` may give the function back with other docs.
        assert_eq!(places(Lint::TabsInDocComments, "/// a\tb\n#[instrument]\nfn f() {}\n"), []);
        assert_eq!(places(Lint::TabsInDocComments, "/// a\tb\n#[test]\nfn f() {}\n"), [(1, 6)]);
        assert_eq!(places(Lint::TabsInDocComments, "//! a\tb\nm!();\n/// a\tb\nm!();\n"), [(1, 6)]);
    }

    #[test]
    fn tabs_under_a_cfg_attr_are_found_unless_it_may_be_a_macro() {
        let count = |attr: &str| places(Lint::TabsInDocComments, &format!("{attr}\nmod m {{\n/// a\tb\nfn f() {{}}\n}}\n")).len();
        assert_eq!(count("#[cfg_attr(docsrs, instrument)]"), 1);
        assert_eq!(count("#[cfg_attr(feature = \"a\", doc(hidden))]"), 1);
        assert_eq!(count("#[cfg_attr(not(docsrs), instrument)]"), 0);
        assert_eq!(count("#[cfg_attr(feature = \"a\", instrument)]"), 0);
        // An attribute of a field or a variant is no macro.
        assert_eq!(places(Lint::TabsInDocComments, "struct S {\n/// a\tb\n#[arg(long)]\na: u8\n}\n"), [(2, 6)]);
    }

    #[test]
    fn the_level_of_a_type_parameter_is_its_item_s() {
        assert_eq!(places(Lint::BuiltinTypeShadow, "fn f<#[allow(clippy::all)] u8>() {}"), [(1, 28)]);
        assert_eq!(places(Lint::BuiltinTypeShadow, "#[allow(clippy::all)] fn f<u8>() {}"), []);
    }

    #[test]
    fn a_pub_self_says_how_it_is_written() {
        let got = found(Lint::NeedlessPubSelf, "#[inline]\npub(in self) fn f() {}\n");
        assert_eq!(got, [(2, 1, "unnecessary `pub(in self)`".to_string())]);
    }
}
