//! The impls written inside bodies (a function's, a constant's, an array length), the only items there that rustdoc
//! documents: `const _: () = { impl .. }` is where many macros put theirs.

use super::items::{configured, in_body};
use ra_ap_hir as hir;
use ra_ap_hir_expand::MacroCallId;
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, SyntaxNode, ast};
use std::collections::HashSet;

/// The impls in bodies of one crate.
#[derive(Default)]
pub(super) struct InBodies {
    /// Each with whether its items are documented: not those of an impl that has to do with what is in a body itself.
    pub(super) impls: Vec<(hir::Impl, bool)>,
    /// The files of those with links that aren't read: in a module in a body, where rustdoc documents only some, or unknown
    /// to rust-analyzer.
    pub(super) unread: Vec<hir::HirFileId>,
}

impl InBodies {
    /// `calls`: the macro calls among the crate's items.
    pub(super) fn of(db: &RootDatabase, krate: hir::Crate, calls: &[MacroCallId]) -> InBodies {
        let files = krate.modules(db).into_iter().map(|m| m.definition_source(db).file_id);
        let files: HashSet<hir::HirFileId> = files.chain(calls.iter().map(|c| (*c).into())).collect();
        let sema = hir::Semantics::new(db);
        let mut out = InBodies::default();
        for file in files {
            for node in sema.parse_or_expand(file).descendants().filter_map(ast::Impl::cast) {
                let above = || node.syntax().ancestors();
                let is_module = |n: &SyntaxNode| ast::Module::can_cast(n.kind());
                // What an attribute macro is on is read as the macro wrote it, from `calls`.
                let mut items = above().filter_map(ast::Item::cast);
                if !in_block(node.syntax())
                    || !above().all(|n| configured(db, krate, &n))
                    || items.any(|i| sema.is_attr_macro_call(hir::InFile::new(file, &i)))
                {
                    continue;
                }
                match sema.to_def(&node).filter(|_| !above().any(|n| is_module(&n) && in_block(&n))) {
                    // Without a trait it would be on its type's page, and a type in a body has none.
                    Some(i) if i.trait_(db).is_some() || !of_body(db, i) => out.impls.push((i, !of_body(db, i))),
                    None if has_links(node.syntax()) => out.unread.push(file),
                    _ => {}
                }
            }
        }
        out
    }
}

fn in_block(node: &SyntaxNode) -> bool {
    node.ancestors().any(|n| ast::BlockExpr::can_cast(n.kind()))
}

/// Whether the impl's type, its trait or a type in the trait's arguments is written in a body.
fn of_body(db: &RootDatabase, i: hir::Impl) -> bool {
    let ty = |ty: &hir::Type<'_>| {
        ty.as_adt().is_some_and(|a| in_body(a.module(db), db)) || ty.as_dyn_trait().is_some_and(|t| in_body(t.module(db), db))
    };
    let arguments = i.trait_ref(db);
    ty(&i.self_ty(db).strip_references())
        || i.trait_(db).is_some_and(|t| in_body(t.module(db), db))
        || arguments.is_some_and(|r| (1..).map_while(|n| r.get_type_argument(n)).any(|a| ty(&a)))
}

fn has_links(node: &SyntaxNode) -> bool {
    let mut attributes = node.descendants().filter(|n| ast::AnyAttr::can_cast(n.kind()));
    attributes.any(|n| n.text().to_string().trim_start_matches(['#', '!', '[']).contains('['))
}
