//! A directory of Rust files: find them, lint the ones the cache doesn't know, on every core.

use crate::builds::{Features, enabled};
use crate::files::{Dir, Files};
use crate::modtree::{Inherited, ModTree, Summary, View, files_below, summarize};
use crate::outline::{Outline, outline_of};
use crate::source::{Crates, lint_syntax};
use crate::syntax::arguments::StdNames;
use crate::targets::{Builds, may_hold_members, may_hold_targets, targets};
use crate::work::metered;
use crate::{Cache, Config, Finding, Lint, crate_lints};
use ra_ap_syntax::{Edition, SourceFile};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a run found and how much of it was new work.
#[derive(Debug, Default)]
pub struct Report {
    pub files: usize,
    /// Files answered from the cache.
    pub hits: usize,
    /// The files of a crate that couldn't be read as UTF-8 text, relative to the root. A run with one, or with one of
    /// [`Report::cut`] or [`Report::unlisted`], has no whole answer: what such a file says to others, such as an `allow` for
    /// its modules, is missing too.
    pub unreadable: Vec<String>,
    /// The directories that couldn't be listed and may hold a crate's files, relative to the root.
    pub unlisted: Vec<String>,
    /// The files that couldn't be read as UTF-8 text and the directories that couldn't be listed that no crate uses, such as
    /// a test's data: clippy doesn't read them either.
    pub skipped: Vec<String>,
    /// The files that a crate has in more ways than nagz follows, or below more modules, relative to the root: they and the
    /// files that they load may lack findings.
    pub cut: Vec<String>,
    /// Path (relative to the root) and finding, in path then source order.
    pub findings: Vec<(String, Finding)>,
}

/// Which lint levels apply to each directory: those of the nearest `Cargo.toml` above it, as
/// cargo resolves them (`[lints] workspace = true` takes the root's table; no `[lints]` takes
/// clippy's defaults). A directory in another workspace, or one the root excludes, has none.
struct Packages<'f> {
    files: &'f dyn Files,
    root: PathBuf,
    workspace: Config,
    /// The root's `Cargo.toml`, for the edition and the Rust version that a package takes from it.
    workspace_manifest: toml::Table,
    excluded: Vec<PathBuf>,
    configs: Vec<Config>,
    by_dir: HashMap<PathBuf, Option<usize>>,
    /// The features that are on, by package directory.
    features: BTreeMap<PathBuf, Features>,
    /// Every package directory found, for the module tree.
    dirs: Vec<PathBuf>,
}

impl<'f> Packages<'f> {
    fn new(files: &'f dyn Files, base: &Config) -> Packages<'f> {
        let root = files.root();
        let mut workspace = base.clone();
        let mut excluded = Vec::new();
        let mut workspace_manifest = toml::Table::new();
        if let Some(text) = files.text(&root.join("Cargo.toml")) {
            // A manifest that doesn't parse leaves the defaults; cargo would refuse it first.
            let _ = workspace.apply_manifest(&text, true);
            let doc = text.parse::<toml::Table>().unwrap_or_default();
            workspace_manifest.clone_from(&doc);
            let names = doc.get("workspace").and_then(|w| w.get("exclude")).and_then(toml::Value::as_array);
            excluded = names.into_iter().flatten().filter_map(toml::Value::as_str).map(|d| root.join(d)).collect();
        }
        Packages {
            files,
            root: root.to_path_buf(),
            workspace,
            workspace_manifest,
            excluded,
            configs: Vec::new(),
            by_dir: HashMap::new(),
            features: enabled(files),
            dirs: Vec::new(),
        }
    }

    fn of(&mut self, dir: &Path) -> Option<usize> {
        if let Some(&known) = self.by_dir.get(dir) {
            return known;
        }
        let found = self.resolve(dir);
        self.by_dir.insert(dir.to_path_buf(), found);
        found
    }

    /// What the files of every package found inherit.
    fn module_tree(&self, summaries: &HashMap<PathBuf, Summary>) -> ModTree {
        let none = Features::new();
        let packages = self.dirs.iter().map(|dir| (dir.as_path(), self.features.get(dir).unwrap_or(&none)));
        ModTree::walk(packages, summaries, self.files)
    }

    /// The `clippy.toml` (or `.clippy.toml`) clippy reads for the package in `dir`: the nearest one from `dir` up
    /// to the root.
    fn clippy_toml(&self, dir: &Path) -> Option<String> {
        let mut at = Some(dir);
        while let Some(d) = at {
            for name in ["clippy.toml", ".clippy.toml"] {
                if let Some(text) = self.files.text(&d.join(name)) {
                    return Some(text);
                }
            }
            if d == self.root {
                break;
            }
            at = d.parent();
        }
        None
    }

    fn resolve(&mut self, dir: &Path) -> Option<usize> {
        if self.excluded.iter().any(|e| dir.starts_with(e)) {
            return None;
        }
        let manifest = dir.join("Cargo.toml");
        if let Some(text) = self.files.text(&manifest) {
            let doc = text.parse::<toml::Table>().unwrap_or_default();
            let own_workspace = dir != self.root && doc.contains_key("workspace");
            if own_workspace {
                return None;
            }
            let inherits = doc.get("lints").and_then(|l| l.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
            // Cargo gives a package the workspace's lints only when it says `[lints] workspace = true`; a root
            // package that doesn't has its own `[lints]`. A virtual manifest's directory holds no package: what is
            // under it alone gets the workspace's.
            let package = doc.contains_key("package");
            let mut config = if inherits || (dir == self.root && !package) { self.workspace.clone() } else { Config::default() };
            config.force_warn.clone_from(&self.workspace.force_warn);
            config.deny_warnings = self.workspace.deny_warnings;
            if !inherits && (dir != self.root || package) {
                let _ = config.apply_manifest(&text, false);
            }
            config.flow.apply_package(&doc, Some(&self.workspace_manifest));
            if package {
                config.apply_package(&doc, &self.workspace);
            }
            if let Some(clippy) = self.clippy_toml(dir) {
                // One that doesn't parse leaves the defaults; clippy would refuse it first.
                let _ = config.apply_clippy_toml(&clippy);
            }
            for root_file in ["src/lib.rs", "src/main.rs"] {
                if let Some(source) = self.files.text(&dir.join(root_file)) {
                    config.allow_from_crate_root(&source);
                }
            }
            config.features = self.features.get(dir).cloned().unwrap_or_default();
            self.dirs.push(dir.to_path_buf());
            let at = self.configs.iter().position(|c| *c == config).unwrap_or_else(|| {
                self.configs.push(config);
                self.configs.len() - 1
            });
            return Some(at);
        }
        if dir == self.root {
            return Some(0);
        }
        self.of(dir.parent()?)
    }
}

/// A file's answer: its cache key, its findings and whether they came from the cache.
struct Answer {
    key: String,
    found: Vec<Finding>,
    hit: bool,
    /// Its outline, which the lints of its crate may ask for: made here, where the file is parsed.
    outline: Option<Outline>,
}

/// A file, by its path from the root, under a `tests` directory or named `tests.rs`: taken for one that is compiled only
/// for tests when no crate that nagz sees has it.
fn test_file(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "tests") || path.file_name().is_some_and(|n| n == "tests.rs")
}

/// `work` on every item of `items`, on `threads` workers; answers in the items' order.
pub(crate) fn on_threads<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    // With one, here: no thread to start, and the counts of `work` are this thread's.
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        mine.push((i, work(item)));
                    }
                    mine
                })
            })
            .collect();
        // A worker that panicked took its answers with it: without them the run would look clean.
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// A file read in pass 1: its bytes, their hash, its module summary and whether that is new.
type Read = (Vec<u8>, String, Summary, bool);

/// Lint every Rust file under `root` with `threads` workers, reading and filling `cache`. The
/// levels are those of each file's package; `base` is what a manifest's tables are applied to.
///
/// Two passes over the files, each on every core: the first reads each file and its module
/// summary (from the cache, or a parse when it declares `mod name;`), then the module tree is
/// walked in memory, and the second lints each file with what it inherits.
#[must_use]
pub fn lint_tree(root: &Path, base: &Config, cache: &mut Cache, threads: usize) -> Report {
    lint_files(&Dir::new(root), base, cache, threads)
}

/// [`lint_tree`] on any [`Files`]: a directory, or files held in memory ([`crate::Memory`]).
#[must_use]
pub fn lint_files(source: &dyn Files, base: &Config, cache: &mut Cache, threads: usize) -> Report {
    lint_scoped(source, base, cache, threads, None)
}

/// Which files a scoped run reads and which of them it lints.
pub(crate) struct Scope {
    /// The directories whose `.rs` files are read for the module tree: the packages of the linted files.
    pub(crate) read: Vec<PathBuf>,
    /// The files linted; the others read only give the module tree its summaries.
    pub(crate) lint: HashSet<PathBuf>,
}

/// The packages of `source`, with the workspace's configuration last, and the Rust files that `in_scope` names with their
/// configuration's place.
fn files_of<'a>(source: &'a dyn Files, base: &Config, in_scope: &dyn Fn(&PathBuf) -> bool) -> (Packages<'a>, Vec<(PathBuf, usize)>) {
    let found_files: Vec<PathBuf> =
        source.paths().iter().filter(|p| p.extension().is_some_and(|e| e == "rs") && in_scope(p)).cloned().collect();
    let mut packages = Packages::new(source, base);
    packages.configs.push(packages.workspace.clone());
    let mut files = Vec::new();
    for path in found_files {
        let at = path.parent().and_then(|d| packages.of(d));
        if let Some(at) = at {
            files.push((path, at));
        }
    }
    (packages, files)
}

/// [`lint_files`], reading and linting only what `scope` names (all of it when `None`). The report counts
/// and holds only the linted files.
pub(crate) fn lint_scoped(source: &dyn Files, base: &Config, cache: &mut Cache, threads: usize, scope: Option<&Scope>) -> Report {
    let root = source.root();
    let in_scope = |p: &PathBuf| scope.is_none_or(|s| s.lint.contains(p) || s.read.iter().any(|d| p.starts_with(d)));
    let linted = |p: &PathBuf| scope.is_none_or(|s| s.lint.contains(p));
    let (packages, files) = files_of(source, base, &in_scope);
    let known = &*cache;
    let read: Vec<Option<Read>> = on_threads(&files, threads, |(path, _)| {
        let bytes = source.read(path)?;
        let key = Cache::bytes_key(&bytes);
        let (summary, new) = match known.summary(&key) {
            Some(s) => (s.clone(), false),
            None => (summarize(std::str::from_utf8(&bytes).unwrap_or("")), true),
        };
        Some((bytes, key, summary, new))
    });
    let summaries: HashMap<PathBuf, Summary> = files
        .iter()
        .zip(&read)
        .filter_map(|((path, _), r)| {
            r.as_ref().filter(|(_, _, s, _)| *s != Summary::default()).map(|(_, _, s, _)| (path.clone(), s.clone()))
        })
        .collect();
    let configs = &packages.configs;
    let tree = packages.module_tree(&summaries);
    // A file that the module tree knows has its own root's attributes, and not those of the package's other crates.
    let in_tree: Vec<Config> = configs.iter().map(Config::without_crate_root).collect();
    let names = std_names(&files, &summaries, &packages, &tree);
    let work: Vec<Work<'_>> = files
        .iter()
        .zip(&read)
        .zip(names)
        .map(|(((path, at), read), macros)| {
            let mut crates = crates_of(tree.views(path), &packages, &in_tree);
            let in_crates = !crates.is_empty();
            if !in_crates {
                // One that no target reaches is linted by itself.
                let above = Inherited { attrs: Vec::new(), test: test_file(path.strip_prefix(root).unwrap_or(path)) };
                let view = View { above, builds: Builds::Plain, of_root: None, private: true, mod_rs: true };
                crates.push(Crates { config: &configs[*at], views: vec![view] });
            }
            Work { read: read.as_ref(), crates, in_crates, macros, lint: linted(path) }
        })
        .collect();
    let mut done: Vec<Option<Option<Answer>>> = on_threads(&work, threads, |w| w.lint.then(|| lint_one(w, known)));
    let in_crates: Vec<bool> = work.iter().map(|w| w.in_crates).collect();
    let mut outlines = HashMap::new();
    for (answer, r) in done.iter_mut().zip(&read) {
        let outline = answer.as_mut().and_then(Option::as_mut).and_then(|a| a.outline.take());
        if let (Some(outline), Some((_, key, _, _))) = (outline, r) {
            outlines.insert(key.as_str(), outline);
        }
    }
    let package_levels: Vec<crate_lints::Package<'_>> =
        packages.dirs.iter().filter_map(|d| Some((d.as_path(), &configs[packages.by_dir.get(d).copied()??]))).collect();
    let sources: Vec<crate_lints::Source<'_>> = files
        .iter()
        .zip(&read)
        .filter_map(|((path, _), r)| {
            let (bytes, key, summary, _) = r.as_ref()?;
            Some(crate_lints::Source { path, bytes, key, mods: &summary.mods })
        })
        .collect();
    // The module tree says which of its files are in a `pub` module; one it doesn't have may still be loaded, such as by a
    // `#[path]` in a `cfg_attr`.
    let alone = files.iter().zip(&done).zip(&in_crates).filter(|(_, known)| !**known);
    let singles = alone.filter(|((_, a), _)| a.as_ref().and_then(Option::as_ref).is_some_and(has_single));
    let singles: Vec<&Path> = singles.map(|(((path, _), _), _)| path.as_path()).collect();
    let private = crate_lints::not_in_pub_modules(&singles, &package_levels, &sources, &outlines, source, cache, threads);
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
    // Every one in the packages read, not only in the files linted: a change to one file can be a finding in another.
    let mut crate_wide: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    let (found, cut) = metered("crate_lints", || crate_lints::lint_packages(&package_levels, &sources, outlines, source, cache, threads));
    for (path, f) in found {
        crate_wide.entry(shown(&path)).or_default().push(f);
    }
    let cut: BTreeSet<String> = cut.iter().chain(tree.cut()).map(|p| shown(p)).collect();
    let (unlisted, skipped): (Vec<_>, Vec<_>) = source.unlisted().iter().partition(|dir| may_hold_a_crate_s(dir, &packages, &tree));
    let [unlisted, skipped] = [unlisted, skipped].map(|dirs| dirs.into_iter().map(|p| shown(p)).collect());
    let mut report = Report { cut: cut.into_iter().collect(), unlisted, skipped, ..Report::default() };
    for r in &read {
        // A file that declares no `mod name;` keeps no summary: the scan answers it without a parse.
        if let Some((_, key, summary, true)) = r.as_ref().filter(|(_, _, s, _)| !s.mods.is_empty() || !s.macros.is_empty()) {
            cache.insert_summary(key.clone(), summary.clone());
        }
    }
    for (i, answer) in done.into_iter().enumerate() {
        let Some(answer) = answer else { continue };
        report.files += 1;
        let path = shown(&files[i].0);
        let Some(Answer { key, found, hit, .. }) = answer else {
            // Without any crate, every file is linted by itself.
            let used = in_crates[i] || tree.is_empty();
            if used { &mut report.unreadable } else { &mut report.skipped }.push(path);
            continue;
        };
        report.hits += usize::from(hit);
        let stays = |f: &&Finding| f.lint != Lint::SingleComponentPathImports || in_crates[i] || private.contains(&files[i].0);
        report.findings.extend(found.iter().filter(stays).cloned().map(|f| (path.clone(), f)));
        if !hit {
            cache.insert(key, found);
        }
    }
    if !crate_wide.is_empty() {
        report.findings.extend(crate_wide.into_iter().flat_map(|(path, found)| found.into_iter().map(move |f| (path.clone(), f))));
        report.findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
    }
    crate::cargo_lints::add(source, &mut report.findings, || crate_levels(source, &package_levels));
    report
}

/// The levels of each crate that clippy compiles, for what is a finding of each: with the attributes of that crate's own
/// root, which are those of an example's or a test's too. A target that needs a feature that is off isn't built, and clippy
/// reads nothing of it.
fn crate_levels(source: &dyn Files, packages: &[crate_lints::Package<'_>]) -> Vec<Config> {
    packages
        .iter()
        .flat_map(|(dir, config)| {
            let roots: Vec<Config> = targets(dir, source)
                .iter()
                .filter(|t| t.is_built(&config.features))
                .filter_map(|t| source.text(&t.root))
                .map(|text| {
                    let mut own = config.without_crate_root();
                    own.allow_from_crate_root(&text);
                    own
                })
                .collect();
            if roots.is_empty() { vec![(*config).clone()] } else { roots }
        })
        .collect()
}

/// The crates that have a file in one of `views`, by their package's configuration among `configs`.
fn crates_of<'a>(views: &[(usize, View)], packages: &Packages<'_>, configs: &'a [Config]) -> Vec<Crates<'a>> {
    let mut crates: Vec<Crates<'_>> = Vec::new();
    for (package, view) in views {
        let Some(of) = packages.by_dir.get(&packages.dirs[*package]).copied().flatten() else { continue };
        let config = &configs[of];
        match crates.iter_mut().find(|c| std::ptr::eq(c.config, config)) {
            Some(same) if same.views.contains(view) => {}
            Some(same) => same.views.push(view.clone()),
            None => crates.push(Crates { config, views: vec![view.clone()] }),
        }
    }
    crates
}

/// The names of std's macros that `files` give to their own and that a call in another of them may mean. `uses` says
/// whether a `#[macro_use]` may hand one on.
fn names_in<'a>(files: impl Iterator<Item = &'a Summary>, uses: bool) -> BTreeSet<String> {
    let mut names = StdNames::default();
    files.for_each(|s| names.extend(&s.macros));
    if uses {
        names.open.extend(names.by_attribute);
    }
    names.open
}

/// For each of `files`, the names of std's macros that a call in it may not mean, in any crate that has it: those of a
/// macro of the crate, or of one that its package's library exports. Where no crate is seen to
/// have the file, or the macro's file, those are the package's.
fn std_names(files: &[(PathBuf, usize)], summaries: &HashMap<PathBuf, Summary>, packages: &Packages<'_>, tree: &ModTree) -> Vec<StdNames> {
    let named: Vec<&PathBuf> = summaries.iter().filter(|(_, s)| !s.macros.is_empty()).map(|(path, _)| path).collect();
    if named.is_empty() {
        return vec![StdNames::default(); files.len()];
    }
    let owns: HashMap<&Path, usize> = packages.dirs.iter().enumerate().map(|(i, d)| (d.as_path(), i)).collect();
    let own = |path: &Path| path.ancestors().skip(1).find_map(|d| owns.get(d).copied());
    let having = |path: &Path| tree.views(path).iter().map(|(package, _)| *package).chain(own(path)).collect::<BTreeSet<usize>>();
    let hands_on = |s: &Summary| s.mods.iter().any(|m| m.macro_use);
    // The packages with such a macro: the names that all of each package has, and its crates with theirs.
    let mut known: HashMap<usize, (BTreeSet<String>, Vec<CrateNames>)> = HashMap::new();
    for package in named.iter().flat_map(|path| having(path)).collect::<BTreeSet<usize>>() {
        let ours = || summaries.iter().filter(|(path, _)| own(path) == Some(package));
        let unseen = ours().filter(|(path, _)| tree.views(path).is_empty()).map(|(_, s)| s);
        let mut shared = names_in(unseen, ours().any(|(_, s)| hands_on(s)));
        let mut crates = Vec::new();
        for target in targets(&packages.dirs[package], packages.files) {
            let files = files_below(&target.root, summaries, packages.files);
            let of = || files.iter().filter_map(|f| summaries.get(f));
            let names = names_in(of(), of().any(hands_on));
            if target.lib {
                shared.extend(names_in(of().filter(|s| s.macros.exported), false));
            }
            crates.push(CrateNames { files, names });
        }
        known.insert(package, (shared, crates));
    }
    let of = |path: &Path| -> BTreeSet<String> {
        if tree.views(path).is_empty() {
            let Some((shared, crates)) = own(path).and_then(|p| known.get(&p)) else { return BTreeSet::new() };
            return crates.iter().flat_map(|c| &c.names).chain(shared).cloned().collect();
        }
        let packages: BTreeSet<usize> = tree.views(path).iter().map(|(package, _)| *package).collect();
        let mut each = Vec::new();
        for package in packages {
            let Some((shared, crates)) = known.get(&package) else { return BTreeSet::new() };
            each.extend(crates.iter().filter(|c| c.files.contains(path)).map(|c| &c.names | shared));
        }
        each.into_iter().reduce(|a, b| &a & &b).unwrap_or_default()
    };
    files.iter().map(|(path, _)| StdNames { open: of(path), ..StdNames::default() }).collect()
}

/// The files of a crate and the names of std's macros that it gives to its own.
struct CrateNames {
    files: HashSet<PathBuf>,
    names: BTreeSet<String>,
}

/// Whether `dir`, a directory that couldn't be listed, may hold a file of a crate: one that a `mod` looks for there, a
/// target, or a package of the workspace.
fn may_hold_a_crate_s(dir: &Path, packages: &Packages<'_>, tree: &ModTree) -> bool {
    let members = || packages.files.text(&packages.root.join("Cargo.toml")).unwrap_or_default();
    let from_root = dir.strip_prefix(&packages.root).unwrap_or(dir);
    tree.is_empty()
        || tree.lacks(dir)
        || packages.dirs.iter().any(|package| may_hold_targets(package, dir, packages.files))
        || may_hold_members(&members(), from_root)
}

/// Whether a file has a `single_component_path_imports`, if a module of its path isn't `pub`.
fn has_single(answer: &Answer) -> bool {
    answer.found.iter().any(|f| f.lint == Lint::SingleComponentPathImports)
}

/// A file to lint.
struct Work<'a> {
    read: Option<&'a Read>,
    /// The crates that have it, by their configuration.
    crates: Vec<Crates<'a>>,
    /// Whether any does: when not, `crates` has one that has nothing else.
    in_crates: bool,
    /// The names of std's macros that the package gives to its own.
    macros: StdNames,
    /// Whether it is linted; one that isn't only gives the module tree its summary.
    lint: bool,
}

/// One file's findings, from the cache when it knows them; `None` when it couldn't be read as UTF-8.
fn lint_one(work: &Work<'_>, known: &Cache) -> Option<Answer> {
    let (bytes, bytes_key, _, _) = work.read?;
    // What a file inherits (its test-ness, the allows above it) in each crate that has it is part of the answer, so
    // of the key, and so is each crate's configuration.
    let mut key = String::new();
    for Crates { config, views } in &work.crates {
        let _ = write!(key, "{}{views:?}", Cache::key_from(config, bytes_key));
    }
    if !work.macros.is_empty() {
        let _ = write!(key, "{:?}", work.macros);
    }
    if let Some(found) = known.get(&key) {
        return Some(Answer { key, found: found.to_vec(), hit: true, outline: None });
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let file = SourceFile::parse(text, Edition::Edition2024).tree();
    // Cheap beside the parse, which a crate that turns out to need it would otherwise do again.
    let outline = known.outline(bytes_key).is_none().then(|| metered("crate_lints", || outline_of(text, &file)));
    Some(Answer { key, found: lint_syntax(text, &file, &work.crates, &work.macros), hit: false, outline })
}

#[cfg(test)]
mod tests {
    use super::on_threads;

    /// The answers of a worker that panicked were dropped, and what was left looked like a clean run.
    #[test]
    fn a_panic_in_one_worker_reaches_the_caller() {
        let items: Vec<u32> = (0..64).collect();
        for threads in [1, 4] {
            assert_eq!(on_threads(&items, threads, |i| i + 1), (1..65).collect::<Vec<_>>());
            let run = std::panic::catch_unwind(|| {
                on_threads(&items, threads, |i| {
                    assert_ne!(*i, 40, "on purpose");
                    *i
                })
            });
            assert!(run.is_err(), "{threads} threads: the run must not answer with {run:?}");
        }
    }
}
