//! `disallowed_methods`, ported from clippy 1.100.1's `disallowed_methods.rs` and the lookup of a configured path in
//! `clippy_utils/src/paths.rs`: a path of an expression, or a method call, that names an item of clippy.toml's
//! `disallowed-methods`.
//!
//! Each configured path is looked up once for each crate, as clippy does it: a crate that is loaded, then the names in its modules, then
//! an item of a type's own `impl`s. What a call names is compared with those items, so neither an alias nor a `pub use` hides one.
//! A path that names a function by itself needs no type. A method call needs its receiver's, and `Type::function` the type's `impl`s.
//!
//! The levels, and which of the paths a crate lists, are said later, by [`crate::source::lint_typed`]: here a site has every configured path of the
//! run that names its item.

use super::bodies::{Found, Site, Verdict, attrs, is_unknown, last_name, leveled};
use super::made::{Made, Of};
use super::spans::{At, Expansion, Spans, expression, tokens};
use super::stores;
use crate::config::DisallowedPath;
use crate::{Config, Lint};
use ra_ap_hir_def::builtin_type::BuiltinType;
use ra_ap_hir_def::expr_store::path::Path as HirPath;
use ra_ap_hir_def::hir::{Expr, ExprId};
use ra_ap_hir_def::item_scope::{ImportOrExternCrate, ImportOrGlob};
use ra_ap_hir_def::item_tree::FieldsShape;
use ra_ap_hir_def::nameres::crate_def_map;
use ra_ap_hir_def::per_ns::Item;
use ra_ap_hir_def::resolver::{HasResolver, ResolveValueResult, TypeNs, ValueNs};
use ra_ap_hir_def::signatures::FunctionSignature;
use ra_ap_hir_def::visibility::Visibility;
use ra_ap_hir_def::{AdtId, AssocItemId, CallableDefId, HasModule, ImplId, Lookup as _, MacroId, ModuleDefId, ModuleId, VariantId};
use ra_ap_hir_expand::name::Name;
use ra_ap_hir_expand::proc_macro::ProcMacroKind;
use ra_ap_hir_expand::{InFile, MacroDefId, MacroDefKind};
use ra_ap_hir_ty::method_resolution::{CandidateId, InherentImpls, with_incoherent_inherent_impls};
use ra_ap_hir_ty::next_solver::{Mutability, SimplifiedType, TyKind};
use ra_ap_hir_ty::primitive::{FloatTy, IntTy, UintTy};
use ra_ap_ide_db::RootDatabase;
use ra_ap_ide_db::base_db::{Crate, CrateOrigin, LangCrateOrigin, SourceDatabase, TargetKind, all_crates};
use ra_ap_syntax::ast::HasName;
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, SyntaxToken, TextRange, TextSize, ast};
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::Arc;

/// Configured paths, as written.
pub(crate) type Paths = Arc<[Arc<str>]>;

/// What the crates of a run list for one lint.
#[derive(Clone, Default, PartialEq)]
pub(super) struct List {
    /// The paths that any of them has.
    paths: Vec<Arc<str>>,
    /// The names that they end in, and the others that a `use .. as` gives their items.
    pub(super) names: HashSet<String>,
    /// What a file's `use .. as` makes of the last name of a path, with the names that it may be of.
    renamed: HashMap<String, HashSet<String>>,
}

impl List {
    fn of<'a>(entries: impl Iterator<Item = &'a DisallowedPath>) -> List {
        let mut known: HashSet<&str> = HashSet::new();
        let paths: Vec<Arc<str>> = entries.map(|entry| entry.path.as_str()).filter(|path| known.insert(path)).map(Arc::from).collect();
        List { names: paths.iter().map(|path| last(path).to_owned()).collect(), paths, renamed: HashMap::new() }
    }

    /// The paths that end in `name`: what is listed of a name that has no answer.
    pub(super) fn ending_in(&self, name: &str) -> Paths {
        let of = self.renamed.get(name);
        self.paths.iter().filter(|path| last(path) == name || of.is_some_and(|of| of.contains(last(path)))).cloned().collect()
    }
}

/// The lints of a run, and what `disallowed_methods` and `disallowed_types` look for when they are among them.
#[derive(Clone, Default)]
pub(crate) struct Wanted {
    lints: Vec<Lint>,
    methods: List,
    pub(super) types: List,
    pub(super) macros: List,
    /// The names of the proc macros that are called with a `!`, and of what macros define: what one writes is in no text.
    calls: HashSet<String>,
    /// Those of the ones in an attribute or a `derive`.
    attributes: HashSet<String>,
    /// What a `use .. as` calls `std::cmp`'s `min` or `max`, for `min_max`.
    ends: HashSet<String>,
}

impl Deref for Wanted {
    type Target = [Lint];
    fn deref(&self) -> &[Lint] {
        &self.lints
    }
}

impl Wanted {
    pub(crate) fn new<'a>(lints: Vec<Lint>, configs: impl Iterator<Item = &'a Config>) -> Wanted {
        let configs: Vec<&Config> = configs.collect();
        let list = |lint: Lint, of: fn(&Config) -> &Vec<DisallowedPath>| {
            List::of(configs.iter().filter(|_| lints.contains(&lint)).flat_map(|config| of(config)))
        };
        let methods = list(Lint::DisallowedMethods, |config| &config.disallowed_methods);
        let types = list(Lint::DisallowedTypes, |config| &config.disallowed_types);
        let macros = list(Lint::DisallowedMacros, |config| &config.disallowed_macros);
        Wanted { lints, methods, types, macros, ..Wanted::default() }
    }

    /// Counts the names that the `use .. as`s of a file with `text` give to listed types and macros: one may be of something that rust-analyzer
    /// doesn't find.
    pub(super) fn add_renamed(&mut self, text: &str) {
        if self.lints.contains(&Lint::MinMax)
            && ["as", "cmp"].iter().all(|name| words(text).any(|word| word == *name))
            && words(text).any(|word| matches!(word, "max" | "min"))
            && let Some(file) = crate::nesting::tree(text)
        {
            self.ends.extend(crate::source::renamed(&file, &HashSet::from(["max", "min"])).into_keys());
        }
        let lists = [&mut self.types, &mut self.macros];
        let is_listed = |list: &List| words(text).any(|word| list.paths.iter().any(|path| last(path) == word));
        if lists.iter().all(|list| list.paths.is_empty()) || !words(text).any(|word| word == "as") || !lists.iter().any(|l| is_listed(l)) {
            return;
        }
        let Some(file) = crate::nesting::tree(text) else { return };
        for list in lists {
            let names: HashSet<&str> = list.paths.iter().map(|path| last(path)).collect();
            for (name, of) in crate::source::renamed(&file, &names) {
                list.names.insert(name.clone());
                list.renamed.entry(name).or_default().extend(of);
            }
        }
    }

    /// Whether `other` looks for the same, before a workspace was read for it.
    pub(super) fn is_as(&self, other: &Wanted) -> bool {
        self.lints == other.lints && self.methods == other.methods && self.types == other.types && self.macros == other.macros
    }

    /// These for the lints that `keep` takes.
    pub(super) fn only(&self, keep: impl Fn(Lint) -> bool) -> Wanted {
        Wanted { lints: self.lints.iter().copied().filter(|lint| keep(*lint)).collect(), ..self.clone() }
    }

    /// Whether `text` has one of the names as a word, or that of a proc macro, which may write one.
    pub(crate) fn is_named_in(&self, text: &str) -> bool {
        let has = |names: &HashSet<String>| !names.is_empty() && words(text).any(|word| names.contains(word));
        // Those of attributes and derives are common words.
        has(&self.methods.names)
            || has(&self.types.names)
            || has(&self.macros.names)
            || has(&self.calls)
            || (text.contains('#') && has(&self.attributes))
    }

    /// Whether `text` has another name of `std::cmp`'s `min` or `max` as a word, and `min_max` is among the lints.
    pub(super) fn renames_an_end_in(&self, text: &str) -> bool {
        !self.ends.is_empty() && self.lints.contains(&Lint::MinMax) && words(text).any(|word| self.ends.contains(word))
    }

    /// Whether `text` has the name of a listed type as a word.
    pub(super) fn is_type_named_in(&self, text: &str) -> bool {
        !self.types.names.is_empty() && words(text).any(|word| self.types.names.contains(word))
    }

    /// Whether `name` is that of a listed macro.
    pub(super) fn is_a_macro_s(&self, name: &str) -> bool {
        self.macros.names.contains(name)
    }

    /// Whether nothing is listed.
    fn has_no_list(&self) -> bool {
        [&self.methods, &self.types, &self.macros].iter().all(|list| list.paths.is_empty())
    }
}

/// The words of `text`.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c != '_' && !c.is_alphanumeric())
}

/// The name that a path ends in.
pub(crate) fn last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// The names by which a crate's package has its dev-dependencies, for the crates whose package has any: see [`super::load::Workspace::dev_only`].
pub(super) type DevOnly = HashMap<Crate, HashSet<String>>;

/// What the configured paths name, for each crate that is linted.
#[derive(Default)]
pub(super) struct Items(HashMap<Crate, Known>);

/// What they name for one crate.
#[derive(Default)]
struct Known {
    items: HashMap<CallableDefId, Paths>,
    /// The names of those items where they are defined, as a method has no other, each with the types whose own `impl`s have one. None
    /// is for what else has one: a trait's is any type's.
    names: HashMap<String, HashSet<Option<AdtId>>>,
    /// The types and traits that `disallowed-types` names.
    types: HashMap<ModuleDefId, Paths>,
    /// The macros that `disallowed-macros` names.
    macros: HashMap<MacroDefId, Paths>,
    /// Those of std's derives, by the names of their traits.
    derives: HashMap<String, Paths>,
}

impl Items {
    /// The configured paths that name the type or trait `item` for `krate`.
    pub(super) fn of_type(&self, krate: Crate, item: ModuleDefId) -> Option<Paths> {
        self.0.get(&krate)?.types.get(&item).cloned()
    }

    /// Those that name the macro `item` for `krate`.
    pub(super) fn of_macro(&self, krate: Crate, item: MacroDefId) -> Option<Paths> {
        self.0.get(&krate)?.macros.get(&item).cloned()
    }

    /// Those that name the macro with which std derives `name`.
    pub(super) fn of_derive(&self, krate: Crate, name: &str) -> Option<Paths> {
        self.0.get(&krate)?.derives.get(name).cloned()
    }

    /// Looks up the paths of `wanted` for `crates`, and puts the other names of their items in it, and those of the proc macros.
    pub(super) fn of(db: &RootDatabase, crates: &[Crate], dev_only: &DevOnly, wanted: &mut Wanted) -> Items {
        let mut out = Items::default();
        if wanted.is_empty() {
            return out;
        }
        // Without a list only the names of the proc macros are asked for: they may write what any lint looks for.
        let listing = if wanted.has_no_list() { &[] } else { crates };
        for &krate in listing {
            let loaded = loaded(db, krate, dev_only);
            let mut items: HashMap<CallableDefId, Vec<Arc<str>>> = HashMap::new();
            let mut names: HashMap<String, HashSet<Option<AdtId>>> = HashMap::new();
            let lookup = Lookup { db, krate, loaded: &loaded };
            for path in &wanted.methods.paths {
                for (item, of) in lookup.path(path) {
                    names.entry(name_of(db, item)).or_default().insert(of);
                    let paths = items.entry(item).or_default();
                    if !paths.contains(path) {
                        paths.push(Arc::clone(path));
                    }
                }
            }
            let mut types: HashMap<ModuleDefId, Vec<Arc<str>>> = HashMap::new();
            for path in &wanted.types.paths {
                for item in lookup.types(path) {
                    types.entry(item).or_default().push(Arc::clone(path));
                }
            }
            let items = items.into_iter().map(|(item, paths)| (item, Paths::from(paths))).collect();
            let types = types.into_iter().map(|(item, paths)| (item, Paths::from(paths))).collect();
            let mut macros: HashMap<MacroDefId, Vec<Arc<str>>> = HashMap::new();
            for path in &wanted.macros.paths {
                for item in lookup.macros(path) {
                    macros.entry(item).or_default().push(Arc::clone(path));
                }
            }
            let macros: HashMap<MacroDefId, Paths> = macros.into_iter().map(|(item, paths)| (item, Paths::from(paths))).collect();
            let derived = |(item, paths): (&MacroDefId, &Paths)| match item.kind {
                MacroDefKind::BuiltInDerive(of, _) => Some((of.to_node(db).name()?.text().to_string(), Arc::clone(paths))),
                _ => None,
            };
            let derives = macros.iter().filter_map(derived).collect();
            out.0.insert(krate, Known { items, names, types, macros, derives });
        }
        // Only what a module has can be imported by another name.
        let is_importable = |item: &CallableDefId| match item {
            CallableDefId::FunctionId(f) => !is_associated(db, *f),
            CallableDefId::StructId(_) | CallableDefId::EnumVariantId(_) => true,
        };
        let importable: HashSet<CallableDefId> =
            out.0.values().flat_map(|known| known.items.keys()).copied().filter(is_importable).collect();
        let types: HashSet<ModuleDefId> = out.0.values().flat_map(|known| known.types.keys()).copied().collect();
        let macros: HashSet<MacroDefId> = out.0.values().flat_map(|known| known.macros.keys()).copied().collect();
        for krate in all_crates(db).iter().filter(|k| !k.data(db).origin.is_lang()) {
            for (_, module) in crate_def_map(db, *krate).modules() {
                if !importable.is_empty() {
                    let named = module.scope.values().filter(|(_, item)| callable(db, item.def).is_some_and(|i| importable.contains(&i)));
                    wanted.methods.names.extend(named.map(|(name, _)| name.as_str().to_owned()));
                }
                if !types.is_empty() {
                    let named = module.scope.types().filter(|(_, item)| types.contains(&item.def));
                    wanted.types.names.extend(named.map(|(name, _)| name.as_str().to_owned()));
                }
                let called = module.scope.macros().map(|(name, item)| (name, item.def));
                let legacy = module.scope.legacy_macros().flat_map(|(name, all)| all.iter().map(move |of| (name, *of)));
                for (name, of) in called.chain(legacy) {
                    if !macros.is_empty() && macros.contains(&of.definition(db)) {
                        wanted.macros.names.insert(name.as_str().to_owned());
                    }
                    let to = match of {
                        MacroId::ProcMacroId(of) if of.lookup(db).kind != ProcMacroKind::Bang => &mut wanted.attributes,
                        MacroId::ProcMacroId(_) => &mut wanted.calls,
                        // One that a macro wrote is in no file.
                        MacroId::MacroRulesId(of) if of.lookup(db).id.file_id.is_macro() => &mut wanted.calls,
                        MacroId::Macro2Id(of) if of.lookup(db).id.file_id.is_macro() => &mut wanted.calls,
                        _ => continue,
                    };
                    to.insert(name.as_str().to_owned());
                }
            }
        }
        out
    }
}

fn is_associated(db: &RootDatabase, function: ra_ap_hir_def::FunctionId) -> bool {
    use ra_ap_hir_def::{ItemContainerId, Lookup};
    matches!(function.lookup(db).container, ItemContainerId::ImplId(_) | ItemContainerId::TraitId(_))
}

fn name_of(db: &RootDatabase, item: CallableDefId) -> String {
    match item {
        CallableDefId::FunctionId(f) => FunctionSignature::of(db, f).name.as_str().to_owned(),
        CallableDefId::StructId(s) => ra_ap_hir_def::signatures::StructSignature::of(db, s).name.as_str().to_owned(),
        CallableDefId::EnumVariantId(v) => {
            use ra_ap_hir_def::Lookup;
            let variants = v.lookup(db).parent.enum_variants(db);
            variants.variants.iter().find(|(_, (of, _))| *of == v).map_or_default(|(name, _)| name.as_str().to_owned())
        }
    }
}

/// The function, or the constructor with parentheses, that `item` is as a value.
fn callable(db: &RootDatabase, item: ModuleDefId) -> Option<CallableDefId> {
    let is_tuple = |of: VariantId| of.fields(db).shape == FieldsShape::Tuple;
    match item {
        ModuleDefId::FunctionId(f) => Some(f.into()),
        ModuleDefId::AdtId(AdtId::StructId(s)) => is_tuple(s.into()).then(|| s.into()),
        ModuleDefId::EnumVariantId(v) => is_tuple(v.into()).then(|| v.into()),
        _ => None,
    }
}

/// The crates that rustc has loaded when it builds `krate`, which is the first.
fn loaded(db: &RootDatabase, krate: Crate, dev_only: &DevOnly) -> Vec<Crate> {
    let is_lang = |k: Crate| k.data(db).origin.is_lang();
    // rust-analyzer gives each crate all of std's.
    let is_test = krate.cfg_options(db).check(&ra_ap_cfg::CfgExpr::Atom(super::flag("test"))) == Some(true);
    let mut names_std = is_test;
    let (mut out, mut lang) = (vec![krate], Vec::new());
    let mut next = 0;
    while let Some(&one) = out.get(next) {
        next += 1;
        let data = one.data(db);
        // What a macro crate is built with is for the machine that builds.
        if next > 1 && data.target_kind.is_proc_macro() {
            continue;
        }
        names_std |= links_std(db, one);
        // A dependency is built without its tests, and only tests, examples and benches have the dev-dependencies.
        let is_plain = next > 1 || (!is_test && matches!(data.target_kind, TargetKind::Lib { .. } | TargetKind::Bin));
        let dev = dev_only.get(&one).filter(|_| is_plain);
        for dep in data.dependencies.iter().filter(|dep| !dev.is_some_and(|dev| dev.contains(dep.name.as_str()))) {
            let to = if is_lang(dep.crate_id) { &mut lang } else { &mut out };
            if !to.contains(&dep.crate_id) {
                to.push(dep.crate_id);
            }
        }
    }
    // Those that core and alloc name are lower down.
    let is_low = |k: &Crate| matches!(k.data(db).origin, CrateOrigin::Lang(LangCrateOrigin::Core | LangCrateOrigin::Alloc));
    out.extend(lang.into_iter().filter(|k| names_std || is_low(k)));
    out
}

/// Whether `krate` names std itself.
fn links_std(db: &RootDatabase, krate: Crate) -> bool {
    let map = crate_def_map(db, krate);
    let is_std = |module: ModuleDefId| matches!(module, ModuleDefId::ModuleId(m) if super::made::is_std(db, m.krate(db)));
    let declares = || {
        map.modules().any(|(_, module)| {
            module.scope.extern_crate_decls().len() > 0
                && module.scope.types().any(|(_, i)| matches!(i.import, Some(ImportOrExternCrate::ExternCrate(_))) && is_std(i.def))
        })
    };
    !map.is_no_std() && !map.is_no_core() || declares()
}

/// An item, and the type whose own `impl` has it.
type Listed = (CallableDefId, Option<AdtId>);

/// Clippy's `lookup_path`, for the functions and for the types.
struct Lookup<'a> {
    db: &'a RootDatabase,
    /// The one that is linted: of its own modules clippy sees less.
    krate: Crate,
    loaded: &'a [Crate],
}

impl Lookup<'_> {
    fn path(&self, path: &str) -> Vec<Listed> {
        let mut out = Vec::new();
        let Some((root, rest)) = path.split_once("::") else { return out };
        let is_root = |k: &&Crate| k.extra_data(self.db).display_name.as_ref().is_some_and(|name| name.crate_name().as_str() == root);
        for krate in self.loaded.iter().filter(is_root) {
            let module = crate_def_map(self.db, *krate).root_module_id();
            out.extend(self.with_base(module.into(), rest));
        }
        if let (Some(ty), false) = (primitive(root), rest.contains("::")) {
            with_incoherent_inherent_impls(self.db, self.krate, &ty, |impls| out.extend(self.of_impls(impls, rest).map(|f| (f, None))));
        }
        out
    }

    /// The types and traits that `path` names, an associated type too. A path of one name is a primitive type's.
    fn types(&self, path: &str) -> Vec<ModuleDefId> {
        let Some((root, rest)) = path.split_once("::") else {
            return BuiltinType::by_name(&Name::new_root(path)).map(ModuleDefId::BuiltinType).into_iter().collect();
        };
        let is_root = |k: &&Crate| k.extra_data(self.db).display_name.as_ref().is_some_and(|name| name.crate_name().as_str() == root);
        let of_crate = |krate: &Crate| {
            let (mut base, mut path) = (crate_def_map(self.db, *krate).root_module_id().into(), rest);
            while let Some((segment, more)) = path.split_once("::") {
                (base, path) = (self.child(base, segment)?, more);
            }
            match base {
                ModuleDefId::TraitId(of) => of.trait_items(self.db).items.iter().find_map(|(name, item)| match item {
                    AssocItemId::TypeAliasId(t) if name.as_str() == path => Some((*t).into()),
                    _ => None,
                }),
                _ => self.child(base, path),
            }
        };
        let is_type = |item: &ModuleDefId| matches!(item, ModuleDefId::AdtId(_) | ModuleDefId::TraitId(_) | ModuleDefId::TypeAliasId(_));
        let mut out: Vec<ModuleDefId> = Vec::new();
        for item in self.loaded.iter().filter(is_root).filter_map(of_crate).filter(is_type) {
            if !out.contains(&item) {
                out.push(item);
            }
        }
        out
    }

    /// The macros that `path` names.
    fn macros(&self, path: &str) -> Vec<MacroDefId> {
        let mut out: Vec<MacroDefId> = Vec::new();
        let Some((root, rest)) = path.split_once("::") else { return out };
        let is_root = |k: &&Crate| k.extra_data(self.db).display_name.as_ref().is_some_and(|name| name.crate_name().as_str() == root);
        for krate in self.loaded.iter().filter(is_root) {
            let (mut base, mut path) = (Some(crate_def_map(self.db, *krate).root_module_id().into()), rest);
            while let Some((segment, more)) = path.split_once("::") {
                (base, path) = (base.and_then(|base| self.child(base, segment)), more);
            }
            let Some(ModuleDefId::ModuleId(module)) = base else { continue };
            let item = self.macro_in(module, path).map(|item| item.definition(self.db));
            out.extend(item.filter(|item| !out.contains(item)));
        }
        out
    }

    /// `item_child_by_name` among the macros.
    fn macro_in(&self, module: ModuleId, name: &str) -> Option<MacroId> {
        let (scope, name) = (self.scope(module), Name::new_root(name));
        let is_own = self.is_own(module);
        let is_seen = |item: &Item<MacroId, ImportOrExternCrate>| match item.import {
            // A `macro_rules!` of its own is in the module that has it, whatever `#[macro_export]` says.
            None => !is_own || !matches!(item.def, MacroId::MacroRulesId(_)),
            Some(ImportOrExternCrate::ExternCrate(_)) => !is_own,
            Some(ImportOrExternCrate::Glob(_)) => !is_own && item.vis == Visibility::Public,
            Some(ImportOrExternCrate::Import(_)) => is_own || item.vis == Visibility::Public,
        };
        let item = scope.get(&name).macros.filter(is_seen).map(|item| item.def);
        let is_here = |of: &&MacroId| matches!(of, MacroId::MacroRulesId(of) if of.lookup(self.db).container == module);
        let mut rules = scope.legacy_macros().filter(|(of, _)| is_own && **of == name).flat_map(|(_, all)| all);
        rules.find(is_here).copied().or(item)
    }

    /// `lookup_with_base`.
    fn with_base(&self, mut base: ModuleDefId, path: &str) -> Vec<Listed> {
        let mut segments = path.split("::").peekable();
        while let Some(segment) = segments.next() {
            if segments.peek().is_some() {
                let Some(child) = self.child(base, segment) else { return Vec::new() };
                base = child;
                continue;
            }
            let mut out: Vec<_> = self.value(base, segment).map(|item| (item, None)).into_iter().collect();
            let own: Option<(Crate, SimplifiedType<'_>)> = match base {
                ModuleDefId::AdtId(of) => Some((of.krate(self.db), SimplifiedType::Adt(of.into()))),
                ModuleDefId::TraitId(of) => Some((of.krate(self.db), SimplifiedType::Trait(of.into()))),
                _ => None,
            };
            if let Some((krate, ty)) = own {
                let of = if let ModuleDefId::AdtId(of) = base { Some(of) } else { None };
                out.extend(self.of_impls(InherentImpls::for_crate(self.db, krate).for_self_ty(&ty), segment).map(|f| (f, of)));
            }
            return out;
        }
        Vec::new()
    }

    /// The functions `name` of `impls`.
    fn of_impls(&self, impls: &[ImplId], name: &str) -> impl Iterator<Item = CallableDefId> {
        impls.iter().filter_map(|of| function(&of.impl_items(self.db).items, name))
    }

    /// `item_child_by_name` among the types and modules.
    fn child(&self, base: ModuleDefId, name: &str) -> Option<ModuleDefId> {
        match base {
            ModuleDefId::ModuleId(module) => {
                let item = self.scope(module).get(&Name::new_root(name)).types?;
                let is_seen = match item.import {
                    None => true,
                    // An `extern crate` is an item of its own for clippy.
                    Some(ImportOrExternCrate::ExternCrate(_)) => !self.is_own(module),
                    Some(ImportOrExternCrate::Glob(_)) => !self.is_own(module) && item.vis == Visibility::Public,
                    Some(ImportOrExternCrate::Import(_)) => self.is_own(module) || item.vis == Visibility::Public,
                };
                is_seen.then_some(item.def)
            }
            _ => None,
        }
    }

    /// `item_child_by_name` among the values: a function, or a constructor with parentheses.
    fn value(&self, base: ModuleDefId, name: &str) -> Option<CallableDefId> {
        match base {
            ModuleDefId::ModuleId(module) => {
                let item = self.scope(module).get(&Name::new_root(name)).values?;
                let own = self.is_own(module);
                let is_seen = match item.import {
                    // Its own struct is a type there and nothing else.
                    None => !own || matches!(item.def, ModuleDefId::FunctionId(_)),
                    Some(ImportOrGlob::Glob(_)) => !own && item.vis == Visibility::Public,
                    Some(ImportOrGlob::Import(_)) => own || item.vis == Visibility::Public,
                };
                callable(self.db, item.def).filter(|_| is_seen)
            }
            ModuleDefId::AdtId(AdtId::EnumId(of)) if of.krate(self.db) != self.krate => {
                let variants = of.enum_variants(self.db);
                let (_, (variant, _)) = variants.variants.iter().find(|(of, _)| of.as_str() == name)?;
                callable(self.db, (*variant).into())
            }
            ModuleDefId::TraitId(of) => function(&of.trait_items(self.db).items, name),
            _ => None,
        }
    }

    fn is_own(&self, module: ModuleId) -> bool {
        module.krate(self.db) == self.krate
    }

    fn scope(&self, module: ModuleId) -> &ra_ap_hir_def::item_scope::ItemScope {
        &crate_def_map(self.db, module.krate(self.db))[module].scope
    }
}

fn function(items: &[(Name, AssocItemId)], name: &str) -> Option<CallableDefId> {
    items.iter().find_map(|(of, item)| match item {
        AssocItemId::FunctionId(f) if of.as_str() == name => Some((*f).into()),
        _ => None,
    })
}

/// `find_primitive_impls`: the type that a path may start with.
fn primitive<'db>(name: &str) -> Option<SimplifiedType<'db>> {
    Some(match name {
        "bool" => SimplifiedType::Bool,
        "char" => SimplifiedType::Char,
        "str" => SimplifiedType::Str,
        "array" => SimplifiedType::Array,
        "slice" => SimplifiedType::Slice,
        "const_ptr" => SimplifiedType::Ptr(Mutability::Not),
        "mut_ptr" => SimplifiedType::Ptr(Mutability::Mut),
        "isize" => SimplifiedType::Int(IntTy::Isize),
        "i8" => SimplifiedType::Int(IntTy::I8),
        "i16" => SimplifiedType::Int(IntTy::I16),
        "i32" => SimplifiedType::Int(IntTy::I32),
        "i64" => SimplifiedType::Int(IntTy::I64),
        "i128" => SimplifiedType::Int(IntTy::I128),
        "usize" => SimplifiedType::Uint(UintTy::Usize),
        "u8" => SimplifiedType::Uint(UintTy::U8),
        "u16" => SimplifiedType::Uint(UintTy::U16),
        "u32" => SimplifiedType::Uint(UintTy::U32),
        "u64" => SimplifiedType::Uint(UintTy::U64),
        "u128" => SimplifiedType::Uint(UintTy::U128),
        "f32" => SimplifiedType::Float(FloatTy::F32),
        "f64" => SimplifiedType::Float(FloatTy::F64),
        _ => return None,
    })
}

/// Puts what the lint has to say of a body in `out`. A call by one of the names that is of something else is a site too: it was looked at.
pub(super) fn read(of: &Of<'_>, items: &Items, wanted: &Wanted, out: &mut Found) {
    if !wanted.contains(&Lint::DisallowedMethods) {
        return;
    }
    let none = Known::default();
    let known = items.0.get(&of.def.krate(of.db)).unwrap_or(&none);
    // A `use` in a block may give a function any name, for what is in the items of the block too.
    let has_items = of.body.blocks(of.db).next().is_some() || of.def.module(of.db).block(of.db).is_some();
    for (id, expr) in of.body.exprs() {
        let name = match expr {
            Expr::MethodCall { method_name, .. } => Some(method_name.as_str()),
            Expr::Path(path) => last_name(path),
            _ => None,
        };
        let is_path = matches!(expr, Expr::Path(_));
        let Some(name) = name.filter(|name| wanted.methods.names.contains(*name) || (is_path && has_items)) else { continue };
        // What lowering made up, as for a `for` or a `?`, has another node or none.
        let Ok(source) = of.map.expr_syntax(id) else { continue };
        let node = source.map(|ptr| ptr.syntax_node_ptr().to_node(&source.file_id.parse_or_expand(of.db)));
        if !matches!(node.value.kind(), SyntaxKind::PATH_EXPR | SyntaxKind::METHOD_CALL_EXPR) {
            continue;
        }
        let Some(token) = name_token(&node.value) else { continue };
        let named = match expr {
            Expr::Path(path) => of_path(of, known, id, path, out),
            _ if known.names.contains_key(name) => of_method(of, id, out),
            _ => Ok(None),
        };
        let paths = match named {
            Ok(item) => item.and_then(|item| known.items.get(&item)).cloned(),
            Err(NoAnswer) => Some(wanted.methods.ending_in(name)),
        };
        let verdict = match (&paths, &named) {
            (None, _) => Verdict::Quiet,
            (Some(_), Ok(_)) => Verdict::Fires(""),
            (Some(_), Err(NoAnswer)) => Verdict::Unknown,
        };
        let key = written(of.db, of.spans, &node, &token).0.1.start();
        let place = place(of.db, of.spans, &node, &token, is_path);
        Said { lint: Lint::DisallowedMethods, node, place, key, verdict, within: None, of_crate: false, paths: paths.unwrap_or_default() }
            .put(of.db, out);
    }
}

/// What one of the lints has to say of `node`.
pub(super) struct Said {
    pub(super) lint: Lint,
    pub(super) node: InFile<SyntaxNode>,
    /// What [`place`] gives.
    pub(super) place: Option<(At, bool)>,
    /// See [`Site::key`].
    pub(super) key: TextSize,
    pub(super) verdict: Verdict,
    /// See [`Site::within`].
    pub(super) within: Option<TextRange>,
    /// See [`Site::of_crate`].
    pub(super) of_crate: bool,
    pub(super) paths: Paths,
}

impl Said {
    pub(super) fn put(self, db: &RootDatabase, out: &mut Found) {
        let Said { lint, node, place, key, verdict, within, of_crate, paths } = self;
        if let Some((at, false)) = place {
            let site = Site { within, of_crate, attrs: attrs(db, node), paths, ..Site::of(lint, at.1, key, verdict) };
            out.sites.push((at.0, site));
        } else if verdict != Verdict::Quiet {
            let (file, call) = leveled(db, node.file_id, node.value.text_range());
            let made = Made {
                lint,
                at: place.map(|(at, _)| at),
                message: (verdict != Verdict::Unknown).then(|| "".into()),
                since: 0,
                call,
                constant: false,
                of_crate,
                attrs: attrs(db, node),
                paths,
            };
            out.made.push((file, made));
        }
    }
}

/// The name of the method, or the last one of the path, that `node` has.
fn name_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    let name = match ast::MethodCallExpr::cast(node.clone()) {
        Some(call) => call.name_ref()?,
        None => ast::PathExpr::cast(node.clone())?.path()?.segment()?.name_ref()?,
    };
    name.syntax().first_token()
}

/// Where clippy points for the call at `node`, and whether a macro wrote that: at the method's name `token`, or at all of a path, whose last
/// name it is. None when this can't tell.
pub(super) fn place(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>, token: &SyntaxToken, is_path: bool) -> Option<(At, bool)> {
    let (at, by_macro) = written(db, spans, node, token);
    let within = node.file_id.macro_file().map(|call| Expansion { db, spans, call });
    let by_proc_macro = |token: &SyntaxToken| within.as_ref()?.by_proc_macro(token).map(|at| with_dollar(db, at));
    // What a proc macro writes may have the place of an argument, or be beside a token of one.
    let of_proc_macro = |token: &SyntaxToken| by_proc_macro(token).or_else(|| Some(within.as_ref()?.written(token)));
    if !is_path {
        return Some((by_proc_macro(token).unwrap_or(at), by_macro));
    }
    if tokens(&node.value).any(|t| by_proc_macro(&t).is_some()) {
        // From the first name to the last.
        let (from, to) = (of_proc_macro(&tokens(&node.value).next()?)?, of_proc_macro(token)?);
        return (from.0 == to.0).then(|| ((to.0, from.1.cover(to.1)), by_macro));
    }
    if let Some(at) = within.as_ref().and_then(|within| within.path_argument(&node.value)) {
        return Some((at, true));
    }
    // What one macro writes and hands to another is an argument there, and no file's.
    let (at, by_definition) = expression(db, spans, node)?;
    Some((with_dollar(db, at), by_definition || by_macro))
}

/// `at`, with the `$` when it starts at a `$crate`: rust-analyzer has only the name.
pub(super) fn with_dollar(db: &RootDatabase, at: At) -> At {
    let text = db.file_text(at.0).text(db);
    let (before, after) = (text.get(..at.1.start().into()), text.get(at.1.start().into()..));
    let is_one = before.is_some_and(|t| t.ends_with('$')) && after.is_some_and(|t| t.starts_with("crate"));
    let start = if is_one { at.1.start() - TextSize::of('$') } else { at.1.start() };
    (at.0, TextRange::new(start, at.1.end()))
}

/// Where `token`, in what `node` is of, is written, and whether a macro wrote it.
pub(super) fn written(db: &RootDatabase, spans: &Spans, node: &InFile<SyntaxNode>, token: &SyntaxToken) -> (At, bool) {
    match node.file_id.macro_file() {
        Some(call) => {
            let within = Expansion { db, spans, call };
            (within.written(token), !within.writers(token).is_empty())
        }
        None => ((node.file_id.original_file(db).file_id(db), token.text_range()), false),
    }
}

/// rust-analyzer can't tell what a call names.
struct NoAnswer;

/// The method that the call `id` is of: a trait's own, whatever `impl` has it.
fn of_method(of: &Of<'_>, id: ExprId, out: &mut Found) -> Result<Option<CallableDefId>, NoAnswer> {
    let infer = stores::infer(of.db, of.def, of.body, id).ok_or(NoAnswer)?;
    out.inferred = true;
    infer.method_resolution(id).map(|(f, _)| Some(f.into())).ok_or(NoAnswer)
}

/// The function or the constructor that `path` names, if it is one.
fn of_path(of: &Of<'_>, known: &Known, id: ExprId, path: &HirPath, out: &mut Found) -> Result<Option<CallableDefId>, NoAnswer> {
    // A name that a type gives is the item's own.
    let owners = last_name(path).and_then(|name| known.names.get(name));
    if path.type_anchor().is_none() {
        let mut resolver = of.def.resolver(of.db);
        let _ = resolver.update_to_inner_scope(of.db, of.def, id);
        match resolver.resolve_path_in_value_ns(of.db, path, of.body.expr_path_hygiene(id)) {
            Some(ResolveValueResult::ValueNs(value)) => {
                return Ok(match value {
                    ValueNs::FunctionId(f) => Some(f.into()),
                    ValueNs::StructId(s) => Some(s.into()),
                    ValueNs::EnumVariantId(v) => Some(v.into()),
                    // `Self(..)` is no path to the struct for clippy.
                    _ => None,
                });
            }
            // `Vec::new`, where only the `new` of a `Command` is listed.
            Some(ResolveValueResult::Partial(TypeNs::AdtId(ty), _))
                if owners.is_some_and(|of| !of.contains(&None) && !of.contains(&Some(ty))) =>
            {
                return Ok(None);
            }
            Some(ResolveValueResult::Partial(..)) | None => {}
        }
    }
    if owners.is_none() {
        return Ok(None);
    }
    let infer = stores::infer(of.db, of.def, of.body, id).ok_or(NoAnswer)?;
    out.inferred = true;
    match infer.assoc_resolutions_for_expr(id) {
        Some((CandidateId::FunctionId(f), _)) => return Ok(Some(f.into())),
        Some(_) => return Ok(None),
        None => {}
    }
    let ty = infer.expr_ty(id);
    match ty.inner().internee {
        TyKind::FnDef(item, _) => Ok(Some(item.0)),
        _ if is_unknown(ty) => Err(NoAnswer),
        _ => Ok(None),
    }
}

/// Whether a `macro_rules!` of a crate that isn't linted may write one of the names, or call a proc macro, which any lint may have something to say of.
pub(super) fn is_named_by_others(db: &RootDatabase, crates: &[Crate], wanted: &Wanted) -> bool {
    if wanted.is_empty() {
        return false;
    }
    let is_definition = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::MACRO_RULES | SyntaxKind::MACRO_DEF);
    let all = all_crates(db);
    let others = all.iter().filter(|k| !k.data(db).origin.is_lang() && !crates.contains(k));
    others.flat_map(|k| super::bodies::files_of(db, crate_def_map(db, *k))).any(|file| {
        let text = db.file_text(file.file_id(db)).text(db);
        // Most files define none, and aren't parsed.
        text.contains("macro_rules")
            && wanted.is_named_in(text)
            && ast::SourceFile::parse(text, ra_ap_syntax::Edition::CURRENT)
                .syntax_node()
                .descendants()
                .filter(is_definition)
                .any(|n| wanted.is_named_in(&n.text().to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(lint: Lint, paths: &[&str]) -> Wanted {
        let entry = |path: &&str| DisallowedPath { path: (*path).to_owned(), reason: None, replacement: None, allow_invalid: false };
        let mut config = Config::default();
        config.disallowed_methods = paths.iter().map(entry).collect();
        Wanted::new(vec![lint], [&config, &config].into_iter())
    }

    /// A body without a name isn't read, so a name counts wherever it is a word.
    #[test]
    fn a_name_is_seen_as_a_word() {
        let of = wanted(Lint::DisallowedMethods, &["std::time::Instant::now", "sleep"]);
        for text in ["Instant::now()", "a.r#now()", "sleep", "f(sleep,1)", "é.now()"] {
            assert!(of.is_named_in(text), "{text}");
        }
        for text in ["", "know()", "now_or_never()", "nowé()", "Instant"] {
            assert!(!of.is_named_in(text), "{text}");
        }
        assert_eq!(&*of.methods.ending_in("now"), [Arc::from("std::time::Instant::now")]);
    }

    /// What a proc macro writes is in no text, so its name counts too; an attribute's only where there is one.
    #[test]
    fn a_proc_macro_may_write_a_name() {
        let mut of = wanted(Lint::DisallowedMethods, &["sleep"]);
        of.calls.insert("nap".to_owned());
        of.attributes.insert("Error".to_owned());
        for text in ["m::nap!()", "use m::nap as doze;", "#[derive(Error)] struct E;"] {
            assert!(of.is_named_in(text), "{text}");
        }
        for text in ["snap!()", "Err(Error)"] {
            assert!(!of.is_named_in(text), "{text}");
        }
    }

    /// The lists cost nothing when the lint is off.
    #[test]
    fn a_list_counts_for_its_lint_alone() {
        assert!(!wanted(Lint::UnwrapUsed, &["a::now"]).is_named_in("now"));
    }
}
