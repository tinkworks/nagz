//! What a `use` is in the docs (rustdoc's `visit_ast`): a line of its own, or the items it names with the docs of the `use`
//! before their own, where those items have no page otherwise.

use super::docs::metas;
use super::items::{Item, hidden_attr, hidden_def, is_public, public, use_of};
use super::resolve::module_at;
use ra_ap_hir::{self as hir, HasAttrs, HasVisibility};
use ra_ap_hir_def::item_scope::ImportOrExternCrate;
use ra_ap_hir_def::src::HasSource as _;
use ra_ap_hir_def::{AttrDefId, Lookup, ModuleDefId, UseId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, ast};
use std::collections::HashSet;

/// One thing a `use` is in the docs.
pub(super) enum Leaf {
    /// A line of its own, which has no name.
    Line,
    Inlined(Inlined),
    /// Nothing, not even its docs: the items of another crate's module, by a glob.
    Foreign,
}

/// An item in the place of a `use`.
pub(super) struct Inlined {
    pub(super) name: String,
    pub(super) item: Item,
    /// The `use`s it came through after this one.
    pub(super) through: Vec<Item>,
    /// rustdoc has the docs of the `use` twice.
    pub(super) twice: bool,
}

/// What the `use` in `module` is in the docs: nothing when all it names is `#[doc(hidden)]`.
pub(super) fn leaves(db: &RootDatabase, u: UseId, module: hir::Module) -> Vec<Leaf> {
    let node = u.lookup(db).source(db).value;
    let cfg = module.krate(db).cfg(db);
    let metas = ast::attrs_including_inner(&node).flat_map(|a| metas(&a, cfg));
    let texts: Vec<String> = metas.map(|m| m.syntax().text().to_string().replace(char::is_whitespace, "")).collect();
    // `#[doc(inline)]`, not `#[doc = "inline"]`.
    let asks = |m: &String, word: &str| {
        let list = m.strip_prefix("doc(").and_then(|m| m.strip_suffix(')'));
        list.is_some_and(|l| l.split(',').any(|w| w == word))
    };
    let says = |word: &str| texts.iter().any(|m| asks(m, word));
    let never = says("no_inline") || hidden_attr(db, AttrDefId::UseId(u));
    let asked = !never && says("inline");
    let nested = node.use_tree().is_some_and(|t| t.use_tree_list().is_some());
    // In a private module nothing is put in a `use`'s place.
    let reached = std::iter::successors(Some(module), |m| m.parent(db)).all(|m| m.parent(db).is_none() || is_public(db, m.into()));
    let mut out = Vec::new();
    for name in names(&node) {
        let def = if name.glob { module_at(db, module, &name.path).map(Into::into) } else { entry(db, module, &name.name).map(|(d, _)| d) };
        let Some(def) = def else {
            out.push(Leaf::Line);
            continue;
        };
        let local = krate_of(db, def) == Some(module.krate(db));
        if name.glob && !local && !never && matches!(def, hir::ModuleDef::Module(_)) {
            out.push(Leaf::Foreign);
            continue;
        }
        let inline = |name: String, def: hir::ModuleDef| {
            let item = if let hir::ModuleDef::Module(m) = def { Item::Module(m) } else { Item::Def(def) };
            let twice = nested && !matches!(item, Item::Module(_));
            let through = through(db, u, module, &name);
            Leaf::Inlined(Inlined { name, item, through, twice })
        };
        if local && reached && !never && (asked || needs_a_page(db, u, module, &name, def)) {
            if name.glob {
                let brought = all(db, module).filter(|(_, _, import)| import.and_then(use_of) == Some(u));
                out.extend(brought.filter(|(_, d, _)| !hidden_def(db, *d)).map(|(name, d, _)| inline(name, d)));
            } else {
                out.push(inline(name.name.clone(), def));
            }
        } else if !hidden_def(db, def) {
            out.push(Leaf::Line);
        }
    }
    out
}

/// One thing a `use` names.
struct Named {
    /// Its name in the module with the `use`.
    name: String,
    /// Its path there; a glob's module.
    path: String,
    glob: bool,
}

fn names(node: &ast::Use) -> Vec<Named> {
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

/// What a module has under a name, and the import that is from.
type Entry = (hir::ModuleDef, Option<ImportOrExternCrate>);

fn first(item: ra_ap_hir_def::per_ns::PerNs) -> Option<Entry> {
    let types = item.types.map(|i| (hir::ModuleDef::from(i.def), i.import));
    let values = item.values.map(|i| (hir::ModuleDef::from(i.def), i.import.map(Into::into)));
    types.or(values).or_else(|| item.macros.map(|i| (ModuleDefId::MacroId(i.def).into(), i.import)))
}

fn entry(db: &RootDatabase, module: hir::Module, name: &str) -> Option<Entry> {
    let id = hir::ModuleId::from(module);
    first(id.def_map(db)[id].scope.get(&hir::Name::new_root(name)))
}

fn all(db: &RootDatabase, module: hir::Module) -> impl Iterator<Item = (String, hir::ModuleDef, Option<ImportOrExternCrate>)> {
    let id = hir::ModuleId::from(module);
    let entries = id.def_map(db)[id].scope.entries();
    entries.filter_map(|(name, item)| first(item).map(|(d, i)| (name.as_str().to_owned(), d, i)))
}

fn krate_of(db: &RootDatabase, def: hir::ModuleDef) -> Option<hir::Crate> {
    if let hir::ModuleDef::Module(m) = def { Some(m.krate(db)) } else { def.module(db).map(|m| m.krate(db)) }
}

/// Whether `module` and all around it are public and not hidden, so that what is public in it has a page there.
fn open(db: &RootDatabase, module: Option<hir::Module>) -> bool {
    let mut around = std::iter::successors(module, |m| m.parent(db)).filter(|m| m.parent(db).is_some());
    around.all(|m| m.visibility(db) == hir::Visibility::Public && !m.attrs(db).is_doc_hidden())
}

/// Whether `def`, which `u` names, has no page where it is written, nor where the next `use` of it is.
fn needs_a_page(db: &RootDatabase, u: UseId, module: hir::Module, name: &Named, def: hir::ModuleDef) -> bool {
    let is_module = matches!(def, hir::ModuleDef::Module(_));
    let within = if let hir::ModuleDef::Module(m) = def { m.parent(db) } else { def.module(db) };
    if name.name == "_" || (hidden_def(db, def) && !is_module) || (is_public(db, def) && open(db, within)) {
        return false;
    }
    !next(db, u, module, &name.path).is_some_and(|(other, m)| {
        let node = other.lookup(db).source(db).value;
        public(&node) && !hidden_attr(db, AttrDefId::UseId(other)) && open(db, Some(m))
    })
}

/// The `use` that `path`, in the `use` `u` of `module`, leads to, and the module that has it.
fn next(db: &RootDatabase, u: UseId, module: hir::Module, path: &str) -> Option<(UseId, hir::Module)> {
    let (above, last) = path.rsplit_once("::").unwrap_or(("", path));
    let from = module_at(db, module, above).filter(|m| m.krate(db) == module.krate(db))?;
    let other = use_of(entry(db, from, last)?.1?)?;
    (other != u).then_some((other, from))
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
            stack.extend(paths.iter().filter_map(|p| next(db, u, module, p)).filter(|(other, _)| found.insert(*other)));
        }
    }
    found
}

/// The `use`s after `u` that `name` came through.
fn through(db: &RootDatabase, u: UseId, module: hir::Module, name: &str) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let (mut u, mut module, mut name) = (u, module, name.to_owned());
    loop {
        let all = names(&u.lookup(db).source(db).value);
        let direct = all.iter().find(|n| !n.glob && n.name == name).map(|n| n.path.clone());
        let Some(path) = direct.or_else(|| all.iter().find(|n| n.glob).map(|n| format!("{}::{name}", n.path))) else { return out };
        let Some((other, from)) = next(db, u, module, &path) else { return out };
        let item = Item::Use(other, from);
        if out.contains(&item) {
            return out;
        }
        // The docs of a hidden `use` stay where they are.
        if !hidden_attr(db, AttrDefId::UseId(other)) {
            out.push(item);
        }
        path.rsplit("::").next().unwrap_or("").clone_into(&mut name);
        (u, module) = (other, from);
    }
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
