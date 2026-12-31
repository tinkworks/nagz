//! Which items the docs have, and where: rustdoc's `RustdocVisitor`, which puts an item in the place of a `use`, then its
//! `strip_hidden` and what `strip_private` keeps. The rules and their order are theirs, so that a shape nobody thought of
//! comes out as rustdoc has it.

use super::items::{Item, hidden_attr, hidden_def, macro_export, public, uses, visible};
use super::uses::{Import, doc_says, imports, says};
use ra_ap_hir::{self as hir, HasAttrs, HasVisibility};
use ra_ap_hir_def::src::HasSource as _;
use ra_ap_hir_def::{AttrDefId, ExternBlockId, Lookup, UseId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::AstNode as _;
use ra_ap_syntax::ast::{self, HasVisibility as _};
use std::collections::{HashMap, HashSet};

/// One place of an item in the docs.
#[derive(Clone)]
pub(super) struct Place {
    /// Its name there, when that is another.
    pub(super) renamed: Option<String>,
    /// The `use`s it is in the place of, whose docs come before its own.
    pub(super) imports: Vec<Import>,
}

/// The items of a crate's modules in the docs.
pub(super) struct Tree {
    places: HashMap<Item, Vec<Place>>,
    /// Those with a page: not in anything hidden or private.
    pages: HashSet<hir::ModuleDef>,
}

impl Tree {
    /// `private`: `--document-private-items`. `exported`: whether `strip_private` leaves an item.
    pub(super) fn of(db: &RootDatabase, krate: hir::Crate, private: bool, exported: impl Fn(hir::ModuleDef) -> bool) -> Tree {
        let root = krate.root_module(db);
        let inside = HashSet::from([root.into()]);
        let mut visitor = Visitor { db, private, inlining: false, public_path: true, inside, modules: Vec::new() };
        visitor.enter(root, None, None);
        let mut top = visitor.modules.pop().unwrap_or_else(|| Module::new(root, Place { renamed: None, imports: Vec::new() }));
        // `#[macro_export]` puts a macro in the root, wherever it is written.
        let written = krate.modules(db).into_iter().flat_map(|m| m.legacy_macros(db)).filter(|m| macro_export(db, *m));
        written.for_each(|m| top.add(db, Item::Def(m.into()), None, None));
        let mut tree = Tree { places: HashMap::new(), pages: HashSet::new() };
        tree.strip(db, top, &Around { hidden: false, shown: true, reexport: None }, private, &exported);
        tree
    }

    pub(super) fn places(&self, item: Item) -> &[Place] {
        self.places.get(&item).map_or(&[], Vec::as_slice)
    }

    pub(super) fn has_page(&self, def: hir::ModuleDef) -> bool {
        self.pages.contains(&def)
    }

    /// `strip_hidden`, and `strip_private` where `exported` says no: what is in `module`, inside `around`.
    fn strip(&mut self, db: &RootDatabase, module: Module, around: &Around, private: bool, exported: &impl Fn(hir::ModuleDef) -> bool) {
        let Module { of, place, modules, items } = module;
        let hidden = hidden_at(db, of.into(), &place)
            || around.hidden
            || (place.imports.is_empty() && in_hidden(db, of.parent(db), around.reexport));
        let shown = around.shown && !hidden && exported(of.into());
        if shown {
            self.pages.insert(of.into());
        }
        let inside = Around { hidden, shown, reexport: if place.imports.is_empty() { around.reexport } else { Some(of) } };
        self.places.entry(Item::Module(of)).or_default().push(place);
        // Of two modules with one name, the first one that isn't hidden.
        let mut names = HashSet::new();
        for m in modules {
            let name = m.place.renamed.clone().or_else(|| m.of.name(db).map(|n| n.as_str().to_owned()));
            if !names.insert(name.clone()) {
                continue;
            }
            if hidden_at(db, m.of.into(), &m.place) {
                names.remove(&name);
            }
            self.strip(db, m, &inside, private, exported);
        }
        for (item, place) in items {
            match item {
                Item::Def(def) => {
                    if hidden_at(db, def, &place) {
                        continue;
                    }
                    let own = place.imports.is_empty();
                    let emptied = !matches!(def, hir::ModuleDef::Macro(m) if macro_export(db, m))
                        && (inside.hidden || (own && in_hidden(db, def.module(db), inside.reexport)));
                    // `strip_private` leaves what `strip_hidden` emptied before.
                    if !emptied && !exported(def) {
                        continue;
                    }
                    if inside.shown && !emptied {
                        self.pages.insert(def);
                    }
                }
                // The same with a private one, but `--document-private-items` leaves a `use`, not an `extern crate`.
                _ if !visible(db, item)
                    && (is_hidden(db, item)
                        || !((private && matches!(item, Item::Use(..))) || inside.hidden || in_hidden(db, Some(of), inside.reexport))) =>
                {
                    continue;
                }
                _ => {}
            }
            self.places.entry(item).or_default().push(place);
        }
    }
}

/// What is around an item in the docs.
struct Around {
    /// A hidden module.
    hidden: bool,
    /// Only modules with pages.
    shown: bool,
    /// The innermost module that is in the place of a `use`.
    reexport: Option<hir::Module>,
}

/// Whether `module` or one around it is hidden, up to `until`: `inherits_doc_hidden`.
fn in_hidden(db: &RootDatabase, module: Option<hir::Module>, until: Option<hir::Module>) -> bool {
    let mut around = std::iter::successors(module, |m| m.parent(db)).take_while(|m| Some(*m) != until);
    around.any(|m| m.attrs(db).is_doc_hidden())
}

/// The `#[doc(hidden)]` of a `use` or an `extern crate`.
fn is_hidden(db: &RootDatabase, item: Item) -> bool {
    match item {
        Item::Use(u, _) => hidden_attr(db, AttrDefId::UseId(u)),
        Item::ExternCrate(e, _) => hidden_attr(db, AttrDefId::ExternCrateId(e)),
        _ => false,
    }
}

/// Whether `def` is hidden at `place`. `#[doc(inline)]` on the `use`, and a glob, show what is hidden where it is written.
fn hidden_at(db: &RootDatabase, def: hir::ModuleDef, place: &Place) -> bool {
    let own = hidden_def(db, def);
    // rustdoc does so for any alias that a `use` shows.
    let alias = matches!(def, hir::ModuleDef::TypeAlias(_)) && super::items::extern_block(db, def).is_none();
    let shows = |i: &Import| alias || says(db, i.of, i.module, "inline") || (i.named.glob && !own) || i.macro_asked(db, def);
    let by_use = |i: &Import| hidden_attr(db, AttrDefId::UseId(i.of)) && !i.chain(db, def).is_empty();
    super::items::extern_block(db, def).is_some_and(|b: ExternBlockId| hidden_attr(db, AttrDefId::ExternBlockId(b)))
        || (own && !place.imports.iter().any(shows))
        || place.imports.iter().any(by_use)
}

/// A module before anything is taken out: rustdoc's `visit_ast::Module`.
struct Module {
    of: hir::Module,
    place: Place,
    modules: Vec<Module>,
    items: Vec<(Item, Place)>,
}

impl Module {
    fn new(of: hir::Module, place: Place) -> Module {
        Module { of, place, modules: Vec::new(), items: Vec::new() }
    }

    /// An item under the same name by two `use`s is one.
    fn add(&mut self, db: &RootDatabase, item: Item, renamed: Option<String>, import: Option<Import>) {
        let renamed = renamed.filter(|n| *n != item.name(db));
        if let Some((_, place)) = self.items.iter_mut().find(|(i, p)| *i == item && p.renamed == renamed) {
            place.imports.extend(import);
        } else {
            self.items.push((item, Place { renamed, imports: import.into_iter().collect() }));
        }
    }
}

struct Visitor<'db> {
    db: &'db RootDatabase,
    /// `--document-private-items`, with which what isn't public is taken as well, but a `use` that the crate's root doesn't see.
    private: bool,
    /// In the place of a `use`, where only what is public is taken.
    inlining: bool,
    /// The module and all around it are public.
    public_path: bool,
    /// What is being put in the place of a `use`: not again inside itself.
    inside: HashSet<hir::ModuleDef>,
    modules: Vec<Module>,
}

/// What became of one name of a `use`.
enum Inlined {
    Yes,
    /// By `clean`: an item of another crate, beside a line for the `use`.
    Foreign,
    No,
}

impl Visitor<'_> {
    /// `visit_mod_contents`.
    fn enter(&mut self, module: hir::Module, renamed: Option<String>, import: Option<Import>) {
        let db = self.db;
        self.modules.push(Module::new(module, Place { renamed, imports: import.into_iter().collect() }));
        let before = self.public_path;
        self.public_path &= module.parent(db).is_none() || module.visibility(db) == hir::Visibility::Public;
        self.contents(module, None);
        self.public_path = before;
        if self.modules.len() > 1
            && let Some(done) = self.modules.pop()
        {
            self.here(|m| m.modules.push(done));
        }
    }

    fn here(&mut self, act: impl FnOnce(&mut Module)) {
        if let Some(module) = self.modules.last_mut() {
            act(module);
        }
    }

    fn contents(&mut self, module: hir::Module, import: Option<&Import>) {
        let db = self.db;
        for def in module.declarations(db) {
            // An `extern` block passes no `use` on to its items.
            let import = import.filter(|_| super::items::extern_block(db, def).is_none());
            self.item(def, None, import.cloned());
        }
        for m in module.legacy_macros(db).into_iter().filter(|m| m.module(db) == module) {
            self.item(m.into(), None, import.cloned());
        }
        let id = hir::ModuleId::from(module);
        for e in id.def_map(db)[id].scope.extern_crate_decls() {
            let node = e.lookup(db).source(db).value;
            let is_public = public(&node);
            // In whose place the other crate is.
            let inlined = is_public && doc_says(&node, db, module, "inline");
            if !inlined && (is_public || !self.inlining) {
                self.here(|m| m.add(db, Item::ExternCrate(e, module), None, None));
            }
        }
        let mut seen = HashSet::new();
        let all: Vec<UseId> = uses(db, module).into_iter().filter(|u| seen.insert(*u)).collect();
        // Globs last: an item by its name comes before one by a glob.
        for globs in [false, true] {
            for u in &all {
                self.use_(*u, module, import, globs);
            }
        }
    }

    /// `visit_item_inner`, and `visit_foreign_item_inner`.
    fn item(&mut self, def: hir::ModuleDef, renamed: Option<String>, import: Option<Import>) {
        let db = self.db;
        if self.inlining && !self.private && def.visibility(db) != hir::Visibility::Public {
            return;
        }
        match def {
            hir::ModuleDef::Module(m) => self.enter(m, renamed, import),
            hir::ModuleDef::Const(c) if c.name(db).is_none() => {}
            // It is in the root.
            hir::ModuleDef::Macro(m) if macro_export(db, m) && !self.inlining => {}
            _ => self.here(|m| m.add(db, Item::Def(def), renamed, import)),
        }
    }

    /// `visit_use_inner`: its globs or its other names.
    fn use_(&mut self, of: UseId, module: hir::Module, import: Option<&Import>, globs: bool) {
        let db = self.db;
        let node = of.lookup(db).source(db).value;
        let is_public = public(&node) || (self.private && seen_by_the_root(&node, db, module));
        if self.inlining && !is_public {
            return;
        }
        // Whether the `use` itself stays, with a line for each of its names.
        let mut stays = false;
        let (mut all, mut foreign) = (Vec::new(), Vec::new());
        for leaf in imports(db, of, module) {
            let targets = leaf.targets(db);
            // What rust-analyzer can't resolve is a gap; the docs are read.
            stays |= targets.is_empty();
            for target in targets.iter().copied() {
                if !is_public || !(self.public_path || self.private) {
                    stays = true;
                } else if leaf.named.glob == globs {
                    match self.inline(&leaf, target, import) {
                        Inlined::Yes => {}
                        Inlined::Foreign => foreign.push((leaf.clone(), Some(target))),
                        Inlined::No => stays = true,
                    }
                }
            }
            all.extend(targets.iter().map(|t| (leaf.clone(), Some(*t))));
            all.extend(targets.is_empty().then_some((leaf, None)));
        }
        if if stays { all } else { foreign }.iter().any(|(leaf, target)| target.is_none_or(|t| has_line(db, leaf, t))) {
            self.here(|m| m.add(db, Item::Use(of, module), None, None));
        }
    }

    /// `maybe_inline_local`.
    fn inline(&mut self, leaf: &Import, target: hir::ModuleDef, outer: Option<&Import>) -> Inlined {
        let db = self.db;
        let glob = leaf.named.glob;
        if leaf.named.name == "_" || says(db, leaf.of, leaf.module, "no_inline") {
            return Inlined::No;
        }
        let hidden = hidden_def(db, target);
        let Some(krate) = krate_of(db, target) else { return Inlined::No };
        if krate != leaf.module.krate(db) {
            return if hidden || glob { Inlined::No } else { Inlined::Foreign };
        }
        let bang = matches!(target, hir::ModuleDef::Macro(m) if !m.is_proc_macro());
        let asked = if bang { leaf.macro_asked(db, target) } else { says(db, leaf.of, leaf.module, "inline") };
        let is_module = matches!(target, hir::ModuleDef::Module(_));
        // A glob takes what isn't public in its place with `--document-private-items` too.
        let has_own = || ((self.private && !glob) || directly_public(db, target)) && !in_hidden(db, around(db, target), None);
        if !asked && (has_own() || (hidden && !is_module) || shown_before(db, leaf, target)) {
            return Inlined::No;
        }
        if !self.inside.insert(target) && !bang {
            return Inlined::No;
        }
        let import = outer.unwrap_or(leaf);
        let before = std::mem::replace(&mut self.inlining, true);
        let inlined = match target {
            hir::ModuleDef::EnumVariant(_) | hir::ModuleDef::BuiltinType(_) => Inlined::No,
            hir::ModuleDef::Module(m) if glob => {
                self.contents(m, Some(import));
                Inlined::Yes
            }
            _ if glob => Inlined::No,
            _ => {
                self.item(target, Some(leaf.named.name.clone()), Some(import.clone()));
                Inlined::Yes
            }
        };
        self.inlining = before;
        self.inside.remove(&target);
        inlined
    }
}

/// Whether the root of the crate sees the `use` `node`, which is written in `module`: `is_accessible_from(CRATE_DEF_ID)`.
fn seen_by_the_root(node: &ast::Use, db: &RootDatabase, module: hir::Module) -> bool {
    let is_root = |m: hir::Module| m.parent(db).is_none();
    let Some(visibility) = node.visibility() else { return is_root(module) };
    match visibility.kind() {
        ast::VisibilityKind::Pub | ast::VisibilityKind::PubCrate => true,
        ast::VisibilityKind::PubSelf => is_root(module),
        ast::VisibilityKind::PubSuper => module.parent(db).is_none_or(is_root),
        ast::VisibilityKind::In(path) => path.syntax().text() == "crate",
    }
}

/// Whether a `use` that stays has a line for `target`: not when that, or a `use` on the way, is hidden, nor when the items
/// of another crate's module are in its place.
fn has_line(db: &RootDatabase, leaf: &Import, target: hir::ModuleDef) -> bool {
    !foreign_glob(db, leaf, target)
        && !hidden_def(db, target)
        && !leaf.chain(db, target).iter().any(|(u, _)| hidden_attr(db, AttrDefId::UseId(*u)))
}

/// Whether `leaf` is a glob of another crate's module, which has its items in its place and no docs.
pub(super) fn foreign_glob(db: &RootDatabase, leaf: &Import, target: hir::ModuleDef) -> bool {
    leaf.named.glob
        && matches!(target, hir::ModuleDef::Module(m) if m.krate(db) != leaf.module.krate(db))
        && visible(db, Item::Use(leaf.of, leaf.module))
        && !says(db, leaf.of, leaf.module, "no_inline")
}

fn krate_of(db: &RootDatabase, def: hir::ModuleDef) -> Option<hir::Crate> {
    if let hir::ModuleDef::Module(m) = def { Some(m.krate(db)) } else { def.module(db).map(|m| m.krate(db)) }
}

/// The module `def` is written in.
fn around(db: &RootDatabase, def: hir::ModuleDef) -> Option<hir::Module> {
    if let hir::ModuleDef::Module(m) = def { m.parent(db) } else { def.module(db) }
}

/// Whether `def` and all the modules around it are public. For rustc `#[macro_export]` is a `use` in the root of a macro
/// that isn't.
fn directly_public(db: &RootDatabase, def: hir::ModuleDef) -> bool {
    !matches!(def, hir::ModuleDef::Macro(m) if macro_export(db, m)) && super::items::is_public(db, def) && public_path(db, around(db, def))
}

fn public_path(db: &RootDatabase, module: Option<hir::Module>) -> bool {
    let mut all = std::iter::successors(module, |m| m.parent(db)).filter(|m| m.parent(db).is_some());
    all.all(|m| m.visibility(db) == hir::Visibility::Public)
}

/// Whether the next `use` on the way to `target`, or `target` itself, has a page: `reexport_public_and_not_hidden`.
fn shown_before(db: &RootDatabase, leaf: &Import, target: hir::ModuleDef) -> bool {
    match leaf.chain(db, target).get(1) {
        Some((u, module)) => visible(db, Item::Use(*u, *module)) && public_path(db, Some(*module)) && !in_hidden(db, Some(*module), None),
        None => directly_public(db, target) && !hidden_def(db, target) && !in_hidden(db, around(db, target), None),
    }
}
