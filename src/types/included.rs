//! Where files are loaded that nagz doesn't list: a build script writes them, in `OUT_DIR`, and an `include!` of a listed file loads them, or
//! a `mod` of one of themselves. Such a file is linted with the levels of that place.

use crate::modtree::attr_text;
use crate::source;
use ra_ap_hir_def::ModuleDefId;
use ra_ap_hir_def::nameres::DefMap;
use ra_ap_hir_def::nameres::assoc::{ImplItems, TraitItems};
use ra_ap_hir_expand::{EditionedFileId, InFile, MacroCallId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::Crate;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use ra_ap_vfs::FileId;
use std::path::PathBuf;

/// Where an `include!` or a `mod name;` is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    /// The file with it, or with the call of the macro that made it. It is a module's.
    pub(crate) by: FileId,
    /// The `#![..]`s of that file, as [`attr_text`] gives them.
    pub(crate) of_file: Vec<String>,
    /// The attributes around it, outermost first, in what macros made and in files that are included themselves too, and those on a `mod`.
    pub(crate) around: Vec<String>,
    /// Where the build script of the crate writes, when it has one.
    pub(crate) out_dir: Option<PathBuf>,
}

/// The macro calls among the items of `map`, those in its impls and traits too.
pub(crate) fn macro_calls(db: &RootDatabase, map: &DefMap) -> Vec<MacroCallId> {
    let mut out = Vec::new();
    for (_, module) in map.modules() {
        let scope = &module.scope;
        out.extend(scope.all_macro_calls());
        scope.impls().for_each(|i| out.extend(ImplItems::of(db, i).0.macro_calls().map(|(_, call)| call)));
        for item in scope.declarations() {
            if let ModuleDefId::TraitId(t) = item {
                out.extend(TraitItems::query_with_diagnostics(db, t).0.macro_calls().map(|(_, call)| call));
            }
        }
    }
    out
}

/// The files that `include!`s among the items of `map` load.
pub(super) fn files(db: &RootDatabase, map: &DefMap) -> impl Iterator<Item = EditionedFileId> {
    macro_calls(db, map).into_iter().filter_map(|call| call.loc(db).include_file_id(db, call))
}

/// The files that the `mod name;`s of `map` load, each with where that is, when a build script writes for its crate `krate`: it may have
/// written one of these too.
pub(super) fn modules(db: &RootDatabase, krate: Crate, map: &DefMap) -> Vec<(FileId, Place)> {
    if out_dir(db, krate).is_none() {
        return Vec::new();
    }
    let modules = map.modules().filter_map(|(_, module)| {
        let file = module.definition_source(db).file_id.file_id()?.file_id(db);
        let declared = module.declaration_source(db).filter(|m| m.value.item_list().is_none())?;
        let own = attrs_on(declared.value.syntax()).collect();
        Some((file, place(db, krate, declared.map(|m| m.syntax().clone()), own)?))
    });
    modules.collect()
}

fn out_dir(db: &RootDatabase, krate: Crate) -> Option<PathBuf> {
    krate.env(db).get("OUT_DIR").map(PathBuf::from)
}

fn attrs_on(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    source::own_attr_nodes(node).map(|a| attr_text(&a))
}

/// Those of a macro's call that count: rustc gives it no level.
fn attrs_on_call(node: &SyntaxNode) -> Vec<String> {
    attrs_on(node).filter(|text| text.starts_with("cfg(")).collect()
}

/// The files that the `include!`s among `calls` load, each with where that is.
pub(super) fn places(db: &RootDatabase, calls: impl IntoIterator<Item = MacroCallId>) -> impl Iterator<Item = (FileId, Place)> {
    calls.into_iter().filter_map(|call| {
        let loc = call.loc(db);
        let file = loc.include_file_id(db, call)?.file_id(db);
        let node = loc.to_node_item(db).map(|item| item.syntax().clone());
        let own = attrs_on_call(&node.value);
        Some((file, place(db, loc.krate, node, own)?))
    })
}

/// Where `node` of `krate` is, which has `own` on it.
fn place(db: &RootDatabase, krate: Crate, mut node: InFile<SyntaxNode>, own: Vec<String>) -> Option<Place> {
    // Innermost first, each node's in the order of the text.
    let mut around = vec![own];
    loop {
        let mut of_file = Vec::new();
        for above in node.value.ancestors().skip(1) {
            let attrs = attrs_on(&above).collect();
            if above.kind() == SyntaxKind::SOURCE_FILE { of_file = attrs } else { around.push(attrs) }
        }
        let Some(outer) = node.file_id.macro_file() else {
            let around = around.into_iter().rev().flatten().collect();
            return Some(Place { by: node.file_id.file_id()?.file_id(db), of_file, around, out_dir: out_dir(db, krate) });
        };
        node = outer.loc(db).to_node_item(db).map(|item| item.syntax().clone());
        around.push(attrs_on_call(&node.value));
    }
}
