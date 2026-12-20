//! The items rustdoc reads the docs of, where they are written, and which of them are exported.

use super::bodies::InBodies;
use super::uses::with_those_behind;
use ra_ap_hir::{self as hir, AsAssocItem, HasAttrs, HasSource, HasVisibility};
use ra_ap_hir_def::attrs::AttrFlags;
use ra_ap_hir_def::item_scope::ImportOrExternCrate;
use ra_ap_hir_def::src::HasSource as _;
use ra_ap_hir_def::{AttrDefId, ExternBlockId, ExternCrateId, FunctionId, Intern, ItemContainerId, ItemLoc, Lookup, ModuleDefId};
use ra_ap_hir_def::{StaticId, TypeAliasId, UseId};
use ra_ap_ide_db::RootDatabase;
use ra_ap_syntax::{AstNode, SyntaxNode, ast};
use std::collections::HashSet;

/// An item with docs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Item {
    Module(hir::Module),
    /// Any other item, a trait's and an impl's included.
    Def(hir::ModuleDef),
    Field(hir::Field),
    Impl(hir::Impl),
    /// A `use`, in the module that has it.
    Use(UseId, hir::Module),
    ExternCrate(ExternCrateId, hir::Module),
}

macro_rules! each_def {
    ($def:expr, $x:ident => $body:expr, $builtin:expr) => {
        match $def {
            hir::ModuleDef::Module($x) => $body,
            hir::ModuleDef::Function($x) => $body,
            hir::ModuleDef::Adt($x) => $body,
            hir::ModuleDef::EnumVariant($x) => $body,
            hir::ModuleDef::Const($x) => $body,
            hir::ModuleDef::Static($x) => $body,
            hir::ModuleDef::Trait($x) => $body,
            hir::ModuleDef::TypeAlias($x) => $body,
            hir::ModuleDef::Macro($x) => $body,
            hir::ModuleDef::BuiltinType(_) => $builtin,
        }
    };
}

fn assoc_def(item: hir::AssocItem) -> hir::ModuleDef {
    match item {
        hir::AssocItem::Function(f) => f.into(),
        hir::AssocItem::Const(c) => c.into(),
        hir::AssocItem::TypeAlias(t) => t.into(),
    }
}

/// The trait or impl item `def` is, if it is one.
pub(super) fn as_assoc(db: &RootDatabase, def: hir::ModuleDef) -> Option<hir::AssocItem> {
    match def {
        hir::ModuleDef::Function(f) => f.as_assoc_item(db),
        hir::ModuleDef::Const(c) => c.as_assoc_item(db),
        hir::ModuleDef::TypeAlias(t) => t.as_assoc_item(db),
        _ => None,
    }
}

pub(super) fn hidden_def(db: &RootDatabase, def: hir::ModuleDef) -> bool {
    each_def!(def, x => x.attrs(db).is_doc_hidden(), false)
}

pub(super) fn hidden_attr(db: &RootDatabase, owner: AttrDefId) -> bool {
    AttrFlags::query(db, owner).contains(AttrFlags::IS_DOC_HIDDEN)
}

/// The `extern` block `def` is written in.
pub(super) fn extern_block(db: &RootDatabase, def: hir::ModuleDef) -> Option<ExternBlockId> {
    let container = match def {
        hir::ModuleDef::Function(f) => FunctionId::try_from(f).ok()?.lookup(db).container,
        hir::ModuleDef::Static(s) => StaticId::from(s).lookup(db).container,
        hir::ModuleDef::TypeAlias(t) => TypeAliasId::from(t).lookup(db).container,
        _ => return None,
    };
    if let ItemContainerId::ExternBlockId(block) = container { Some(block) } else { None }
}

/// The node of an `extern` block.
pub(super) fn block_node(db: &RootDatabase, block: ExternBlockId) -> hir::InFile<SyntaxNode> {
    block.lookup(db).source(db).map(|n| n.syntax().clone())
}

/// Whether `module` is the inside of a body, or a module in one.
pub(super) fn in_body(module: hir::Module, db: &RootDatabase) -> bool {
    hir::ModuleId::from(module).block(db).is_some()
}

/// Whether a `use` or an `extern crate` is `pub`.
pub(super) fn public(node: &impl ast::HasVisibility) -> bool {
    node.visibility().is_some_and(|v| v.syntax().text() == "pub")
}

impl Item {
    /// The nodes with the item's attributes, outermost first: two for a `mod x;` and its file, and for an item in an
    /// `extern` block, which rustdoc gives the attributes of the block too.
    pub(super) fn nodes(self, db: &RootDatabase) -> Vec<hir::InFile<SyntaxNode>> {
        let one = match self {
            Item::Module(m) => {
                let file = m.definition_source(db);
                let inner = match file.value {
                    hir::ModuleSource::SourceFile(f) => Some(hir::InFile::new(file.file_id, f.syntax().clone())),
                    _ => None,
                };
                let outer = m.declaration_source(db).map(|d| d.map(|n| n.syntax().clone()));
                return outer.into_iter().chain(inner).collect();
            }
            Item::Def(d) => {
                let own: Option<hir::InFile<SyntaxNode>> = each_def!(d, x => source(db, x), None);
                let block = extern_block(db, d).map(|b| block_node(db, b));
                return own.map_or_default(|own| block.into_iter().chain([own]).collect());
            }
            Item::Field(f) => source(db, f),
            Item::Impl(i) => source(db, i),
            Item::Use(u, _) => Some(u.lookup(db).source(db).map(|n| n.syntax().clone())),
            Item::ExternCrate(e, _) => Some(e.lookup(db).source(db).map(|n| n.syntax().clone())),
        };
        one.into_iter().collect()
    }

    /// The module the item is in: itself for a module.
    pub(super) fn module(self, db: &RootDatabase) -> Option<hir::Module> {
        match self {
            Item::Module(m) | Item::Use(_, m) | Item::ExternCrate(_, m) => Some(m),
            Item::Def(d) => d.module(db),
            Item::Field(f) => Some(f.parent_def(db).module(db)),
            Item::Impl(i) => Some(i.module(db)),
        }
    }

    /// What rustdoc calls the item in a message.
    pub(super) fn name(self, db: &RootDatabase) -> String {
        let name = match self {
            Item::Module(m) if m.parent(db).is_none() => {
                let krate = m.krate(db).display_name(db);
                return krate.map_or_else(String::new, |n| n.crate_name().as_str().to_owned());
            }
            Item::Module(m) => m.name(db),
            Item::Def(d) => d.name(db),
            Item::Field(f) => Some(f.name(db)),
            Item::Impl(_) | Item::Use(..) => None,
            Item::ExternCrate(e, _) => {
                let source = e.lookup(db).source(db).value;
                let name = source.rename().and_then(|r| ast::HasName::name(&r)).map(|n| n.text().to_owned());
                let name = name.or_else(|| source.name_ref().map(|n| n.text().to_owned()));
                name.map(|n| hir::Name::new_root(&n))
            }
        };
        name.map_or_else(|| UNNAMED.to_owned(), |n| n.as_str().to_owned())
    }
}

/// rustdoc's word for an item without a name.
pub(super) const UNNAMED: &str = "<unknown>";

/// Whether `def` says it is public; not whether its module is.
pub(super) fn is_public(db: &RootDatabase, def: hir::ModuleDef) -> bool {
    each_def!(def, x => x.visibility(db) == hir::Visibility::Public, true)
}

/// A source node of any kind: `hir::Module` has none by this trait, and its own case above.
trait Source {
    fn node(self, db: &RootDatabase) -> Option<hir::InFile<SyntaxNode>>;
}

macro_rules! sources {
    ($($ty:ty),*) => {$(
        impl Source for $ty {
            fn node(self, db: &RootDatabase) -> Option<hir::InFile<SyntaxNode>> {
                Some(HasSource::source(self, db)?.map(|n| n.syntax().clone()))
            }
        }
    )*};
}

sources!(hir::Function, hir::Adt, hir::EnumVariant, hir::Const, hir::Static, hir::Trait, hir::TypeAlias, hir::Macro, hir::Field, hir::Impl);

impl Source for hir::Module {
    fn node(self, db: &RootDatabase) -> Option<hir::InFile<SyntaxNode>> {
        self.declaration_source(db).map(|d| d.map(|n| n.syntax().clone()))
    }
}

fn source(db: &RootDatabase, x: impl Source) -> Option<hir::InFile<SyntaxNode>> {
    x.node(db)
}

/// One crate as rustdoc sees it.
pub(super) struct Seen {
    krate: hir::Crate,
    /// Reachable from outside by public paths, re-exports included: rustc's `is_exported`.
    exported: HashSet<hir::ModuleDef>,
    /// Reachable so without passing anything `#[doc(hidden)]`.
    shown: HashSet<hir::ModuleDef>,
    /// The `use`s that bring an exported name in. One that brings in nothing new isn't exported.
    used: HashSet<UseId>,
    /// `--document-private-items`.
    private_items: bool,
}

impl Seen {
    /// `None` when the crate has no dependency, not even `core`: the standard library isn't loaded.
    pub(super) fn of(db: &RootDatabase, krate: hir::Crate, bin: bool, private_items: bool) -> Option<Seen> {
        // Seen from any other crate, only what is public is visible.
        let outside = krate.dependencies(db).first()?.krate.root_module(db);
        // Nothing of a binary is, whatever it says.
        let exported = if bin { HashSet::new() } else { reachable(db, krate, outside, false) };
        let shown = reachable(db, krate, outside, true);
        let mut used = Vec::new();
        for module in krate.modules(db).into_iter().filter(|m| exported.contains(&(*m).into())) {
            let visible = names(db, module).filter(|(_, vis, _)| vis.is_visible_from(db, outside.into()));
            used.extend(visible.filter_map(|(_, _, import)| Some((use_of(import?)?, module))));
        }
        let used = with_those_behind(db, used);
        Some(Seen { krate, exported, shown, used, private_items: private_items || bin })
    }

    pub(super) fn krate(&self) -> hir::Crate {
        self.krate
    }

    /// Whether rustdoc documents private items.
    pub(super) fn private_items(&self) -> bool {
        self.private_items
    }

    /// Every item that can have docs, those rustdoc doesn't check too.
    pub(super) fn items(&self, db: &RootDatabase, bodies: &InBodies) -> Vec<Item> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for module in self.krate.modules(db) {
            let mut add = |item: Item| {
                if seen.insert(item) {
                    out.push(item);
                }
            };
            add(Item::Module(module));
            for u in uses(db, module) {
                add(Item::Use(u, module));
            }
            let id = hir::ModuleId::from(module);
            for e in id.def_map(db)[id].scope.extern_crate_decls() {
                add(Item::ExternCrate(e, module));
            }
            let macros = module.legacy_macros(db).into_iter().map(hir::ModuleDef::from);
            for def in module.declarations(db).into_iter().chain(macros) {
                // A module is added as itself, and `const _` has no page.
                if matches!(def, hir::ModuleDef::Module(_)) || matches!(def, hir::ModuleDef::Const(c) if c.name(db).is_none()) {
                    continue;
                }
                add(Item::Def(def));
                match def {
                    hir::ModuleDef::Adt(hir::Adt::Enum(e)) => {
                        for v in e.variants(db) {
                            add(Item::Def(v.into()));
                            v.fields(db).into_iter().for_each(|f| add(Item::Field(f)));
                        }
                    }
                    hir::ModuleDef::Adt(hir::Adt::Struct(s)) => s.fields(db).into_iter().for_each(|f| add(Item::Field(f))),
                    hir::ModuleDef::Adt(hir::Adt::Union(u)) => u.fields(db).into_iter().for_each(|f| add(Item::Field(f))),
                    hir::ModuleDef::Trait(t) => t.items(db).into_iter().for_each(|i| add(Item::Def(assoc_def(i)))),
                    _ => {}
                }
            }
        }
        // A built-in derive's impl is written nowhere.
        let modules = self.krate.modules(db).into_iter().flat_map(|m| m.impl_defs(db)).filter(|i| HasSource::source(*i, db).is_some());
        for (i, with_items) in modules.map(|i| (i, true)).chain(bodies.impls.iter().copied()) {
            let items = i.items(db).into_iter().filter(|_| with_items).map(|i| Item::Def(assoc_def(i)));
            out.extend([Item::Impl(i)].into_iter().chain(items).filter(|i| seen.insert(*i)));
        }
        out
    }

    /// Whether rustdoc checks `item`'s links: not what `strip_hidden` and `strip_private` removed.
    pub(super) fn checked(&self, db: &RootDatabase, item: Item) -> bool {
        (self.private_items || self.item_exported(db, item)) && !self.removed(db, item)
    }

    /// Whether rustc looks up the links of `item` for rustdoc, which is for more items than rustdoc checks:
    /// `MaybeExported::eval`.
    pub(super) fn looked_up(&self, db: &RootDatabase, item: Item) -> bool {
        let of_impl = |i: hir::Impl, public: bool| i.trait_(db).map_or(public, |t| self.local_def_exported(db, t.into()) != Some(false));
        self.private_items
            || match item {
                Item::Impl(i) => of_impl(i, true),
                Item::Use(u, _) if u.lookup(db).source(db).value.use_tree().is_some_and(|t| t.use_tree_list().is_some()) => {
                    !self.removed(db, item)
                }
                Item::Use(..) | Item::ExternCrate(..) => self.item_exported(db, item) && !self.removed(db, item),
                Item::Def(d) => match as_assoc(db, d).map(|a| (a, a.container(db))) {
                    Some((a, hir::AssocItemContainer::Impl(i))) => of_impl(i, a.visibility(db) == hir::Visibility::Public),
                    _ => self.item_exported(db, item),
                },
                _ => self.item_exported(db, item),
            }
    }

    /// Whether `#[doc(hidden)]` takes `item` out. It only empties a module, a field and a variant: their own docs stay,
    /// and so do the items in a hidden module that don't say it themselves.
    fn removed(&self, db: &RootDatabase, item: Item) -> bool {
        match item {
            Item::Module(_) => false,
            Item::Use(u, _) => !public(&u.lookup(db).source(db).value) || hidden_attr(db, AttrDefId::UseId(u)),
            Item::ExternCrate(e, _) => !public(&e.lookup(db).source(db).value) || hidden_attr(db, AttrDefId::ExternCrateId(e)),
            Item::Impl(i) => self.impl_removed(db, i),
            Item::Field(f) => match f.parent_def(db) {
                hir::Variant::Struct(s) => hidden_def(db, hir::Adt::Struct(s).into()),
                hir::Variant::Union(u) => hidden_def(db, hir::Adt::Union(u).into()),
                hir::Variant::EnumVariant(v) => hidden_def(db, hir::Adt::Enum(v.parent_enum(db)).into()),
            },
            Item::Def(hir::ModuleDef::EnumVariant(v)) => hidden_def(db, hir::Adt::Enum(v.parent_enum(db)).into()),
            Item::Def(d) => {
                hidden_def(db, d)
                    || extern_block(db, d).is_some_and(|b| hidden_attr(db, AttrDefId::ExternBlockId(b)))
                    || as_assoc(db, d).is_some_and(|a| match a.container(db) {
                        hir::AssocItemContainer::Trait(t) => hidden_def(db, t.into()),
                        hir::AssocItemContainer::Impl(i) => self.impl_removed(db, i),
                    })
            }
        }
    }

    /// Whether `ImplStripper` removes the impl: its type, its trait or a type in the trait's arguments has no page, or
    /// nothing in it does.
    fn impl_removed(&self, db: &RootDatabase, i: hir::Impl) -> bool {
        if i.attrs(db).is_doc_hidden() {
            return true;
        }
        let gone = |def: hir::ModuleDef| self.is_local(db, def) && !self.has_page(db, def);
        let gone_ty = |ty: &hir::Type<'_>| match (ty.as_adt(), ty.as_dyn_trait()) {
            (Some(adt), _) => gone(adt.into()),
            (None, Some(t)) => gone(t.into()),
            (None, None) => false,
        };
        if gone_ty(&i.self_ty(db).strip_references()) {
            return true;
        }
        let Some(t) = i.trait_(db) else {
            let items = i.items(db);
            let all_private = || items.iter().all(|a| a.visibility(db) != hir::Visibility::Public);
            return !self.private_items && !items.is_empty() && all_private();
        };
        let arguments = i.trait_ref(db);
        gone(t.into()) || arguments.is_some_and(|r| (1..).map_while(|n| r.get_type_argument(n)).any(|ty| gone_ty(&ty)))
    }

    fn is_local(&self, db: &RootDatabase, def: hir::ModuleDef) -> bool {
        match def {
            hir::ModuleDef::Module(m) => m.krate(db) == self.krate,
            _ => def.module(db).is_some_and(|m| m.krate(db) == self.krate),
        }
    }

    /// Whether the crate's docs have a page for `def`, an item of this crate.
    pub(super) fn has_page(&self, db: &RootDatabase, def: hir::ModuleDef) -> bool {
        if self.shown.contains(&def) {
            return true;
        }
        let in_hidden = || {
            let mut module = def.module(db);
            while let Some(m) = module {
                if m.attrs(db).is_doc_hidden() && m.parent(db).is_some() {
                    return true;
                }
                module = m.parent(db);
            }
            false
        };
        self.private_items && !hidden_def(db, def) && !in_hidden()
    }

    fn item_exported(&self, db: &RootDatabase, item: Item) -> bool {
        match item {
            Item::Module(m) | Item::ExternCrate(_, m) => self.exported.contains(&m.into()),
            Item::Use(u, _) => self.used.contains(&u),
            Item::Def(d) => self.def_exported(db, d),
            Item::Field(f) => self.field_exported(db, f),
            Item::Impl(i) => self.impl_exported(db, i),
        }
    }

    /// Whether an item of this crate is exported; `None` for another crate's. The function of a proc macro is, though
    /// rust-analyzer has only the macro in scope.
    pub(super) fn local_def_exported(&self, db: &RootDatabase, def: hir::ModuleDef) -> Option<bool> {
        let of_macro = || matches!(def, hir::ModuleDef::Function(f) if f.as_proc_macro(db).is_some());
        self.is_local(db, def).then(|| self.def_exported(db, def) || of_macro())
    }

    pub(super) fn local_field_exported(&self, db: &RootDatabase, field: hir::Field) -> Option<bool> {
        (field.parent_def(db).module(db).krate(db) == self.krate).then(|| self.field_exported(db, field))
    }

    pub(super) fn exported(&self, db: &RootDatabase, item: Item) -> bool {
        self.item_exported(db, item)
    }

    fn def_exported(&self, db: &RootDatabase, def: hir::ModuleDef) -> bool {
        if let hir::ModuleDef::EnumVariant(v) = def {
            return self.exported.contains(&hir::Adt::Enum(v.parent_enum(db)).into());
        }
        let Some(item) = as_assoc(db, def) else { return self.exported.contains(&def) };
        match item.container(db) {
            hir::AssocItemContainer::Trait(t) => self.exported.contains(&t.into()),
            hir::AssocItemContainer::Impl(i) => {
                (i.trait_(db).is_some() || item.visibility(db) == hir::Visibility::Public) && self.impl_exported(db, i)
            }
        }
    }

    /// rustc's `EffectiveVisibility::of_impl`: the least of its type's and its trait's.
    pub(super) fn impl_exported(&self, db: &RootDatabase, i: hir::Impl) -> bool {
        let out = |def: hir::ModuleDef| !self.is_local(db, def) || self.exported.contains(&def);
        let ty = i.self_ty(db);
        let ty_out = ty.as_adt().is_none_or(|a| out(a.into())) && ty.as_dyn_trait().is_none_or(|t| out(t.into()));
        ty_out && i.trait_(db).is_none_or(|t| out(t.into()))
    }

    fn field_exported(&self, db: &RootDatabase, f: hir::Field) -> bool {
        match f.parent_def(db) {
            hir::Variant::EnumVariant(v) => self.def_exported(db, v.into()),
            hir::Variant::Struct(s) => self.public_field(db, f, hir::Adt::Struct(s)),
            hir::Variant::Union(u) => self.public_field(db, f, hir::Adt::Union(u)),
        }
    }

    fn public_field(&self, db: &RootDatabase, f: hir::Field, of: hir::Adt) -> bool {
        f.visibility(db) == hir::Visibility::Public && self.exported.contains(&of.into())
    }
}

/// Whether every `#[cfg]` on `node` holds in `krate`.
pub(super) fn configured(db: &RootDatabase, krate: hir::Crate, node: &SyntaxNode) -> bool {
    let attrs = ast::AnyHasAttrs::cast(node.clone()).into_iter().flat_map(|o| ast::attrs_including_inner(&o).collect::<Vec<_>>());
    let mut metas = attrs.filter_map(|a| a.meta());
    metas.all(|m| {
        let ast::Meta::CfgMeta(m) = m else { return true };
        m.cfg_predicate().is_none_or(|p| krate.cfg(db).check(&hir::CfgExpr::parse_from_ast(p)) != Some(false))
    })
}

/// The `use` items of a module: those written in it, and those a macro wrote that brought something in.
fn uses(db: &RootDatabase, module: hir::Module) -> Vec<UseId> {
    let id = hir::ModuleId::from(module);
    let source = module.definition_source(db);
    let written: Vec<ast::Use> = match &source.value {
        hir::ModuleSource::SourceFile(f) => f.syntax().children().filter_map(ast::Use::cast).collect(),
        hir::ModuleSource::Module(m) => m.item_list().map_or_else(Vec::new, |l| l.syntax().children().filter_map(ast::Use::cast).collect()),
        hir::ModuleSource::BlockExpr(_) => Vec::new(),
    };
    let ids = source.file_id.ast_id_map(db);
    let written = written.iter().filter(|u| configured(db, module.krate(db), u.syntax()));
    let mut out: Vec<UseId> =
        written.map(|u| ItemLoc { container: id, id: hir::InFile::new(source.file_id, ids.ast_id(u)) }.intern(db)).collect();
    out.extend(names(db, module).filter_map(|(_, _, import)| use_of(import?)));
    out
}

/// The `use` an import is of.
pub(super) fn use_of(import: ImportOrExternCrate) -> Option<UseId> {
    match import {
        ImportOrExternCrate::Glob(g) => Some(g.use_),
        ImportOrExternCrate::Import(i) => Some(i.use_),
        ImportOrExternCrate::ExternCrate(_) => None,
    }
}

/// What each name in `module` is, in every namespace, who sees it, and the import it is from.
fn names(db: &RootDatabase, module: hir::Module) -> impl Iterator<Item = (ModuleDefId, hir::Visibility, Option<ImportOrExternCrate>)> {
    let id = hir::ModuleId::from(module);
    id.def_map(db)[id].scope.entries().flat_map(|(_, item)| {
        let types = item.types.map(|i| (i.def, i.vis, i.import));
        let values = item.values.map(|i| (i.def, i.vis, i.import.map(Into::into)));
        let macros = item.macros.map(|i| (ModuleDefId::MacroId(i.def), i.vis, i.import));
        [types, values, macros].into_iter().flatten()
    })
}

/// The items of `krate` reachable from its root by what `outside` can see. `shown`: not through a `#[doc(hidden)]`
/// item or `use`.
fn reachable(db: &RootDatabase, krate: hir::Crate, outside: hir::Module, shown: bool) -> HashSet<hir::ModuleDef> {
    let root = krate.root_module(db);
    let outside = hir::ModuleId::from(outside);
    let hidden_import = |import: Option<ImportOrExternCrate>| {
        import.is_some_and(|i| match i {
            ImportOrExternCrate::ExternCrate(e) => hidden_attr(db, AttrDefId::ExternCrateId(e)),
            _ => use_of(i).is_some_and(|u| hidden_attr(db, AttrDefId::UseId(u))),
        })
    };
    let mut found = HashSet::from([hir::ModuleDef::from(root)]);
    let mut stack = vec![root];
    while let Some(module) = stack.pop() {
        for (def, vis, import) in names(db, module) {
            let def = hir::ModuleDef::from(def);
            let of = if let hir::ModuleDef::Module(m) = def { Some(m) } else { def.module(db) };
            let local = of.is_some_and(|m| m.krate(db) == krate);
            if !local || !vis.is_visible_from(db, outside) || (shown && (hidden_import(import) || hidden_def(db, def))) {
                continue;
            }
            if found.insert(def)
                && let hir::ModuleDef::Module(m) = def
            {
                stack.push(m);
            }
        }
    }
    found
}
