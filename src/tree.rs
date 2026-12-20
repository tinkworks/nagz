//! A directory of Rust files: find them, lint the ones the cache doesn't know, on every core.

use crate::files::{Dir, Files};
use crate::modtree::{Inherited, ModTree, Summary, summarize};
use crate::outline::{Outline, outline_of};
use crate::source::lint_syntax;
use crate::{Cache, Config, Finding, crate_lints, depth};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a run found and how much of it was new work.
#[derive(Debug, Default)]
pub struct Report {
    pub files: usize,
    /// Files answered from the cache.
    pub hits: usize,
    /// The files that couldn't be read as UTF-8 text, relative to the root. A run with one, or with one of
    /// [`Report::unchecked`], has no whole answer: what such a file says to others, such as an `allow` for its modules,
    /// is missing too.
    pub unreadable: Vec<String>,
    /// The files whose code may nest too deep to be checked, relative to the root.
    pub unchecked: Vec<String>,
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
    excluded: Vec<PathBuf>,
    configs: Vec<Config>,
    by_dir: HashMap<PathBuf, Option<usize>>,
    /// Every package directory found, for the module tree.
    dirs: Vec<PathBuf>,
}

impl<'f> Packages<'f> {
    fn new(files: &'f dyn Files, base: &Config) -> Packages<'f> {
        let root = files.root();
        let mut workspace = base.clone();
        let mut excluded = Vec::new();
        if let Some(text) = files.text(&root.join("Cargo.toml")) {
            // A manifest that doesn't parse leaves the defaults; cargo would refuse it first.
            let _ = workspace.apply_manifest(&text, true);
            let doc = text.parse::<toml::Table>().unwrap_or_default();
            let names = doc.get("workspace").and_then(|w| w.get("exclude")).and_then(toml::Value::as_array);
            excluded = names.into_iter().flatten().filter_map(toml::Value::as_str).map(|d| root.join(d)).collect();
        }
        Packages { files, root: root.to_path_buf(), workspace, excluded, configs: Vec::new(), by_dir: HashMap::new(), dirs: Vec::new() }
    }

    fn of(&mut self, dir: &Path) -> Option<usize> {
        if let Some(&known) = self.by_dir.get(dir) {
            return known;
        }
        let found = self.resolve(dir);
        self.by_dir.insert(dir.to_path_buf(), found);
        found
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
            if !inherits && (dir != self.root || package) {
                let _ = config.apply_manifest(&text, false);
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
    /// It nests too deep to be checked, so there are none to find in it.
    too_deep: bool,
    /// Its outline, which the lints of its crate may ask for: made here, where the file is parsed.
    outline: Option<Outline>,
}

/// A file under a `tests` directory, or named `tests.rs`: compiled only for tests.
fn test_file(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "tests") || path.file_name().is_some_and(|n| n == "tests.rs")
}

/// What a file inherits that no `mod` that nagz sees reaches: where it is says what it is for.
fn unreached(path: &Path) -> Inherited {
    let test = test_file(path);
    Inherited { attrs: Vec::new(), test, test_code: test }
}

/// `work` on every item of `items`, on `threads` workers; answers in the items' order.
pub(crate) fn on_threads<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.max(1))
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
        // A worker that panicked has no answers, and a run without them would say that all is well.
        workers.into_iter().flat_map(|w| w.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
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

/// [`lint_files`], reading and linting only what `scope` names (all of it when `None`). The report counts
/// and holds only the linted files.
pub(crate) fn lint_scoped(source: &dyn Files, base: &Config, cache: &mut Cache, threads: usize, scope: Option<&Scope>) -> Report {
    let root = source.root();
    let in_scope = |p: &PathBuf| scope.is_none_or(|s| s.lint.contains(p) || s.read.iter().any(|d| p.starts_with(d)));
    let linted = |p: &PathBuf| scope.is_none_or(|s| s.lint.contains(p));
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
            r.as_ref().filter(|(_, _, s, _)| !s.mods.is_empty() || !s.inner.is_empty()).map(|(_, _, s, _)| (path.clone(), s.clone()))
        })
        .collect();
    let tree = ModTree::walk(packages.dirs.iter().map(PathBuf::as_path), &summaries, source);
    let configs = &packages.configs;
    let work: Vec<(usize, &Option<Read>, Inherited, bool)> = files
        .iter()
        .zip(&read)
        .map(|((path, at), r)| {
            let above = tree.get(path).cloned().unwrap_or_else(|| unreached(path));
            (*at, r, above, linted(path))
        })
        .collect();
    let mut done: Vec<Option<Option<Answer>>> =
        on_threads(&work, threads, |(at, r, above, lint)| lint.then(|| lint_one(r.as_ref(), &configs[*at], above, known)));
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
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
    // Every one in the packages read, not only in the files linted: a change to one file can be a finding in another.
    let mut crate_wide: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    let (found, too_deep) = crate_lints::lint_packages(&package_levels, &sources, outlines, source, cache, threads);
    for (path, f) in found {
        crate_wide.entry(shown(&path)).or_default().push(f);
    }
    let mut unchecked: BTreeSet<String> = too_deep.iter().map(|p| shown(p)).collect();
    let mut report = Report::default();
    for r in &read {
        // A file that declares no `mod name;` keeps no summary: the scan answers it without a parse.
        if let Some((_, key, summary, true)) = r.as_ref().filter(|(_, _, s, _)| !s.mods.is_empty()) {
            cache.insert_summary(key.clone(), summary.clone());
        }
    }
    for (i, answer) in done.into_iter().enumerate() {
        let Some(answer) = answer else { continue };
        report.files += 1;
        let path = shown(&files[i].0);
        let Some(Answer { key, found, hit, too_deep, .. }) = answer else {
            report.unreadable.push(path);
            continue;
        };
        report.hits += usize::from(hit);
        if too_deep {
            unchecked.insert(path);
            continue;
        }
        report.findings.extend(found.iter().cloned().map(|f| (path.clone(), f)));
        if !hit {
            cache.insert(key, found);
        }
    }
    report.unchecked = unchecked.into_iter().collect();
    if !crate_wide.is_empty() {
        report.findings.extend(crate_wide.into_iter().flat_map(|(path, found)| found.into_iter().map(move |f| (path.clone(), f))));
        report.findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
    }
    report
}

/// One file's findings, from the cache when it knows them; `None` when it couldn't be read as UTF-8.
fn lint_one(r: Option<&Read>, config: &Config, above: &Inherited, known: &Cache) -> Option<Answer> {
    let (bytes, bytes_key, _, _) = r?;
    let key = Cache::key_from(config, bytes_key);
    // What a file inherits (its test-ness, the allows above it) is part of the answer, so
    // of the key.
    let key = if above.is_empty() { key } else { format!("{key}{above:?}") };
    if let Some(found) = known.get(&key) {
        return Some(Answer { key, found: found.to_vec(), hit: true, too_deep: false, outline: None });
    }
    // Also one that no `mod` nagz sees reaches: an `include!`, a macro's `mod` or a build script may, and a run that stays
    // silent would say that the file was checked.
    let text = std::str::from_utf8(bytes).ok()?;
    let done = depth::within(text, || {
        let file = depth::tree(text);
        // Cheap beside the parse, which a crate that turns out to need it would otherwise do again.
        let outline = known.outline(bytes_key).is_none().then(|| outline_of(text, &file));
        (lint_syntax(text, &file, config, above), outline)
    });
    let too_deep = done.is_none();
    let (found, outline) = done.unwrap_or_default();
    Some(Answer { key, found, hit: false, too_deep, outline })
}
