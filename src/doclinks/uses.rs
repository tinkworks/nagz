//! What a `use` names, and the `use`s it goes through.

use super::docs::metas;
use super::items::{globs_behind, hidden_attr, use_of};
use super::resolve::{module_at, named_at};
use ra_ap_hir::{self as hir};
use ra_ap_hir_def::item_scope::ImportOrExternCrate;
use ra_ap_hir_def::per_ns::PerNs;
use ra_ap_hir_def::src::HasSource as _;
use ra_ap_hir_def::{AttrDefId, Lookup, ModuleDefId, UseId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, ast};
use std::collections::HashSet;

/// One thing a `use` names.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Named {
    /// Its name in the module with the `use`.
    pub(super) name: String,
    /// Its path there; a glob's module.
    pub(super) path: String,
    pub(super) glob: bool,
}

pub(super) fn names(node: &ast::Use) -> Vec<Named> {
    fn each(tree: &ast::UseTree, above: &str, out: &mut Vec<Named>) {
        let own = tree.path().map_or_default(|p| p.syntax().text().to_string().replace(char::is_whitespace, ""));
        let path = match (above, own.as_str()) {
            ("", _) => own,
            (_, "" | "self") => above.to_owned(),
            _ => format!("{above}::{own}"),
        };
        if let Some(list) = tree.use_tree_list() {
            list.use_trees().for_each(|t| each(&t, &path, out));
        } else {
            let renamed = tree.rename().map(|r| ast::HasName::name(&r).map_or_else(|| "_".to_owned(), |n| n.text().to_owned()));
            let name = renamed.unwrap_or_else(|| path.rsplit("::").next().unwrap_or("").to_owned());
            out.push(Named { name, path, glob: tree.star_token().is_some() });
        }
    }
    let mut out = Vec::new();
    if let Some(tree) = node.use_tree() {
        each(&tree, "", &mut out);
    }
    out
}

/// One name of a `use`, or its glob: what rustc has an id for.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Import {
    pub(super) of: UseId,
    /// The module with the `use`.
    pub(super) module: hir::Module,
    pub(super) named: Named,
    /// In braces.
    pub(super) nested: bool,
}

/// Every name of the `use` `of` in `module`.
pub(super) fn imports(db: &RootDatabase, of: UseId, module: hir::Module) -> Vec<Import> {
    let node = of.lookup(db).source(db).value;
    let nested = node.use_tree().is_some_and(|t| t.use_tree_list().is_some());
    names(&node).into_iter().map(|named| Import { of, module, named, nested }).collect()
}

/// Whether the `use` has `#[doc(word)]`, not `#[doc = "word"]`.
pub(super) fn says(db: &RootDatabase, of: UseId, module: hir::Module, word: &str) -> bool {
    doc_says(&of.lookup(db).source(db).value, db, module, word)
}

/// Whether `node`, in `module`, has `#[doc(word)]`.
pub(super) fn doc_says(node: &impl ast::HasAttrs, db: &RootDatabase, module: hir::Module, word: &str) -> bool {
    let cfg = module.krate(db).cfg(db);
    ast::attrs_including_inner(node).flat_map(|a| metas(&a, cfg)).any(|m| {
        let text = m.syntax().text().to_string().replace(char::is_whitespace, "");
        let list = text.strip_prefix("doc(").and_then(|m| m.strip_suffix(')'));
        list.is_some_and(|l| l.split(',').any(|w| w == word))
    })
}

impl Import {
    /// What it names, in every namespace; a glob's module or enum.
    pub(super) fn targets(&self, db: &RootDatabase) -> Vec<hir::ModuleDef> {
        if self.named.glob {
            return each(named_at(db, self.module, &self.named.path)).into_iter().map(|(d, _)| d).filter(is_scope).collect();
        }
        let own = entries(db, self.module, &self.named.name).into_iter().filter(|(_, i)| i.and_then(use_of) == Some(self.of));
        let own: Vec<_> = own.map(|(d, _)| d).collect();
        // `as _`, or hidden by another name.
        if own.is_empty() { each(named_at(db, self.module, &self.named.path)).into_iter().map(|(d, _)| d).collect() } else { own }
    }

    /// The `use`s through which it leads to `target`, itself first: rustdoc's `reexport_chain`. None when the module has
    /// `target` from elsewhere.
    pub(super) fn chain(&self, db: &RootDatabase, target: hir::ModuleDef) -> Vec<(UseId, hir::Module)> {
        let here = |(d, i): &Entry| *d == target && i.and_then(use_of) == Some(self.of);
        let name = if self.named.glob {
            all(db, self.module).find(|(_, d, i)| here(&(*d, *i))).map(|(n, ..)| n)
        } else {
            entries(db, self.module, &self.named.name).iter().any(here).then(|| self.named.name.clone())
        };
        let Some(mut name) = name else { return Vec::new() };
        let mut out = vec![(self.of, self.module)];
        loop {
            let (u, module) = out[out.len() - 1];
            let all = names(&u.lookup(db).source(db).value);
            let paths = all.iter().filter(|n| !n.glob && n.name == name).map(|n| n.path.clone());
            let paths = paths.chain(all.iter().filter(|n| n.glob).map(|n| format!("{}::{name}", n.path)));
            let Some((next, path)) = paths.into_iter().find_map(|p| Some((next(db, u, module, &p, Some(target)).pop()?, p))) else {
                return out;
            };
            if out.contains(&next) {
                return out;
            }
            out.push(next);
            path.rsplit("::").next().unwrap_or("").clone_into(&mut name);
        }
    }

    /// Whether a `use` on the way to the macro `target` asks for it with `#[doc(inline)]`, and no hidden one is before that.
    pub(super) fn macro_asked(&self, db: &RootDatabase, target: hir::ModuleDef) -> bool {
        if !matches!(target, hir::ModuleDef::Macro(m) if !m.is_proc_macro()) {
            return false;
        }
        for (u, module) in self.chain(db, target) {
            if hidden_attr(db, AttrDefId::UseId(u)) {
                return false;
            }
            if says(db, u, module, "inline") {
                return true;
            }
        }
        false
    }
}

/// Whether a glob can be of `def`.
fn is_scope(def: &hir::ModuleDef) -> bool {
    matches!(def, hir::ModuleDef::Module(_) | hir::ModuleDef::Adt(hir::Adt::Enum(_)) | hir::ModuleDef::Trait(_))
}

/// What a module has under a name, and the import that is from.
type Entry = (hir::ModuleDef, Option<ImportOrExternCrate>);

/// What is in each namespace, once.
fn each(item: PerNs) -> Vec<Entry> {
    let types = item.types.map(|i| (hir::ModuleDef::from(i.def), i.import));
    let values = item.values.map(|i| (hir::ModuleDef::from(i.def), i.import.map(Into::into)));
    let macros = item.macros.map(|i| (ModuleDefId::MacroId(i.def).into(), i.import));
    let mut out: Vec<Entry> = Vec::new();
    for entry in [types, values, macros].into_iter().flatten() {
        if out.iter().all(|(d, _)| *d != entry.0) {
            out.push(entry);
        }
    }
    out
}

fn entries(db: &RootDatabase, module: hir::Module, name: &str) -> Vec<Entry> {
    let id = hir::ModuleId::from(module);
    each(id.def_map(db)[id].scope.get(&hir::Name::new_root(name)))
}

fn all(db: &RootDatabase, module: hir::Module) -> impl Iterator<Item = (String, hir::ModuleDef, Option<ImportOrExternCrate>)> {
    let id = hir::ModuleId::from(module);
    let entries = id.def_map(db)[id].scope.entries();
    entries.flat_map(|(name, item)| each(item).into_iter().map(|(d, i)| (name.as_str().to_owned(), d, i)))
}

/// The `use`s that `path`, in the `use` `u` of `module`, leads to, each with the module that has it. With a `target` only
/// those of it, in other crates too.
fn next(db: &RootDatabase, u: UseId, module: hir::Module, path: &str, target: Option<hir::ModuleDef>) -> Vec<(UseId, hir::Module)> {
    let (above, last) = path.rsplit_once("::").unwrap_or(("", path));
    let Some(from) = module_at(db, module, above).filter(|m| target.is_some() || m.krate(db) == module.krate(db)) else {
        return Vec::new();
    };
    let found = entries(db, from, last).into_iter().filter(|(d, _)| target.is_none_or(|t| t == *d));
    let uses = found.flat_map(|(def, import)| {
        let behind = if target.is_none() { globs_behind(db, from, Some(def)) } else { Vec::new() };
        import.and_then(use_of).into_iter().chain(behind)
    });
    uses.filter(|other| *other != u).map(|other| (other, from)).collect()
}

/// The `use`s that those of `used` lead to: what they name is exported through these too.
pub(super) fn with_those_behind(db: &RootDatabase, used: Vec<(UseId, hir::Module)>) -> HashSet<UseId> {
    let mut found: HashSet<UseId> = used.iter().map(|(u, _)| *u).collect();
    let mut stack = used;
    while let Some((u, module)) = stack.pop() {
        for name in names(&u.lookup(db).source(db).value) {
            let paths: Vec<String> = if name.glob {
                let brought = all(db, module).filter(|(_, _, import)| import.and_then(use_of) == Some(u));
                brought.map(|(n, _, _)| format!("{}::{n}", name.path)).collect()
            } else {
                vec![name.path]
            };
            stack.extend(paths.iter().flat_map(|p| next(db, u, module, p, None)).filter(|(other, _)| found.insert(*other)));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use ra_ap_syntax::Edition;

    #[test]
    fn names_what_a_use_brings_in() {
        let of = |text: &str| -> Vec<String> {
            let file = ast::SourceFile::parse(text, Edition::CURRENT).tree();
            let node = file.syntax().descendants().find_map(ast::Use::cast).expect("a use");
            names(&node).iter().map(|n| format!("{}={}{}", n.name, n.path, if n.glob { "::*" } else { "" })).collect()
        };
        assert_eq!(of("use a::b;"), ["b=a::b"]);
        assert_eq!(of("use ::a::b as _;"), ["_=::a::b"]);
        assert_eq!(of("use a::{self, b as c, d::{e, self as f, g::*}};"), ["a=a", "c=a::b", "e=a::d::e", "f=a::d", "g=a::d::g::*"]);
        assert_eq!(of("use {a, crate::b::c};"), ["a=a", "c=crate::b::c"]);
    }
}
