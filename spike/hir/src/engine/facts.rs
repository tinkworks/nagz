//! tinkworks/nagz#9: the engine's answers kept in a file, so that a change is checked without an engine.
//!
//! An [`Index`] has a fact for every item of the workspace: the places in it that a lint fires on ([`Site`]), before any lint
//! level, and what the answer was derived from. [`build`] makes one with the engine. [`check`] needs only the files' text: it
//! finds which facts a change leaves true ([`change::red`]), puts their sites where they are now and applies the levels of now.
//! A fact that may have changed is unknown: nothing is said and the item is counted. [`update`] infers those alone and keeps
//! the rest, and `verify` compares its bytes with those of a new index.
//!
//! An index is used only under its own key ([`key`]): the toolchain, the flags, the manifests, the lockfile. With another key,
//! or a file that doesn't read back whole, there are no facts and the reason is said.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hir_def::expr_store::Body;
use hir_def::hir::Expr;
use hir_def::nameres::crate_def_map;
use hir_def::{AdtId, DefWithBodyId, EnumId, FunctionId, HasModule, ItemContainerId, Lookup, ModuleDefId, TraitId};
use hir_ty::InferenceResult;
use hir_ty::next_solver::{Ty, TyKind};
use ide_db::RootDatabase;
use ide_db::base_db::{Crate, all_crates};
use ra_ap_hir_def as hir_def;
use ra_ap_hir_expand as hir_expand;
use ra_ap_hir_ty as hir_ty;
use ra_ap_ide_db as ide_db;
use ra_ap_rustc_type_ir::inherent::IntoKind;
use ra_ap_syntax::{AstNode, SourceFile, SyntaxNode, TextRange, TextSize};
use ra_ap_vfs::FileId;

use super::{Engine, Finding, Levels, Lint, Spot, candidates, crate_bodies, crate_enums, enum_spots, spots};
use change::Red;
use outline::{Outline, Places, hash};

pub mod change;
pub mod outline;
#[cfg(test)]
mod props;
pub mod scripts;
pub mod silent;
pub mod store;

pub type Files = BTreeMap<String, Arc<Outline>>;
pub type Texts = BTreeMap<String, String>;

/// Where a lint fires, as a token of a unit. White space and comments don't move it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    /// The root file of the crate that it is a finding in: a file that two crates have can be one in only one of them.
    pub root: String,
    pub file: String,
    pub unit: u32,
    pub token: u32,
    pub lint: Lint,
    pub message: String,
}

/// What the engine said of one unit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fact {
    /// Whether it said anything: rust-analyzer can panic.
    pub known: bool,
    pub sites: Vec<Site>,
    /// The units that its answer came from and its text need not name: the number of a file among the index's, and the unit's.
    pub reads: Vec<(u32, u32)>,
    /// The functions that its bodies call by a method's name or at the end of a path, once macros are expanded, and that its text
    /// doesn't say: a macro of any crate wrote them. Which function one means can change with what an `impl` gains.
    pub calls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Index {
    pub key: BTreeMap<String, String>,
    /// Where a change can do anything: the sources of build scripts and procedural macros, and of what they use.
    pub always: Vec<String>,
    /// The traits of the crates outside the workspace: an import of one can give a method call another meaning.
    pub external_traits: BTreeSet<String>,
    /// The macros of those crates but for std's, derives and attributes too: where one has the name of one of std's, which of the
    /// two a call means isn't known without resolving it.
    pub external_macros: BTreeSet<String>,
    /// The files that `include!` and `include_str!` name.
    pub includes: BTreeMap<String, u128>,
    pub files: Files,
    pub packages: Vec<Package>,
    /// By unit, in the order of its file's.
    pub facts: BTreeMap<String, Vec<Fact>>,
}

/// A package of the workspace. The key has every manifest, but a new example or test is a crate without one's change: it can
/// name what no other crate of the package could, in its own file, which is new too.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Package {
    /// Its directory, with a `/` at the end unless it is the root.
    pub dir: String,
    /// The crates that its code can name, as it names them, and the packages of each: none for one outside of the workspace,
    /// more than one where two crates of the package call different ones so.
    pub names: BTreeMap<String, BTreeSet<u32>>,
    /// The packages whose items its code can name, by number: what it depends on, and what those do.
    pub sees: Vec<u32>,
}

pub fn package_of(packages: &[Package], path: &str) -> Option<usize> {
    let around = packages.iter().enumerate().filter(|(_, p)| path.starts_with(p.dir.as_str()));
    around.max_by_key(|(_, p)| p.dir.len()).map(|(n, _)| n)
}

/// What there is to compare with an index: the workspace as it is now.
pub struct Now {
    pub key: BTreeMap<String, String>,
    pub texts: Texts,
    pub files: Files,
    pub includes: BTreeMap<String, u128>,
    /// The directories that have a manifest.
    pub packages: Vec<String>,
}

impl Now {
    /// The files' outlines: an index's own where the text is the same.
    pub fn new(key: BTreeMap<String, String>, texts: Texts, old: Option<&Index>, read: impl Fn(&str) -> Option<Vec<u8>>) -> Now {
        let same = |path: &String, text: &String| {
            let had = old?.files.get(path)?;
            (had.text == hash([text])).then(|| Arc::clone(had))
        };
        let mut files: Files = BTreeMap::new();
        let mut rest: Texts = BTreeMap::new();
        for (path, text) in &texts {
            match same(path, text) {
                Some(had) => _ = files.insert(path.clone(), had),
                None => _ = rest.insert(path.clone(), text.clone()),
            }
        }
        files.extend(outline::outlines(&rest).into_iter().map(|(path, o)| (path, Arc::new(o))));
        let names: BTreeSet<&String> = files.values().flat_map(|o| &o.includes).map(|(file, _)| file).collect();
        // A file that isn't there has a fingerprint too: one that comes is a change.
        let print = |name: &String| (name.clone(), read(name).map_or(0, |bytes| hash([bytes])));
        let includes = names.into_iter().filter(|n| !texts.contains_key(*n)).map(print).collect();
        Now { key, texts, files, includes, packages: Vec::new() }
    }
}

/// The facts of the units that `wanted` says, and whether their unit exists: what [`build`] and [`update`] have the engine do.
struct Asked {
    file: String,
    unit: u32,
    sites: Vec<Site>,
    reads: Vec<(u32, u32)>,
    calls: Vec<String>,
    known: bool,
}

/// What a body or an enum needs to become part of a fact.
struct Cx<'a> {
    files: &'a Files,
    names: &'a HashMap<FileId, String>,
    places: &'a HashMap<&'a str, Places>,
    numbers: &'a HashMap<&'a str, u32>,
    ours: &'a HashSet<Crate>,
}

impl<'a> Cx<'a> {
    fn unit(&self, (file, at): (FileId, TextSize)) -> Option<(&'a str, u32, u32)> {
        let name = self.names.get(&file)?.as_str();
        let (unit, token) = self.places.get(name)?.at(at)?;
        Some((name, unit, token))
    }

    fn sites(&self, root: &str, spots: &[Spot], out: &mut Vec<Site>) {
        out.extend(spots.iter().filter_map(|s| {
            let (file, unit, token) = self.unit((s.file, s.text.start()))?;
            Some(Site { root: root.to_owned(), file: file.to_owned(), unit, token, lint: s.lint, message: s.message.clone() })
        }));
    }

    /// A body's sites, its nested items', and the units its inference met.
    fn body(&self, db: &RootDatabase, root: &str, def: DefWithBodyId, sites: &mut Vec<Site>, met: &mut Met) {
        self.sites(root, spots(db, def), sites);
        let reads = &mut met.items;
        for (_, expr) in Body::of(db, def).exprs() {
            match expr {
                Expr::MethodCall { method_name, .. } => _ = met.calls.insert(method_name.as_str().to_owned()),
                // `<S>::f` has one segment and its type.
                Expr::Path(path) if path.segments().len() > 1 || path.type_anchor().is_some() => {
                    met.calls.extend(path.segments().last().map(|s| s.name.as_str().to_owned()));
                }
                _ => {}
            }
        }
        let infer = InferenceResult::of(db, def);
        let tys = infer.expression_types().map(|(_, t)| t).chain(infer.pattern_types().map(|(_, t)| t));
        let tys = tys.chain(infer.binding_types().map(|(_, t)| t));
        let mut seen: HashSet<Ty<'_>> = HashSet::new();
        for ty in tys {
            self.ty(db, ty, &mut seen, reads);
        }
        for (id, _) in infer.expression_types() {
            for adjustment in infer.expr_adjustment(id).into_iter().flatten() {
                self.ty(db, adjustment.target.as_ref(), &mut seen, reads);
            }
            if let Some((f, _)) = infer.method_resolution(id) {
                self.function(db, f, reads);
            }
            if let Some((hir_ty::method_resolution::CandidateId::FunctionId(f), _)) = infer.assoc_resolutions_for_expr(id) {
                self.function(db, f, reads);
            }
        }
        let inner = candidates(db, def);
        inner.enums.iter().for_each(|&e| self.sites(root, enum_spots(db, e), sites));
        inner.nested.iter().for_each(|&def| self.body(db, root, def, sites, met));
    }

    fn function(&self, db: &RootDatabase, f: FunctionId, reads: &mut HashSet<ItemId>) {
        if let ItemContainerId::TraitId(t) = f.lookup(db).container {
            self.item(db, ItemId::Trait(t), reads);
        }
        self.item(db, ItemId::Function(f), reads);
    }

    fn item(&self, db: &RootDatabase, item: ItemId, reads: &mut HashSet<ItemId>) {
        if self.ours.contains(&item.krate(db)) {
            reads.insert(item);
        }
    }

    fn ty<'db>(&self, db: &'db RootDatabase, ty: Ty<'db>, seen: &mut HashSet<Ty<'db>>, reads: &mut HashSet<ItemId>) {
        if !seen.insert(ty) {
            return;
        }
        for part in ty.walk().filter_map(|p| p.ty()) {
            match part.kind() {
                TyKind::Adt(adt, _) => self.item(db, ItemId::Adt(adt.def_id()), reads),
                TyKind::FnDef(id, _) => {
                    if let hir_def::CallableDefId::FunctionId(f) = id.0 {
                        self.function(db, f, reads);
                    }
                }
                TyKind::Dynamic(..) => {
                    if let Some(t) = part.dyn_trait() {
                        self.item(db, ItemId::Trait(t), reads);
                    }
                }
                TyKind::Alias(..) => {
                    for bound in part.impl_trait_bounds(db).into_iter().flatten() {
                        if let hir_ty::next_solver::ClauseKind::Trait(bound) = bound.kind().skip_binder() {
                            self.item(db, ItemId::Trait(bound.def_id().0), reads);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Those of the names that the unit's text doesn't have where it can call them.
    fn unsaid(&self, calls: HashSet<String>, (file, unit): (&str, u32)) -> Vec<String> {
        let unit = &self.files[file].units[unit as usize];
        let said: HashSet<&String> = unit.dotted.iter().chain(&unit.body_mentions).collect();
        calls.into_iter().filter(|c| !said.contains(c)).collect()
    }

    fn reads(&self, db: &RootDatabase, items: HashSet<ItemId>, not: (&str, u32)) -> Vec<(u32, u32)> {
        let units = items.into_iter().filter_map(|i| self.unit(i.written(db))).filter(|(f, u, _)| (*f, *u) != not);
        let units: BTreeSet<(u32, u32)> = units.map(|(file, unit, _)| (self.numbers[file], unit)).collect();
        units.into_iter().collect()
    }
}

/// What a body met.
#[derive(Default)]
struct Met {
    items: HashSet<ItemId>,
    calls: HashSet<String>,
}

/// An item that a fact can come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ItemId {
    Adt(AdtId),
    Trait(TraitId),
    Function(FunctionId),
}

impl ItemId {
    fn krate(self, db: &RootDatabase) -> Crate {
        match self {
            ItemId::Adt(a) => a.krate(db),
            ItemId::Trait(t) => t.krate(db),
            ItemId::Function(f) => f.krate(db),
        }
    }

    fn written(self, db: &RootDatabase) -> (FileId, TextSize) {
        let (file, range) = match self {
            ItemId::Adt(AdtId::StructId(s)) => (s.lookup(db).id.file_id, s.lookup(db).id.to_range(db)),
            ItemId::Adt(AdtId::EnumId(e)) => (e.lookup(db).id.file_id, e.lookup(db).id.to_range(db)),
            ItemId::Adt(AdtId::UnionId(u)) => (u.lookup(db).id.file_id, u.lookup(db).id.to_range(db)),
            ItemId::Trait(t) => (t.lookup(db).id.file_id, t.lookup(db).id.to_range(db)),
            ItemId::Function(f) => (f.lookup(db).id.file_id, f.lookup(db).id.to_range(db)),
        };
        original(db, file, range)
    }
}

fn original(db: &RootDatabase, file: hir_expand::HirFileId, range: TextRange) -> (FileId, TextSize) {
    let at = hir_expand::InFile::new(file, range).original_node_file_range_rooted(db);
    // The first token, not what the node starts with, says which unit it is in: they are the same unit.
    (at.file_id.file_id(db), at.range.start())
}

fn body_written(db: &RootDatabase, def: DefWithBodyId) -> (FileId, TextSize) {
    let (file, range) = match def {
        DefWithBodyId::FunctionId(f) => (f.lookup(db).id.file_id, f.lookup(db).id.to_range(db)),
        DefWithBodyId::ConstId(c) => (c.lookup(db).id.file_id, c.lookup(db).id.to_range(db)),
        DefWithBodyId::StaticId(s) => (s.lookup(db).id.file_id, s.lookup(db).id.to_range(db)),
        DefWithBodyId::VariantId(v) => (v.lookup(db).id.file_id, v.lookup(db).id.to_range(db)),
    };
    original(db, file, range)
}

impl Engine {
    /// The facts of the units that `wanted` says, or of all, from what the engine infers.
    ///
    /// Beside them, what the engine couldn't look at and no unit stands for.
    fn facts(&mut self, now: &Now, wanted: Option<&Red>) -> (BTreeMap<String, Vec<Fact>>, Vec<String>) {
        let numbers: HashMap<&str, u32> = now.files.keys().map(String::as_str).zip(0..).collect();
        let places = places(now);
        let ours: HashSet<Crate> = self.crates().into_iter().collect();
        let cx = Cx { files: &now.files, names: &self.names, places: &places, numbers: &numbers, ours: &ours };
        let wants = |file: &str, unit: u32| wanted.is_none_or(|red| red.has(file, unit));
        let names = &self.names;
        let root = |db: &RootDatabase, krate: Crate| names[&krate.data(db).root_file_id].as_str();
        let (bodies, no_map) =
            self.each(&self.crates(), |db, krate, out| out.extend(crate_bodies(db, krate).iter().map(|&def| (krate, def))));
        let (enums, no_enums) = self.each(&self.crates(), |db, krate, out| out.extend(crate_enums(db, krate).iter().map(|&e| (krate, e))));
        let of_body = |db: &RootDatabase, (krate, def): (Crate, DefWithBodyId), out: &mut Vec<Asked>| {
            let Some((file, unit, _)) = cx.unit(body_written(db, def)).filter(|(f, u, _)| wants(f, *u)) else { return };
            let (mut sites, mut met) = (Vec::new(), Met::default());
            cx.body(db, root(db, krate), def, &mut sites, &mut met);
            let calls = cx.unsaid(met.calls, (file, unit));
            out.push(Asked { file: file.to_owned(), unit, sites, reads: cx.reads(db, met.items, (file, unit)), calls, known: true });
        };
        let of_enum = |db: &RootDatabase, (krate, id): (Crate, EnumId), out: &mut Vec<Asked>| {
            let Some((file, unit, _)) = cx.unit(ItemId::Adt(id.into()).written(db)).filter(|(f, u, _)| wants(f, *u)) else { return };
            let mut sites = Vec::new();
            cx.sites(root(db, krate), enum_spots(db, id), &mut sites);
            out.push(Asked { file: file.to_owned(), unit, sites, reads: Vec::new(), calls: Vec::new(), known: true });
        };
        let (mut asked, no_body) = self.each(&bodies, of_body);
        let (large, no_enum) = self.each(&enums, of_enum);
        asked.extend(large);
        let unknown = |at: Option<(&str, u32, u32)>| {
            let (file, unit, _) = at?;
            Some(Asked { file: file.to_owned(), unit, sites: Vec::new(), reads: Vec::new(), calls: Vec::new(), known: false })
        };
        // What rust-analyzer panicked on: where it is written, if it can say that.
        let place = |f: &(dyn Fn(&RootDatabase) -> (FileId, TextSize) + Sync)| self.on_a_thread(f).ok();
        let mut missing = self.no_crates(no_map.into_iter().chain(no_enums));
        let mut give_up = |at: Option<Asked>, what: String| match at {
            Some(at) => asked.push(at),
            None => missing.push(what),
        };
        for ((_, def), why) in no_body {
            give_up(place(&|db| body_written(db, def)).and_then(|at| unknown(cx.unit(at))), format!("the body {def:?}: {why}"));
        }
        for ((_, e), why) in no_enum {
            give_up(place(&|db| ItemId::Adt(e.into()).written(db)).and_then(|at| unknown(cx.unit(at))), format!("the enum {e:?}: {why}"));
        }
        // What rust-analyzer has and the walk doesn't: under a link to a directory, or in a hidden one.
        let unseen: BTreeSet<&String> = self.names.values().filter(|name| !now.files.contains_key(*name)).collect();
        missing.extend(unseen.into_iter().map(|name| format!("{name}: it is under a link or in a hidden directory")));
        missing.extend(self.unread());

        let blank = |o: &Arc<Outline>| vec![Fact { known: true, ..Fact::default() }; o.units.len()];
        let mut facts: BTreeMap<String, Vec<Fact>> = now.files.iter().map(|(path, o)| (path.clone(), blank(o))).collect();
        for a in asked {
            let fact = &mut facts.get_mut(&a.file).expect("a file of now")[a.unit as usize];
            fact.known &= a.known;
            fact.sites.extend(a.sites);
            fact.reads.extend(a.reads);
            fact.calls.extend(a.calls);
        }
        for fact in facts.values_mut().flatten() {
            fact.sites.sort();
            fact.sites.dedup();
            fact.reads.sort_unstable();
            fact.reads.dedup();
            fact.calls.sort();
            fact.calls.dedup();
        }
        (facts, missing)
    }

    /// The sources whose code runs while the workspace compiles.
    fn run_at_compile_time(&self) -> Vec<String> {
        let (names, ours): (_, HashSet<Crate>) = (&self.names, self.crates().into_iter().collect());
        let found = self.on_a_thread(|db| {
            let runs = |k: &Crate| {
                let kind = k.data(db).target_kind;
                kind.is_proc_macro() || matches!(kind, ide_db::base_db::TargetKind::BuildScript)
            };
            let mut todo: Vec<(Crate, bool)> = ours.iter().copied().filter(runs).map(|k| (k, true)).collect();
            let mut seen = HashSet::new();
            let mut out = BTreeSet::new();
            while let Some((krate, first)) = todo.pop() {
                let data = krate.data(db);
                let Some(root) = names.get(&data.root_file_id).filter(|_| seen.insert(krate)) else { continue };
                // A build script is one file, beside the package's other directories.
                let script = first && !data.target_kind.is_proc_macro();
                let dir = root.rfind('/').map_or("", |at| &root[..=at]);
                out.insert(if script { root.clone() } else { dir.to_owned() });
                todo.extend(data.dependencies.iter().map(|d| (d.crate_id, false)).filter(|(k, _)| ours.contains(k)));
            }
            out.into_iter().collect()
        });
        found.expect("crate data is there")
    }

    /// The packages in these directories, by what their crates depend on. A directory without a crate of the workspace has
    /// none: another workspace's, whose files are in none of these packages.
    fn packages(&self, dirs: &[String]) -> Vec<Package> {
        let (names, ours): (_, HashSet<Crate>) = (&self.names, self.crates().into_iter().collect());
        let all: Vec<Package> = dirs.iter().map(|dir| Package { dir: dir.clone(), ..Package::default() }).collect();
        let found = self.on_a_thread(|db| {
            let of = |k: Crate| Some(package_of(&all, names.get(&k.data(db).root_file_id)?)?);
            let mut sees = vec![(BTreeMap::<String, BTreeSet<u32>>::new(), BTreeSet::new()); all.len()];
            for &krate in &ours {
                let Some(from) = of(krate) else { continue };
                let deps = krate.transitive_deps(db);
                for dep in &krate.data(db).dependencies {
                    let to = Some(dep.crate_id).filter(|k| ours.contains(k)).and_then(of).and_then(|n| u32::try_from(n).ok());
                    sees[from].0.entry(dep.name.to_string()).or_default().extend(to);
                }
                sees[from].1.extend(deps.into_iter().filter(|k| ours.contains(k)).filter_map(of).filter_map(|n| u32::try_from(n).ok()));
                sees[from].1.insert(u32::try_from(from).expect("fewer packages"));
            }
            sees
        });
        let sees = found.expect("crate data is there");
        all.into_iter().zip(sees).map(|(p, (names, sees))| Package { names, sees: sees.into_iter().collect(), ..p }).collect()
    }

    /// The names of the traits and of the macros of the crates outside the workspace.
    fn external_names(&self) -> (BTreeSet<String>, BTreeSet<String>) {
        let ours: HashSet<Crate> = self.crates().into_iter().collect();
        let others: Vec<Crate> =
            self.on_a_thread(|db| all_crates(db).iter().copied().filter(|k| !ours.contains(k)).collect()).expect("crates");
        let (names, _) = self.each(&others, |db, krate, out| {
            let of_std = |k: Crate| k.data(db).origin.is_lang();
            for (_, module) in crate_def_map(db, krate).modules() {
                out.extend(module.scope.declarations().filter_map(|item| match item {
                    ModuleDefId::TraitId(t) => Some((true, super::trait_name(db, t))),
                    _ => None,
                }));
                // Under every name that a module gives one, but not std's own by another way.
                let macros = module.scope.macros().filter(|(_, m)| !of_std(m.def.krate(db)));
                out.extend(macros.map(|(name, _)| (false, name.as_str().to_owned())));
            }
        });
        let (traits, macros): (Vec<_>, Vec<_>) = names.into_iter().partition(|(is_trait, _)| *is_trait);
        let names = |of: Vec<(bool, String)>| of.into_iter().map(|(_, name)| name).collect();
        (names(traits), names(macros))
    }
}

fn places(now: &Now) -> HashMap<&str, Places> {
    let files: Vec<_> = now.files.iter().collect();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let one = |part: &[(&'_ String, &Arc<Outline>)]| -> Vec<Places> {
        part.iter().map(|(p, o)| Places::of(&outline::parse(&now.texts[*p]), o)).collect()
    };
    std::thread::scope(|s| {
        let parts = files.chunks(files.len().div_ceil(threads).max(1));
        let threads: Vec<_> = parts.map(|part| s.spawn(move || one(part))).collect();
        let places = threads.into_iter().flat_map(|t| t.join().expect("the parser doesn't panic"));
        files.iter().map(|(p, _)| p.as_str()).zip(places).collect()
    })
}

/// A whole index of the workspace that `engine` holds, whose text is `now`'s, and what the engine couldn't look at: with any of
/// that the index calls more clean than is known, and must not be kept.
pub fn build(engine: &mut Engine, now: &Now) -> (Index, Vec<String>) {
    let (facts, missing) = engine.facts(now, None);
    let (external_traits, external_macros) = engine.external_names();
    let index = Index {
        key: now.key.clone(),
        always: engine.run_at_compile_time(),
        external_traits,
        external_macros,
        packages: engine.packages(&now.packages),
        includes: now.includes.clone(),
        files: now.files.clone(),
        facts,
    };
    (index, missing)
}

/// The index of `now` from an older one: only the red facts are inferred. With what [`build`] gives beside it.
pub fn update(engine: &mut Engine, old: &Index, now: &Now, red: &Red) -> (Index, Vec<String>) {
    let (mut facts, missing) = engine.facts(now, Some(red));
    let old_paths: Vec<&String> = old.files.keys().collect();
    let numbers: HashMap<&str, u32> = now.files.keys().map(String::as_str).zip(0..).collect();
    // Where each unit of the old index is now.
    let moved: HashMap<&str, Vec<Option<u32>>> =
        old.files.iter().filter_map(|(path, was)| Some((path.as_str(), moves(was, now.files.get(path)?)))).collect();
    let at = |file: &str, unit: u32| moved.get(file)?[unit as usize];
    for (path, had) in &old.facts {
        for (n, fact) in (0..).zip(had) {
            let Some(unit) = at(path, n).filter(|u| !red.has(path, *u)) else { continue };
            let read = |&(f, u): &(u32, u32)| {
                let file = old_paths[f as usize].as_str();
                Some((numbers[file], at(file, u)?))
            };
            let site = |s: &Site| Some(Site { unit: at(&s.file, s.unit)?, ..s.clone() });
            let mut reads: Vec<_> = fact.reads.iter().filter_map(read).collect();
            reads.sort_unstable();
            let mut sites: Vec<_> = fact.sites.iter().filter_map(site).collect();
            sites.sort();
            facts.get_mut(path).expect("a file of now")[unit as usize] =
                Fact { known: fact.known, sites, reads, calls: fact.calls.clone() };
        }
    }
    let index = Index {
        key: now.key.clone(),
        always: engine.run_at_compile_time(),
        external_traits: old.external_traits.clone(),
        external_macros: old.external_macros.clone(),
        packages: engine.packages(&now.packages),
        includes: now.includes.clone(),
        files: now.files.clone(),
        facts,
    };
    (index, missing)
}

fn moves(was: &Outline, now: &Outline) -> Vec<Option<u32>> {
    let keys: HashMap<&str, u32> = now.units.iter().map(|u| u.key.as_str()).zip(0..).collect();
    was.units.iter().map(|u| keys.get(u.key.as_str()).copied()).collect()
}

/// The findings of the facts that are still true, at their places now and by the lint levels of now.
pub fn check(old: &Index, now: &Now, red: &Red) -> BTreeSet<Finding> {
    if red.all.is_some() {
        return BTreeSet::new();
    }
    // By the file they are in: each is parsed once.
    let mut sites: BTreeMap<&str, Vec<&Site>> = BTreeMap::new();
    for (path, facts) in old.facts.iter().filter(|(p, f)| now.files.contains_key(*p) && f.iter().any(|f| !f.sites.is_empty())) {
        let units = moves(&old.files[path], &now.files[path]);
        let known = facts.iter().zip(units).filter(|(_, unit)| unit.is_some_and(|unit| !red.has(path, unit)));
        known.flat_map(|(f, _)| &f.sites).for_each(|s| sites.entry(&s.file).or_default().push(s));
    }
    let loads = loads(&now.files);
    let files: Vec<_> = sites.into_iter().filter_map(|(file, sites)| Some((file, now.files.get(file)?, sites))).collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut trees = Trees { now, parsed: HashMap::new(), outer: HashMap::new(), lines: HashMap::new(), loads: &loads };
        let mut found = Vec::new();
        while let Some((file, outline, sites)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            let units = moves(&old.files[*file], outline);
            for site in sites {
                let Some(at) =
                    units[site.unit as usize].and_then(|unit| outline::offset(trees.tree(file), &outline.units[unit as usize], site.token))
                else {
                    continue;
                };
                if !trees.allowed(file, at, &site.root, site.lint) {
                    let (line, col) = trees.line_col(file, at);
                    found.push(((*file).to_owned(), line, col, site.lint.name(), site.message.clone()));
                }
            }
        }
        found
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(files.len().div_ceil(8));
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        threads.into_iter().flat_map(|t| t.join().expect("the parser doesn't panic")).collect()
    })
}

/// What of `red` has no answer: all but the units in which no lint can fire, by the text of now ([`silent`]). Those have no
/// finding, whatever their facts are. The facts of the index are still not theirs: [`check`] and [`update`] take `red` itself.
pub fn unanswered(old: &Index, now: &Now, red: &Red) -> Red {
    if let Some(why) = &red.all {
        return Red { all: Some(why.clone()), ..Red::default() };
    }
    let taken = silent::taken(now.files.values().map(|o| &**o));
    let is_silent = |file: &str, unit: u32| {
        let names = &now.files[file].units[unit as usize].silent;
        names.as_ref().is_some_and(|names| !names.iter().any(|n| taken.contains(n.as_str()) || old.external_macros.contains(n)))
    };
    let left = |(file, units): (&String, &BTreeSet<u32>)| {
        let units: BTreeSet<u32> = units.iter().copied().filter(|&unit| !is_silent(file, unit)).collect();
        (!units.is_empty()).then(|| (file.clone(), units))
    };
    Red { all: None, units: red.units.iter().filter_map(left).collect(), edited: red.edited }
}

/// The silent items of an index that have a finding: none, if the rule is right.
pub fn not_silent(index: &Index, now: &Now) -> Vec<String> {
    let every = |(file, o): (&String, &Arc<Outline>)| (file.clone(), (0..).zip(&o.units).map(|(n, _)| n).collect());
    let red = unanswered(index, now, &Red { units: now.files.iter().map(every).collect(), ..Red::default() });
    let sites = index.facts.values().flatten().flat_map(|f| &f.sites).filter(|s| !red.has(&s.file, s.unit));
    sites.map(|s| format!("{} {} has a {}", s.file, now.files[&s.file].units[s.unit as usize].key, s.lint.name())).collect()
}

/// How many sites of the old index are on facts that aren't known now: what a check may have missed, by lint.
pub fn lost(old: &Index, now: &Now, red: &Red) -> BTreeMap<&'static str, usize> {
    let mut out = BTreeMap::new();
    for (path, facts) in &old.facts {
        let units = now.files.get(path).map(|o| moves(&old.files[path], o));
        for (n, fact) in facts.iter().enumerate() {
            if units.as_ref().and_then(|u| u[n]).is_none_or(|unit| red.has(path, unit)) {
                fact.sites.iter().for_each(|s| *out.entry(s.lint.name()).or_default() += 1);
            }
        }
    }
    out
}

/// Which declarations load a file: the file they are in, and where.
fn loads(files: &Files) -> HashMap<String, Vec<(String, u32)>> {
    let mut out: HashMap<String, Vec<(String, u32)>> = HashMap::new();
    for (path, outline) in files {
        for decl in &outline.mods {
            if let Some(file) = decl.files.iter().find(|f| files.contains_key(*f)) {
                out.entry(file.clone()).or_default().push((path.clone(), decl.start));
            }
        }
        for (file, unit) in outline.includes.iter().filter(|(f, _)| files.contains_key(f)) {
            out.entry(file.clone()).or_default().push((path.clone(), outline.units[*unit as usize].start));
        }
    }
    out
}

struct Trees<'a> {
    now: &'a Now,
    parsed: HashMap<String, SourceFile>,
    /// What the ways to load a file in a crate say of the lints, by the file and the crate's root.
    outer: HashMap<(String, String), Vec<Levels>>,
    /// Where each line of a file starts.
    lines: HashMap<String, Vec<usize>>,
    loads: &'a HashMap<String, Vec<(String, u32)>>,
}

impl Trees<'_> {
    fn line_col(&mut self, file: &str, at: TextSize) -> (u32, u32) {
        let starts = self
            .lines
            .entry(file.to_owned())
            .or_insert_with(|| std::iter::once(0).chain(self.now.texts[file].match_indices('\n').map(|(i, _)| i + 1)).collect());
        let line = starts.partition_point(|s| *s <= usize::from(at));
        let number = |n: usize| u32::try_from(n).expect("a file under 4 GB");
        (number(line), number(usize::from(at) - starts[line - 1] + 1))
    }

    fn tree(&mut self, file: &str) -> &SourceFile {
        self.parsed.entry(file.to_owned()).or_insert_with(|| outline::parse(&self.now.texts[file]))
    }

    fn chain(&mut self, file: &str, at: TextSize) -> Vec<SyntaxNode> {
        let tree = self.tree(file);
        let token = tree.syntax().token_at_offset(at).right_biased();
        token.map_or_else(Vec::new, |t| t.parent_ancestors().collect())
    }

    /// Whether the levels at a place allow the lint in the crate with this root, through one way at least to load the file.
    fn allowed(&mut self, file: &str, at: TextSize, root: &str, lint: Lint) -> bool {
        let mut inner = Levels::default();
        inner.read(self.chain(file, at).into_iter());
        let of = (file.to_owned(), root.to_owned());
        if !self.outer.contains_key(&of) {
            let mut ways = Vec::new();
            self.ways(file, root, Levels::default(), 0, &mut ways);
            // A file whose loader isn't found has its own levels.
            if ways.is_empty() {
                ways.push(Levels::default());
            }
            self.outer.insert(of.clone(), ways);
        }
        self.outer[&of].iter().all(|outer| inner.allow(outer, lint))
    }

    fn ways(&mut self, file: &str, root: &str, so_far: Levels, depth: usize, out: &mut Vec<Levels>) {
        if file == root {
            out.push(so_far);
            return;
        }
        if depth > 64 {
            return;
        }
        for (from, at) in self.loads.get(file).cloned().unwrap_or_default() {
            let mut levels = Levels { in_test: so_far.in_test, said: so_far.said.clone() };
            levels.read(self.chain(&from, at.into()).into_iter());
            self.ways(&from, root, levels, depth + 1, out);
        }
    }
}

/// The `.rs` files under a directory by their path from it, and the paths of the others. Not cargo's `target` nor hidden
/// directories, but for `.cargo`.
pub fn walk(root: &Path) -> Result<(Texts, Vec<String>), String> {
    let (mut texts, mut others) = (Texts::new(), Vec::new());
    let mut todo = vec![root.to_owned()];
    while let Some(dir) = todo.pop() {
        let say = |e: std::io::Error| format!("{}: {e}", dir.display());
        for entry in std::fs::read_dir(&dir).map_err(say)? {
            let entry = entry.map_err(say)?;
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            let kind = entry.file_type().map_err(say)?;
            if kind.is_dir() {
                let skipped = (name.starts_with('.') && name != ".cargo")
                    || (name == "target" && (dir == root || path.join("CACHEDIR.TAG").exists()));
                if !skipped {
                    todo.push(path);
                }
                continue;
            }
            let shown = path.strip_prefix(root).expect("under the root").display().to_string();
            if path.extension().is_some_and(|e| e == "rs") && !path.is_dir() {
                let bytes = std::fs::read(&path).map_err(|e| format!("{shown}: {e}"))?;
                // As rust-analyzer loads it: a place in one is a place in the other.
                texts.insert(shown, String::from_utf8_lossy(&bytes).replace("\r\n", "\n"));
            } else {
                others.push(shown);
            }
        }
    }
    others.sort();
    Ok((texts, others))
}

/// All that an answer depends on beside the sources, each part by its name so that a refusal can say which it is.
pub fn key(root: &Path, texts: &Texts, others: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut key = BTreeMap::new();
    // Another build can lint otherwise, or have another rust-analyzer.
    let program = std::env::current_exe().and_then(std::fs::read).map_err(|e| format!("this program: {e}"))?;
    key.insert("build of this program".to_owned(), format!("{:x}", hash([program])));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = std::process::Command::new(&rustc).arg("-vV").current_dir(root).output();
    let version = version.map_err(|e| format!("{}: {e}", rustc.display()))?;
    if !version.status.success() {
        return Err(format!("{} -vV failed: {}", rustc.display(), String::from_utf8_lossy(&version.stderr).trim()));
    }
    key.insert("the toolchain".to_owned(), String::from_utf8_lossy(&version.stdout).into_owned());
    // `CARGO_TARGET_<triple>_RUSTFLAGS` among them.
    let sets = |name: &str| {
        name.ends_with("RUSTFLAGS") || name.starts_with("CARGO_BUILD_") || name.starts_with("CARGO_PROFILE_") || name == "RUSTC_BOOTSTRAP"
    };
    let variables = std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned()));
    key.extend(variables.filter(|(name, value)| sets(name) && !value.is_empty()));
    // What cargo reads above the root and in its home.
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".cargo")));
    let above =
        root.ancestors().skip(1).flat_map(|d| ["Cargo.toml", "Cargo.lock", ".cargo/config.toml", ".cargo/config"].map(|f| d.join(f)));
    for path in above.chain(home.into_iter().flat_map(|h| ["config.toml", "config"].map(|f| h.join(f)))) {
        match std::fs::read(&path) {
            Ok(bytes) => _ = key.insert(path.display().to_string(), format!("{:x}", hash([bytes]))),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    // A package with a build script: what the script reads isn't known, so all of its files but the sources count.
    let scripts: Vec<&str> = texts.keys().filter_map(|p| p.strip_suffix("build.rs")).filter(|d| d.is_empty() || d.ends_with('/')).collect();
    let packages: Vec<&str> = others.iter().filter_map(|p| p.strip_suffix("Cargo.toml")).collect();
    let package = |path: &str| packages.iter().filter(|d| path.starts_with(**d)).max_by_key(|d| d.len()).copied();
    let counts = |path: &&String| {
        let name = path.rsplit('/').next().unwrap_or_default();
        matches!(name, "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml" | "clippy.toml" | ".clippy.toml")
            || path.contains(".cargo/")
            || package(path).is_some_and(|p| scripts.contains(&p))
    };
    for path in others.iter().filter(counts) {
        let bytes = std::fs::read(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        key.insert(path.clone(), format!("{:x}", hash([bytes])));
    }
    Ok(key)
}

/// How the key names the sources of a path dependency that is outside the root.
const OUTSIDE: &str = "source in ";

/// Puts the packages in these directories into a key: their sources aren't among the workspace's, and a fact can come from
/// them. All of them count, and their manifests.
pub fn outside<'d>(key: &mut BTreeMap<String, String>, dirs: impl IntoIterator<Item = &'d Path>) -> Result<(), String> {
    for dir in dirs {
        let (texts, others) = walk(dir)?;
        let manifests = others
            .iter()
            .filter(|p| p.ends_with("Cargo.toml"))
            .map(|p| Ok((p, std::fs::read_to_string(dir.join(p)).map_err(|e| format!("{p}: {e}"))?)));
        let manifests = manifests.collect::<Result<Vec<_>, String>>()?;
        let all = texts.iter().chain(manifests.iter().map(|(p, t)| (*p, t)));
        key.insert(format!("{OUTSIDE}{}", dir.display()), format!("{:x}", hash(all.flat_map(|(p, t)| [p, t]))));
    }
    Ok(())
}

/// The directories of [`outside`] that a key has.
pub fn outside_of(key: &BTreeMap<String, String>) -> Vec<PathBuf> {
    key.keys().filter_map(|k| k.strip_prefix(OUTSIDE)).map(PathBuf::from).collect()
}

/// Why an index can't be used here, if it can't.
pub fn other_key(old: &Index, now: &Now) -> Option<String> {
    let names: BTreeSet<&String> = old.key.keys().chain(now.key.keys()).collect();
    let differ: Vec<&str> = names.into_iter().filter(|n| old.key.get(*n) != now.key.get(*n)).map(String::as_str).collect();
    (!differ.is_empty()).then(|| format!("it was built with another {}", differ.join(", ")))
}
