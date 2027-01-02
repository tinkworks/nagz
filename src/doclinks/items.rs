//! The items rustdoc reads the docs of, where they are written, and which of them are exported.

use super::bodies::InBodies;
use super::resolve::named_at;
use super::tree::{Place, Tree};
use super::uses::{doc_says, imports, with_those_behind};
use ra_ap_hir::{self as hir, AsAssocItem, HasAttrs, HasSource, HasVisibility};
use ra_ap_hir_def::attrs::AttrFlags;
use ra_ap_hir_def::item_scope::ImportOrExternCrate;
use ra_ap_hir_def::src::HasSource as _;
use ra_ap_hir_def::{AttrDefId, ExternBlockId, ExternCrateId, FunctionId, Intern, ItemContainerId, ItemLoc, Lookup, MacroId, ModuleDefId};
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

/// Whether a `macro_rules!` has `#[macro_export]`.
pub(super) fn macro_export(db: &RootDatabase, m: hir::Macro) -> bool {
    matches!(MacroId::from(m), MacroId::MacroRulesId(id) if AttrFlags::query(db, id.into()).contains(AttrFlags::IS_MACRO_EXPORT))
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
    /// What rustdoc documents, and where.
    tree: Tree,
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
        let exported = if bin { HashSet::new() } else { reachable(db, krate, outside) };
        let mut used = Vec::new();
        for module in krate.modules(db).into_iter().filter(|m| exported.contains(&(*m).into())) {
            let visible = names(db, module).filter(|(_, vis, _)| vis.is_visible_from(db, outside.into()));
            used.extend(visible.filter_map(|(_, _, import)| Some((use_of(import?)?, module))));
            used.extend(globs_behind(db, module, None).into_iter().map(|u| (u, module)));
            used.extend(unnamed(db, module).into_iter().map(|(u, _)| (u, module)));
        }
        let used = with_those_behind(db, used);
        let private_items = private_items || bin;
        let tree = Tree::of(db, krate, private_items, |d| private_items || exported.contains(&d));
        Some(Seen { krate, exported, tree, used, private_items })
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
        self.read(db, item) && !self.removed(db, item)
    }

    /// Whether rustdoc reads what is written on `item`, which may be the docs of another: a `use`'s.
    pub(super) fn read(&self, db: &RootDatabase, item: Item) -> bool {
        self.private_items || self.item_exported(db, item)
    }

    /// The places of an item of a module: more than one when a `use` shows it elsewhere, none for what is in an item.
    pub(super) fn places(&self, item: Item) -> &[Place] {
        self.tree.places(item)
    }

    /// Whether rustc looks up the links of `item` for rustdoc, which is for more items than rustdoc checks:
    /// `MaybeExported::eval`.
    pub(super) fn looked_up(&self, db: &RootDatabase, item: Item) -> bool {
        let of_impl = |i: hir::Impl, public: bool| i.trait_(db).map_or(public, |t| self.local_def_exported(db, t.into()) != Some(false));
        self.private_items
            || match item {
                Item::Impl(i) => of_impl(i, true),
                Item::Use(u, _) if u.lookup(db).source(db).value.use_tree().is_some_and(|t| t.use_tree_list().is_some()) => {
                    visible(db, item)
                }
                Item::Use(..) | Item::ExternCrate(..) => self.item_exported(db, item) && visible(db, item),
                Item::Def(d) => match as_assoc(db, d).map(|a| (a, a.container(db))) {
                    Some((a, hir::AssocItemContainer::Impl(i))) => of_impl(i, a.visibility(db) == hir::Visibility::Public),
                    _ => self.item_exported(db, item),
                },
                _ => self.item_exported(db, item),
            }
    }

    /// Whether `item` isn't in the docs, not even in a hidden place: a hidden module, field and variant stay, emptied, and
    /// their own docs are checked.
    fn removed(&self, db: &RootDatabase, item: Item) -> bool {
        let gone = |def: hir::ModuleDef| self.tree.places(Item::Def(def)).is_empty();
        match item {
            Item::Module(_) | Item::Use(..) | Item::ExternCrate(..) => self.tree.places(item).is_empty(),
            Item::Impl(i) => self.impl_removed(db, i) && !self.impl_left(db, i),
            Item::Field(f) => match f.parent_def(db) {
                hir::Variant::Struct(s) => gone(hir::Adt::Struct(s).into()),
                hir::Variant::Union(u) => gone(hir::Adt::Union(u).into()),
                hir::Variant::EnumVariant(v) => gone(hir::Adt::Enum(v.parent_enum(db)).into()),
            },
            Item::Def(hir::ModuleDef::EnumVariant(v)) => gone(hir::Adt::Enum(v.parent_enum(db)).into()),
            Item::Def(d) => match as_assoc(db, d).map(|a| a.container(db)) {
                Some(hir::AssocItemContainer::Trait(t)) => hidden_def(db, d) || gone(t.into()),
                Some(hir::AssocItemContainer::Impl(i)) => hidden_def(db, d) || hidden_in_trait(db, d, i) || self.impl_removed(db, i),
                None => gone(d),
            },
        }
    }

    /// Whether rustdoc leaves the impl and what is in it out: it is hidden, or it has to do with a type or a trait that is
    /// hidden (`build_impl`, for an impl of a trait) or has no page (`ImplStripper`).
    fn impl_removed(&self, db: &RootDatabase, i: hir::Impl) -> bool {
        if i.attrs(db).is_doc_hidden() {
            return true;
        }
        let gone = |def: hir::ModuleDef| self.is_local(db, def) && !self.has_page(def);
        let ty = i.self_ty(db);
        let alias = self.written_alias(db, i);
        let Some(t) = i.trait_(db) else {
            let items = i.items(db);
            let all_private = || items.iter().all(|a| a.visibility(db) != hir::Visibility::Public);
            // For an alias rustdoc has it twice, for the type too.
            return (head(&ty).is_some_and(gone) && alias.is_none_or(|a| gone(a.into())))
                || (!self.private_items && !items.is_empty() && all_private());
        };
        let arguments = i.trait_ref(db);
        let arguments: Vec<hir::Type<'_>> = arguments.iter().flat_map(|r| (1..).map_while(|n| r.get_type_argument(n))).collect();
        let of = alias.map_or_else(|| head(&ty), |a| Some(a.into()));
        let mut types: Vec<hir::Type<'_>> = arguments.clone();
        types.extend(alias.is_none().then_some(ty));
        hidden_def(db, t.into())
            || alias.is_some_and(|a| hidden_def(db, a.into()))
            || types.iter().any(|ty| names_hidden(db, ty))
            || of.into_iter().chain([t.into()]).chain(arguments.iter().filter_map(head)).any(gone)
    }

    /// The type alias that `i` is for: rustdoc has the type as it is written, but for an alias that is private.
    fn written_alias(&self, db: &RootDatabase, i: hir::Impl) -> Option<hir::TypeAlias> {
        let mut ty = HasSource::source(i, db)?.value.self_ty()?;
        let mut module = i.module(db).nearest_non_block_module(db);
        let mut seen = HashSet::new();
        loop {
            while let ast::Type::RefType(of) = ty {
                ty = of.ty()?;
            }
            let ast::Type::PathType(of) = ty else { return None };
            // Without the arguments, which name no module.
            let mut names: Vec<String> = Vec::new();
            let mut path = of.path();
            while let Some(p) = path {
                names.insert(0, p.segment()?.name_ref()?.text().to_string());
                path = p.qualifier();
            }
            let ModuleDefId::TypeAliasId(found) = named_at(db, module, &names.join("::")).types?.def else { return None };
            let alias = hir::TypeAlias::from(found);
            if self.local_def_exported(db, alias.into()) != Some(false) || !seen.insert(alias) {
                return Some(alias);
            }
            (ty, module) = (HasSource::source(alias, db)?.value.ty()?, alias.module(db));
        }
    }

    /// Whether the docs of an impl of a trait are read where it is written, without what is in it: rustdoc's
    /// `PlaceholderImplItem`, which `strip_private` takes out, but not what `strip_hidden` emptied before.
    fn impl_left(&self, db: &RootDatabase, i: hir::Impl) -> bool {
        let around = || std::iter::successors(Some(i.module(db)), |m| m.parent(db));
        let in_hidden = || around().any(|m| m.attrs(db).is_doc_hidden()) || in_hidden_item(db, i);
        i.trait_(db).is_some() && !i.attrs(db).is_doc_hidden() && (self.private_items || in_hidden())
    }

    fn is_local(&self, db: &RootDatabase, def: hir::ModuleDef) -> bool {
        match def {
            hir::ModuleDef::Module(m) => m.krate(db) == self.krate,
            _ => def.module(db).is_some_and(|m| m.krate(db) == self.krate),
        }
    }

    /// Whether the crate's docs have a page for `def`, an item of this crate.
    pub(super) fn has_page(&self, def: hir::ModuleDef) -> bool {
        self.tree.has_page(def)
    }

    fn item_exported(&self, db: &RootDatabase, item: Item) -> bool {
        match item {
            Item::Module(m) => self.exported.contains(&m.into()),
            Item::ExternCrate(e, m) => self.exported.contains(&m.into()) && public(&e.lookup(db).source(db).value),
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
            // A `use` can export the variants of a private enum.
            return self.exported.contains(&def) || self.exported.contains(&hir::Adt::Enum(v.parent_enum(db)).into());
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

/// The item whose page a type is on: `Type::def_id`, without the primitives.
fn head(ty: &hir::Type<'_>) -> Option<hir::ModuleDef> {
    let ty = ty.strip_references();
    ty.as_adt().map(Into::into).or_else(|| ty.as_dyn_trait().map(Into::into))
}

/// Whether `ty` or a type in its arguments is hidden where it is written. rustdoc looks at the arguments of a path, not of
/// a reference.
fn names_hidden(db: &RootDatabase, ty: &hir::Type<'_>) -> bool {
    let inside = || ty.as_adt_with_args().is_some_and(|(_, args)| args.iter().flatten().any(|a| names_hidden(db, a)));
    head(ty).is_some_and(|d| hidden_def(db, d)) || inside()
}

/// Whether the trait of `i` hides the item that `def` is in `i`.
fn hidden_in_trait(db: &RootDatabase, def: hir::ModuleDef, i: hir::Impl) -> bool {
    let same = |a: &hir::AssocItem| std::mem::discriminant(&assoc_def(*a)) == std::mem::discriminant(&def) && a.name(db) == def.name(db);
    i.trait_(db).is_some_and(|t| t.items(db).into_iter().any(|a| same(&a) && hidden_def(db, assoc_def(a))))
}

/// Whether an item around an impl in a body is hidden.
fn in_hidden_item(db: &RootDatabase, i: hir::Impl) -> bool {
    let Some(node) = Item::Impl(i).nodes(db).pop().filter(|_| in_body(i.module(db), db)) else { return false };
    let mut around = node.value.ancestors().skip(1).filter_map(ast::Item::cast);
    around.any(|n| doc_says(&n, db, i.module(db), "hidden"))
}

/// Whether a `use` or an `extern crate` is public and not hidden.
pub(super) fn visible(db: &RootDatabase, item: Item) -> bool {
    match item {
        Item::Use(u, _) => public(&u.lookup(db).source(db).value) && !hidden_attr(db, AttrDefId::UseId(u)),
        Item::ExternCrate(e, _) => public(&e.lookup(db).source(db).value) && !hidden_attr(db, AttrDefId::ExternCrateId(e)),
        _ => true,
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
pub(super) fn uses(db: &RootDatabase, module: hir::Module) -> Vec<UseId> {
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

/// What each public `use .. as _` in `module` names.
fn unnamed(db: &RootDatabase, module: hir::Module) -> Vec<(UseId, Vec<hir::ModuleDef>)> {
    let all = uses(db, module).into_iter().filter(|u| public(&u.lookup(db).source(db).value));
    let all = all.flat_map(|u| imports(db, u, module)).filter(|i| i.named.name == "_");
    all.map(|i| (i.of, i.targets(db))).collect()
}

/// The `pub` globs of `module` that make a name public which a glob before them has brought in for fewer: rustc exports
/// these too, and rust-analyzer has the name from the first one alone. `of`: only those of this item.
pub(super) fn globs_behind(db: &RootDatabase, module: hir::Module, of: Option<hir::ModuleDef>) -> Vec<UseId> {
    let is_public = |u: UseId| public(&u.lookup(db).source(db).value);
    let raised = names(db, module).filter_map(|(def, vis, import)| match import? {
        ImportOrExternCrate::Glob(g) if vis == hir::Visibility::Public && !is_public(g.use_) => Some(def),
        _ => None,
    });
    let mut raised: HashSet<ModuleDefId> = raised.filter(|d| of.is_none_or(|of| of == (*d).into())).collect();
    if raised.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for import in uses(db, module).into_iter().filter(|u| is_public(*u)).flat_map(|u| imports(db, u, module)).filter(|i| i.named.glob) {
        for of in import.targets(db) {
            let brought: Vec<ModuleDefId> = match of {
                hir::ModuleDef::Module(m) => names(db, m).filter(|(_, vis, _)| *vis == hir::Visibility::Public).map(|(d, ..)| d).collect(),
                hir::ModuleDef::Adt(hir::Adt::Enum(e)) => {
                    e.variants(db).into_iter().map(|v| ModuleDefId::EnumVariantId(v.into())).collect()
                }
                _ => Vec::new(),
            };
            // The first one that does counts, as of two that are `pub`.
            let before = raised.len();
            raised.retain(|d| !brought.contains(d));
            out.extend((raised.len() < before).then_some(import.of));
        }
    }
    out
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

/// The items of `krate` reachable from its root by what `outside` can see.
fn reachable(db: &RootDatabase, krate: hir::Crate, outside: hir::Module) -> HashSet<hir::ModuleDef> {
    let root = krate.root_module(db);
    let outside = hir::ModuleId::from(outside);
    let mut found = HashSet::from([hir::ModuleDef::from(root)]);
    let mut stack = vec![root];
    while let Some(module) = stack.pop() {
        let named = names(db, module).filter(|(_, vis, _)| vis.is_visible_from(db, outside)).map(|(def, ..)| def.into());
        for def in named.chain(unnamed(db, module).into_iter().flat_map(|(_, defs)| defs)) {
            let of = if let hir::ModuleDef::Module(m) = def { Some(m) } else { def.module(db) };
            if of.is_some_and(|m| m.krate(db) == krate)
                && found.insert(def)
                && let hir::ModuleDef::Module(m) = def
            {
                stack.push(m);
            }
        }
    }
    found
}
