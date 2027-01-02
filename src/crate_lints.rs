//! The lints whose answer is in a crate's other files: `missing_safety_doc` and `duplicate_mod`.
//!
//! They run on whole packages, after the lints that read one file, and only on packages where a scan of the text
//! finds something to look at. A file that no target of its package loads isn't compiled, so it has no finding here.

use crate::builds::NEVER;
use crate::cfg::MaybeSet;
use crate::files::{Files, Memory, normalize};
use crate::gated::ByMacro;
use crate::hidden::Tree;
use crate::krate::{Crate, Cut};
use crate::modtree::{Inherited, ModDecl};
use crate::needed::Whole;
use crate::outline::{Attrs, Item, Mod, Outline, Vis, may_have_path, may_need_safety_docs, outline_in};
use crate::safety_doc::Site;
use crate::source::predicate;
use crate::targets::{Kind, Target, built};
use crate::texts::{Texts, Wanted};
use crate::trail::Trail;
use crate::tree::on_threads;
use crate::{
    Cache, Config, Finding, deprecated, duplicate_mod, exported_items, gated, item_names, metavars, module_files, nesting, private_items,
    safety_doc, unused_imports,
};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A package: its directory and its levels.
pub(crate) type Package<'a> = (&'a Path, &'a Config);

/// A file, a line and a column.
pub(crate) type Place = (PathBuf, u32, u32);

/// A file that has been read.
pub(crate) struct Source<'a> {
    pub(crate) path: &'a Path,
    pub(crate) bytes: &'a [u8],
    /// The bytes' hash.
    pub(crate) key: &'a str,
    /// Its `mod name;`s.
    pub(crate) mods: &'a [ModDecl],
    /// [`crate::modtree::View::elsewhere`].
    pub(crate) elsewhere: bool,
}

/// The outlines of the packages' files. Two packages may set other names of other tools' ([`MaybeSet`]), and a file that a crate of each loads
/// may have other items in one, so those of each set are by themselves.
struct Outlines {
    /// Each set, and its outlines by path.
    sets: Vec<(MaybeSet, HashMap<PathBuf, Outline>)>,
    /// The set of each package.
    of: Vec<usize>,
}

impl Outlines {
    fn new(packages: &[Package<'_>]) -> Outlines {
        let mut sets: Vec<(MaybeSet, HashMap<PathBuf, Outline>)> = Vec::new();
        let mut set_of = |config: &Config| {
            let may = MaybeSet::of(&config.features);
            sets.iter().position(|(set, _)| *set == may).unwrap_or_else(|| {
                sets.push((may, HashMap::new()));
                sets.len() - 1
            })
        };
        let of = packages.iter().map(|(_, config)| set_of(config)).collect();
        Outlines { sets, of }
    }

    /// Those that the crates of `package` are made of.
    fn of(&self, package: usize) -> &HashMap<PathBuf, Outline> {
        &self.sets[self.of[package]].1
    }

    /// Loads each of `files`, which go with a package, unless its set has it.
    fn load(
        &mut self,
        files: impl Iterator<Item = (usize, PathBuf)>,
        mut load: impl FnMut(Vec<PathBuf>, &MaybeSet, &mut HashMap<PathBuf, Outline>),
    ) {
        let mut wanted = vec![BTreeSet::new(); self.sets.len()];
        for (package, file) in files {
            wanted[self.of[package]].insert(file);
        }
        for ((may, outlines), mut files) in self.sets.iter_mut().zip(wanted) {
            files.retain(|file| !outlines.contains_key(file));
            if !files.is_empty() {
                load(files.into_iter().collect(), may, outlines);
            }
        }
    }
}

/// A crate of a package.
struct Root {
    target: Target,
    config: Config,
    /// The package's place among those that are linted.
    package: usize,
}

impl Root {
    fn walk<'a>(&'a self, outlines: &'a Outlines, files: &Whole<'_>) -> Crate<'a> {
        let mut krate = Crate::walk(&self.target.root, &start(&self.target, &self.config), outlines.of(self.package), files, &files.cut);
        krate.may_be_set = outlines.sets[outlines.of[self.package]].0.clone();
        krate.edition_2015 = self.target.edition_2015;
        krate.builds = self.target.builds;
        krate.entry = self.target.entry;
        krate.harness = self.target.harness;
        krate.proc_macro = self.target.host && self.target.kind == Kind::Lib;
        krate
    }
}

/// The findings in every crate of `packages`, each once, by file. `sources` are the packages' files; one that a
/// `#[path]` loads from elsewhere is read. `made` has the outlines that this run made already, by the files' keys:
/// the cache gets the ones that are used, and `too_deep` the files that nest too deep for one. With the findings,
/// the places of the files' own `unused_async` and `single_element_loop` findings that a macro of their crates takes back.
pub(crate) fn lint_packages(
    packages: &[Package<'_>],
    sources: &[Source<'_>],
    made: HashMap<&str, Outline>,
    files: &Whole<'_>,
    cache: &mut Cache,
    threads: usize,
    too_deep: &mut BTreeSet<PathBuf>,
) -> (Vec<(PathBuf, Finding)>, HashSet<Place>) {
    let scans = on_threads(sources, threads, |s| {
        std::str::from_utf8(s.bytes).map_or((false, false), |text| (may_need_safety_docs(text), may_have_path(text)))
    });
    let dirs: HashMap<&Path, usize> = packages.iter().enumerate().map(|(i, (dir, _))| (*dir, i)).collect();
    let package_of = |file: &Path| file.ancestors().skip(1).find_map(|d| dirs.get(d).copied());
    let by_path: HashMap<&Path, &Source<'_>> = sources.iter().map(|s| (s.path, s)).collect();
    let mut outlines = Outlines::new(packages);
    let placed = |s: &Source<'_>| Some((package_of(s.path)?, s.path.to_path_buf()));
    let looked_at = sources.iter().zip(&scans).filter(|(_, scan)| scan.0 || scan.1).filter_map(|(s, _)| placed(s));
    let year_of = |file: &Path| package_of(file).map_or(2024, |p| packages[p].1.edition);
    let mut load = |paths: Vec<PathBuf>, may: &MaybeSet, outlines: &mut HashMap<PathBuf, Outline>| {
        too_deep.extend(load(paths, &by_path, &made, (&year_of, may), files, cache, threads, outlines));
    };
    outlines.load(looked_at, &mut load);
    let mut chosen = may_load_twice(sources, &outlines, files, &package_of);
    // What a crate exports decides some findings of any file, so every package is looked at.
    chosen.extend(0..packages.len());
    for s in sources {
        if let Some(package) = package_of(s.path)
            && outlines.of(package).get(s.path).is_some_and(|o| any_undocumented(&o.items, packages[package].1.check_private_items))
        {
            chosen.insert(package);
        }
    }
    // At once, where the rounds below would take one for each level of modules.
    outlines.load(sources.iter().filter_map(placed).filter(|(package, _)| chosen.contains(package)), &mut load);
    let roots: Vec<Root> = chosen
        .into_iter()
        .flat_map(|package| {
            let (dir, config) = packages[package];
            built(dir, files).into_iter().map(move |target| {
                let config = config.for_crate(target.host).without_crate_root();
                Root { target, config, package }
            })
        })
        .collect();
    // Each round reads the files that the one before found to be loaded, until every crate is whole.
    let mut crates = loop {
        let mut crates: Vec<Crate<'_>> = roots.iter().map(|root| root.walk(&outlines, files)).collect();
        for krate in &mut crates {
            krate.elsewhere = krate.modules.iter().map(|m| m.file).filter(|f| by_path.get(f).is_some_and(|s| s.elsewhere)).collect();
        }
        let of_each = roots.iter().zip(&crates).flat_map(|(root, c)| c.missing.iter().map(|file| (root.package, file.clone())));
        let missing: Vec<(usize, PathBuf)> = of_each.filter(|(package, file)| !outlines.of(*package).contains_key(file)).collect();
        if missing.is_empty() {
            break crates;
        }
        outlines.load(missing.into_iter(), &mut load);
    };
    // A crate may call the macros that its package's library exports.
    let mut own_macros: HashMap<usize, BTreeSet<&str>> = HashMap::new();
    for (root, krate) in roots.iter().zip(&crates).filter(|(_, krate)| !krate.own_macros.is_empty()) {
        own_macros.entry(root.package).or_default().extend(&krate.own_macros);
    }
    for (root, krate) in roots.iter().zip(&mut crates) {
        krate.own_macros.extend(own_macros.get(&root.package).into_iter().flatten());
    }
    let texts = Texts::new(files, Some((&by_path, &*cache)));
    let tree = Tree::new(files, &texts);
    // The names that each package's files are searched for: one set for all its crates, so that a file is scanned once.
    let names: Vec<OnceLock<Wanted>> = packages.iter().map(|_| OnceLock::new()).collect();
    let of_package = |package: usize| {
        let of_it = roots.iter().zip(&crates).filter(move |(root, _)| root.package == package);
        Wanted::new(of_it.flat_map(|(root, krate)| gated::unnamed(krate, &root.config)).collect())
    };
    let both: Vec<(&Root, &Crate<'_>)> = roots.iter().zip(&crates).collect();
    let found = on_threads(&both, threads, |(root, krate)| {
        let wanted = || names[root.package].get_or_init(|| of_package(root.package));
        let above = start(&root.target, &root.config);
        lint_crate(
            krate,
            &root.config,
            &Start { root: &root.target.root, above: &above, files, cut: &files.cut, outlines: outlines.of(root.package) },
            &texts,
            &tree,
            &wanted,
        )
    });
    for (key, of, scan) in texts.new_scans() {
        cache.insert_scan(key, of, scan);
    }
    let (mut sites, mut duplicates) = (Vec::new(), Vec::new());
    let mut by_macro = ByMacro::new();
    for (of_one, found, more) in found {
        sites.extend(of_one);
        duplicates.extend(found);
        for (place, taken) in more {
            *by_macro.entry(place).or_insert(true) &= taken;
        }
    }
    let mut out: Vec<(PathBuf, Finding)> = Vec::new();
    // Two crates that share a file find the same thing in it, perhaps at two levels.
    let mut known = BTreeSet::new();
    for (path, f) in safety_doc::settle(sites).into_iter().chain(duplicates) {
        // The names in this one's message are those that a build doesn't use, which another may use some of.
        let says = (f.lint == crate::Lint::UnusedImports).then(|| f.message.clone());
        if known.insert((path.clone(), f.line, f.column, f.lint, f.level, says)) {
            out.push((path, f));
        }
    }
    (out, by_macro.into_iter().filter(|(_, taken)| *taken).map(|(place, _)| place).collect())
}

/// Which of `candidates` are loaded by a crate of edition 2018 or later without a `pub mod` on the way: those where
/// clippy looks for `single_component_path_imports`. With them, the files that nest too deep to tell.
pub(crate) fn not_in_pub_modules(
    candidates: &[&Path],
    packages: &[Package<'_>],
    sources: &[Source<'_>],
    made: &HashMap<&str, Outline>,
    files: &Whole<'_>,
    cache: &mut Cache,
    threads: usize,
) -> (HashSet<PathBuf>, Vec<PathBuf>) {
    let dirs: HashMap<&Path, usize> = packages.iter().enumerate().map(|(i, (dir, _))| (*dir, i)).collect();
    let package_of = |file: &Path| file.ancestors().skip(1).find_map(|d| dirs.get(d).copied());
    let of: BTreeSet<usize> = candidates.iter().filter_map(|f| package_of(f)).collect();
    let by_path: HashMap<&Path, &Source<'_>> = sources.iter().map(|s| (s.path, s)).collect();
    let targets = of.into_iter().flat_map(|package| built(packages[package].0, files).into_iter().map(move |target| (package, target)));
    let roots: Vec<(usize, Target)> = targets.filter(|(_, t)| !t.edition_2015).collect();
    let (mut outlines, mut too_deep) = (Outlines::new(packages), Vec::new());
    let year_of = |file: &Path| package_of(file).map_or(2024, |p| packages[p].1.edition);
    loop {
        let walks = roots.iter().map(|(package, t)| Crate::walk(&t.root, &Attrs::default(), outlines.of(*package), files, &files.cut));
        let crates: Vec<Crate<'_>> = walks.collect();
        let of_each = roots.iter().zip(&crates).flat_map(|((package, _), c)| c.missing.iter().map(|file| (*package, file.clone())));
        let missing: Vec<(usize, PathBuf)> = of_each.filter(|(package, file)| !outlines.of(*package).contains_key(file)).collect();
        if missing.is_empty() {
            return (crates.iter().flat_map(private_files).collect(), too_deep);
        }
        outlines.load(missing.into_iter(), |paths, may, outlines| {
            too_deep.extend(load(paths, &by_path, made, (&year_of, may), files, cache, threads, outlines));
        });
    }
}

/// The files of `krate` that are a module with neither a `pub` nor a function around it.
fn private_files(krate: &Crate<'_>) -> HashSet<PathBuf> {
    let mut private = vec![false; krate.modules.len()];
    let mut out = HashSet::new();
    for (i, module) in krate.modules.iter().enumerate() {
        private[i] |= i == 0;
        if !private[i] {
            continue;
        }
        if i == 0 || krate.loads.iter().any(|l| l.module == i) {
            out.insert(module.file.to_path_buf());
        }
        for (item, children) in &module.children {
            if matches!(&module.items[*item], Item::Mod(m) if m.vis != Vis::Public) {
                for &child in children {
                    private[child] = true;
                }
            }
        }
    }
    out
}

/// The findings of a file that is a whole crate, `file` its parse. `None` where not all of its modules are walked.
pub(crate) fn lint_alone(text: &str, file: &ra_ap_syntax::SourceFile, config: &Config, above: &Inherited) -> Option<Vec<Finding>> {
    let root = PathBuf::from("lib.rs");
    let may = MaybeSet::of(&config.features);
    let one = crate::outline::outline_of(text, file, &may);
    let demands = || {
        exported_items::every().any(|lint| config.on.has(lint) && config.may_report(lint, above.attrs.iter()))
            || exported_items::may_name_one(text)
            || exported_items::may_write_one(text, exported_items::OF_CALLS)
    };
    if !may_need_safety_docs(text) && !waits_for_the_crate(&one.items) && !one.deprecates && !demands() {
        return Some(Vec::new());
    }
    let outlines = HashMap::from([(root.clone(), one)]);
    let files = Memory::new([(root.clone(), text.as_bytes().to_vec())]);
    let (cfgs, levels): (Vec<_>, Vec<_>) = above.attrs.iter().partition(|a| predicate(a).is_some());
    let cfg = cfgs.into_iter().filter_map(|a| predicate(a)).map(String::from).collect();
    let above = Attrs { levels: levels.into_iter().cloned().collect(), cfg, test: above.test, hidden: false };
    let cut = Cut::default();
    let mut krate = Crate::walk(&root, &above, &outlines, &files, &cut);
    krate.may_be_set = may;
    let (texts, wanted) = (Texts::new(&files, None), OnceLock::new());
    let wanted = || wanted.get_or_init(|| Wanted::new(gated::unnamed(&krate, config)));
    let start = Start { root: &root, above: &above, files: &files, cut: &cut, outlines: &outlines };
    let (sites, duplicates, _) = lint_crate(&krate, config, &start, &texts, &Tree::new(&files, &texts), &wanted);
    cut.files().is_empty().then(|| safety_doc::settle(sites).into_iter().chain(duplicates).map(|(_, f)| f).collect())
}

/// Whether `items` have a finding that waits for what the crate exports, or a module (`module_inception`, `inline_modules`):
/// without them and without a place for safety docs, a crate of one file has no finding of its own.
fn waits_for_the_crate(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Gated(_) | Item::Mod(_) | Item::Unused(_) => true,
        Item::Block { items, .. } => waits_for_the_crate(items),
        _ => false,
    })
}

/// How a crate is walked.
struct Start<'a> {
    root: &'a Path,
    /// What its root inherits.
    above: &'a Attrs,
    files: &'a dyn Files,
    cut: &'a Cut,
    /// The outlines that it was walked by.
    outlines: &'a HashMap<PathBuf, Outline>,
}

/// The places that may lack safety docs, and the modules that are loaded twice.
fn lint_crate<'w>(
    krate: &Crate<'_>,
    config: &Config,
    start: &Start<'_>,
    texts: &Texts<'_>,
    tree: &Tree<'_>,
    wanted: &dyn Fn() -> &'w Wanted,
) -> (Vec<Site>, Vec<(PathBuf, Finding)>, ByMacro) {
    let (mut sites, mut duplicates, mut by_macro) = (Vec::new(), Vec::new(), ByMacro::new());
    safety_doc::check(krate, config, &|path| texts.read(path).map(Cow::into_owned), &mut sites);
    duplicate_mod::check(krate, config, tree.root(), &mut duplicates);
    crate::work::metered("exports", || {
        gated::check(krate, config, texts, tree, wanted, None, &mut duplicates, &mut by_macro);
        item_names::module_inception(krate, config, &mut duplicates);
    });
    crate::work::metered("exported_items", || {
        let Some(made) = exported_items::outlines(krate, config, texts, start.outlines) else { return };
        let mut again = Crate::walk(start.root, start.above, &made.outlines, start.files, start.cut);
        again.edition_2015 = krate.edition_2015;
        again.builds = krate.builds;
        again.entry = krate.entry;
        again.harness = krate.harness;
        again.proc_macro = krate.proc_macro;
        again.may_be_set = krate.may_be_set.clone();
        again.elsewhere = again.modules.iter().map(|m| m.file).filter(|file| krate.elsewhere.contains(file)).collect();
        if made.of_calls {
            // `wanted` has the names of what the files write themselves.
            let of_calls = OnceLock::new();
            let wanted = || of_calls.get_or_init(|| Wanted::new(gated::unnamed(&again, config)));
            crate::work::metered("exports", || {
                gated::check(&again, config, texts, tree, &wanted, Some(exported_items::OF_CALLS), &mut duplicates, &mut by_macro);
            });
            crate::work::metered("crate_lints", || {
                safety_doc::check(&again, config, &|path| texts.read(path).map(Cow::into_owned), &mut sites);
            });
        }
        if made.exported {
            gated::check(&again, config, texts, tree, wanted, Some(exported_items::LINTS), &mut duplicates, &mut by_macro);
            crate::work::metered("private_items", || private_items::check(&again, config, texts, &mut duplicates));
        }
    });
    crate::work::metered("module_files", || module_files::check(krate, config, texts, tree.root(), &mut duplicates));
    crate::work::metered("macro_metavars", || metavars::check(krate, config, texts, &mut duplicates));
    crate::work::metered("deprecated", || deprecated::check(krate, config, texts, &mut duplicates));
    crate::work::metered("unused_imports", || unused_imports::check(krate, config, texts, tree, &mut duplicates));
    (sites, duplicates, by_macro)
}

/// The files that the `#[path]`s among `items` may name, for each `mod` by itself. A module's `mod`s are beside its
/// file or in the directory of its name, which only the walk knows, so `dirs` has both. False when an inline module
/// has a `#[path]`.
fn path_targets(items: &[Item], dirs: &[PathBuf], top: bool, files: &dyn Files, out: &mut Vec<BTreeSet<PathBuf>>) -> bool {
    let mut known = true;
    for item in items {
        match item {
            Item::Block { items, .. } => known &= path_targets(items, dirs, top, files, out),
            Item::Mod(Mod { items: Some(_), paths, .. }) if !paths.is_empty() => known = false,
            Item::Mod(Mod { items: Some(items), name, .. }) => {
                let dirs: Vec<PathBuf> = dirs.iter().map(|d| d.join(name)).collect();
                known &= path_targets(items, &dirs, false, files, out);
            }
            Item::Mod(m) => {
                // At a file's top level a `#[path]` starts from the file's own directory.
                let from = if top { &dirs[..1] } else { dirs };
                out.push(m.paths.iter().flat_map(|(_, path)| from.iter().map(move |d| normalize(&d.join(path), files))).collect());
            }
            _ => {}
        }
    }
    known
}

/// The packages where a file may be loaded twice, from the files with a `#[path]` and every file's `mod name;`s:
/// `#[path]` is common, as in `#[path = "x_tests.rs"] mod tests;`, and two loads of one file are rare. It may name
/// a package for nothing, since it doesn't know which crate a file is in.
fn may_load_twice(
    sources: &[Source<'_>],
    outlines: &Outlines,
    files: &dyn Files,
    package_of: &dyn Fn(&Path) -> Option<usize>,
) -> BTreeSet<usize> {
    let mut chosen = BTreeSet::new();
    let mut loaded: HashMap<PathBuf, usize> = HashMap::new();
    let dirs_of = |file: &Path| {
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        let inside = dir.join(file.file_stem().unwrap_or_default());
        [dir, inside]
    };
    for s in sources {
        let Some(package) = package_of(s.path) else { continue };
        let Some(outline) = outlines.of(package).get(s.path) else { continue };
        // By `mod`: the two places that one may name aren't two loads.
        let mut targets = Vec::new();
        let mut twice = !path_targets(&outline.items, &dirs_of(s.path), true, files, &mut targets);
        for target in targets.into_iter().flatten() {
            // A file of another package brings its own `mod`s, which that package's walk may not reach.
            twice |= package_of(&target) != Some(package);
            if let Some(other) = loaded.insert(target, package) {
                twice = true;
                chosen.insert(other);
            }
        }
        if twice {
            chosen.insert(package);
        }
    }
    let names: HashSet<&OsStr> = loaded.keys().flat_map(|f| [f.file_stem(), f.parent().and_then(Path::file_name)]).flatten().collect();
    for s in sources {
        for decl in s.mods.iter().filter(|d| d.path.is_none() && names.contains(OsStr::new(d.name.trim_start_matches("r#")))) {
            let name = decl.name.trim_start_matches("r#");
            for dir in dirs_of(s.path) {
                let dir = decl.inline.iter().fold(dir, |d, m| d.join(&m.name));
                for file in [dir.join(format!("{name}.rs")), dir.join(name).join("mod.rs")] {
                    if let Some(&other) = loaded.get(&normalize(&file, files)) {
                        chosen.insert(other);
                        chosen.extend(package_of(s.path));
                    }
                }
            }
        }
    }
    chosen
}

/// What a target's root inherits: an integration test is test code, and a target that cargo leaves out is in no build.
fn start(target: &Target, config: &Config) -> Attrs {
    let cfg = if target.is_built(&config.features) { Trail::new() } else { vec![NEVER.to_string()].into() };
    Attrs { test: target.test, cfg, ..Attrs::default() }
}

/// Can one of `items` be a `missing_safety_doc`, if the crate exports it?
fn any_undocumented(items: &[Item], private: bool) -> bool {
    items.iter().any(|item| match item {
        Item::Fn { undocumented: Some(u), .. } => u.public || private,
        Item::Trait { vis, undocumented, methods, .. } => {
            undocumented.is_some() || (!methods.is_empty() && (*vis == Vis::Public || private))
        }
        Item::Impl { methods, .. } => private || methods.iter().any(|u| u.public),
        Item::Mod(m) => m.items.as_ref().is_some_and(|items| any_undocumented(items, private)),
        Item::Block { items, .. } => any_undocumented(items, private),
        _ => false,
    })
}

/// Put the outlines of `paths` in `outlines`, from the cache, `made` or a parse. Each is read in the edition that `year_of` gives, where the
/// names of `may` may be set. A file that can't be read has an empty one, and so has one that nests too deep: the answer is which those are.
#[expect(clippy::too_many_arguments, reason = "what the two callers share")]
fn load(
    paths: Vec<PathBuf>,
    sources: &HashMap<&Path, &Source<'_>>,
    made: &HashMap<&str, Outline>,
    (year_of, may): (&(dyn Fn(&Path) -> u16 + Sync), &MaybeSet),
    files: &dyn Files,
    cache: &mut Cache,
    threads: usize,
    outlines: &mut HashMap<PathBuf, Outline>,
) -> Vec<PathBuf> {
    let known = &*cache;
    let read = on_threads(&paths, threads, |path| {
        let (bytes, mut key) = if let Some(s) = sources.get(path.as_path()) {
            (Cow::Borrowed(s.bytes), s.key.to_string())
        } else {
            let bytes = files.read(path)?;
            let key = Cache::bytes_key(&bytes);
            (Cow::Owned(bytes), key)
        };
        let text = std::str::from_utf8(&bytes).unwrap_or("");
        // In the edition of its package. The outline of an edition that reads the text as 2024 does is kept under the bytes'
        // key, as the lints of one file make it ([`crate::tree`]); another is kept apart.
        let year = year_of(path);
        let as_2024 = nesting::parses_as_2024(text, year);
        if !as_2024 {
            key = format!("{key}@{year}");
        }
        // So is one in which a name of another tool's may be set.
        let may = may.named_in(text);
        if !may.is_empty() {
            key = format!("{key}+{may}");
        }
        let is_made = as_2024 && may.is_empty();
        let ((outline, new), too_deep) = nesting::watch(|| match (known.outline(&key), made.get(key.as_str()).filter(|_| is_made)) {
            (Some(o), _) => (o.clone(), false),
            (None, Some(o)) => (o.clone(), true),
            (None, None) => (outline_in(text, year, &may), true),
        });
        Some((key, outline, new, too_deep))
    });
    let mut refused = Vec::new();
    for (path, r) in paths.into_iter().zip(read) {
        let (key, outline, new, too_deep) = r.unwrap_or_default();
        if too_deep {
            refused.push(path.clone());
        } else if new {
            cache.insert_outline(key, outline.clone());
        }
        outlines.insert(path, outline);
    }
    refused
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::{Cache, Config, Finding, Level, Lint, Memory, lint_files};
    use std::path::PathBuf;

    /// `lint`'s findings in a package of `files`, as `path:line`, on every machine: also in code that a `cfg` leaves out here.
    pub(crate) fn found(files: &[(&str, &str)], lint: Lint) -> Vec<String> {
        found_in(files, &[], lint, true)
    }

    /// [`found`] on this machine alone, as a run without `--check-cfg-off` has it.
    pub(crate) fn found_here(files: &[(&str, &str)], lint: Lint) -> Vec<String> {
        found_in(files, &[], lint, false)
    }

    /// [`found`] in a tree that has symbolic links too: the path of each and what it says.
    pub(crate) fn found_with_links(files: &[(&str, &str)], links: &[(&str, &str)], lint: Lint) -> Vec<String> {
        found_in(files, links, lint, true)
    }

    /// What the findings of [`found_here`] say.
    pub(crate) fn messages_here(files: &[(&str, &str)], lint: Lint) -> Vec<String> {
        findings_in(files, &[], lint, false).into_iter().map(|(_, f)| f.message).collect()
    }

    fn found_in(files: &[(&str, &str)], links: &[(&str, &str)], lint: Lint, check_cfg_off: bool) -> Vec<String> {
        findings_in(files, links, lint, check_cfg_off).into_iter().map(|(path, f)| format!("{path}:{}", f.line)).collect()
    }

    fn findings_in(files: &[(&str, &str)], links: &[(&str, &str)], lint: Lint, check_cfg_off: bool) -> Vec<(String, Finding)> {
        let manifest = ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n");
        let all = files.iter().chain(if files.iter().any(|f| f.0 == "Cargo.toml") { None } else { Some(&manifest) });
        let links = links.iter().map(|(p, to)| (PathBuf::from(p), PathBuf::from(to)));
        let memory = Memory::with_links(all.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())), links);
        let mut cache = Cache::default();
        let mut config = Config::with_every_preview();
        config.check_cfg_off = check_cfg_off;
        let first = lint_files(&memory, &config, &mut cache, 2);
        // From the cache, which went through its bytes, the answer is the same.
        let again = lint_files(&memory, &config, &mut Cache::from_bytes(&cache.to_bytes()), 1);
        assert_eq!(first.findings, again.findings);
        assert_eq!(again.hits, again.files);
        first.findings.into_iter().filter(|(_, f)| f.lint == lint).collect()
    }

    #[test]
    fn only_the_workspace_s_own_tests_directory_is_test_code() {
        // As real clippy 1.100.1 has it: a member's helper in `tests/` is not in a test, a `#[tokio::test]` is, and so is all
        // of the root package's `tests/`.
        let tests = "fn helper() { let foo = 1; }\n#[test]\nfn plain() { let foo = 1; }\n#[tokio::test]\nasync fn t() { let foo = 1; }\n";
        let files = [
            ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n[workspace]\nmembers = [\"m\"]\n"),
            ("src/lib.rs", ""),
            ("tests/it.rs", tests),
            ("m/Cargo.toml", "[package]\nname = \"m\"\nedition = \"2024\"\n"),
            ("m/src/lib.rs", ""),
            ("m/tests/it.rs", tests),
        ];
        assert_eq!(found(&files, Lint::DisallowedNames), ["m/tests/it.rs:1"]);
    }

    #[test]
    fn a_crate_s_levels_are_its_own_root_s() {
        let f = "pub unsafe fn f() {}\n";
        let lib = format!("#![allow(clippy::missing_safety_doc)]\n{f}");
        let files = [("src/lib.rs", lib.as_str()), ("tests/it.rs", f), ("examples/e.rs", f)];
        assert_eq!(found(&files, Lint::MissingSafetyDoc), ["examples/e.rs:1", "tests/it.rs:1"]);
    }

    #[test]
    fn a_file_in_two_crates_is_reported_once_and_one_in_none_is_not() {
        let files = [
            ("src/lib.rs", "pub mod m;\n"),
            ("src/main.rs", "mod m;\nfn main() {}\n"),
            ("src/m.rs", "pub unsafe fn f() {}\npub unsafe trait T {}\n"),
            ("src/orphan.rs", "pub unsafe fn f() {}\npub unsafe trait T {}\n"),
        ];
        assert_eq!(found(&files, Lint::MissingSafetyDoc), ["src/m.rs:1", "src/m.rs:2"]);
    }

    #[test]
    fn a_file_in_two_crates_is_reported_at_the_level_of_each() {
        let files = [
            ("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n"),
            ("src/lib.rs", "pub mod m;\n"),
            ("src/main.rs", "#![deny(clippy::missing_safety_doc)]\npub mod m;\nfn main() {}\n"),
            ("src/m.rs", "pub unsafe fn f() {}\n"),
        ];
        let memory = Memory::new(files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
        let report = lint_files(&memory, &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!(report.findings.iter().map(|(_, f)| f.level).collect::<Vec<_>>(), [Level::Warn, Level::Deny]);
    }

    #[test]
    fn the_crates_are_the_manifest_s() {
        let f = "pub unsafe fn f() {}\n";
        let of = |more: &str| {
            let manifest = format!("[package]\nname = \"a\"\nedition = \"2024\"\n{more}");
            let files = [
                ("Cargo.toml", manifest.as_str()),
                ("tests/it.rs", "mod common;\n"),
                ("tests/common.rs", f),
                ("lib.rs", "mod m;\npub use m::*;\n"),
                ("m.rs", f),
            ];
            found(&files, Lint::MissingSafetyDoc)
        };
        // Both `it`'s module and, by itself, a test.
        assert_eq!(of(""), ["tests/common.rs:1"]);
        assert_eq!(of("autotests = false\n[[test]]\nname = \"it\"\npath = \"tests/it.rs\"\n"), [""; 0]);
        assert_eq!(of("autotests = false\n[lib]\npath = \"lib.rs\"\n"), ["m.rs:1"]);
    }

    /// #197: clippy 1.100.1 reports each of these where the build script prints `docsrs`, and none where it doesn't (2026-12-26).
    #[test]
    fn code_under_another_tools_name_waits_for_whether_the_build_script_sets_it() {
        let code = "pub unsafe fn f() {}\npub mod m {\n    pub mod m {}\n}\npub async fn g() {}\npub struct S;\nimpl S {\n    pub unsafe fn h() {}\n}\n";
        let inline = format!("#[cfg(docsrs)]\npub mod here {{\n{code}}}\n#[cfg(docsrs)]\npub mod there;\n#[cfg(loom)]\npub mod never;\n");
        let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[lints.clippy]\nunused_async = \"warn\"\n";
        let prints = |line: &str| format!("fn main() {{\n    println!(\"cargo::{line}\");\n}}\n");
        let (sets, tells) = (prints("rustc-cfg=docsrs"), prints("rustc-check-cfg=cfg(docsrs)"));
        let of = |lint: Lint, script: &str| {
            let files = [("src/lib.rs", inline.as_str()), ("src/there.rs", code), ("src/never.rs", code), ("build.rs", script)];
            found(&[&files[..], &[("Cargo.toml", manifest)]].concat(), lint)
        };
        for (lint, lines) in [(Lint::MissingSafetyDoc, &[1, 8][..]), (Lint::ModuleInception, &[3]), (Lint::UnusedAsync, &[5])] {
            let in_lib = lines.iter().map(|line| format!("src/lib.rs:{}", line + 2));
            let both: Vec<String> = in_lib.chain(lines.iter().map(|line| format!("src/there.rs:{line}"))).collect();
            assert_eq!(of(lint, &sets), both, "{lint:?}");
            assert_eq!(of(lint, &tells), [""; 0], "{lint:?}");
            assert_eq!(of(lint, "fn main() {}\n"), [""; 0], "{lint:?}");
        }
    }

    /// Docs that only a build with `docsrs` has don't hide that there is no safety section in any. Clippy 1.100.1 reports lines 2 and 5
    /// with `docsrs` set and without it, and line 7 only without it (2026-12-26).
    #[test]
    fn docs_under_another_tools_name_hide_a_finding_only_where_they_may_have_the_section() {
        let lib = "#[cfg_attr(docsrs, doc = \"text\")]\npub unsafe fn f() {}\n/// Doc.\n#[cfg_attr(docsrs, doc = \"text\")]\npub unsafe fn g() {}\n#[cfg_attr(docsrs, doc = \"# Safety\")]\npub unsafe fn h() {}\n";
        let script = "fn main() {\n    println!(\"cargo::rustc-cfg=docsrs\");\n}\n";
        assert_eq!(found(&[("src/lib.rs", lib)], Lint::MissingSafetyDoc), ["src/lib.rs:2", "src/lib.rs:5", "src/lib.rs:7"]);
        assert_eq!(found(&[("src/lib.rs", lib), ("build.rs", script)], Lint::MissingSafetyDoc), ["src/lib.rs:2", "src/lib.rs:5"]);
    }

    /// Clippy 1.100.1 reports `f` with `docsrs` set and without it, as each build has one of its fences, and `g` only with it (2026-12-26).
    #[test]
    fn docs_that_no_build_has_dont_count_for_the_section() {
        let fenced = |other: &str, name: &str| {
            let first = "#[cfg_attr(docsrs, doc = \"```\")]";
            format!("{first}\n{other}/// # Safety\n/// let x = 1;\n/// ```\npub unsafe fn {name}() {{}}\n")
        };
        let lib = fenced("#[cfg_attr(not(docsrs), doc = \"```ignore\")]\n", "f") + &fenced("", "g");
        let script = "fn main() {\n    println!(\"cargo::rustc-cfg=docsrs\");\n}\n";
        assert_eq!(found(&[("src/lib.rs", &lib), ("build.rs", script)], Lint::MissingSafetyDoc), ["src/lib.rs:6"]);
        assert_eq!(found(&[("src/lib.rs", &lib)], Lint::MissingSafetyDoc), ["src/lib.rs:6"]);
    }

    /// What a file that the docs include says counts in the builds that include it. Clippy 1.100.1 reports lines 2 and 5 with `docsrs` set
    /// and without it, and lines 7 and 10 only without it (2026-12-26).
    #[test]
    fn included_docs_under_another_tools_name_are_read_for_the_section() {
        let lib = "#[cfg_attr(docsrs, doc = include_str!(\"text.md\"))]\npub unsafe fn f() {}\n#[doc = include_str!(\"text.md\")]\n#[cfg_attr(docsrs, doc = \"text\")]\npub unsafe fn g() {}\n#[cfg_attr(docsrs, doc = include_str!(\"safety.md\"))]\npub unsafe fn h() {}\n#[doc = include_str!(\"text.md\")]\n#[cfg_attr(docsrs, doc = \"# Safety\")]\npub unsafe fn i() {}\n";
        let script = "fn main() {\n    println!(\"cargo::rustc-cfg=docsrs\");\n}\n";
        let files = [("src/lib.rs", lib), ("src/text.md", "Text.\n"), ("src/safety.md", "# Safety\n\nNone.\n")];
        let lines = |lines: &[u32]| lines.iter().map(|line| format!("src/lib.rs:{line}")).collect::<Vec<_>>();
        assert_eq!(found(&files, Lint::MissingSafetyDoc), lines(&[2, 5, 7, 10]));
        assert_eq!(found(&[&files[..], &[("build.rs", script)]].concat(), Lint::MissingSafetyDoc), lines(&[2, 5]));
        let without_text = [files[0], files[2], ("build.rs", script)];
        assert_eq!(found(&without_text, Lint::MissingSafetyDoc), [""; 0], "a file that can't be read may have it");
    }

    /// The file is in both crates, and only one of them may have what is under the name.
    #[test]
    fn a_file_of_two_packages_has_the_items_that_each_may_have() {
        let manifest = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n{more}");
        let (root, member) = (manifest("a", "[workspace]\nmembers = [\"m\"]\n"), manifest("m", ""));
        let shared = "#[cfg(docsrs)]\npub unsafe fn f() {}\n#[cfg(not(docsrs))]\npub unsafe fn g() {}\n";
        let (script, by_path) =
            ("fn main() { println!(\"cargo::rustc-cfg=docsrs\"); }\n", "#[path = \"../../shared.rs\"]\npub mod shared;\n");
        let of = |scripts: &[&str]| {
            let mut files = vec![("Cargo.toml", root.as_str()), ("m/Cargo.toml", &member), ("shared.rs", shared)];
            files.extend([("src/lib.rs", "#[path = \"../shared.rs\"]\npub mod shared;\n"), ("m/src/lib.rs", by_path)]);
            files.extend(scripts.iter().map(|path| (*path, script)));
            found(&files, Lint::MissingSafetyDoc)
        };
        assert_eq!(of(&[]), ["shared.rs:4"]);
        for scripts in [&["build.rs"][..], &["m/build.rs"], &["build.rs", "m/build.rs"]] {
            assert_eq!(of(scripts), ["shared.rs:2", "shared.rs:4"], "{scripts:?}");
        }
    }

    #[test]
    fn in_edition_2015_a_use_starts_at_the_root() {
        let lib = "mod a { pub mod b { pub unsafe fn f() {} } }\nmod c { pub unsafe fn g() {} }\npub mod d {\nmod c { pub unsafe fn g() {} }\npub use a::b::f;\npub use ::c::g;\n}\n";
        let of = |edition: &str| {
            let manifest = format!("[package]\nname = \"a\"\n{edition}");
            found(&[("Cargo.toml", &manifest), ("src/lib.rs", lib)], Lint::MissingSafetyDoc)
        };
        assert_eq!(of(""), ["src/lib.rs:1", "src/lib.rs:2"]);
        assert_eq!(of("edition = \"2015\"\n"), ["src/lib.rs:1", "src/lib.rs:2"]);
        assert_eq!(of("edition = \"2018\"\n"), [""; 0]);
    }

    #[test]
    fn a_manifest_sets_the_level() {
        let files = [
            (PathBuf::from("Cargo.toml"), b"[package]\nname = \"a\"\n[lints.clippy]\nstyle = \"deny\"\n".to_vec()),
            (PathBuf::from("src/lib.rs"), b"pub unsafe fn f() {}\n".to_vec()),
        ];
        let report = lint_files(&Memory::new(files), &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!(report.findings.iter().map(|(_, f)| f.level).collect::<Vec<_>>(), [Level::Deny]);
    }

    /// #88: a run after an edit asks the changed file for the names of the crate's `async fn`s, and not each file of the crate.
    #[test]
    fn a_cached_run_scans_only_the_file_that_changed() {
        let run = |files: &[(&str, String)], cache: &mut Cache| -> Vec<String> {
            let files = files.iter().map(|(p, t)| (PathBuf::from(p), t.clone().into_bytes()));
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), cache, 1);
            report.findings.iter().map(|(p, f)| format!("{p}:{}", f.line)).collect()
        };
        let manifest = "[package]\nname = \"p\"\nedition = \"2021\"\n[lints.clippy]\nunused_async = \"warn\"\n";
        let mut files = [
            ("Cargo.toml", manifest.to_string()),
            ("src/lib.rs", "mod a;\nmod b;\npub async fn f() {}\npub async fn g() {}\n".to_string()),
            ("src/a.rs", "pub fn a() {}\n".to_string()),
            ("src/b.rs", "pub fn b() {}\n".to_string()),
        ];
        let mut first = Cache::default();
        assert_eq!(run(&files, &mut first), ["src/lib.rs:3", "src/lib.rs:4"]);
        // As a run of its own reads it.
        let mut cache = Cache::from_bytes(&first.to_bytes());
        assert_eq!(cache.scans().len(), 3);
        // An answer that isn't true shows that it is the one taken.
        let a = Cache::bytes_key(files[2].1.as_bytes());
        cache.scans().get_mut(&a).expect("a.rs was scanned").values_mut().for_each(|s| s.named = vec!["f".into()]);
        files[3].1 += "pub fn uses() { takes(crate::g); }\n";
        assert_eq!(run(&files, &mut cache), [""; 0], "`f` by the kept answer, `g` by the changed file");
        // Another name is another question.
        files[1].1 += "pub async fn h() {}\n";
        assert_eq!(run(&files, &mut cache), ["src/lib.rs:3", "src/lib.rs:5"]);
        // The answers of sets of names that are gone don't pile up.
        for i in 0..10 {
            files[1].1 += &format!("pub async fn more{i}() {{}}\n");
            assert_eq!(run(&files, &mut cache).len(), 3 + i);
        }
        assert!(cache.scans().values().all(|of_file| of_file.len() <= 4));
    }
}
