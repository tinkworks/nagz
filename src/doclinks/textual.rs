//! The scope of a crate's own `macro_rules!`: from the macro to the end of its module, and further with `#[macro_use]`.
//!
//! rustc looks a doc link's path up once for each module, at the first docs there that have it, and rustdoc has that answer
//! for all the others (`resolve_and_cache_rustdoc_path`). So the first link to a macro decides: above the macro, and every
//! link to it in the module is broken.

use super::docs::metas;
use super::items::{Item, Seen};
use super::links;
use ra_ap_hir::{self as hir, HasSource};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, SyntaxNode, ast};
use std::collections::HashMap;

/// Where a node is in the crate's text, macros expanded and modules in place: its offset in its file, after the place of
/// what brings the file in. Places sort as rustc reads them.
type Position = Vec<u32>;

/// The textual scope of a crate's macros.
pub(super) struct Textual {
    macros: HashMap<String, Vec<(Position, hir::Macro)>>,
    /// Where each macro's name is first in a module's docs.
    first: HashMap<(hir::Module, String), Position>,
}

impl Textual {
    /// `docs`: every item, the module its docs' names are in, its source and the texts with links.
    pub(super) fn of<'a>(
        db: &RootDatabase,
        seen: &Seen,
        docs: impl Iterator<Item = (Item, hir::Module, &'a [hir::InFile<SyntaxNode>], Vec<&'a str>)>,
    ) -> Textual {
        let mut macros: HashMap<String, Vec<(Position, hir::Macro)>> = HashMap::new();
        for module in seen.krate().modules(db) {
            // A module has those above it too.
            for m in module.legacy_macros(db).into_iter().filter(|m| m.module(db) == module) {
                if let Some(source) = m.source(db) {
                    let place = position(db, source.map(|n| n.syntax().clone()), module);
                    macros.entry(m.name(db).as_str().to_owned()).or_default().push((place, m));
                }
            }
        }
        let mut first: HashMap<(hir::Module, String), Position> = HashMap::new();
        if !macros.is_empty() {
            for (item, module, nodes, texts) in docs.filter(|(item, ..)| seen.looked_up(db, *item)) {
                let names = texts.into_iter().flat_map(links::looked_up).filter(|n| macros.contains_key(n));
                let names: Vec<String> = names.collect();
                let Some(node) = nodes.first().filter(|_| !names.is_empty()) else { continue };
                // The declaration of a file module is in the module around it.
                let around = if let Item::Module(m) = item { m.parent(db).unwrap_or(m) } else { module };
                let place = position(db, node.clone(), around);
                for name in names {
                    let known = first.entry((module, name)).or_insert_with(|| place.clone());
                    if place < *known {
                        known.clone_from(&place);
                    }
                }
            }
        }
        Textual { macros, first }
    }

    /// The macro that `name` is in the docs of `module`.
    pub(super) fn find(&self, db: &RootDatabase, module: hir::Module, name: &str) -> Option<hir::Macro> {
        let macros = self.macros.get(name)?;
        let from = self.first.get(&(module, name.to_owned()))?;
        let above = macros.iter().filter(|(at, m)| at < from && reaches(db, m.module(db), module));
        above.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, m)| *m)
    }
}

/// Whether what a macro in `from` says holds below it in `module`.
fn reaches(db: &RootDatabase, from: hir::Module, module: hir::Module) -> bool {
    let around: Vec<hir::Module> = std::iter::successors(Some(module), |m| m.parent(db)).collect();
    let mut from = from;
    while !around.contains(&from) {
        let Some(parent) = from.parent(db).filter(|_| macro_use(db, from)) else { return false };
        from = parent;
    }
    true
}

/// Whether `module` has `#[macro_use]`, on its declaration or in its file.
fn macro_use(db: &RootDatabase, module: hir::Module) -> bool {
    let cfg = module.krate(db).cfg(db);
    Item::Module(module).nodes(db).into_iter().filter_map(|n| ast::AnyHasAttrs::cast(n.value)).any(|owner| {
        let mut metas = ast::attrs_including_inner(&owner).flat_map(|a| metas(&a, cfg));
        metas.any(|m| matches!(m.syntax().text().to_string().split('(').next(), Some("macro_use" | "macro_escape")))
    })
}

fn position(db: &RootDatabase, node: hir::InFile<SyntaxNode>, module: hir::Module) -> Position {
    let mut out = Vec::new();
    let (mut node, mut module) = (Some(node), Some(module));
    while let Some(at) = node {
        out.push(at.value.text_range().start().into());
        node = if let Some(call) = at.file_id.call_node(db) {
            Some(call)
        } else {
            // Up to the module that has this file, and out to its declaration.
            let mut declaration = None;
            while let Some(m) = module.filter(|_| declaration.is_none()) {
                let source = m.definition_source(db);
                if matches!(source.value, hir::ModuleSource::SourceFile(_)) && source.file_id == at.file_id {
                    declaration = m.declaration_source(db).map(|d| d.map(|n| n.syntax().clone()));
                }
                module = m.parent(db);
            }
            declaration
        };
    }
    out.reverse();
    out
}
