//! `borrowed_box`, `linkedlist`, `init_numbered_fields`, `no_mangle_with_rust_abi` and `pub_underscore_fields`.
//!
//! Ported from their files in clippy's source (1.100.1). `borrowed_box` and `linkedlist` are in [`types`]. What clippy
//! asks the compiler is read off what is written: the name a path gives, from the file's own `use`s and items, and, for
//! what the crate exports, from the visibilities around an item.

mod types;

#[cfg(test)]
mod tests;

use super::idioms::resolve::scopes;
use super::non_expressive_names::under_a_cfg_that_a_target_decides;
use super::{Place, Sink, any_token, bare};
use crate::modtree::attr_text;
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName, HasVisibility, RangeItem};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::Cell;
use types::{Context, Exported};

/// The kinds of node that [`check`] is for: the file is where it reads the names it has.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SOURCE_FILE
            | SyntaxKind::FN
            | SyntaxKind::CONST
            | SyntaxKind::STATIC
            | SyntaxKind::TYPE_ALIAS
            | SyntaxKind::LET_STMT
            | SyntaxKind::CLOSURE_EXPR
            | SyntaxKind::RECORD_FIELD
            | SyntaxKind::TUPLE_FIELD
            | SyntaxKind::RECORD_EXPR
    )
}

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let mut sink = |lint, at: &SyntaxNode, start, message| {
        if !under_a_cfg_that_a_target_decides(at, config) {
            sink(lint, at, start, message);
        }
    };
    let sink: &mut Sink<'_> = &mut sink;
    // What these lints look at is written with a word or a number: where the file doesn't have it, there is nothing to find. A
    // type that is imported under another name is still named once, in the `use`.
    thread_local! {
        /// Does the file being linted write `Box` or `LinkedList`, which it does before any item that names them under a
        /// name of its own?
        static TYPES: Cell<bool> = const { Cell::new(true) };
    }
    if node.kind() == K::SOURCE_FILE && outside.is_none() {
        TYPES.set(any_token(node, |k, text| k == K::IDENT as u16 && matches!(text, "Box" | "LinkedList")));
    }
    let types = TYPES.get();
    match node.kind() {
        K::FN => {
            if any_token(node, |k, text| k == K::IDENT as u16 && text == "no_mangle") {
                no_mangle(node, sink);
            }
            if types {
                signature(node, config, outside, sink);
            }
        }
        K::CONST | K::STATIC | K::TYPE_ALIAS | K::LET_STMT | K::CLOSURE_EXPR if !types => {}
        K::RECORD_FIELD | K::TUPLE_FIELD if !types && !any_token(node, |k, text| k == K::IDENT as u16 && text.starts_with('_')) => {}
        K::RECORD_EXPR if !any_token(node, |k, _| k == K::INT_NUMBER as u16) => {}
        K::CONST | K::STATIC => item_type(node, config, outside, sink),
        K::TYPE_ALIAS => default_type(node, config, outside, sink),
        K::RECORD_FIELD | K::TUPLE_FIELD => {
            field_type(node, config, outside, sink);
            pub_underscore(node, config, sink);
        }
        K::LET_STMT => {
            let ty = ast::LetStmt::cast(node.clone()).and_then(|l| l.ty());
            body_types(node, ty.into_iter(), config, outside, sink);
        }
        K::CLOSURE_EXPR => closure(node, config, outside, sink),
        K::RECORD_EXPR => numbered_fields(node, outside, sink),
        _ => {}
    }
}

/// Is `node` an item of an `impl Trait for T`, or of a plain `impl`? `None` when it isn't of an `impl`.
fn in_impl(node: &SyntaxNode) -> Option<bool> {
    let list = node.parent().filter(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)?;
    let of = ast::Impl::cast(list.parent()?)?;
    Some(of.trait_().is_some())
}

fn in_trait(node: &SyntaxNode) -> bool {
    node.parent().and_then(|list| list.parent()).is_some_and(|t| t.kind() == SyntaxKind::TRAIT)
}

fn in_extern_block(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST)
}

/// Whether the crate may export `owner`, a function, a `const`, a `static` or a field: it and what holds it (not a module,
/// which a `pub use` can still lead to) have to be `pub`, and it can't be in a body. An item that is private, or `pub(..)`
/// to some of the crate, isn't exported, whatever re-exports there are.
fn exported(owner: &SyntaxNode) -> Exported {
    use SyntaxKind as K;
    for node in owner.ancestors() {
        let kind = node.kind();
        if kind == K::STMT_LIST || (kind == K::IMPL && of_a_type_that_is_not_exported(&node)) {
            return Exported::No;
        }
        let holds = matches!(
            kind,
            K::FN | K::CONST | K::STATIC | K::STRUCT | K::ENUM | K::UNION | K::TRAIT | K::TYPE_ALIAS | K::RECORD_FIELD | K::TUPLE_FIELD
        );
        if !holds && kind != K::MODULE {
            continue;
        }
        match ast::AnyHasVisibility::cast(node.clone()).and_then(|n| n.visibility()) {
            // A module may be reached by what it doesn't say: another module `pub use`s what is in it.
            Some(vis) if vis.visibility_inner().is_none() => {}
            None if is_given_its_visibility(&node) => {}
            _ if kind == K::MODULE => {}
            _ => return Exported::No,
        }
    }
    Exported::Maybe
}

/// Is `node`, an `impl`, of a struct, an enum or a union that the module around it declares and that isn't exported? What is
/// in it isn't either.
fn of_a_type_that_is_not_exported(node: &SyntaxNode) -> bool {
    let Some(ast::Type::PathType(ty)) = ast::Impl::cast(node.clone()).and_then(|i| i.self_ty()) else { return false };
    let Some(path) = ty.path().filter(|p| p.qualifier().is_none()) else { return false };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    declared(bare(name.text()), node, None)
        .is_some_and(|d| matches!(d.kind, SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION) && exported(&d.item) == Exported::No)
}

/// Does `node` have no visibility of its own: a trait's item takes the trait's, and a variant's field the enum's.
fn is_given_its_visibility(node: &SyntaxNode) -> bool {
    let Some(parent) = node.parent() else { return false };
    match parent.kind() {
        SyntaxKind::ASSOC_ITEM_LIST => parent.parent().is_some_and(|p| p.kind() == SyntaxKind::TRAIT),
        SyntaxKind::RECORD_FIELD_LIST | SyntaxKind::TUPLE_FIELD_LIST => parent.parent().is_some_and(|p| p.kind() == SyntaxKind::VARIANT),
        _ => false,
    }
}

/// The types of a function's signature.
fn signature(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    // The trait's signature forces an impl's; a foreign function is no item that clippy looks at.
    if in_impl(node) == Some(true) || in_extern_block(node) {
        return;
    }
    let ctx = Context { node, config, outside, exported: &|| exported(node), in_body: false };
    let params = f.param_list();
    let receiver = params.as_ref().and_then(ast::ParamList::self_param).and_then(|p| p.ty());
    for ty in receiver.into_iter().chain(params.iter().flat_map(ast::ParamList::params).filter_map(|p| p.ty())) {
        types::check(&ctx, &ty, true, sink);
    }
    // An `async fn`'s type is one that the compiler writes, which clippy leaves alone.
    if let Some(ty) = f.ret_type().filter(|_| f.async_token().is_none()).and_then(|r| r.ty()) {
        types::check(&ctx, &ty, false, sink);
    }
}

/// The type of a `const` or a `static`.
fn item_type(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(ty) = node.children().find_map(ast::Type::cast) else { return };
    let of = match in_impl(node) {
        Some(true) => return,
        // An `impl`'s constant is asked about as an item that nothing exports.
        Some(false) => Exported::No,
        None if in_extern_block(node) => return,
        None => Exported::Maybe,
    };
    let exported = || if of == Exported::No { of } else { exported(node) };
    types::check(&Context { node, config, outside, exported: &exported, in_body: false }, &ty, false, sink);
}

/// The type of a trait's `type X = T;`, which a function's type of that name isn't.
fn default_type(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !in_trait(node) {
        return;
    }
    let has_default = node.children_with_tokens().any(|c| c.kind() == SyntaxKind::EQ);
    let Some(ty) = node.children().find_map(ast::Type::cast).filter(|_| has_default) else { return };
    types::check(&Context { node, config, outside, exported: &|| exported(node), in_body: false }, &ty, false, sink);
}

fn field_type(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(ty) = node.children().find_map(ast::Type::cast) else { return };
    types::check(&Context { node, config, outside, exported: &|| exported(node), in_body: false }, &ty, false, sink);
}

/// The types that a `let` or a closure's signature writes.
fn body_types(node: &SyntaxNode, tys: impl Iterator<Item = ast::Type>, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let ctx = Context { node, config, outside, exported: &|| Exported::No, in_body: true };
    for ty in tys {
        types::check(&ctx, &ty, false, sink);
    }
}

fn closure(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(c) = ast::ClosureExpr::cast(node.clone()) else { return };
    let ctx = Context { node, config, outside, exported: &|| Exported::No, in_body: true };
    for ty in c.param_list().iter().flat_map(ast::ParamList::params).filter_map(|p| p.ty()) {
        types::check(&ctx, &ty, true, sink);
    }
    if let Some(ty) = c.ret_type().and_then(|r| r.ty()) {
        types::check(&ctx, &ty, false, sink);
    }
}

/// Whether the attribute is `no_mangle`, as [`attr_text`] gives it.
fn is_no_mangle(text: &str) -> bool {
    text == "no_mangle" || text == "unsafe(no_mangle)"
}

/// Whether the attribute is a `cfg_attr` with a `no_mangle` in it, and not only this lint's name.
fn may_give_no_mangle(text: &str) -> bool {
    crate::source::cfg_attr(text).is_some_and(|(_, given)| given.into_iter().any(|a| is_no_mangle(a) || may_give_no_mangle(a)))
}

/// `#[no_mangle]` on a function of the Rust ABI, which is at the function's start (after the attributes).
fn no_mangle(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    // Only a free function is an item of its own: not a method, and not one that is foreign.
    if node.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::ASSOC_ITEM_LIST | SyntaxKind::EXTERN_ITEM_LIST)) || f.abi().is_some() {
        return;
    }
    let leading = counted(node.children()).take_while(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    for attr in leading.filter_map(ast::Attr::cast) {
        let text = attr_text(&attr);
        if is_no_mangle(&text) {
            let message = format!("`{}` set on a function with the default (`Rust`) ABI", attr.syntax().text());
            sink(Lint::NoMangleWithRustAbi, node, head_start(node), message.into());
            // Another is a repeat, which the compiler takes no note of.
            return;
        }
        // Whether it is on is for the build to say: the first that may be one that is on isn't told.
        if may_give_no_mangle(&text) {
            return;
        }
    }
}

/// `S { 0: a, 1: b }` for a tuple struct.
fn numbered_fields(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(e) = ast::RecordExpr::cast(node.clone()) else { return };
    // The attributes of this expression are one that [`own_attrs`] doesn't read: what they say isn't known.
    if node.children().any(|c| c.kind() == SyntaxKind::ATTR) {
        return;
    }
    let Some(list) = e.record_expr_field_list() else { return };
    // A base to take the rest from.
    if list.spread().is_some() || list.dotdot_token().is_some() {
        return;
    }
    let fields: Vec<ast::RecordExprField> = list.fields().collect();
    let numbered = |f: &ast::RecordExprField| f.name_ref().and_then(|n| n.text().parse::<usize>().ok());
    if !fields.first().and_then(ast::RecordExprField::name_ref).is_some_and(|n| n.text().starts_with(|c: char| c.is_ascii_digit())) {
        return;
    }
    let Some(indices) = fields.iter().map(numbered).collect::<Option<Vec<usize>>>() else { return };
    let has_side_effects = fields.iter().any(|f| f.expr().is_none_or(|e| can_have_side_effects(&e)));
    // Only what has no side effects can be put in order.
    if has_side_effects && !indices.windows(2).all(|w| w[0] <= w[1]) {
        return;
    }
    let Some(path) = e.path() else { return };
    if !is_no_alias(&path, node, outside) {
        return;
    }
    sink(Lint::InitNumberedFields, node, crate::tokens::expr_start(node), "used a field initializer for a tuple struct".into());
}

/// Does `path` name a struct or the variant of an enum, and no type alias? It is for what the module around it declares,
/// and for `Self`: what is imported or comes from elsewhere isn't known.
fn is_no_alias(path: &ast::Path, node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let names: Vec<(String, bool)> = std::iter::successors(Some(path.clone()), ast::Path::qualifier)
        .filter_map(|p| p.segment())
        .map(|s| (s.name_ref().map_or_default(|n| bare(n.text()).to_string()), s.type_anchor().is_some() || s.coloncolon_token().is_some()))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if names.iter().any(|(n, anchored)| *anchored || n.is_empty()) {
        return false;
    }
    match names.as_slice() {
        [(own, _)] if own == "Self" => true,
        [(name, _)] => declared(name, node, outside).is_some_and(|d| d.kind == SyntaxKind::STRUCT),
        [(of, _), (variant, _)] if of != "Self" => declared(of, node, outside).is_some_and(|d| {
            d.kind == SyntaxKind::ENUM
                && ast::Enum::cast(d.item)
                    .and_then(|e| e.variant_list())
                    .is_some_and(|l| l.variants().any(|v| v.name().is_some_and(|n| bare(n.text()) == variant)))
        }),
        _ => false,
    }
}

/// What the scope around a name gives it.
struct Declared {
    kind: SyntaxKind,
    item: SyntaxNode,
}

/// The one item that declares `name` as a type in the nearest block or module that has it: none when that is more than one
/// or is an import (`use`, `extern crate`, a macro's), which says nothing of what it is.
fn declared(name: &str, node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<Declared> {
    for (scope, _) in scopes(node, outside) {
        let mut found: Vec<SyntaxNode> = Vec::new();
        for item in counted(scope.children()) {
            let named = match item.kind() {
                SyntaxKind::STRUCT
                | SyntaxKind::ENUM
                | SyntaxKind::UNION
                | SyntaxKind::TRAIT
                | SyntaxKind::TYPE_ALIAS
                | SyntaxKind::MODULE => ast::AnyHasName::cast(item.clone()).and_then(|n| n.name()).is_some_and(|n| bare(n.text()) == name),
                SyntaxKind::USE | SyntaxKind::EXTERN_CRATE => item.text().to_string().contains(name),
                _ => false,
            };
            if named {
                found.push(item);
            }
        }
        match found.as_slice() {
            [] => {}
            [one] => return Some(Declared { kind: one.kind(), item: one.clone() }),
            _ => return None,
        }
    }
    None
}

/// Could evaluating `e` do more than give a value? What is just a value, a path or a literal, or is made of those with an
/// operator, a cast, a field, an index, a reference, a tuple, an array, a struct or a constructor's call, can't.
fn can_have_side_effects(e: &ast::Expr) -> bool {
    let pure = |e: &ast::Expr| e.syntax().children().filter_map(ast::Expr::cast).all(|c| !can_have_side_effects(&c));
    match e {
        ast::Expr::Literal(_) | ast::Expr::PathExpr(_) => false,
        ast::Expr::ParenExpr(_)
        | ast::Expr::PrefixExpr(_)
        | ast::Expr::RefExpr(_)
        | ast::Expr::CastExpr(_)
        | ast::Expr::FieldExpr(_)
        | ast::Expr::IndexExpr(_)
        | ast::Expr::TupleExpr(_)
        | ast::Expr::ArrayExpr(_) => !pure(e),
        ast::Expr::BinExpr(b) => matches!(b.op_kind(), None | Some(ast::BinaryOp::Assignment { .. })) || !pure(e),
        // `a..=b` is a call of a function.
        ast::Expr::RangeExpr(r) => r.op_kind() == Some(ast::RangeOp::Inclusive) || !pure(e),
        ast::Expr::RecordExpr(r) => {
            let fields = r.record_expr_field_list();
            fields.iter().flat_map(ast::RecordExprFieldList::fields).any(|f| f.expr().is_none_or(|e| can_have_side_effects(&e)))
                || fields.and_then(|l| l.spread()).is_some_and(|e| can_have_side_effects(&e))
        }
        // A tuple struct's or a variant's constructor takes what it is given: it is written with a capital.
        ast::Expr::CallExpr(c) => {
            let is_constructor = matches!(c.expr(), Some(ast::Expr::PathExpr(p))
                if p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()).starts_with(char::is_uppercase)));
            !is_constructor || c.arg_list().iter().flat_map(ast::ArgList::args).any(|a| can_have_side_effects(&a))
        }
        _ => true,
    }
}

/// `pub _field: T` in a struct.
fn pub_underscore(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(field) = ast::RecordField::cast(node.clone()) else { return };
    if field.name().is_none_or(|n| !n.text().starts_with('_')) {
        return;
    }
    let Some(vis) = field.visibility() else { return };
    // The struct: not an enum's variant or a union.
    let Some(structure) = node.parent().and_then(|l| l.parent()).and_then(ast::Struct::cast) else { return };
    let all = config.item_lints.all_pub_fields;
    if !(all || vis.visibility_inner().is_none() && is_reachable_in_file(&structure)) {
        return;
    }
    // Hidden fields, and what a `cfg_attr` may hide, are left.
    if own_attrs(node).any(|a| is_hidden(&a) || (a.starts_with("cfg_attr(") && a.contains("doc("))) {
        return;
    }
    let phantom = field.ty().and_then(|t| match t {
        ast::Type::PathType(p) => p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string()),
        _ => None,
    });
    if phantom.is_some_and(|n| n == "PhantomData" || n == "PhantomPinned") {
        return;
    }
    let message = "field marked as public but also inferred as unused because it's prefixed with `_`";
    sink(Lint::PubUnderscoreFields, node, vis.syntax().text_range().start(), message.into());
}

/// `doc(hidden)`, alone or among others.
fn is_hidden(attr: &str) -> bool {
    attr.strip_prefix("doc(").and_then(|a| a.strip_suffix(')')).is_some_and(|args| args.split(',').any(|a| a == "hidden"))
}

/// Is the struct `pub`, in modules of the file that are `pub` too, and no body? Whether the file itself is reachable from the
/// crate's root, and a `pub use` that makes what is in a private module reachable, are for the crate to say.
fn is_reachable_in_file(structure: &ast::Struct) -> bool {
    let is_pub = |node: &SyntaxNode| {
        ast::AnyHasVisibility::cast(node.clone()).and_then(|n| n.visibility()).is_some_and(|v| v.visibility_inner().is_none())
    };
    structure.syntax().ancestors().all(|n| match n.kind() {
        SyntaxKind::STRUCT | SyntaxKind::MODULE => is_pub(&n),
        SyntaxKind::STMT_LIST => false,
        _ => true,
    })
}

/// What these lints get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    // Every item of these lints is left under a `cfg` that a target decides (`target_*`, `unix`, `windows`), which clippy's
    // one run may not see, and in a module that another file declares under one.
    match lint {
        Lint::BorrowedBox => {
            "what is in a macro call's arguments; a `Box` or an `Any` that neither std's prelude nor the file's own `use`s give (a \
             re-export of another module, a glob) is left; under `Box`, `Rc`, `Arc`, `Vec`, `Option` and `Cow` of the kinds that \
             the allocation lints may report, which can depend on a type's size, nothing is said"
        }
        Lint::Linkedlist => {
            "a `pub` item, or a method of a `pub` type, isn't reported where the crate doesn't export it (a private module that \
             nothing re-exports); a `LinkedList` under another name, from a glob of another module or from a re-export is left; \
             what is in a macro call's arguments; under `Box`, `Rc`, `Arc`, `Vec`, `Option` and `Cow` of the kinds that the \
             allocation lints may report nothing is said"
        }
        Lint::InitNumberedFields => {
            "a struct or a variant that the module around the expression doesn't declare (one that is imported, by a glob too, or that a path of \
             `super::`, `crate::` or a module names) isn't told from a type alias, which clippy leaves, and isn't reported; what \
             is in a macro call's arguments; a call of a function with a capitalized name is taken for a constructor's"
        }
        Lint::NoMangleWithRustAbi => "`no_mangle` under a `cfg_attr` isn't read; a function in a macro call's arguments",
        _ => {
            "with the default `pub-underscore-fields-behavior`, a struct that is `pub` in modules that are plain `pub`, in a file \
             that every `mod` above makes plain `pub`, is taken to be reachable; one in a private module that a `pub use` \
             makes reachable is missed, and a file whose crate nagz doesn't know says nothing"
        }
    }
}

/// The `clippy.toml` options of these lints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// `pub-underscore-fields-behavior = "AllPubFields"`: any `pub` field, and not just what the crate exports.
    pub(crate) all_pub_fields: bool,
}

impl Options {
    /// Read the options of this file from a parsed `clippy.toml`, with an error naming a key of the wrong type.
    pub(crate) fn apply(&mut self, doc: &toml::Table) -> Result<(), String> {
        if let Some(value) = doc.get("pub-underscore-fields-behavior") {
            self.all_pub_fields = match value.as_str() {
                Some("PubliclyExported") => false,
                Some("AllPubFields") => true,
                _ => return Err("clippy.toml: pub-underscore-fields-behavior is not \"PubliclyExported\" or \"AllPubFields\"".to_string()),
            };
        }
        Ok(())
    }
}
