//! What a path in a doc comment names, as rustdoc 1.100.1's `LinkCollector::resolve` finds it. The lookup of a path in a
//! module is rust-analyzer's; associated items, primitives and fields follow rustdoc, which sees no blanket impls.

use super::items::{Item, as_assoc};
use super::links::{Dis, Ns};
use super::textual::Textual;
use ra_ap_hir::{self as hir, HasVisibility};
use ra_ap_hir_def::builtin_type::BuiltinType;
use ra_ap_hir_def::item_scope::ItemInNs;
use ra_ap_hir_def::per_ns::PerNs;
use ra_ap_hir_def::resolver::HasResolver;
use ra_ap_hir_def::{ModuleDefId, TraitId};
use ra_ap_ide_db::RootDatabase;
use std::collections::{HashMap, HashSet};

/// What a path names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Res {
    Primitive(&'static str),
    Def(hir::ModuleDef),
    Field(hir::Field),
}

/// A resolution.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Found {
    pub(super) res: Res,
    /// It is documented on another item's page: an associated item, a variant or a field.
    pub(super) on_page: bool,
    /// The trait impl that has the associated item, when that isn't in `res`: a derived one.
    pub(super) derived: Option<hir::Impl>,
    /// It is of raw pointers, which rustdoc refuses to link to.
    pub(super) of_pointer: bool,
}

impl Found {
    fn item(res: Res) -> Found {
        Found { res, on_page: false, derived: None, of_pointer: false }
    }

    fn assoc(res: Res) -> Found {
        Found { res, on_page: true, derived: None, of_pointer: false }
    }

    /// The word rustdoc has for the kind of item.
    pub(super) fn descr(&self, db: &RootDatabase) -> &'static str {
        match self.res {
            Res::Primitive(_) => "primitive type",
            Res::Field(_) => "field",
            Res::Def(def) => {
                let assoc = as_assoc(db, def).is_some();
                match def {
                    hir::ModuleDef::Module(_) => "module",
                    hir::ModuleDef::Function(_) if assoc => "associated function",
                    hir::ModuleDef::Function(_) => "function",
                    hir::ModuleDef::Adt(hir::Adt::Struct(_)) => "struct",
                    hir::ModuleDef::Adt(hir::Adt::Enum(_)) => "enum",
                    hir::ModuleDef::Adt(hir::Adt::Union(_)) => "union",
                    hir::ModuleDef::EnumVariant(_) => "variant",
                    hir::ModuleDef::Const(_) if assoc => "associated constant",
                    hir::ModuleDef::Const(_) => "constant",
                    // The word is the same for a `static mut`: see `is_plain_static`.
                    hir::ModuleDef::Static(_) => "static",
                    hir::ModuleDef::Trait(_) => "trait",
                    hir::ModuleDef::TypeAlias(_) if assoc => "associated type",
                    hir::ModuleDef::TypeAlias(_) => "type alias",
                    hir::ModuleDef::BuiltinType(_) => "primitive type",
                    hir::ModuleDef::Macro(m) => match m.kind(db) {
                        hir::MacroKind::Derive | hir::MacroKind::DeriveBuiltIn => "derive macro",
                        hir::MacroKind::Attr | hir::MacroKind::AttrBuiltIn => "attribute macro",
                        _ => "macro",
                    },
                }
            }
        }
    }

    /// Whether `static@` can say it: not a `static mut`, nor one of an `extern` block without `safe`. rustdoc compares
    /// rustc's `DefKind`, which has both.
    pub(super) fn is_plain_static(&self, db: &RootDatabase) -> bool {
        let Res::Def(hir::ModuleDef::Static(s)) = self.res else { return false };
        let safe = || hir::HasSource::source(s, db).is_some_and(|n| n.value.safe_token().is_some());
        !s.is_mut(db) && (s.extern_block(db).is_none() || safe())
    }
}

/// The kind of a path and the names in it.
fn segments(path: &str) -> Option<(hir::PathKind, Vec<&str>)> {
    let mut segments: Vec<&str> = path.split("::").collect();
    let supers = segments.iter().take_while(|s| **s == "super").count();
    let kind = match segments[0] {
        "" => hir::PathKind::Abs,
        "crate" => hir::PathKind::Crate,
        "self" => hir::PathKind::SELF,
        "super" => hir::PathKind::Super(u8::try_from(supers).ok()?),
        _ => hir::PathKind::Plain,
    };
    segments.drain(..if kind == hir::PathKind::Plain { 0 } else { supers.max(1) });
    segments.iter().all(|s| !s.is_empty()).then_some((kind, segments))
}

fn in_items(db: &RootDatabase, module: hir::Module, kind: hir::PathKind, names: &[&str]) -> PerNs {
    let path = hir::ModPath::from_segments(kind, names.iter().map(|s| hir::Name::new_root(s)));
    hir::ModuleId::from(module).resolver(db).resolve_module_path_in_items(db, &path)
}

/// The module `path` names in `module`.
pub(super) fn module_at(db: &RootDatabase, module: hir::Module, path: &str) -> Option<hir::Module> {
    if path.is_empty() {
        return Some(module);
    }
    match named_at(db, module, path).types?.def {
        ModuleDefId::ModuleId(m) => Some(m.into()),
        _ => None,
    }
}

/// What `path`, of a `use` in `module`, names.
pub(super) fn named_at(db: &RootDatabase, module: hir::Module, path: &str) -> PerNs {
    segments(path).map_or_else(PerNs::none, |(kind, names)| in_items(db, module, kind, &names))
}

/// The primitive a name is, in the type namespace.
pub(super) fn primitive(name: &str) -> Option<&'static str> {
    const SAME: &[&str] = &[
        "isize",
        "i8",
        "i16",
        "i32",
        "i64",
        "i128",
        "usize",
        "u8",
        "u16",
        "u32",
        "u64",
        "u128",
        "f16",
        "f32",
        "f64",
        "f128",
        "char",
        "bool",
        "str",
        "slice",
        "array",
        "tuple",
        "unit",
        "pointer",
        "reference",
        "fn",
        "never",
    ];
    Some(match name {
        "true" | "false" => "bool",
        "&str" => "str",
        "*const" | "*mut" => "pointer",
        "&" | "&mut" => "reference",
        "!" => "never",
        _ => SAME.iter().find(|s| **s == name)?,
    })
}

/// The primitive type `ty` is.
fn primitive_of(ty: &hir::Type<'_>) -> Option<&'static str> {
    if let Some(b) = ty.as_builtin() {
        return primitive(b.name().as_str());
    }
    Some(match () {
        () if ty.is_never() => "never",
        () if ty.is_unit() => "unit",
        () if ty.is_slice() => "slice",
        () if ty.is_array() => "array",
        () if ty.is_raw_ptr() => "pointer",
        () if ty.is_reference() => "reference",
        () if ty.is_tuple() => "tuple",
        () if ty.is_fn() => "fn",
        () => return None,
    })
}

fn in_ns(item: hir::AssocItem, ns: Ns) -> bool {
    match item {
        hir::AssocItem::Function(_) | hir::AssocItem::Const(_) => ns == Ns::Values,
        hir::AssocItem::TypeAlias(_) => ns == Ns::Types,
    }
}

fn assoc_res(item: hir::AssocItem) -> Res {
    Res::Def(match item {
        hir::AssocItem::Function(f) => f.into(),
        hir::AssocItem::Const(c) => c.into(),
        hir::AssocItem::TypeAlias(t) => t.into(),
    })
}

fn named(db: &RootDatabase, items: Vec<hir::AssocItem>, name: &str, ns: Ns) -> impl Iterator<Item = hir::AssocItem> {
    items.into_iter().filter(move |i| in_ns(*i, ns) && i.name(db).is_some_and(|n| n.as_str() == name))
}

/// Resolves the links of one crate. The standard library's inherent impls on primitives without a type of their own in
/// rust-analyzer (slices, arrays, pointers) are looked up once.
pub(super) struct Resolver<'db> {
    db: &'db RootDatabase,
    primitives: HashMap<&'static str, Vec<hir::Impl>>,
}

/// Where a link is: the item with the docs, and the module its paths start in.
#[derive(Clone, Copy)]
pub(super) struct At<'a> {
    pub(super) item: Item,
    pub(super) module: hir::Module,
    /// The crate's own macros.
    pub(super) macros: &'a Textual,
}

impl<'db> Resolver<'db> {
    pub(super) fn new(db: &'db RootDatabase) -> Resolver<'db> {
        let mut primitives: HashMap<&'static str, Vec<hir::Impl>> = HashMap::new();
        for krate in hir::Crate::all(db).into_iter().filter(|k| k.is_builtin(db)) {
            for i in hir::Impl::all_in_crate(db, krate) {
                if i.trait_(db).is_none()
                    && let Some(p) = primitive_of(&i.self_ty(db))
                {
                    primitives.entry(p).or_default().push(i);
                }
            }
        }
        Resolver { db, primitives }
    }

    /// Everything `path` names in `ns`: empty when it is unresolved.
    pub(super) fn resolve(&self, at: At<'_>, path: &str, ns: Ns, dis: Option<Dis>) -> Vec<Found> {
        if let Some(res) = self.path(at, path, ns) {
            let variant = matches!(res, Res::Def(hir::ModuleDef::EnumVariant(_)));
            return vec![Found { on_page: variant, ..Found::item(res) }];
        }
        if ns == Ns::Macros {
            return Vec::new();
        }
        let Some((root, name)) = path.rsplit_once("::").filter(|(_, n)| !n.is_empty()) else { return Vec::new() };
        let base = primitive(root).map(Res::Primitive).or_else(|| self.path(at, root, Ns::Types));
        let found = base.map_or_else(Vec::new, |b| self.associated(at, b, name, ns, dis));
        if found.is_empty() && ns == Ns::Values { self.variant_field(at, root, name).into_iter().collect() } else { found }
    }

    /// `Enum::Variant::field`.
    fn variant_field(&self, at: At<'_>, root: &str, field: &str) -> Option<Found> {
        let (root, variant) = root.rsplit_once("::")?;
        let ty = match self.path(at, root, Ns::Types)? {
            Res::Def(hir::ModuleDef::Adt(adt)) => adt,
            Res::Def(hir::ModuleDef::TypeAlias(alias)) => alias.ty(self.db).as_adt()?,
            _ => return None,
        };
        let hir::Adt::Enum(e) = ty else { return None };
        let variant = e.variants(self.db).into_iter().find(|v| v.name(self.db).as_str() == variant)?;
        let field = variant.fields(self.db).into_iter().find(|f| f.name(self.db).as_str() == field)?;
        Some(Found::assoc(Res::Field(field)))
    }

    /// A whole path, without associated items: rustdoc's `resolve_path`.
    fn path(&self, at: At<'_>, path: &str, ns: Ns) -> Option<Res> {
        if ns == Ns::Types && path == "Self" {
            return self.self_ty(at.item);
        }
        if ns == Ns::Macros && !path.contains("::") {
            return self.macro_named(at, path);
        }
        let found = self.in_module(at.module, path, ns);
        found.or_else(|| (ns == Ns::Types).then(|| primitive(path)).flatten().map(Res::Primitive))
    }

    fn self_ty(&self, item: Item) -> Option<Res> {
        let db = self.db;
        let of_impl = |i: hir::Impl| ty_res(&i.self_ty(db));
        Some(match item {
            Item::Use(..) => return None,
            Item::Impl(i) => return of_impl(i),
            // For an `extern crate` it is that item, which no finding tells from its module.
            Item::Module(m) | Item::ExternCrate(_, m) => Res::Def(m.into()),
            Item::Field(f) => Res::Def(match f.parent_def(db) {
                hir::Variant::Struct(s) => hir::Adt::Struct(s).into(),
                hir::Variant::Union(u) => hir::Adt::Union(u).into(),
                hir::Variant::EnumVariant(v) => hir::Adt::Enum(v.parent_enum(db)).into(),
            }),
            Item::Def(hir::ModuleDef::EnumVariant(v)) => Res::Def(hir::Adt::Enum(v.parent_enum(db)).into()),
            Item::Def(d) => match as_assoc(db, d).map(|a| a.container(db)) {
                Some(hir::AssocItemContainer::Impl(i)) => return of_impl(i),
                Some(hir::AssocItemContainer::Trait(t)) => Res::Def(t.into()),
                None => Res::Def(d),
            },
        })
    }

    /// `path` in the scope of `module`, through the prelude, the extern crates and, for macros, textual scope.
    fn in_module(&self, module: hir::Module, path: &str, ns: Ns) -> Option<Res> {
        let (kind, segments) = segments(path)?;
        let lookup = |len: usize| in_items(self.db, module, kind, &segments[..len]);
        let all = lookup(segments.len());
        // What another crate keeps private, rustc doesn't know about; rust-analyzer does.
        for len in 1..=segments.len() {
            let foreign = |m: hir::Module| m.krate(self.db) != module.krate(self.db);
            let inside = len.checked_sub(1).map(&lookup).and_then(|p| p.types).map(|t| t.def);
            if let Some(ModuleDefId::ModuleId(m)) = inside.filter(|_| len > 1 || kind != hir::PathKind::Plain)
                && foreign(m.into())
                && !public(&lookup(len), if len == segments.len() { ns } else { Ns::Types })
            {
                return None;
            }
        }
        match ns {
            Ns::Values if all.values.is_none() => self.proc_macro(module, kind, &segments),
            Ns::Types => all.take_types().map(|d| match d {
                ModuleDefId::BuiltinType(b) => {
                    primitive(hir::BuiltinType::from(b).name().as_str()).map_or(Res::Def(d.into()), Res::Primitive)
                }
                _ => Res::Def(d.into()),
            }),
            // Among values a struct's or a variant's name is its constructor, which rustdoc has no page for.
            Ns::Values => all
                .take_values()
                .filter(|d| !matches!(d, ModuleDefId::AdtId(_) | ModuleDefId::EnumVariantId(_)))
                .map(|d| Res::Def(d.into())),
            Ns::Macros => all.iter_items().find_map(|(i, _)| match i {
                ItemInNs::Macros(m) => Some(Res::Def(ModuleDefId::MacroId(m).into())),
                _ => None,
            }),
        }
    }

    /// The function of one of the crate's own proc macros, which rust-analyzer takes out of its module's scope.
    fn proc_macro(&self, module: hir::Module, kind: hir::PathKind, segments: &[&str]) -> Option<Res> {
        let db = self.db;
        let (name, above) = segments.split_last()?;
        let of = if above.is_empty() && kind == hir::PathKind::Plain {
            module
        } else {
            match in_items(db, module, kind, above).types?.def {
                ModuleDefId::ModuleId(m) => m.into(),
                _ => return None,
            }
        };
        if of != module.krate(db).root_module(db) {
            return None;
        }
        let functions = of.declarations(db).into_iter().filter_map(|d| if let hir::ModuleDef::Function(f) = d { Some(f) } else { None });
        let mut named = functions.filter(|f| f.name(db).as_str() == *name && f.as_proc_macro(db).is_some());
        named.next().map(|f| Res::Def(f.into()))
    }

    /// A macro by its name alone: in textual scope, then as any item, by `#[macro_export]` or a `use`, then from another
    /// crate.
    fn macro_named(&self, at: At<'_>, name: &str) -> Option<Res> {
        let db = self.db;
        if let Some(m) = at.macros.find(db, at.module, name) {
            return Some(Res::Def(m.into()));
        }
        let found = self.in_module(at.module, name, Ns::Macros)?;
        let Res::Def(hir::ModuleDef::Macro(m)) = found else { return Some(found) };
        let id = hir::ModuleId::from(at.module);
        let by_path = id.def_map(db)[id].scope.get(&hir::Name::new_root(name)).macros.is_some();
        if by_path || m.module(db).krate(db) != at.module.krate(db) {
            return Some(found);
        }
        // rust-analyzer has the crate's own macro, which is out of scope: one of the prelude may have the name too.
        self.in_module(at.module, &format!("std::{name}"), Ns::Macros)
    }

    /// rustdoc's `resolve_associated_item`.
    fn associated(&self, at: At<'_>, base: Res, name: &str, ns: Ns, dis: Option<Dis>) -> Vec<Found> {
        let db = self.db;
        match base {
            Res::Primitive(p) => {
                let inherent = self.primitives.get(p).into_iter().flatten();
                let one = |i| Found { of_pointer: p == "pointer", ..Found::assoc(assoc_res(i)) };
                let found: Vec<Found> = inherent.flat_map(|i| named(db, i.items(db), name, ns)).map(one).collect();
                if !found.is_empty() {
                    return found;
                }
                let Some(b) = BuiltinType::by_name(&hir::Name::new_root(p)) else { return Vec::new() };
                self.of_traits(at, &hir::BuiltinType::from(b).ty(db), name, ns)
            }
            Res::Def(hir::ModuleDef::TypeAlias(alias)) if as_assoc(db, alias.into()).is_none() => {
                ty_res(&alias.ty(db)).map_or_else(Vec::new, |r| self.associated(at, r, name, ns, dis))
            }
            Res::Def(hir::ModuleDef::Trait(t)) => named(db, t.items(db), name, ns).map(|i| Found::assoc(assoc_res(i))).collect(),
            Res::Def(hir::ModuleDef::Adt(adt)) => self.on_adt(at, adt, name, ns, dis),
            _ => Vec::new(),
        }
    }

    fn on_adt(&self, at: At<'_>, adt: hir::Adt, name: &str, ns: Ns, dis: Option<Dis>) -> Vec<Found> {
        let db = self.db;
        if let (Ns::Types, hir::Adt::Enum(e)) = (ns, adt)
            && let Some(v) = e.variants(db).into_iter().find(|v| v.name(db).as_str() == name)
        {
            return vec![Found::assoc(Res::Def(v.into()))];
        }
        let field = || {
            let fields = match adt {
                hir::Adt::Struct(s) => s.fields(db),
                hir::Adt::Union(u) => u.fields(db),
                hir::Adt::Enum(_) => Vec::new(),
            };
            fields.into_iter().find(|f| f.name(db).as_str() == name).map(|f| Found::assoc(Res::Field(f))).into_iter().collect()
        };
        if dis == Some(Dis::Kind("field")) && !matches!(adt, hir::Adt::Enum(_)) {
            return field();
        }
        let ty = adt.ty(db);
        let inherent = hir::Impl::all_for_type(db, ty.clone()).into_iter().filter(|i| i.trait_(db).is_none());
        let own = inherent.filter(|i| i.self_ty(db).as_adt() == Some(adt));
        let mut found: Vec<Found> = own.flat_map(|i| named(db, i.items(db), name, ns)).map(|i| Found::assoc(assoc_res(i))).collect();
        if found.is_empty() {
            found = self.of_traits(at, &ty, name, ns);
        }
        if found.is_empty() && ns == Ns::Values { field() } else { found }
    }

    /// The items called `name` of the traits in scope that have an impl for `ty` itself: not a blanket one, and not one
    /// for a reference to it.
    fn of_traits(&self, at: At<'_>, ty: &hir::Type<'_>, name: &str, ns: Ns) -> Vec<Found> {
        let db = self.db;
        let in_scope: HashSet<TraitId> = hir::ModuleId::from(at.module).resolver(db).traits_in_scope(db).into_iter().collect();
        let same = |of: &hir::Type<'_>| match ty.as_adt() {
            Some(adt) => of.as_adt() == Some(adt),
            None => ty.as_builtin().is_some() && of.as_builtin() == ty.as_builtin(),
        };
        let mut found = Vec::new();
        for i in hir::Impl::all_for_type(db, ty.clone()) {
            let Some(t) = i.trait_(db) else { continue };
            if !in_scope.contains(&TraitId::from(t)) || !same(&i.self_ty(db)) {
                continue;
            }
            for item in named(db, t.items(db), name, ns) {
                let own = named(db, i.items(db), name, ns).next();
                found.push(match own {
                    Some(_) if hir::HasSource::source(i, db).is_none() => Found { derived: Some(i), ..Found::assoc(assoc_res(item)) },
                    Some(own) => Found::assoc(assoc_res(own)),
                    None => Found::assoc(assoc_res(item)),
                });
            }
        }
        found
    }
}

/// Whether what `found` has in `ns` can be named from any crate.
fn public(found: &PerNs, ns: Ns) -> bool {
    let vis = match ns {
        Ns::Types => found.types.map(|i| i.vis),
        Ns::Values => found.values.map(|i| i.vis),
        Ns::Macros => found.macros.map(|i| i.vis),
    };
    vis.is_none_or(|v| v == hir::Visibility::Public)
}

/// The item or primitive a type is: rustdoc's `ty_to_res`.
fn ty_res(ty: &hir::Type<'_>) -> Option<Res> {
    ty.as_adt().map(|a| Res::Def(a.into())).or_else(|| primitive_of(ty).map(Res::Primitive))
}

/// Whether a link from another crate can go to `def`: rustdoc's `is_directly_public`, on the item alone.
pub(super) fn foreign_public(db: &RootDatabase, def: hir::ModuleDef) -> bool {
    def.visibility(db) == hir::Visibility::Public
}
