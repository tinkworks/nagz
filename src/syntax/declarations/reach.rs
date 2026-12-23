//! Whether an item may be exported: the part of `EffectiveVisibilities::is_exported` that one file says.
//!
//! The compiler knows what a crate exports from its whole module tree and its re-exports. A file knows that an item without
//! a plain `pub`, or one in the body of a function, is not exported, and that a `pub` item may be: whether it is depends on
//! the modules that reach the file, which this doesn't see. So the answer is "never" or "maybe", and a lint that is silent
//! on what is exported is silent on a "maybe".

use crate::source::own_attrs;
use crate::syntax::walk::nodes;
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::HashSet;

/// Does `node` (an item, an item of a trait or an `impl`, or a field) have a plain `pub`?
pub(super) fn is_pub(node: &SyntaxNode) -> bool {
    ast::AnyHasVisibility::cast(node.clone()).and_then(|n| n.visibility()).is_some_and(|v| v.syntax().text() == "pub")
}

/// May `node` be exported from its crate, as far as its file says? Not for an `impl` of a trait: the callers leave those.
pub(super) fn may_be_exported(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    if matches!(node.kind(), K::RECORD_FIELD | K::TUPLE_FIELD) {
        let Some(owner) = node.parent().and_then(|list| list.parent()) else { return true };
        return match owner.kind() {
            K::STRUCT | K::UNION => is_pub(node) && may_be_exported(&owner),
            // The fields of a variant are as public as the enum.
            K::VARIANT => owner.ancestors().find(|n| n.kind() == K::ENUM).is_none_or(|e| may_be_exported(&e)),
            _ => true,
        };
    }
    let Some(parent) = node.parent() else { return true };
    match parent.kind() {
        K::SOURCE_FILE => is_pub(node),
        K::ITEM_LIST => is_pub(node) && parent.parent().is_none_or(|module| module_may_be_exported(&module)),
        K::ASSOC_ITEM_LIST => match parent.parent() {
            // What a trait has is as public as the trait.
            Some(owner) if owner.kind() == K::TRAIT => may_be_exported(&owner),
            Some(owner) if owner.kind() == K::IMPL => {
                ast::Impl::cast(owner.clone()).is_some_and(|i| i.for_token().is_none()) && is_pub(node) && impl_may_be_exported(&owner)
            }
            _ => true,
        },
        // The body of a function, or a block of an extern one.
        _ => false,
    }
}

/// A `pub` item in a module that isn't `pub` is exported only by a `pub use` that names the module. This looks for one in
/// the file, where a `use` in another file of a child module could too.
fn module_may_be_exported(module: &SyntaxNode) -> bool {
    if is_pub(module) {
        return may_be_exported(module);
    }
    if own_attrs(module).any(|a| crate::source::is_test_attr(&a)) {
        return false;
    }
    let Some(name) = ast::Module::cast(module.clone()).and_then(|m| m.name()) else { return true };
    let root = module.ancestors().last().unwrap_or_else(|| module.clone());
    named_by_a_pub_use(&root, name.text())
}

thread_local! {
    /// The identifiers in the `pub use`s of the last file asked about, so that the items of a file don't each read all of it.
    static PUB_USE_NAMES: RefCell<Option<(SyntaxNode, HashSet<String>)>> = const { RefCell::new(None) };
}

/// Does an identifier in a `pub use` of the tree `root` read `name`?
fn named_by_a_pub_use(root: &SyntaxNode, name: &str) -> bool {
    PUB_USE_NAMES.with_borrow_mut(|cache| {
        if cache.as_ref().is_none_or(|(known, _)| known != root) {
            let names = nodes(root, ast::Use::can_cast)
                .filter_map(ast::Use::cast)
                .filter(|u| is_pub(u.syntax()))
                .flat_map(|u| {
                    u.syntax()
                        .descendants_with_tokens()
                        .filter_map(ra_ap_syntax::NodeOrToken::into_token)
                        .filter(|t| t.kind() == SyntaxKind::IDENT)
                        .map(|t| t.text().to_string())
                        .collect::<Vec<_>>()
                })
                .collect();
            *cache = Some((root.clone(), names));
        }
        cache.as_ref().is_some_and(|(_, names)| names.contains(name))
    })
}

/// The methods of an inherent `impl` are as public as the type, when the type is one of the file's.
fn impl_may_be_exported(item: &SyntaxNode) -> bool {
    let Some(imp) = ast::Impl::cast(item.clone()) else { return true };
    let Some(ast::Type::PathType(ty)) = imp.self_ty() else { return true };
    let Some(path) = ty.path() else { return true };
    if path.qualifier().is_some() {
        return true;
    }
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return true };
    let Some(scope) = item.parent() else { return true };
    let declared = scope.children().find(|n| {
        matches!(n.kind(), SyntaxKind::STRUCT | SyntaxKind::ENUM | SyntaxKind::UNION)
            && ast::AnyHasName::cast(n.clone()).and_then(|h| h.name()).is_some_and(|h| h.text() == name.text())
    });
    declared.is_none_or(|d| may_be_exported(&d))
}
