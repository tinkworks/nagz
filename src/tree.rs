//! A directory of Rust files: find them, lint the ones the cache doesn't know, on every core.

use crate::builds::{Features, enabled, names_a_target};
use crate::check_cfg::CheckCfg;
use crate::conf::Place;
use crate::config::Loaded;
use crate::expansion::paths::ByPath;
use crate::expansion::{Given, HandedOn};
use crate::exported_items::{Lending, LentTo};
use crate::files::{Dir, Files};
use crate::generated::{Guessed, guess};
use crate::idle::{Text, idle};
use crate::library_macros::{Calls as LibraryCalls, Libraries as LibraryMacros, OfTree, names_called};
use crate::macros::{library, rust_files_in};
use crate::manifest::{self, Lints};
use crate::maybe_std::{self, Calls, Dependencies, Library, Maybe, Named};
use crate::modtree::{Inherited, Loaders, ModTree, Scoped, Summary, View, inside, leveled, may_say_of_its_mod, summarize, with_written};
use crate::needed::{Whole, any_in};
use crate::outline::{Outline, outline, outline_of, writes_findings_by};
use crate::preview::{Asked, Checked, LintSet, Switches};
use crate::reexports::{Exports, MayHandOn, Suspects, Unsure};
use crate::shared_macros::Defined;
use crate::source::{AllByShared, Crates, LineIndex, is_on_in, lint_shared, lint_syntax};
use crate::std_names::std_names;
use crate::syntax::arguments::{OwnMacros, StdNames, may_rename_a_lint_s_macro};
use crate::targets::{Builds, Found, built, look, places};
use crate::trail::Trail;
use crate::units::{Build, Units};
use crate::work::metered;
use crate::{Cache, Config, Finding, Lint, crate_lints, nesting, reexports, shared_macros};
use ra_ap_syntax::AstNode;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What a run found and how much of it was new work.
#[derive(Debug, Default)]
pub struct Report {
    pub files: usize,
    /// Files answered from the cache.
    pub hits: usize,
    /// The files of a crate that couldn't be read as UTF-8 text, relative to the root: a symbolic link that leads out of the
    /// tree is one. A run with any has no whole answer, as with what [`Report::unchecked`] gives: what such a file says to
    /// others, such as an `allow` for its modules, is missing too.
    pub unreadable: Vec<String>,
    /// The directories that couldn't be listed and may hold a crate's files, relative to the root.
    pub unlisted: Vec<String>,
    /// The files that couldn't be read as UTF-8 text or nest too deep and the directories that couldn't be listed that no
    /// crate is seen to use, such as a test's data. Clippy reads one only where a crate has it in a way that nagz doesn't
    /// follow, such as an `include!`.
    pub skipped: Vec<String>,
    /// The files that a crate has in more ways than nagz follows, or below more modules, relative to the root: they and the
    /// files that they load may lack findings.
    pub cut: Vec<String>,
    /// The files of a crate that nest too deep to be parsed without a risk for the stack: more than 1,000 nodes of the syntax
    /// tree in each other, or 128 blocks and modules, or text that may be as deep.
    pub too_deep: Vec<String>,
    /// The files that a crate loads from outside of the tree, and the members and directories of targets that are links out
    /// of it or to nothing.
    pub outside: Vec<String>,
    /// Each `Cargo.toml` and `clippy.toml` that cargo or clippy refuses, and why. The files under it were checked at the
    /// levels that could be read: the defaults for a file that doesn't parse. Each file with a `mod` that a build of every
    /// target may have and that has no file in the tree is here too: rustc refuses its crate. One that only some targets
    /// lack is in [`Report::warnings`].
    pub refused: Vec<(String, String)>,
    /// What a lint on types couldn't answer, by file (`--types`, `src/types/`).
    pub untyped: Vec<(String, String)>,
    /// The others with something that cargo or clippy warns about, and what.
    pub warnings: Vec<(String, String)>,
    /// How many lints were checked, and which weren't though the codebase or the command line asks for them.
    pub lints: Checked,
    /// Each directory, or file, whose files a build script's modules are guessed to load, relative to the root, and how: they
    /// were linted at the levels above that `include!`.
    pub guessed: Vec<(String, String)>,
    /// The files with a finding that no crate is seen to load and of which nothing is guessed, relative to the root: they were
    /// linted by themselves, without what a module above them would hand down.
    pub alone: Vec<String>,
    /// The files that no crate is seen to load in a run with flags of cargo's ([`crate::Build`]), relative to the root: they weren't
    /// linted, as nothing says that the run compiles them.
    pub unloaded: Vec<String>,
    /// What such a run finds that hangs on a `cfg` which nagz can't evaluate, and each target of which it can't tell whether the run
    /// builds it, by the file.
    pub undecided: Vec<(String, String)>,
    /// The calls that may be of a disallowed method by what another crate hands on, by the file. With `--types` there are none.
    pub maybe_disallowed: Vec<(String, String)>,
    /// What came of each path of [`Config::skip`], in its order, and then of each other one in the root's manifest.
    pub skips: Vec<Skip>,
    /// Path (relative to the root) and finding, in path then source order.
    pub findings: Vec<(String, Finding)>,
}

/// A path that the run was told to skip, by [`Config::skip`] or by `skip` in nagz's table of the root's manifest, and what came
/// of it. A file in it is left out only when no crate that `cargo clippy --workspace` checks is seen to load it: by a target, a
/// `mod` or a `#[path]`, in the tokens of a macro too.
/// All else is as without the skip: the file is read, and what it says to others counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skip {
    pub path: PathBuf,
    /// Whether the root's manifest alone names it, and not [`Config::skip`].
    pub by_table: bool,
    /// Whether the tree has a Rust file there. One without says nothing, and is most likely a typing error.
    pub there: bool,
    /// How many files of the run were left out.
    pub left_out: usize,
    /// How many were linted all the same.
    pub linted: usize,
}

impl Skip {
    /// The path that `given` names, from the root and in it, or what it is instead. The root itself isn't one.
    ///
    /// # Errors
    ///
    /// When it is absolute, has a `..` or names nothing below the root.
    pub fn path_from(given: &str) -> Result<PathBuf, &'static str> {
        let mut path = PathBuf::new();
        for part in Path::new(given).components() {
            match part {
                Component::Normal(name) => path.push(name),
                Component::CurDir => {}
                _ => return Err("is not a path from the root, as findings are printed with"),
            }
        }
        if path.as_os_str().is_empty() { Err("names no file or directory in the root") } else { Ok(path) }
    }
}

const UNREADABLE: &str = "it can't be read as UTF-8 text, or is a link that leads out of the tree";
const UNLISTED: &str = "the directory can't be listed, and may hold a crate's files";
const TOO_DEEP: &str = "its code nests too deep";
const OUTSIDE: &str = "a crate loads it, and it is outside of the tree";
const CUT: &str = "not in every way that its crates have it: too many differ, or it is below more than 64 files or 128 modules";

impl Report {
    /// Each path that wasn't checked, or not as clippy would have, and why. While there is one, no finding is not a clean
    /// answer. A lint that the codebase has at deny and nagz doesn't check is one more, by the path of its manifest, and so is a
    /// path that nagz's table skips and that has no Rust file: it is a typing error, or the files are gone.
    #[must_use]
    pub fn unchecked(&self) -> Vec<(String, String)> {
        let gone = self.skips.iter().filter(|s| s.by_table && !s.there);
        let gone =
            gone.map(|s| ("Cargo.toml".to_string(), format!("`skip` in nagz's table names {}, where no Rust file is", s.path.display())));
        self.unchecked_files().into_iter().chain(self.lints.at_deny()).chain(gone).collect()
    }

    /// [`Report::unchecked`] without the lints and the skips.
    #[must_use]
    pub fn unchecked_files(&self) -> Vec<(String, String)> {
        let lists = [
            (&self.unreadable, UNREADABLE),
            (&self.unlisted, UNLISTED),
            (&self.too_deep, TOO_DEEP),
            (&self.outside, OUTSIDE),
            (&self.cut, CUT),
        ];
        let all = lists.into_iter().flat_map(|(paths, why)| paths.iter().map(move |p| (p.clone(), why.to_string())));
        all.chain(self.refused.iter().chain(&self.untyped).chain(&self.undecided).chain(&self.maybe_disallowed).cloned()).collect()
    }
}

/// Which lint levels apply to each directory: those of the nearest `Cargo.toml` above it, as
/// cargo resolves them (`[lints] workspace = true` takes the root's table; no `[lints]` takes
/// clippy's defaults). A directory in another workspace, with the packages below its root, or one the root excludes, has none.
struct Packages<'f> {
    files: &'f Whole<'f>,
    root: PathBuf,
    workspace: Config,
    /// The lints of the root's `[workspace.lints]`.
    shared: Option<Lints>,
    /// The root's `Cargo.toml`, for the edition and the Rust version that a package takes from it.
    workspace_manifest: toml::Table,
    configs: Vec<Config>,
    by_dir: HashMap<PathBuf, Option<usize>>,
    /// The features that are on, by package directory.
    features: BTreeMap<PathBuf, Features>,
    /// Every package directory found, for the module tree.
    dirs: Vec<PathBuf>,
    /// Where cargo looks for their targets.
    places: BTreeSet<PathBuf>,
    /// Each `clippy.toml` that was read, as it was judged.
    clippy: HashMap<PathBuf, (toml::Table, Loaded)>,
    /// See [`Report::refused`] and [`Report::warnings`].
    refused: BTreeSet<(PathBuf, String)>,
    warnings: BTreeSet<(PathBuf, String)>,
    /// The targets that are outside of the tree.
    outside: BTreeSet<PathBuf>,
    /// The files in the usual places that are no target, each after its package's directory ([`Found::idle`]).
    idle: Vec<(PathBuf, PathBuf)>,
    /// What the root's manifest says of the lints that are checked, and what the packages ask for beyond them.
    switches: Switches,
    /// The paths to skip: the caller's, and after them those that only the root's table has.
    skip: Vec<PathBuf>,
    asked: Asked,
}

impl<'f> Packages<'f> {
    fn new(files: &'f Whole<'f>, base: &Config) -> Packages<'f> {
        let root = files.root().to_path_buf();
        let mut flagged = base.with_rustflags();
        // Cargo gives `RUSTFLAGS` to no build script and no proc macro when it is told a target, though that is this machine's.
        if !base.rustflags.is_empty() && (base.build_target.is_some() || names_a_target(files)) {
            flagged.host = Some(Box::new(base.without_rustflags()));
        }
        let mut packages = Packages {
            files,
            workspace: flagged,
            shared: None,
            workspace_manifest: toml::Table::new(),
            configs: Vec::new(),
            by_dir: HashMap::new(),
            features: enabled(files),
            dirs: Vec::new(),
            places: BTreeSet::new(),
            clippy: HashMap::new(),
            refused: files.members.wrong.iter().cloned().collect(),
            warnings: BTreeSet::new(),
            outside: BTreeSet::new(),
            idle: Vec::new(),
            switches: Switches::default(),
            skip: base.skip.clone(),
            asked: Asked::default(),
            root,
        };
        // Where a `clippy.toml` or cargo's directory is, is no level, and neither is what is skipped: they have no place in the cache's keys. What the environment sets
        // is among a package's features.
        packages.workspace.change_both(|workspace| {
            workspace.conf_dir = None;
            workspace.cargo_home = None;
            workspace.environment.clear();
            workspace.skip.clear();
        });
        let manifest = packages.root.join("Cargo.toml");
        if files.lists(&manifest) {
            let doc = packages.manifest(&manifest, true).0;
            packages.shared = packages.lints(&manifest, &doc, true);
            if let Some(shared) = &packages.shared {
                packages.workspace.change_both(|workspace| {
                    workspace.take_lints(shared);
                    // The flags come after it, also for what is said of the lints that they name.
                    workspace.command_line_again();
                });
            }
            packages.workspace.take_workspace_package(&doc);
            match Switches::read(&doc) {
                Ok(switches) => packages.switches = switches,
                Err(why) => packages.refuse(&manifest, why, true),
            }
            packages.workspace_manifest = doc;
        }
        packages.skip.extend(packages.switches.skip.iter().filter(|path| !base.skip.contains(path)).cloned());
        let need_types: Vec<Lint> = Lint::ALL.iter().copied().filter(|l| !base.types && l.needs_types()).collect();
        let (untyped, on) = packages.switches.on(&base.by_caller).split(&LintSet::of(&need_types));
        let only_built = files.units.is_some() || (!base.check_cfg_off && !packages.switches.check_cfg_off);
        packages.workspace.change_both(|workspace| {
            workspace.on = on;
            workspace.untyped = untyped;
            workspace.only_built = only_built;
            workspace.check_cfg_off = false;
            // As with `conf_dir`: `on` says it.
            workspace.by_caller.clear();
        });
        packages.asked.command_line(&packages.workspace, &base.rustflags);
        packages
    }

    /// Note `why` cargo or clippy refuses the file `path`. One that no member uses is none of cargo's.
    fn refuse(&mut self, path: &Path, why: String, used: bool) {
        if used {
            self.refused.insert((path.to_path_buf(), why));
        } else {
            self.warnings.insert((path.to_path_buf(), format!("cargo would refuse it, and no member of the workspace uses it: {why}")));
        }
    }

    /// The manifest at `path`, and whether cargo takes it; what can be had of it when cargo refuses it.
    fn manifest(&mut self, path: &Path, used: bool) -> (toml::Table, bool) {
        let Some(text) = self.files.text(path) else {
            self.refuse(path, "it can't be read as UTF-8 text".into(), used);
            return (toml::Table::new(), false);
        };
        match manifest::manifest(&text) {
            Ok(doc) => (doc, true),
            Err(why) => {
                self.refuse(path, why, used);
                (manifest::table(&text), false)
            }
        }
    }

    /// The lints in the manifest `doc` at `path`: the workspace's, or the package's own.
    fn lints(&mut self, path: &Path, doc: &toml::Table, of_workspace: bool) -> Option<Lints> {
        let used = of_workspace || path.parent().is_some_and(|dir| self.files.members.has(dir));
        match manifest::lints(doc, of_workspace) {
            Ok(Some(lints)) => {
                if used {
                    self.warnings.extend(lints.warnings.iter().map(|w| (path.to_path_buf(), w.clone())));
                }
                Some(lints)
            }
            Ok(None) => None,
            Err(why) => {
                self.refuse(path, why, used);
                None
            }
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
        self.tree_of(summaries, |_| true)
    }

    /// [`Packages::module_tree`] of the packages in the directories that `of` takes. Its views number those alone.
    fn tree_of(&self, summaries: &HashMap<PathBuf, Summary>, of: impl Fn(&Path) -> bool) -> ModTree {
        let none = Features::new();
        let packages = self.dirs.iter().filter(|dir| of(dir)).map(|dir| (dir.as_path(), self.features.get(dir).unwrap_or(&none)));
        ModTree::walk(packages, summaries, self.files)
    }

    /// What the files of every package found would inherit if every target were built.
    fn tree_of_every_target(&self, summaries: &HashMap<PathBuf, Summary>) -> ModTree {
        let none = Features::new();
        let packages = self.dirs.iter().map(|dir| (dir.as_path(), &none));
        ModTree::walk(packages, summaries, self.files.source)
    }

    /// Take the `.clippy.toml` or `clippy.toml` that clippy reads for the package in `dir` ([`crate::conf`]). `used` says
    /// whether cargo checks the package.
    fn take_clippy_toml(&mut self, dir: &Path, used: bool, config: &mut Config) {
        let Some(Place { path, other }) = self.files.clippy_toml(dir) else { return };
        if !self.clippy.contains_key(&path) {
            if let Some(other) = other {
                self.warnings.insert((other, "clippy reads the `.clippy.toml` beside it, and not this one".into()));
            }
            let text = self.files.clippy_text(&path).ok_or_else(|| "it can't be read as UTF-8 text".to_string());
            let loaded = text.as_ref().map_or(Loaded::Lines, |text| Loaded::of(text));
            let doc = match text.and_then(|text| manifest::clippy_toml(&text)) {
                Ok((doc, warnings)) => {
                    self.warnings.extend(warnings.into_iter().map(|w| (path.clone(), w)));
                    doc
                }
                Err(why) => {
                    self.refuse(&path, why, used);
                    toml::Table::new()
                }
            };
            self.clippy.insert(path.clone(), (doc, loaded));
        }
        let (doc, loaded) = &self.clippy[&path];
        config.take_clippy_toml(doc, *loaded);
    }

    fn resolve(&mut self, dir: &Path) -> Option<usize> {
        if self.files.members.excludes(dir) {
            return None;
        }
        let manifest = dir.join("Cargo.toml");
        // One that a listing leaves out, such as a vendored crate's, is no package of the workspace.
        if !self.files.lists(&manifest) {
            return if dir == self.root { Some(0) } else { self.of(dir.parent()?) };
        }
        let used = self.files.members.has(dir);
        // Below another workspace's root, a package is a member of that one or excluded there: neither is a member here.
        if !used && dir != self.root && self.of(dir.parent()?).is_none() {
            return None;
        }
        let (doc, sound) = self.manifest(&manifest, used);
        if dir != self.root && doc.contains_key("workspace") {
            return None;
        }
        let lints = self.lints(&manifest, &doc, false).unwrap_or_default();
        // Cargo gives a package the workspace's lints only when it says `[lints] workspace = true`; a root
        // package that doesn't has its own `[lints]`. A virtual manifest's directory holds no package: what is
        // under it alone gets the workspace's.
        let takes_shared = lints.inherits || (dir == self.root && !doc.contains_key("package"));
        let levels_in = |workspace: &Config| {
            let mut config = if takes_shared { workspace.without_host() } else { Config::default() };
            config.build_target.clone_from(&workspace.build_target);
            config.on = workspace.on;
            config.untyped = workspace.untyped;
            config.only_built = workspace.only_built;
            config.take_lints(&lints);
            // After the manifest's levels, `warnings` among them.
            config.command_line_from(workspace);
            config
        };
        let mut config = levels_in(&self.workspace);
        let host = self.workspace.host.as_deref().map(levels_in);
        config.flow.apply_package(&doc, Some(&self.workspace_manifest));
        if doc.contains_key("package") {
            config.apply_package(&doc, &self.workspace);
        }
        let in_use = if lints.inherits { self.shared.as_ref() } else { Some(&lints) };
        let why = match in_use {
            Some(Lints { no_tool: Some(tool), .. }) => Some(format!("rustc knows no tool `{tool}` with lints")),
            None => Some("it takes its lints from a workspace, and the root of this tree has no `[workspace.lints]`".into()),
            Some(_) => None,
        };
        if let Some(why) = why {
            self.refuse(&manifest, why, used);
        }
        let Found { lost, wrong, idle, targets } = look(dir, &doc, self.files);
        for why in wrong {
            self.refuse(&manifest, why, used);
        }
        for lost in lost {
            match lost.path {
                Some(path) if used && !inside(&self.root, &path) => drop(self.outside.insert(path)),
                Some(path) => {
                    let path = path.strip_prefix(&self.root).unwrap_or(&path).display();
                    self.refuse(&manifest, format!("its target `{}` is `{path}`, and the tree has no such file", lost.target), used);
                }
                None => self.refuse(&manifest, format!("its target `{}` has no `path` and no file in the usual places", lost.target), used),
            }
        }
        self.take_clippy_toml(dir, used, &mut config);
        for root_file in ["src/lib.rs", "src/main.rs"].map(|file| dir.join(file)) {
            if let Some(source) = self.files.text(&root_file).filter(|_| !idle.contains(&root_file)) {
                config.allow_from_crate_root(&source);
            }
        }
        if sound {
            self.idle.extend(idle.into_iter().map(|path| (dir.to_path_buf(), path)));
        }
        config.features = self.features.get(dir).cloned().unwrap_or_default();
        if config.on.has(Lint::UnexpectedCfgs) && doc.contains_key("package") {
            let of = if lints.inherits { self.workspace_manifest.get("workspace").and_then(|w| w.get("lints")) } else { doc.get("lints") };
            let lints = of.and_then(toml::Value::as_table);
            config.check_cfg = Some(Arc::new(CheckCfg::in_tree(dir, &doc, lints, &config.features, self.files)));
        }
        config.host = host.filter(|_| targets.iter().any(|t| t.host)).map(|host| Box::new(config.with_levels_of(&host)));
        if let Some(units) = &self.files.units
            && units.of(dir).iter().any(|t| t.host)
        {
            // Built for this machine, with features of its own.
            let mut host = config.host.take().map_or_else(|| config.clone(), |host| *host);
            host.features = units.features_on_host(dir);
            host.build_target = None;
            config.host = Some(Box::new(host)).filter(|host| **host != config);
        }
        if used && doc.contains_key("package") {
            if dir != self.root && doc.get("package").and_then(|p| p.get("metadata")).is_some_and(|m| m.get("nagz").is_some()) {
                self.warnings.insert((manifest.clone(), "nagz reads `metadata.nagz` in the root's `Cargo.toml` alone, not here".into()));
            }
            let (from, taken) =
                if lints.inherits { (self.root.join("Cargo.toml"), self.shared.as_ref()) } else { (manifest, Some(&lints)) };
            for config in [Some(&config), config.host.as_deref()].into_iter().flatten() {
                self.asked.package(&from, taken.unwrap_or(&Lints::default()), config, &self.switches);
            }
        }
        self.dirs.push(dir.to_path_buf());
        self.places.extend(places(dir, &doc));
        Some(self.configs.iter().position(|c| *c == config).unwrap_or_else(|| {
            self.configs.push(config);
            self.configs.len() - 1
        }))
    }
}

/// A file's answer: its cache key, its findings and whether they came from the cache.
struct Answer {
    key: String,
    found: Vec<Finding>,
    hit: bool,
    /// Its outline, which the lints of its crate may ask for: made here, where the file is parsed.
    outline: Option<Outline>,
    /// What it has by the macros of other files, if it calls any.
    shared: Option<BySharedAnswer>,
}

/// What a file has by the macros of others: its cache key, the findings and whether they came from the cache.
#[derive(Default)]
struct BySharedAnswer {
    key: String,
    found: AllByShared,
    hit: bool,
}

/// A file, by its path from the root, under a `tests` directory or named `tests.rs`: taken for one that is compiled only
/// for tests when no crate that nagz sees has it.
fn test_file(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "tests") || path.file_name().is_some_and(|n| n == "tests.rs")
}

/// What a file inherits that no `mod` that nagz sees reaches: where it is says what it is for. It is test code to clippy
/// only in the workspace's own `tests` directory, as a crate's root is ([`crate::modtree`]).
fn unreached(path: &Path) -> Inherited {
    Inherited { attrs: Trail::new(), test: test_file(path), test_code: path.starts_with("tests"), cfg_test: false }
}

/// What the files read say of others: a change may alter it where the file it is said of stays the same.
#[derive(Default)]
pub(crate) struct Elsewhere {
    guessed: Guessed,
    /// The findings of a file by itself that a macro takes back.
    by_macro: HashSet<crate_lints::Place>,
    /// [`std_names`], of the files that have any.
    names: HashMap<PathBuf, StdNames>,
    /// [`Shared::handed`].
    handed_on: HashMap<PathBuf, Vec<HandedOn>>,
    unnamed: HashMap<PathBuf, Unnamed>,
    /// The files that may have other findings when something names an idle file, by its macros or those that its `#[macro_use]` hands
    /// on: they call one by a name of std's, or give another name to one of std's.
    by_idle: HashSet<PathBuf>,
    /// Whether one that isn't linted would be among them. Its findings are the same on both sides while `handed` is.
    idle_by_idle: bool,
    /// The files that aren't idle with a `#[macro_use]`, or with macros that only such a one hands on.
    handed: BTreeMap<PathBuf, (bool, BTreeSet<String>)>,
    /// A file that is linted is left out of a build by what is above it, and not every package was read: one may load it too.
    off: bool,
    /// How the crates have each file, where a macro writes one of their `mod`s: a change to the macro alone may alter that.
    views: Option<HashMap<PathBuf, Vec<View>>>,
}

/// A file that is idle, skipped or guessed for: only as long as no other file names it, and one of a package that wasn't read may.
/// This is all that its findings depend on, whether one does or not.
#[derive(PartialEq)]
struct Unnamed {
    /// Its [`Cache::bytes_key`].
    text: String,
    left_out: bool,
    guessed: Vec<View>,
    is_open: bool,
    config: Arc<Config>,
    names: StdNames,
}

impl Elsewhere {
    /// What a run on a part of the tree says of its `files`, `names` in their order. Those of `idle` and `set_aside` aren't linted.
    fn new(
        files: &[(PathBuf, usize)],
        read: &[Option<Read>],
        (names, handed): (&[StdNames], &HashMap<&Path, Vec<HandedOn>>),
        configs: &[Config],
        guessed: &Guessed,
        (idle, set_aside): (&HashSet<PathBuf>, &HashSet<PathBuf>),
    ) -> Elsewhere {
        let configs: Vec<Arc<Config>> = configs.iter().cloned().map(Arc::new).collect();
        let handed_on = handed.iter().map(|(path, names)| (path.to_path_buf(), names.clone())).collect();
        let mut out = Elsewhere { handed_on, ..Elsewhere::default() };
        let summaries = |of_idle: bool| {
            let read = files.iter().zip(read).filter(move |((path, _), _)| idle.contains(path) == of_idle);
            read.filter_map(|(_, r)| Some(&r.as_ref()?.summary))
        };
        let idle_rules = summaries(true).any(|s| s.has_rules);
        let mut idle_names: BTreeSet<&String> = summaries(true).flat_map(|s| s.macros.open.iter().chain(&s.macros.by_attribute)).collect();
        // One in an idle file hands on the macros of the files that no crate has too ([`std_names`]).
        if summaries(true).any(|s| s.mods.iter().any(|m| m.macro_use)) {
            idle_names.extend(summaries(false).flat_map(|s| &s.macros.by_attribute));
        }
        for (((path, at), read), names) in files.iter().zip(read).zip(names) {
            if !names.is_empty() {
                out.names.insert(path.clone(), names.clone());
            }
            let views = guessed.views(path);
            let left_out = idle.contains(path) || set_aside.contains(path);
            let text = || read.as_ref().and_then(|r| std::str::from_utf8(&r.bytes).ok()).unwrap_or_default();
            if idle_rules || !idle_names.is_empty() {
                let calls = idle_names.iter().any(|name| !names.open.contains(*name) && text().contains(name.as_str()));
                if calls || (idle_rules && !names.others && may_rename_a_lint_s_macro(text())) {
                    if left_out {
                        out.idle_by_idle = true;
                    } else {
                        out.by_idle.insert(path.clone());
                    }
                }
            }
            if let Some(Read { summary, .. }) = read.as_ref().filter(|_| !idle.contains(path)) {
                let hands_on = summary.mods.iter().any(|m| m.macro_use);
                if hands_on || !summary.macros.by_attribute.is_empty() {
                    out.handed.insert(path.clone(), (hands_on, summary.macros.by_attribute.clone()));
                }
            }
            if left_out || !views.is_empty() {
                let unnamed = Unnamed {
                    text: read.as_ref().map_or_default(|r| r.key.clone()),
                    left_out,
                    guessed: views.iter().map(|(_, view)| view.clone()).collect(),
                    is_open: guessed.is_open(path),
                    config: configs[*at].clone(),
                    names: StdNames { others: names.others && may_rename_a_lint_s_macro(text()), ..names.clone() },
                };
                out.unnamed.insert(path.clone(), unnamed);
            }
        }
        out
    }

    /// Whether a package that wasn't read may decide what the change from this to `other` adds, by a file that it names. `counts` says
    /// of which files the findings do.
    pub(crate) fn is_unsure(&self, other: &Elsewhere, counts: impl Fn(&PathBuf) -> bool) -> bool {
        self.off
            || other.off
            || self.unnamed != other.unnamed
            || self.by_idle.iter().chain(&other.by_idle).any(counts)
            || ((self.idle_by_idle || other.idle_by_idle) && self.handed != other.handed)
    }

    /// The files of which this and `other` don't say the same, where that may be another finding. `text` has those that didn't change.
    pub(crate) fn differ(&self, other: &Elsewhere, text: impl Fn(&Path) -> Option<String>) -> HashSet<PathBuf> {
        let none = StdNames::default();
        let named = self.names.keys().chain(other.names.keys()).filter(|path| {
            let [was, now] = [self, other].map(|side| side.names.get(*path).unwrap_or(&none));
            was.open != now.open || (was.others != now.others && text(path).is_some_and(|text| may_rename_a_lint_s_macro(&text)))
        });
        let handed_on = self.handed_on.keys().chain(other.handed_on.keys());
        let handed_on = handed_on.filter(|path| self.handed_on.get(*path) != other.handed_on.get(*path));
        let by_macro = self.by_macro.symmetric_difference(&other.by_macro).map(|(path, ..)| path);
        // A side without any says nothing of its files, and then each of the other's may be had in another way.
        let views = |side: &'_ Elsewhere, path: &PathBuf| side.views.as_ref().and_then(|views| views.get(path)).cloned();
        let had = self.views.iter().chain(&other.views).flat_map(HashMap::keys).filter(|path| views(self, path) != views(other, path));
        self.guessed.differ(&other.guessed).into_iter().chain(named.chain(handed_on).chain(by_macro).chain(had).cloned()).collect()
    }
}

/// How a file is had that no crate is seen to have: as the modules that [`Guessed`] takes it for, by itself, or both, unless it is
/// idle. `package` is its package's configuration, with the attributes of the crate's root and without: a guess has those. One that a
/// `mod` in a macro's tokens loads ([`ModTree::by_macros`]) has the levels on it.
fn alone_as<'a>(path: &Path, root: &Path, (tree, guessed): (&ModTree, &Guessed), package: (&'a Config, &'a Config)) -> Vec<Crates<'a>> {
    let above = unreached(path.strip_prefix(root).unwrap_or(path));
    let views = guessed.views(path);
    let by_itself = (views.is_empty() || guessed.is_open(path)).then(|| {
        let view = |attrs: Trail, of_mod: Option<usize>| View {
            above: Inherited { attrs, ..above.clone() },
            builds: Builds::Plain,
            of_mod,
            of_crate: 0,
            private: true,
            open: false,
            hidden: false,
            mod_rs: true,
            host: false,
            unsure: true,
            elsewhere: false,
            below: BTreeMap::new(),
        };
        let by_macro = tree.by_macros().get(path);
        let views = by_macro.map(|mods| mods.iter().map(|levels| view(levels.clone().into(), Some(0))).collect());
        Crates::new(package.0, views.unwrap_or_else(|| vec![view(Trail::new(), None)]), false)
    });
    let mut out: Vec<View> = Vec::new();
    for (_, view) in views {
        let mut view = view.clone();
        // Where the file is says so still.
        view.above.test |= above.test;
        view.above.test_code |= above.test_code;
        view.above.cfg_test |= above.cfg_test;
        if !out.contains(&view) {
            out.push(view);
        }
    }
    let config = package.1.for_crate(out.iter().all(|view| view.host));
    let guess = (!out.is_empty()).then_some(Crates::new(config, out, false));
    guess.into_iter().chain(by_itself).collect()
}

/// `work` on every item of `items`, on `threads` workers; answers in the items' order.
pub(crate) fn on_threads<T: Sync, R: Send>(items: &[T], threads: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let counting = crate::work::counting();
    let one = || {
        crate::work::carry(counting, || {
            let mut mine = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                mine.push((i, work(item)));
            }
            mine
        })
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.max(1)).map(|_| nesting::worker(scope, one)).collect();
        // A worker that panicked took its answers with it: without them the run would look clean.
        let joined = workers.into_iter().map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        joined
            .flat_map(|(mine, counted)| {
                crate::work::carried(counted);
                mine
            })
            .collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// A file read in pass 1.
struct Read {
    bytes: Vec<u8>,
    /// Their hash.
    key: String,
    summary: Summary,
    /// The cache hasn't the summary.
    new: bool,
    /// The file nests too deep for a summary.
    too_deep: bool,
}

/// Read `files`, with the summaries that the cache doesn't have.
fn read_files(files: &[(PathBuf, usize)], source: &dyn Files, known: &Cache, threads: usize) -> Vec<Option<Read>> {
    on_threads(files, threads, |(path, _)| {
        let bytes = source.read(path)?;
        let key = Cache::bytes_key(&bytes);
        if let Some(summary) = known.kept_summary(&key) {
            return Some(Read { bytes, key, summary: summary.clone(), new: false, too_deep: false });
        }
        let (summary, too_deep) = nesting::watch(|| summarize(std::str::from_utf8(&bytes).unwrap_or("")));
        Some(Read { bytes, key, summary, new: true, too_deep })
    })
}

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
    lint_scoped(&Whole::of_run(source, base), base, cache, threads, None).0
}

/// Each Rust file of `source` with the crates that have it, as [`lint_scoped`] lints it, given to `then` with the paths of the run's
/// skips. A file that these leave out isn't among them.
#[cfg(feature = "types")]
pub(crate) fn with_crates<R>(source: &Whole<'_>, base: &Config, threads: usize, then: impl FnOnce(&[InCrates<'_>], &[PathBuf]) -> R) -> R {
    let Walked { packages, files, read, summaries, tree, .. } = walk_crates(source, base, &Cache::default(), threads, &|_| true);
    let set_aside = set_aside(&packages.skip, &files, &packages, &summaries);
    let in_tree: Vec<Config> = packages.configs.iter().map(Config::without_crate_root).collect();
    let guessed = Guessed::default();
    let leveled = leveled(&summaries);
    let linted = files.iter().zip(&read).filter(|((path, _), _)| !set_aside.contains(path));
    let all = linted.filter_map(|((path, at), read)| {
        let text = std::str::from_utf8(&read.as_ref()?.bytes).ok()?;
        let mut crates = crates_of(tree.views(path), &packages, &in_tree);
        if crates.is_empty() {
            crates.extend(alone_as(path, source.root(), (&tree, &guessed), (&packages.configs[*at], &in_tree[*at])));
        }
        look_below(&mut crates, path, (&summaries, &leveled), source);
        Some(InCrates { path: path.strip_prefix(source.root()).unwrap_or(path), text, crates, under: tree.under(path) })
    });
    then(&all.collect::<Vec<_>>(), &packages.skip)
}

/// A file, by its path from the root, and the crates that have it.
#[cfg(feature = "types")]
pub(crate) struct InCrates<'a> {
    pub(crate) path: &'a Path,
    pub(crate) text: &'a str,
    pub(crate) crates: Vec<Crates<'a>>,
    /// [`ModTree::under`]: none for a file that no crate is seen to have.
    pub(crate) under: Vec<Vec<String>>,
}

/// Which files a scoped run reads and which of them it lints.
pub(crate) struct Scope {
    /// The directories whose `.rs` files are read for the module tree: the packages of the linted files.
    pub(crate) read: Vec<PathBuf>,
    /// Every file is linted, also one that only the module tree finds.
    pub(crate) all: bool,
    /// A macro that a library of the tree exports may be another: what it is given is linted in each file read that calls one.
    pub(crate) by_library: bool,
    /// The files linted; the others read only give the module tree its summaries.
    pub(crate) lint: HashSet<PathBuf>,
    /// What [`crate::cargo_metadata`] or [`crate::cargo_lints`] says may be another: it is by the levels of all packages. When not, it is
    /// asked on neither side.
    pub(crate) members: bool,
}

/// The packages of `source`, with the workspace's configuration last, and the Rust files that `in_scope` names with their
/// configuration's place.
fn files_of<'a>(source: &'a Whole<'a>, base: &Config, in_scope: &dyn Fn(&PathBuf) -> bool) -> (Packages<'a>, Vec<(PathBuf, usize)>) {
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

/// A tree's files, read, and the crates that have them.
struct Walked<'a> {
    packages: Packages<'a>,
    files: Vec<(PathBuf, usize)>,
    /// Those of `files`, in their order.
    read: Vec<Option<Read>>,
    summaries: HashMap<PathBuf, Summary>,
    tree: ModTree,
    /// Whether a macro writes a `mod`, or takes one away.
    by_macros: bool,
    /// The summaries with what macros write that the cache doesn't have, by their [`Cache::written_key`].
    written: HashMap<String, Summary>,
}

/// Read the files that `in_scope` names and those that their crates load from elsewhere.
fn walk_crates<'a>(source: &'a Whole<'a>, base: &Config, known: &Cache, threads: usize, in_scope: &dyn Fn(&PathBuf) -> bool) -> Walked<'a> {
    let (mut packages, mut files) = files_of(source, base, in_scope);
    let mut read = read_files(&files, source, known, threads);
    let mut listed: HashSet<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
    let mut summaries: HashMap<PathBuf, Summary> = HashMap::new();
    let mut tree;
    let mut from = 0;
    let mut rounds = 0;
    let mut written = HashMap::new();
    // What a listing leaves out is read when a crate turns out to have it, which is rare: most trees are walked once.
    loop {
        let new = files[from..].iter().zip(&read[from..]).filter_map(|((path, _), r)| Some((path, r.as_ref()?)));
        summaries.extend(new.filter(|(_, r)| r.summary != Summary::default()).map(|(path, r)| (path.clone(), r.summary.clone())));
        from = files.len();
        tree = packages.module_tree(&summaries);
        let mut more: Vec<PathBuf> = tree.reached(&summaries, source).into_iter().filter(|p| !listed.contains(p)).collect();
        if more.is_empty() {
            // A module that a macro writes may have the next macro, or the call of one.
            if rounds < MOST_ROUNDS && write_modules(&packages, (&files, &read), &tree, &mut summaries, (known, &mut written), threads) {
                rounds += 1;
                continue;
            }
            break;
        }
        more.sort();
        listed.extend(more.iter().cloned());
        files.extend(more.into_iter().map(|path| {
            // The configuration is for one that no crate has: one under an excluded directory gets the root's.
            let at = path.parent().and_then(|d| packages.of(d)).unwrap_or(0);
            (path, at)
        }));
        read.extend(read_files(&files[from..], source, known, threads));
    }
    tree.mark_elsewhere(&summaries, source);
    metered("disallowed_methods", || take_reexports(&mut packages, &mut files, &read, known, threads));
    Walked { packages, files, read, summaries, tree, by_macros: rounds > 0, written }
}

/// How often the module tree is asked again for what the macros in it write: once for each `mod` that a macro writes in a file that
/// another such `mod` loads.
const MOST_ROUNDS: usize = 16;

/// Put into `summaries` the modules that the crates' own macros write, in the place of the calls that write them. Whether one changed.
fn write_modules(
    packages: &Packages<'_>,
    (files, read): (&[(PathBuf, usize)], &[Option<Read>]),
    tree: &ModTree,
    summaries: &mut HashMap<PathBuf, Summary>,
    (cache, new): (&Cache, &mut HashMap<String, Summary>),
    threads: usize,
) -> bool {
    let of_rules = |s: &Summary| s.scopes.items.iter().any(|item| matches!(item, Scoped::Rules { .. }));
    let names = |all: bool| -> HashSet<&str> {
        let those = summaries.values().filter(|s| of_rules(s) && (all || s.loaders.any || !s.in_macros.is_empty()));
        let items = those.flat_map(|s| &s.scopes.items);
        items.filter_map(|item| if let Scoped::Rules { name, .. } = item { Some(name.as_str()) } else { None }).collect()
    };
    // A macro may write a `mod` that it has itself, or one that it is given.
    let (any, naming) = (names(true), names(false));
    let may_write = |(path, r): &(&PathBuf, &Read)| {
        // One of a library has no `mod` of the file's itself.
        if !r.summary.in_macros.is_empty() && !r.too_deep && !tree.views(path).is_empty() {
            return true;
        }
        let of = if r.summary.in_macros.is_empty() { &naming } else { &any };
        let has_one = || std::str::from_utf8(&r.bytes).is_ok_and(|text| shared_macros::called(text).any(|name| of.contains(name)));
        !of.is_empty() && !r.too_deep && !tree.views(path).is_empty() && has_one()
    };
    let known = files.iter().zip(read).filter_map(|((path, _), r)| Some((path, r.as_ref()?)));
    let asked: Vec<(&PathBuf, &Read)> = known.filter(may_write).collect();
    if asked.is_empty() {
        return false;
    }
    let only: HashSet<&Path> = asked.iter().map(|(path, _)| path.as_path()).collect();
    let shared = Shared::of(files, read, &tree.roots, summaries, packages.files, Some(&only));
    let libraries = LibraryMacros::new(packages.files);
    let none = Summary::default();
    let made = &*new;
    let written = on_threads(&asked, threads, |&(path, r)| {
        let text = std::str::from_utf8(&r.bytes).ok()?;
        let (package, _) = tree.views(path).first()?;
        let year = packages.by_dir.get(&packages.dirs[*package]).copied().flatten().map_or(2024, |at| packages.configs[at].edition);
        let given = shared.given.get(path.as_path()).map_or(&[][..], Vec::as_slice);
        let calls = (!r.summary.in_macros.is_empty() && year >= 2018)
            .then(|| libraries.calls(&packages.dirs[*package], names_called(text), given, None));
        let lent = calls.flatten().map_or_default(|calls| libraries.lent(&calls, text, given));
        let all = [given, &lent.given()].concat();
        let others = (all.as_slice(), shared.handed.get(path.as_path()).map_or(&[][..], Vec::as_slice));
        let key = Cache::written_key(&r.key, year, others);
        let is_new = |summary: &Summary| summaries.get(path).unwrap_or(&none) != summary;
        if let Some(had) = made.get(&key).or_else(|| cache.kept_summary(&key)) {
            return is_new(had).then(|| (path.clone(), had.clone(), None));
        }
        let source = nesting::watch(|| nesting::tree_in(text, year)).0?;
        let macros = StdNames::default();
        let own = OwnMacros::new(text, source.syntax(), &macros, year);
        let written = crate::expansion::of_items(text, source.syntax(), &own, others);
        let now = if written.is_empty() { r.summary.clone() } else { with_written(&r.summary, &source, &written) };
        Some((path.clone(), now, Some(key)))
    });
    let written: Vec<(PathBuf, Summary, Option<String>)> = written.into_iter().flatten().collect();
    let mut changed = false;
    for (path, now, key) in written {
        if let Some(key) = key {
            new.insert(key, now.clone());
        }
        if summaries.get(&path).unwrap_or(&none) != &now {
            changed = true;
            summaries.insert(path, now);
        }
    }
    changed
}

/// Give each package with `disallowed-methods` the paths by which the libraries that it names hand on what that lists
/// ([`mod@reexports`]). Its files get a configuration of their own then.
fn take_reexports(packages: &mut Packages<'_>, files: &mut [(PathBuf, usize)], read: &[Option<Read>], known: &Cache, threads: usize) {
    // In edition 2015 a path starts elsewhere.
    let asks = |c: &Config| !c.disallowed_methods.is_empty() && c.on.has(Lint::DisallowedMethods) && c.edition >= 2018;
    if !packages.configs.iter().any(asks) {
        return;
    }
    let source = packages.files;
    let modules: BTreeSet<String> = packages.configs.iter().filter(|c| asks(c)).flat_map(modules_of).collect();
    let items: BTreeSet<Vec<String>> = packages.configs.iter().filter(|c| asks(c)).flat_map(items_of).collect();
    let text = |r: &Option<Read>| MayHandOn::of(std::str::from_utf8(&r.as_ref()?.bytes).ok()?, &modules).into();
    let hands_on: Vec<Option<MayHandOn>> = on_threads(read, threads, text);
    let hands_on: HashMap<&Path, MayHandOn> = files
        .iter()
        .zip(hands_on)
        .filter_map(|((path, _), hands_on)| Some((path.as_path(), hands_on.filter(|h| !h.is_empty())?)))
        .collect();
    let texts: HashMap<&Path, (&str, &str)> = files
        .iter()
        .zip(read)
        .filter_map(|((path, _), r)| Some((path.as_path(), (std::str::from_utf8(&r.as_ref()?.bytes).ok()?, r.as_ref()?.key.as_str()))))
        .collect();
    let mut libraries = Libraries::new(source, &packages.features, known, modules, items);
    (libraries.texts, libraries.hands_on, libraries.dependencies.threads) = (texts.clone(), hands_on, threads);
    let dirs: HashSet<&Path> = packages.dirs.iter().map(PathBuf::as_path).collect();
    let package_of = |path: &Path| path.ancestors().find(|dir| dirs.contains(dir)).map(Path::to_path_buf);
    let mut of_package: HashMap<PathBuf, Vec<&str>> = HashMap::new();
    for (path, (text, _)) in &texts {
        if let Some(dir) = path.parent().and_then(package_of) {
            of_package.entry(dir).or_default().push(text);
        }
    }
    let mut own: HashMap<PathBuf, usize> = HashMap::new();
    let mut configs = Vec::new();
    for dir in &packages.dirs {
        let Some(config) = packages.by_dir.get(dir).copied().flatten().map(|at| &packages.configs[at]).filter(|c| asks(c)) else {
            continue;
        };
        let found = libraries.named_by(dir, config, of_package.get(dir).map_or(&[], Vec::as_slice));
        if !found.is_empty() {
            own.insert(dir.clone(), packages.configs.len() + configs.len());
            let mut config = config.clone();
            config.change_both(|config| config.reexports = found.clone());
            configs.push(config);
        }
    }
    if configs.is_empty() {
        return;
    }
    for (dir, at) in &mut packages.by_dir {
        if at.is_some() {
            *at = package_of(dir).and_then(|package| own.get(&package).copied()).or(*at);
        }
    }
    let of_file = |path: &Path| path.parent().and_then(package_of).and_then(|package| own.get(&package).copied());
    let taken: Vec<Option<usize>> = files.iter().map(|(path, _)| of_file(path)).collect();
    packages.configs.extend(configs);
    for ((_, at), own) in files.iter_mut().zip(taken) {
        *at = own.unwrap_or(*at);
    }
}

/// The modules of std's with something that `disallowed-methods` lists.
fn modules_of(config: &Config) -> BTreeSet<String> {
    config.disallowed_methods.iter().flat_map(|d| reexports::modules_of(&d.path)).collect()
}

/// The items of std's that `disallowed-methods` lists.
fn items_of(config: &Config) -> BTreeSet<Vec<String>> {
    config.disallowed_methods.iter().flat_map(|d| reexports::items_of(&d.path)).collect()
}

/// What the libraries of the tree hand on, each read once.
struct Libraries<'a> {
    files: &'a Whole<'a>,
    features: &'a BTreeMap<PathBuf, Features>,
    known: &'a Cache,
    /// The modules of std's that are asked for.
    modules: BTreeSet<String>,
    /// The files that the run has read, each with its key, and those of them that may hand on something of `modules`.
    texts: HashMap<&'a Path, (&'a str, &'a str)>,
    hands_on: HashMap<&'a Path, MayHandOn>,
    manifests: reexports::Manifests<'a>,
    may: HashMap<PathBuf, MayHandOn>,
    found: HashMap<PathBuf, Exports>,
    /// The same of those that may hand on more, with the items of their own that are asked for.
    walked: HashMap<PathBuf, Arc<Exports>>,
    dependencies: Dependencies<'a>,
}

impl<'a> Libraries<'a> {
    fn new(
        files: &'a Whole<'a>,
        features: &'a BTreeMap<PathBuf, Features>,
        known: &'a Cache,
        modules: BTreeSet<String>,
        items: BTreeSet<Vec<String>>,
    ) -> Libraries<'a> {
        Libraries {
            files,
            features,
            known,
            modules,
            texts: HashMap::new(),
            hands_on: HashMap::new(),
            manifests: reexports::Manifests::new(files),
            may: HashMap::new(),
            found: HashMap::new(),
            walked: HashMap::new(),
            dependencies: Dependencies::new(files, files.cargo_home.clone(), items),
        }
    }

    /// [`Config::reexports`] of the package in `dir`, whose files have the texts `of_package`.
    fn named_by(&mut self, dir: &Path, config: &Config, of_package: &[&str]) -> reexports::Reexports {
        self.of_items(dir, &modules_of(config), &items_of(config), of_package)
    }

    /// [`Libraries::named_by`], for the `items` of std's that are in `modules`.
    fn of_items(
        &mut self,
        dir: &Path,
        modules: &BTreeSet<String>,
        items: &BTreeSet<Vec<String>>,
        of_package: &[&str],
    ) -> reexports::Reexports {
        let mut out = BTreeSet::new();
        for (name, dirs) in self.manifests.libraries(dir) {
            // What this says is of the libraries and this list alone, not of what else is in the run.
            if !dirs.iter().all(|dir| self.may_hand_on(dir).one_of(modules))
                || !of_package.iter().any(|text| reexports::has_word(text, &name))
                || of_package.iter().any(|text| reexports::may_name_a_module(text, &name))
            {
                continue;
            }
            let mut each = dirs.iter().map(|dir| self.of(dir).under(&name, items.iter()));
            let first = each.next().unwrap_or_default();
            // Where the targets name different packages, only what all of them hand on.
            out.extend(each.fold(first, |all, one| &all & &one));
        }
        let unsure = self.unsure(dir, items, of_package, &mut out);
        reexports::Reexports::of(out).and_maybe(unsure)
    }

    /// What the libraries that the package in `dir` names may hand on of `items` beside what `out` has. What one outside of the tree
    /// does hand on is put in `out`.
    fn unsure(
        &mut self,
        dir: &Path,
        items: &BTreeSet<Vec<String>>,
        of_package: &[&str],
        out: &mut BTreeSet<reexports::Reexport>,
    ) -> BTreeMap<String, Unsure> {
        let mut unsure = BTreeMap::new();
        // Most packages call nothing of such a name, and few libraries have to be read.
        let lasts: BTreeSet<&str> = items.iter().filter_map(|item| item.last()).map(String::as_str).collect();
        let calls: Vec<Calls<'_>> = {
            let threads = self.dependencies.threads.min(1 + of_package.len() / 16);
            on_threads(of_package, threads, |text| Calls::of(text, &lasts)).into_iter().flatten().collect()
        };
        if calls.is_empty() {
            return unsure;
        }
        for (name, Named { all, missing }) in self.dependencies.of_package(dir, &mut self.manifests) {
            if !calls.iter().any(|calls| calls.go_through(&name)) || of_package.iter().any(|text| reexports::may_name_a_module(text, &name))
            {
                continue;
            }
            let mut one = Unsure { missing, ..Unsure::default() };
            if missing {
                one.ends = self.dependencies.unknown();
            }
            let mut each = Vec::new();
            for library in &all {
                let may = self.maybe(library);
                one.ends.extend(may.ends.iter().cloned());
                if may.ends.is_empty() {
                    each.push(None);
                    continue;
                }
                each.push(match library {
                    Library::Tree(dir) => {
                        let found = self.walked.get(dir).cloned();
                        let found = found.unwrap_or_else(|| Arc::new(self.read(dir, &may.suspects())));
                        self.walked.insert(dir.clone(), Arc::clone(&found));
                        Some((found.under(&name, items.iter()), found.own.clone()))
                    }
                    Library::Outside(package) => {
                        let found = self.dependencies.exports(*package, &may.suspects(), &self.files.cut);
                        found.map(|found| (found.under(&name, items.iter()), found.own.clone()))
                    }
                });
            }
            one.ends.retain(|(_, item)| items.contains(item));
            if one.ends.is_empty() {
                continue;
            }
            // Where the targets name different packages, only what all of them have.
            if !missing && let Some(each) = each.into_iter().collect::<Option<Vec<_>>>() {
                let named = |path: Vec<String>| std::iter::once(name.clone()).chain(path).collect::<Vec<_>>();
                let mut each = each.into_iter();
                let first = each.next().unwrap_or_default();
                let (paths, own) = each.fold(first, |all, one| (&all.0 & &one.0, &all.1 & &one.1));
                out.extend(paths);
                one.own = own.into_iter().map(named).collect();
            }
            unsure.insert(name, one);
        }
        unsure
    }

    /// What `library` may hand on.
    fn maybe(&mut self, library: &Library) -> Arc<Maybe> {
        let (texts, files) = (&self.texts, self.files);
        let text = |path: &Path| match texts.get(path) {
            Some((text, _)) => Some(Cow::Borrowed(*text)),
            None => files.text(path).map(Cow::Owned),
        };
        self.dependencies.may(library, &text, &mut self.manifests)
    }

    fn may_be_std(&mut self, dir: &Path) -> Arc<Maybe> {
        self.maybe(&Library::Tree(dir.to_path_buf()))
    }

    fn of(&mut self, dir: &Path) -> &Exports {
        if !self.found.contains_key(dir) {
            let found = if self.hands_on(dir, 1) { self.read(dir, &Suspects::default()) } else { Exports::default() };
            self.found.insert(dir.to_path_buf(), found);
        }
        &self.found[dir]
    }

    fn text(&self, path: &Path) -> Option<Cow<'a, str>> {
        match self.texts.get(path) {
            Some((text, _)) => Some(Cow::Borrowed(*text)),
            None => self.files.text(path).map(Cow::Owned),
        }
    }

    /// What the files of the library of the package in `dir` may hand on.
    fn may_hand_on(&mut self, dir: &Path) -> &MayHandOn {
        if !self.may.contains_key(dir) {
            let files = library(dir, self.files).map_or_default(|dir| rust_files_in(&dir, self.files));
            let of_file = |path: &PathBuf| {
                if self.texts.contains_key(path.as_path()) {
                    return self.hands_on.get(path.as_path()).cloned().unwrap_or_default();
                }
                self.files.text(path).map_or_default(|text| MayHandOn::of(&text, &self.modules))
            };
            let all = files.iter().map(of_file).fold(MayHandOn::default(), MayHandOn::and);
            self.may.insert(dir.to_path_buf(), all);
        }
        &self.may[dir]
    }

    fn outline(&self, path: &Path, text: &str) -> Outline {
        let key = self.texts.get(path).map_or_else(|| Cache::bytes_key(text.as_bytes()), |(_, key)| (*key).to_string());
        self.known.outline(&key).cloned().unwrap_or_else(|| nesting::watch(|| outline(text, 2024)).0)
    }

    /// Whether a file of the library of the package in `dir` does hand on something of std's: the text of a macro, a string or a
    /// comment may only look like it.
    fn hands_on(&self, dir: &Path, threads: usize) -> bool {
        let one = |path: &PathBuf| {
            let read = self.texts.get(path.as_path());
            let may = read.is_none() || self.hands_on.contains_key(path.as_path());
            may.then(|| self.text(path)).flatten().is_some_and(|text| {
                let may = read.is_some() || !MayHandOn::of(&text, &self.modules).is_empty();
                may && reexports::hands_on_std(&self.outline(path, &text).items)
            })
        };
        let of_library = library(dir, self.files).map_or_default(|dir| rust_files_in(&dir, self.files));
        on_threads(&of_library, threads, one).contains(&true)
    }

    fn read(&self, dir: &Path, suspects: &Suspects) -> Exports {
        let none = Features::new();
        let (files, on) = (self.files, self.features.get(dir).unwrap_or(&none));
        // On a worker, whose stack is deep enough for a parse.
        let read = |dir: &&Path| {
            reexports::exports(dir, (files, &files.cut), on, &|path| self.text(path), &|path, text| self.outline(path, text), suspects)
        };
        on_threads(&[dir], 1, read).pop().unwrap_or_default()
    }
}

/// The packages whose files may have other findings since what a library hands on is another on the two `sides`: those that name
/// a library of one of `changed`. The manifests are all read, but only when one of those hands on something else. And those
/// whose module of a library's name comes or goes with one of `files`, each a changed file and its package: it hides the
/// library in all of their files. `changed` has the packages whose manifest or features changed.
pub(crate) fn by_reexports(
    sides: [&Whole<'_>; 2],
    changed: &BTreeSet<PathBuf>,
    files: &[(&PathBuf, PathBuf)],
    threads: usize,
) -> BTreeSet<PathBuf> {
    let (mut modules, mut items) = (BTreeSet::new(), BTreeSet::new());
    for side in sides {
        let of_tree = side.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "clippy.toml" || n == ".clippy.toml")).cloned();
        let all: BTreeSet<PathBuf> = of_tree.chain(side.clippy_toml(side.root()).map(|place| place.path)).collect();
        let texts = all.iter().filter_map(|path| side.clippy_text(path)).filter(|text| text.contains("disallowed-methods"));
        for text in texts {
            modules.extend(reexports::modules_of(&text));
            items.extend(reexports::items_of(&text));
        }
    }
    let mut out = BTreeSet::new();
    if modules.is_empty() {
        return out;
    }
    let (none, known) = (BTreeMap::new(), Cache::default());
    let mut may = sides.map(|side| Libraries::new(side, &none, &known, modules.clone(), items.clone()));
    // The files of a library that didn't change are the same on both sides: those of the head are read, and what the others were.
    let mut had: HashSet<&PathBuf> = HashSet::new();
    for (path, dir) in files.iter().filter(|(path, _)| path.extension().is_some_and(|e| e == "rs")) {
        let was = sides[0].text(path).filter(|text| !MayHandOn::of(text, &modules).is_empty());
        if was.is_some_and(|text| on_threads(&[&text], 1, |text| reexports::hands_on_std(&may[0].outline(path, text).items)) == [true]) {
            had.insert(dir);
        }
    }
    let mut asked: HashMap<PathBuf, bool> = HashMap::new();
    let [mut base, mut head] = sides.map(|side| Libraries::new(side, &none, &known, modules.clone(), items.clone()));
    let mut hands_on = |dir: &PathBuf| {
        // Of a package whose manifest changed the library may be in another place.
        let ask = || {
            had.contains(dir)
                || head.hands_on(dir, threads)
                || (changed.contains(dir) && base.hands_on(dir, threads))
                || [&mut head, &mut base].into_iter().any(|side| !side.may_be_std(dir).ends.is_empty())
        };
        *asked.entry(dir.clone()).or_insert_with(ask)
    };
    let mut other = changed.clone();
    for (path, dir) in files {
        let [was, now] = sides.map(|side| side.text(path).unwrap_or_default());
        if was == now {
            continue;
        }
        // Most changes are in the body of a function, and leave what the file gives as it was: the libraries aren't read then.
        let named: Vec<_> = may.iter_mut().flat_map(|side| side.manifests.libraries(dir)).collect();
        let moved = |name: &str| reexports::may_name_a_module(&was, name) != reexports::may_name_a_module(&now, name);
        if named.iter().any(|(name, dirs)| moved(name) && dirs.iter().any(&mut hands_on)) {
            out.insert(dir.clone());
        }
        // One of the name of a library outside of the tree: what that hands on isn't asked, as such a module is rare.
        let mut outside =
            may.iter_mut().flat_map(|side| side.manifests.names(dir)).filter(|name| named.iter().all(|(tree, _)| tree != name));
        if outside.any(|name| moved(&name)) {
            out.insert(dir.clone());
        }
        if other.contains(dir) {
            continue;
        }
        let keys: BTreeSet<String> =
            may.iter_mut().flat_map(|side| side.dependencies.of_package(dir, &mut side.manifests).into_keys()).collect();
        let mut names = maybe_std::names(&items);
        names.extend(keys.iter().map(String::as_str));
        let gives = |text: &&String| {
            let of_file = nesting::watch(|| outline(text, 2024)).0;
            (reexports::given(&of_file.items), of_file.attrs, maybe_std::given_by(text, &names))
        };
        let given = on_threads(&[&was, &now], threads, gives);
        if given[0] != given[1] || MayHandOn::of(&was, &modules) != MayHandOn::of(&now, &modules) || was.is_empty() || now.is_empty() {
            other.insert(dir.clone());
        }
    }
    other.retain(hands_on);
    out.extend(by_the_lock(sides, &modules, &items, threads));
    if other.is_empty() {
        return out;
    }
    let features = sides.map(|side| enabled(side));
    let [was, now] = [0, 1].map(|i| {
        let mut side = Libraries::new(sides[i], &features[i], &known, modules.clone(), items.clone());
        let mut one = |dir: &PathBuf| {
            let maybe = side.may_be_std(dir);
            (may[i].may_hand_on(dir).clone(), side.read(dir, &maybe.suspects()), maybe.ends.clone())
        };
        other.iter().map(&mut one).collect::<Vec<_>>()
    });
    let differ: HashSet<&PathBuf> =
        other.iter().zip(was.iter().zip(&now)).filter(|(_, (was, now))| was != now).map(|(dir, _)| dir).collect();
    if differ.is_empty() {
        return out;
    }
    for (side, may) in sides.into_iter().zip(&mut may) {
        let dirs = side.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml")).filter_map(|p| p.parent());
        let mut names_one = |dir: &&Path| may.manifests.libraries(dir).values().flatten().any(|to| differ.contains(to));
        out.extend(dirs.filter(|dir| names_one(dir)).map(Path::to_path_buf));
    }
    out
}

/// The packages for which a library outside of the tree hands on something else of `items` since `Cargo.lock` is another on the two
/// `sides`: only those whose dependencies moved are looked at.
fn by_the_lock(sides: [&Whole<'_>; 2], modules: &BTreeSet<String>, items: &BTreeSet<Vec<String>>, threads: usize) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let [was, now] = sides.map(|side| side.text(&side.root().join("Cargo.lock")).unwrap_or_default());
    if was == now {
        return out;
    }
    let (none, known) = (BTreeMap::new(), Cache::default());
    let mut sides = sides.map(|side| {
        let mut one = Libraries::new(side, &none, &known, modules.clone(), items.clone());
        one.dependencies.threads = threads;
        one
    });
    let (was, now) = (sides[0].dependencies.lock().by_member(), sides[1].dependencies.lock().by_member());
    let moved: BTreeSet<String> =
        was.keys().chain(now.keys()).filter(|name| was.get(*name) != now.get(*name)).map(ToString::to_string).collect();
    let manifests = sides[1].files.paths().iter().filter(|p| p.ends_with("Cargo.toml"));
    for dir in manifests.filter_map(|p| p.parent()).collect::<Vec<_>>() {
        let name = sides[1].manifests.of(dir).get("package").and_then(|p| p.get("name")).and_then(toml::Value::as_str);
        if !name.is_some_and(|name| moved.contains(name)) {
            continue;
        }
        let [was, now] = sides.each_mut().map(|side| {
            let texts: Vec<String> = rust_files_in(dir, side.files).iter().filter_map(|path| side.files.text(path)).collect();
            side.of_items(dir, modules, items, &texts.iter().map(String::as_str).collect::<Vec<_>>())
        });
        if was != now {
            out.insert(dir.to_path_buf());
        }
    }
    out
}

/// Put the summaries that are new in `cache`, those with what macros write among them.
fn keep_summaries(read: &[Option<Read>], written: HashMap<String, Summary>, cache: &mut Cache) {
    for (key, summary) in written {
        cache.keep_summary(key, summary);
    }
    for r in read.iter().flatten() {
        // A file that the scan answers without a parse keeps no summary. One with the word `macro_rules` is parsed, whatever that finds. One that
        // nests too deep for it keeps none either: the next run has to say so again.
        let Summary { mods, in_macros, made, macros, loaders, .. } = &r.summary;
        let says = !(r.summary.scopes.items.is_empty()
            && mods.is_empty()
            && in_macros.is_empty()
            && made.is_empty()
            && macros.is_empty()
            && loaders.is_empty()
            && !r.summary.has_rules);
        if r.new && !r.too_deep && (says || std::str::from_utf8(&r.bytes).is_ok_and(may_say_of_its_mod)) {
            cache.keep_summary(r.key.clone(), r.summary.clone());
        }
    }
}

/// The `files` in a path of `skip` that no crate which cargo checks is seen to load.
fn set_aside(
    skip: &[PathBuf],
    files: &[(PathBuf, usize)],
    packages: &Packages<'_>,
    summaries: &HashMap<PathBuf, Summary>,
) -> HashSet<PathBuf> {
    if skip.is_empty() {
        return HashSet::new();
    }
    // The crates of the members alone: a file that a package outside of the workspace loads too, or alone, by a `mod` or in a
    // macro, is judged by what the members do with it.
    let tree = packages.tree_of(summaries, |dir| packages.files.members.has(dir));
    let reached = tree.reached(summaries, packages.files);
    // One that is below too many modules isn't followed, and that has to be said.
    let loaded = |path: &PathBuf| reached.contains(path) || tree.cut().contains(path);
    files.iter().map(|(path, _)| path).filter(|path| in_a_skip(skip, packages, path) && !loaded(path)).cloned().collect()
}

/// Whether `path` is one of `skip`, or in one.
fn in_a_skip(skip: &[PathBuf], packages: &Packages<'_>, path: &Path) -> bool {
    path.strip_prefix(&packages.root).is_ok_and(|path| skip.iter().any(|s| path.starts_with(s)))
}

/// [`Report::skips`], of the run's `files`. The first `by_caller` of `skip` are the caller's.
fn skips(skip: &[PathBuf], by_caller: usize, source: &Whole<'_>, files: &[&PathBuf], set_aside: &HashSet<PathBuf>) -> Vec<Skip> {
    let one = |(i, path): (usize, &PathBuf)| {
        let at = source.root().join(path);
        let (left_out, linted): (Vec<&PathBuf>, Vec<&PathBuf>) =
            files.iter().filter(|p| p.starts_with(&at)).partition(|p| set_aside.contains(**p));
        let there = source.paths().iter().any(|p| p.extension().is_some_and(|e| e == "rs") && p.starts_with(&at));
        Skip { path: path.clone(), by_table: i >= by_caller, there, left_out: left_out.len(), linted: linted.len() }
    };
    skip.iter().enumerate().map(one).collect()
}

/// A report of what isn't in a file's own answer: what of a crate is outside, refused or warned about, and the directories
/// that couldn't be listed. What is said of a file of `set_aside` isn't in it, nor is what only such files load, or a link in a
/// `skip` that is a place for the targets of no member.
fn without_findings(source: &Whole<'_>, packages: &Packages<'_>, tree: &ModTree, set_aside: &HashSet<PathBuf>) -> Report {
    let shown = |path: &Path| path.strip_prefix(source.root()).unwrap_or(path).to_string_lossy().into_owned();
    let said = |of_packages: &BTreeSet<(PathBuf, String)>, of_files: &BTreeSet<(PathBuf, String)>| {
        let all = of_packages.iter().chain(of_files).filter(|(p, _)| !set_aside.contains(p));
        all.map(|(p, why)| (shown(p), why.clone())).collect::<Vec<_>>()
    };
    let (unlisted, skipped): (Vec<_>, Vec<_>) = source.unlisted().iter().partition(|dir| may_hold_a_crate_s(dir, packages, tree));
    let [unlisted, skipped] = [unlisted, skipped].map(|dirs| dirs.into_iter().map(|p| shown(p)).collect());
    let a_member_s = |path: &Path| {
        let own = path.ancestors().find(|dir| source.members.has(dir) || source.lists(&dir.join("Cargo.toml")));
        own.is_none_or(|dir| source.members.has(dir))
    };
    let links = source.outside.iter().filter(|path| !in_a_skip(&packages.skip, packages, path) || a_member_s(path));
    let loaded = tree.outside().iter().filter(|(_, by)| !set_aside.contains(by)).map(|(path, _)| path);
    let outside = loaded.chain(&packages.outside).chain(links).collect::<BTreeSet<_>>();
    Report {
        unlisted,
        skipped,
        outside: outside.into_iter().map(|p| shown(p)).collect(),
        refused: said(&packages.refused, tree.missing()),
        warnings: said(&packages.warnings, tree.lacking()),
        lints: packages.asked.checked(&packages.workspace.on, shown),
        ..Report::default()
    }
}

/// How the crates of `tree` have each of `files` that they have.
fn views_of(files: &[(PathBuf, usize)], tree: &ModTree) -> HashMap<PathBuf, Vec<View>> {
    let views = |path: &Path| tree.views(path).iter().map(|(_, view)| view.clone()).collect::<Vec<View>>();
    files.iter().map(|(path, _)| (path.clone(), views(path))).filter(|(_, views)| !views.is_empty()).collect()
}

/// Whether a build of one of `crates` lacks the file by what is above it.
fn is_off_above(crates: &[Crates<'_>]) -> bool {
    let off = |config: &Config, view: &View| {
        let above = || view.above.attrs.iter().map(String::as_str);
        !view.elsewhere && view.builds.all().iter().any(|&test| config.leaves_out(test, above()))
    };
    crates.iter().any(|of| of.views.iter().any(|view| off(of.config, view)))
}

/// [`lint_files`], reading and linting only what `scope` names (all of it when `None`). The report counts
/// and holds only the linted files. With it comes what the packages read say of each other's files, unless every file is linted.
pub(crate) fn lint_scoped(
    source: &Whole<'_>,
    base: &Config,
    cache: &mut Cache,
    threads: usize,
    scope: Option<&Scope>,
) -> (Report, Elsewhere) {
    let root = source.root();
    let in_scope = |p: &PathBuf| scope.is_none_or(|s| s.all || s.lint.contains(p) || s.read.iter().any(|d| p.starts_with(d)));
    let asked = |p: &PathBuf| scope.is_none_or(|s| s.all || s.lint.contains(p));
    let Walked { mut packages, files, read, mut summaries, tree, by_macros, written } =
        walk_crates(source, base, cache, threads, &in_scope);
    let forgotten = |path: &Path| source.is_optional(path) && tree.views(path).is_empty() && !tree.by_macros().contains_key(path);
    let (idle, guessed) = unseen_in(&packages, (&tree, &summaries), &texts(&files, &read), threads);
    summaries.retain(|path, _| !forgotten(path) && !idle.contains(path));
    let set_aside = set_aside(&packages.skip, &files, &packages, &summaries);
    let counts = |p: &PathBuf| asked(p) && !forgotten(p) && !idle.contains(p);
    let NotBuilt { left: not_built, unloaded } = not_built(&packages, &files, (&tree, &summaries), &guessed);
    let counts_anywhere = |p: &PathBuf| !forgotten(p) && !idle.contains(p) && !set_aside.contains(p) && !not_built.contains(p);
    let linted = |p: &PathBuf| counts(p) && !set_aside.contains(p) && !not_built.contains(p);
    // A file that the module tree knows has its own root's attributes, and not those of the package's other crates.
    let in_tree: Vec<Config> = packages.configs.iter().map(Config::without_crate_root).collect();
    refuse_unknown_groups(&mut packages, &in_tree, (&files, &read), (&tree, &summaries), &counts_anywhere, threads);
    let names = std_names(&files, &summaries, (&packages.dirs, source), &tree);
    let mut shared = metered("expansions", || Shared::of(&files, &read, &tree.roots, &summaries, source, None));
    let mut elsewhere = Elsewhere::default();
    if scope.is_some_and(|s| !s.all) {
        elsewhere = Elsewhere::new(&files, &read, (&names, &shared.handed), &packages.configs, &guessed, (&idle, &set_aside));
        elsewhere.off = files.iter().filter(|(p, _)| linted(p)).any(|(p, _)| is_off_above(&crates_of(tree.views(p), &packages, &in_tree)));
        elsewhere.views = by_macros.then(|| views_of(&files, &tree));
    }
    let mut work: Vec<Work<'_>> = files
        .iter()
        .zip(&read)
        .zip(names)
        .map(|(((path, at), read), macros)| {
            let (crates, in_crates) = having(path, *at, (&packages, &in_tree), (&tree, &guessed));
            let lint = linted(path);
            // A change to one file can be a finding in another, by a macro: each that has a part in one is linted for that.
            let (given, handed) = shared.given_to(path, &crates, counts_anywhere(path));
            let by_macro = !lint && (!given.is_empty() || shared.called.contains(path.as_path()));
            Work { read: read.as_ref(), crates, in_crates, macros, lint, by_macro, given, library: None, handed }
        })
        .collect();
    let libraries = LibraryMacros::new(source);
    let run = (&packages, &tree, &summaries);
    metered("expansions", || add_library_calls(&mut work, &files, run, (&libraries, cache), scope, &counts_anywhere, threads));
    look_below_each(&mut work, &files, &summaries, source);
    let (in_crates, is_linted): (Vec<bool>, Vec<bool>) = work.iter().map(|w| (w.in_crates, w.lint)).unzip();
    let mut done = lint_all(&work, &libraries, cache, threads);
    let outlines = take_outlines(&mut done, &read);
    let package_levels = levels_of(&packages);
    let sources = sources_of(&files, &read, &tree);
    // The module tree says which of its files are in a `pub` module; one it doesn't have may still be loaded, such as by a
    // `#[path]` in a `cfg_attr`.
    let alone = files.iter().zip(&done).zip(&in_crates).filter(|(_, known)| !**known);
    let singles = alone.filter(|((_, a), _)| a.as_ref().and_then(|a| a.as_ref().ok()).is_some_and(has_single));
    let singles: Vec<&Path> = singles.map(|(((path, _), _), _)| path.as_path()).collect();
    let (private, deep) = crate_lints::not_in_pub_modules(&singles, &package_levels, &sources, &outlines, source, cache, threads);
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
    // Those of the first pass, of a file that isn't linted, and of one that is only read for the lints of its crate.
    let mut too_deep: BTreeSet<PathBuf> = deep.into_iter().collect();
    too_deep.extend(files.iter().zip(&read).filter(|(_, r)| r.as_ref().is_some_and(|r| r.too_deep)).map(|((path, _), _)| path.clone()));
    let (found, by_macro) = {
        let lending = Lending { files: lent_to(&files, &work, &done, &shared), libraries: &libraries };
        let lint = || crate_lints::lint_packages(&package_levels, &sources, outlines, source, cache, threads, &mut too_deep, &lending);
        metered("crate_lints", lint)
    };
    let by_shared = shared.found(&files, &read, (&mut done, &is_linted), cache);
    // Every one in the packages read, not only in the files linted: a change to one file can be a finding in another.
    let by_shared = by_shared.into_iter().filter(|(path, f)| is_kept(f, path, true, &by_macro));
    let crate_wide = by_file(found.into_iter().chain(by_shared).filter(|(path, _)| !set_aside.contains(path)), &shown);
    let mut report = without_findings(source, &packages, &tree, &set_aside);
    keep_summaries(&read, written, cache);
    // Without any crate, every file is linted by itself.
    let used = |i: usize| in_crates[i] || tree.is_empty() || tree.by_macros().contains_key(&files[i].0);
    for (i, answer) in done.into_iter().enumerate() {
        let Some(answer) = answer else { continue };
        report.files += 1;
        let path = shown(&files[i].0);
        let Answer { key, found, hit, .. } = match answer {
            Ok(answer) => answer,
            Err(Unchecked::Unreadable) => {
                if used(i) { &mut report.unreadable } else { &mut report.skipped }.push(path);
                continue;
            }
            Err(Unchecked::TooDeep) => {
                too_deep.insert(files[i].0.clone());
                continue;
            }
        };
        report.hits += usize::from(hit);
        let stays = |f: &&Finding| is_kept(f, &files[i].0, in_crates[i] || private.contains(&files[i].0), &by_macro);
        report.take(&path, found.iter().filter(stays));
        if !hit {
            cache.insert(key, found);
        }
    }
    report.skipped.extend(unread(&files, &read, &idle).filter(|p| asked(p)).map(|p| shown(p)));
    let places: HashMap<&Path, usize> = files.iter().enumerate().map(|(i, (path, _))| (path.as_path(), i)).collect();
    for path in too_deep.iter().filter(|p| !forgotten(p) && !set_aside.contains(*p)) {
        let used = places.get(path.as_path()).is_none_or(|&i| used(i));
        if used { &mut report.too_deep } else { &mut report.skipped }.push(shown(path));
    }
    add_crate_wide(source, &mut report.findings, crate_wide, (&tree, &summaries));
    add_of_manifests(source, base, &mut report.findings, scope, (&packages, &package_levels), &summaries);
    let unseen = files.iter().zip(&in_crates).filter(|((path, _), known)| !**known && !tree.is_empty() && linted(path));
    note_unseen(&mut report, &guessed, unseen.map(|((path, _), _)| path).collect(), root);
    let counted: Vec<&PathBuf> = files.iter().map(|(path, _)| path).filter(|p| !packages.skip.is_empty() && counts(p)).collect();
    report.unloaded = unloaded.iter().filter(|p| counts(p) && !set_aside.contains(*p)).map(|p| shown(p)).collect();
    report.skips = skips(&packages.skip, base.skip.len(), source, &counted, &set_aside);
    (Report { cut: left_out(source, &tree, &set_aside), ..report }, Elsewhere { guessed, by_macro, ..elsewhere })
}

/// What of a crate the run has left out, once all of its walks are done: what the module tree lacks, and what the collector of the run has.
fn left_out(source: &Whole<'_>, tree: &ModTree, set_aside: &HashSet<PathBuf>) -> Vec<String> {
    let all: BTreeSet<PathBuf> = source.cut.files().into_iter().chain(tree.cut().iter().cloned()).collect();
    let said = all.iter().filter(|p| !set_aside.contains(*p));
    said.map(|p| p.strip_prefix(source.root()).unwrap_or(p).to_string_lossy().into_owned()).collect()
}

/// The crates that have the file `path`, whose package's configuration is at `at`, and whether any is seen to: when not, it is had as
/// [`alone_as`] says. `packages` has the configurations without the attributes of the crates' roots too.
fn having<'a>(
    path: &Path,
    at: usize,
    (packages, in_tree): (&'a Packages<'_>, &'a [Config]),
    (tree, guessed): (&ModTree, &Guessed),
) -> (Vec<Crates<'a>>, bool) {
    let mut crates = crates_of(tree.views(path), packages, in_tree);
    let in_crates = !crates.is_empty();
    if !in_crates {
        crates.extend(alone_as(path, &packages.root, (tree, guessed), (&packages.configs[at], &in_tree[at])));
    }
    (crates, in_crates)
}

/// `found`, by the files as `shown` writes them.
fn by_file(found: impl Iterator<Item = (PathBuf, Finding)>, shown: &dyn Fn(&Path) -> String) -> BTreeMap<String, Vec<Finding>> {
    let mut out: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    for (path, finding) in found {
        out.entry(shown(&path)).or_default().push(finding);
    }
    out
}

/// The files that a run with flags of cargo's isn't seen to compile.
#[derive(Default)]
struct NotBuilt {
    left: HashSet<PathBuf>,
    /// Those of `left` that no target of any package is seen to load either.
    unloaded: BTreeSet<PathBuf>,
}

/// [`NotBuilt`] of the run's `files`: none in a run without such flags, which lints each file. One that no crate of the run has by a
/// `mod` that nagz follows is compiled all the same when a macro in one says so, or an `include!` that may name it.
fn not_built(
    packages: &Packages<'_>,
    files: &[(PathBuf, usize)],
    (tree, summaries): (&ModTree, &HashMap<PathBuf, Summary>),
    guessed: &Guessed,
) -> NotBuilt {
    let mut out = NotBuilt::default();
    let is_seen = |path: &Path| !tree.views(path).is_empty() || tree.by_macros().contains_key(path) || !guessed.views(path).is_empty();
    if packages.files.units.is_none() {
        return out;
    }
    let other: Vec<&PathBuf> = files.iter().map(|(path, _)| path).filter(|path| !is_seen(path)).collect();
    if other.is_empty() {
        return out;
    }
    let mut loaders = Loaders::default();
    summaries.iter().filter(|(path, _)| !tree.views(path).is_empty()).for_each(|(_, summary)| loaders.extend(&summary.loaders));
    loaders.follow_links(packages.files);
    // What the targets that this run leaves out would load.
    let every = packages.tree_of_every_target(summaries);
    for path in other {
        let is_known = !every.views(path).is_empty() || every.by_macros().contains_key(path);
        if loaders.name(path) || (loaders.any && !is_known) {
            continue;
        }
        out.left.insert(path.clone());
        if !is_known {
            out.unloaded.insert(path.clone());
        }
    }
    out
}

/// A run with flags of cargo's, and the name that it goes by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configuration {
    pub name: String,
    pub build: Build,
}

/// The configurations in `text`, a TOML file with a name for each and cargo's flags, as one text or as a list:
///
/// ```toml
/// host = "--workspace --all-targets"
/// wasm = ["--target", "wasm32-unknown-unknown", "--package", "core"]
/// ```
///
/// # Errors
///
/// It isn't TOML, names none, or has a flag that says nothing of what is compiled.
pub fn configurations(text: &str) -> Result<Vec<Configuration>, String> {
    let doc: toml::Table = text.parse().map_err(|e| format!("it isn't TOML: {e}"))?;
    let one = |(name, flags): (String, toml::Value)| {
        let words = match flags {
            toml::Value::String(text) => text.split_whitespace().map(String::from).collect(),
            toml::Value::Array(list) => {
                let words: Option<Vec<String>> = list.iter().map(|v| v.as_str().map(String::from)).collect();
                words.ok_or_else(|| format!("`{name}` isn't a list of texts"))?
            }
            _ => return Err(format!("`{name}` is neither a text nor a list of cargo's flags")),
        };
        let build = Build::from_args(words).map_err(|why| format!("`{name}`: {why}"))?;
        Ok(Configuration { name, build })
    };
    let all: Vec<Configuration> = doc.into_iter().map(one).collect::<Result<_, String>>()?;
    if all.is_empty() { Err("it names no configuration".into()) } else { Ok(all) }
}

/// Lint what each of `configurations` compiles of `source`, as [`lint_files`] does what a run without flags does. Each file is parsed
/// once. The report has each finding once; with it comes, for each finding, the places of the configurations that have it.
///
/// # Errors
///
/// Cargo would refuse the flags of one, or it compiles nothing.
pub fn lint_builds(
    source: &dyn Files,
    base: &Config,
    configurations: &[Configuration],
    cache: &mut Cache,
    threads: usize,
) -> Result<(Report, Vec<Vec<usize>>), String> {
    lint_builds_then(source, base, configurations, cache, threads, &mut |_, _, _, _| Ok(Open::default()))
}

/// What hangs on something that nagz can't tell, beside the predicates that [`crate::cfg`] was asked for.
#[derive(Default)]
pub(crate) struct Open {
    /// Whether anything may, so that the run where it is on is needed too.
    pub(crate) is_unsure: bool,
    /// The findings that do, which aren't in the report.
    pub(crate) findings: Vec<(String, Finding)>,
}

/// What a run over one build of a tree does with the report, which it may change: it gets the tree with its [`Units`], the configuration
/// and the flags.
pub(crate) type Then<'a, E> = dyn FnMut(&Whole<'_>, &Config, &Build, &mut Report) -> Result<Open, E> + 'a;

/// [`lint_builds`], with `then` after each run, before what two runs find is compared.
pub(crate) fn lint_builds_then<E: From<String>>(
    source: &dyn Files,
    base: &Config,
    configurations: &[Configuration],
    cache: &mut Cache,
    threads: usize,
    then: &mut Then<'_, E>,
) -> Result<(Report, Vec<Vec<usize>>), E> {
    let mut merged: BTreeMap<Spot, (Finding, BTreeSet<usize>)> = BTreeMap::new();
    let mut out: Option<Report> = None;
    // Only what runs take in turn is kept: one configuration for one target may need a second run too.
    cache.keep_trees();
    let mut each = || {
        for (at, Configuration { name, build }) in configurations.iter().enumerate() {
            let named = |why: String| if configurations.len() > 1 { format!("{name}: {why}") } else { why };
            let whole = Whole::of_run(source, base);
            let runs = Units::of_build(&whole, build, base.build_target.as_deref()).map_err(named)?;
            let mut files = 0;
            for units in runs {
                let mut report = lint_units(source, base, (units, build), cache, threads, then)?;
                files += report.files;
                for (path, finding) in std::mem::take(&mut report.findings) {
                    let place = (PathBuf::from(&path), finding.line, finding.column, finding.lint, finding.level, finding.message.clone());
                    merged.entry(place).or_insert_with(|| (finding, BTreeSet::new())).1.insert(at);
                }
                match &mut out {
                    Some(out) => out.join(report),
                    None => out = Some(report),
                }
            }
            if files == 0 {
                return Err(named("cargo compiles no Rust file of the tree with these flags".into()).into());
            }
        }
        Ok(())
    };
    let done: Result<(), E> = each();
    cache.forget_trees();
    done?;
    let mut report = out.ok_or_else(|| "no configuration is given".to_string())?;
    let mut of = Vec::new();
    for ((path, ..), (finding, at)) in merged {
        report.findings.push((path.to_string_lossy().into_owned(), finding));
        of.push(at.into_iter().collect());
    }
    Ok((report, of))
}

/// A finding, in the order in which they are printed.
pub(crate) type Spot = (PathBuf, u32, u32, Lint, crate::Level, String);

const UNDECIDED: &str = "on a `cfg` that nagz can't evaluate: a name that a build script, `RUSTFLAGS` or a profile may set, or one that the \
                         target decides and that isn't known without `--target`";

/// What clippy finds in `units`. A finding that is there only when each predicate that isn't known holds, or only when none does,
/// is none, and said to be undecided.
fn lint_units<E>(
    source: &dyn Files,
    base: &Config,
    (units, build): (Units, &Build),
    cache: &mut Cache,
    threads: usize,
    then: &mut Then<'_, E>,
) -> Result<Report, E> {
    let mut base = base.clone();
    base.build_target = units.target().cloned();
    let before = crate::cfg::unknown_so_far();
    let mut run = |units: Units| {
        let mut whole = Whole::of_run(source, &base);
        whole.units = Some(units);
        let mut report = lint_scoped(&whole, &base, cache, threads, None).0;
        then(&whole, &base, build, &mut report).map(|open| (report, open))
    };
    let (mut report, open) = run(units.clone())?;
    let shown = |path: &Path| path.strip_prefix(source.root()).unwrap_or(path).to_string_lossy().into_owned();
    report.undecided = units.unsure().iter().map(|(path, why)| (shown(path), why.clone())).collect();
    // What the cache answered asked for no predicate.
    if crate::cfg::unknown_so_far() == before && report.hits == 0 && !open.is_unsure {
        return Ok(report);
    }
    let (mut other, open) = run(units.where_unknown_is_on())?;
    let (mut undecided, mut kept) = (open.findings, Vec::new());
    let of_other: BTreeSet<Spot> = other.findings.iter().map(place_of).collect();
    for found in std::mem::take(&mut report.findings) {
        if of_other.contains(&place_of(&found)) { &mut kept } else { &mut undecided }.push(found);
    }
    let of_both: BTreeSet<Spot> = kept.iter().map(place_of).collect();
    undecided.extend(std::mem::take(&mut other.findings).into_iter().filter(|found| !of_both.contains(&place_of(found))));
    report.join(other);
    report.findings = kept;
    let mut lines: BTreeMap<(String, &str), BTreeSet<u32>> = BTreeMap::new();
    for (path, f) in undecided {
        lines.entry((path, f.lint.name())).or_default().insert(f.line);
    }
    report.undecided.extend(lines.into_iter().map(|((path, lint), lines)| {
        let lines = lines.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        (path, format!("whether `{lint}` is there depends, for line {lines}, {UNDECIDED}"))
    }));
    Ok(report)
}

pub(crate) fn place_of((path, f): &(String, Finding)) -> Spot {
    (PathBuf::from(path), f.line, f.column, f.lint, f.level, f.message.clone())
}

impl Report {
    /// Take what was found in the file `path`: the findings, and what is said of the calls that others of them stand for
    /// ([`reexports::UNDECIDED`]), those of one path together.
    fn take<'f>(&mut self, path: &str, found: impl Iterator<Item = &'f Finding>) {
        let mut open: BTreeMap<&str, BTreeSet<u32>> = BTreeMap::new();
        for f in found {
            if let Some(what) = f.message.strip_prefix(reexports::UNDECIDED) {
                open.entry(what).or_default().insert(f.line);
            } else {
                self.findings.push((path.to_string(), f.clone()));
            }
        }
        for (what, lines) in open {
            let lines = lines.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
            self.maybe_disallowed.push((path.to_string(), format!("whether, on line {lines}, {what}")));
        }
    }

    /// Add what a run on the same tree in another configuration says, but for its findings.
    fn join(&mut self, other: Report) {
        fn add<T: Ord>(all: &mut Vec<T>, more: Vec<T>) {
            all.extend(more);
            all.sort();
            all.dedup();
        }
        self.files = self.files.max(other.files);
        self.hits = self.hits.max(other.hits);
        for (all, more) in [
            (&mut self.unreadable, other.unreadable),
            (&mut self.unlisted, other.unlisted),
            (&mut self.skipped, other.skipped),
            (&mut self.cut, other.cut),
            (&mut self.too_deep, other.too_deep),
            (&mut self.outside, other.outside),
            (&mut self.alone, other.alone),
            (&mut self.unloaded, other.unloaded),
        ] {
            add(all, more);
        }
        for (all, more) in [
            (&mut self.refused, other.refused),
            (&mut self.untyped, other.untyped),
            (&mut self.maybe_disallowed, other.maybe_disallowed),
            (&mut self.warnings, other.warnings),
            (&mut self.guessed, other.guessed),
        ] {
            add(all, more);
        }
        for said in other.undecided {
            if !self.undecided.contains(&said) {
                self.undecided.push(said);
            }
        }
        for (skip, of_other) in self.skips.iter_mut().zip(other.skips) {
            skip.left_out = skip.left_out.min(of_other.left_out);
            skip.linted = skip.linted.max(of_other.linted);
        }
    }
}

/// Whether the finding `f` of the file `path` by itself is one of its crates' too. `private` says that no `pub mod` has the file, and
/// `by_macro` which findings a macro takes back.
fn is_kept(f: &Finding, path: &Path, private: bool, by_macro: &HashSet<crate_lints::Place>) -> bool {
    match f.lint {
        Lint::SingleComponentPathImports => private,
        Lint::UnusedAsync | Lint::SingleElementLoop => by_macro.is_empty() || !by_macro.contains(&(path.to_path_buf(), f.line, f.column)),
        _ => true,
    }
}

/// Fill [`Report::guessed`] and [`Report::alone`], where `unseen` are the files that no crate is seen to have: none
/// in a tree without any crate, of which nothing is said.
fn note_unseen(report: &mut Report, guessed: &Guessed, unseen: Vec<&PathBuf>, root: &Path) {
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
    for (dir, (by, count)) in guessed.dirs(&unseen) {
        // Each file below one directory is open, or none is: but for one that a file elsewhere loads too.
        let is_open = unseen.iter().any(|path| path.starts_with(dir) && guessed.is_open(path));
        let open = if is_open { ", and by themselves too: something that nagz can't follow may load them" } else { "" };
        let more = if by.len() > 3 { format!(" or another of {} files", by.len()) } else { String::new() };
        let by = by.iter().take(3).map(|file| format!("`{}`", shown(file))).collect::<Vec<_>>().join(" or ") + &more;
        let files = if count == 1 { "1 file".to_string() } else { format!("{count} files") };
        let why = format!("a guess: {files} here linted as what the `include!` of a build script's output in {by} loads{open}");
        report.guessed.push((shown(dir), why));
    }
    let found: HashSet<&str> = report.findings.iter().map(|(path, _)| path.as_str()).collect();
    let alone = unseen.into_iter().filter(|path| guessed.views(path).is_empty()).map(|path| shown(path));
    report.alone = alone.filter(|path| found.contains(path.as_str())).collect::<BTreeSet<_>>().into_iter().collect();
}

/// The files that no crate has ([`crate::idle`]), and what is guessed of the others that none is seen to have.
fn unseen_in(
    packages: &Packages<'_>,
    (tree, summaries): (&ModTree, &HashMap<PathBuf, Summary>),
    texts: &[Text<'_>],
    threads: usize,
) -> (HashSet<PathBuf>, Guessed) {
    let idle = idle(&packages.idle, tree, summaries, packages.files, texts, threads);
    let guessed = guess(&packages.dirs, texts, &idle, (tree, summaries), packages.files, threads);
    (idle, guessed)
}

/// What [`crate::idle`] asks of the files read.
fn texts<'a>(files: &'a [(PathBuf, usize)], read: &'a [Option<Read>]) -> Vec<Text<'a>> {
    let read = files.iter().zip(read).filter_map(|((path, _), r)| Some((path, r.as_ref()?)));
    read.map(|(path, r)| Text { path, bytes: &r.bytes, too_deep: r.too_deep }).collect()
}

/// The `idle` files that can't be read as text, which clippy doesn't read either.
fn unread<'a>(files: &'a [(PathBuf, usize)], read: &'a [Option<Read>], idle: &'a HashSet<PathBuf>) -> impl Iterator<Item = &'a PathBuf> {
    let is_text = |r: &Option<Read>| r.as_ref().is_some_and(|r| std::str::from_utf8(&r.bytes).is_ok());
    files.iter().zip(read).filter(move |((path, _), r)| idle.contains(path) && !is_text(r)).map(|((path, _), _)| path)
}

/// The findings of whole crates, in the order of the files'. One that a file has by itself too, in another build perhaps, is there once.
fn add_crate_wide(
    source: &Whole<'_>,
    findings: &mut Vec<(String, Finding)>,
    crate_wide: BTreeMap<String, Vec<Finding>>,
    (tree, summaries): (&ModTree, &HashMap<PathBuf, Summary>),
) {
    if !crate_wide.is_empty() {
        let key = |path: &str, f: &Finding| (path.to_string(), f.line, f.column, f.lint, f.level, f.message.clone());
        let of_files = findings.iter().filter(|(path, _)| crate_wide.contains_key(path));
        let known: BTreeSet<_> = of_files.map(|(path, f)| key(path, f)).collect();
        let found = crate_wide.into_iter().flat_map(|(path, found)| found.into_iter().map(move |f| (path.clone(), f)));
        findings.extend(found.filter(|(path, f)| !known.contains(&key(path, f))));
        findings.sort_by(|(a, f), (b, g)| (Path::new(a), f.line, f.column).cmp(&(Path::new(b), g.line, g.column)));
    }
    crate::module_paths::settle(findings, tree, summaries, source);
}

/// The findings of [`crate::cargo_lints`] and [`crate::cargo_metadata`]. One package that turns a lint on has those of the root's manifest or
/// of all members, so a run on a part of the tree asks the levels of every package, and not of the ones in `packages` alone.
fn add_of_manifests(
    source: &Whole<'_>,
    base: &Config,
    findings: &mut Vec<(String, Finding)>,
    scope: Option<&Scope>,
    (packages, levels): (&Packages<'_>, &[crate_lints::Package<'_>]),
    summaries: &HashMap<PathBuf, Summary>,
) {
    let part = scope.filter(|s| !s.all);
    // Made only where something is found, or a lint is on.
    let every = std::cell::OnceCell::new();
    let every = || every.get_or_init(|| files_of(source, base, &|_| true).0);
    if part.is_none_or(|s| s.members) {
        crate::cargo_lints::add(source, findings, || {
            let lint = Lint::LintGroupsPriority;
            if part.is_some() { crate_levels(lint, source, &levels_of(every())) } else { crate_levels(lint, source, levels) }
        });
    }
    let mut add = |packages: &[crate_lints::Package<'_>], attrs: &[&String]| {
        crate::cargo_metadata::add(source, findings, packages, attrs, |lint| crate_levels(lint, source, packages));
    };
    let Some(scope) = part else {
        let attrs: Vec<&String> = summaries.values().flat_map(|summary| &summary.inner.attrs).collect();
        return add(levels, &attrs);
    };
    if !scope.members || !crate::cargo_metadata::LINTS.iter().any(|&lint| packages.workspace.on.has(lint)) {
        return;
    }
    let levels = levels_of(every());
    let roots = levels.iter().flat_map(|(dir, _)| built(dir, source)).filter_map(|target| source.text(&target.root));
    let attrs: Vec<String> = roots.flat_map(|text| crate::source::crate_attrs(&text).0).collect();
    add(&levels, &attrs.iter().collect::<Vec<_>>());
}

/// The packages found, each with its configuration.
fn levels_of<'a>(packages: &'a Packages<'_>) -> Vec<crate_lints::Package<'a>> {
    packages.dirs.iter().filter_map(|d| Some((d.as_path(), &packages.configs[packages.by_dir.get(d).copied()??]))).collect()
}

/// The levels of `lint` in each crate that clippy compiles, for what is a finding of each: with the attributes of that crate's own
/// root, which are those of an example's or a test's too. A target that needs a feature that is off isn't built, and clippy
/// reads nothing of it. Each once for each build that clippy makes of it, with whether that has `cfg(test)`.
fn crate_levels(lint: Lint, source: &dyn Files, packages: &[crate_lints::Package<'_>]) -> Vec<(Config, bool)> {
    packages
        .iter()
        .flat_map(|(dir, config)| {
            let targets = built(dir, source);
            let built = targets.iter().filter(|t| t.is_built(&config.features));
            let roots: Vec<_> = built.filter_map(|t| Some((source.text(&t.root)?, t.builds, t.host))).collect();
            if roots.is_empty() && source.units().is_some() {
                return Vec::new();
            }
            if roots.is_empty() {
                return vec![((*config).clone(), false), ((*config).clone(), true)];
            }
            roots.iter().flat_map(|(text, builds, host)| config.for_crate(*host).of_crate(lint, text, builds.all())).collect()
        })
        .collect()
}

/// Refuse the `clippy.toml` of each package that sorts a group of items that there isn't: clippy takes that only where the lint is off in all of a
/// crate, and an attribute on one item turns it on ([`is_on_in`]). Nothing is asked of a file while no `clippy.toml` has such a group.
fn refuse_unknown_groups(
    packages: &mut Packages<'_>,
    configs: &[Config],
    (files, read): (&[(PathBuf, usize)], &[Option<Read>]),
    (tree, summaries): (&ModTree, &HashMap<PathBuf, Summary>),
    counts: &dyn Fn(&PathBuf) -> bool,
    threads: usize,
) {
    let lint = Lint::ArbitrarySourceItemOrdering;
    let unknown = |dir: &PathBuf| {
        let at = packages.by_dir.get(dir).copied().flatten()?;
        let why = configs[at].items.order.unknown_group().filter(|_| configs[at].on.has(lint) && packages.files.members.has(dir))?;
        Some((packages.files.clippy_toml(dir)?.path, why))
    };
    let unknown: Vec<Option<(PathBuf, String)>> = packages.dirs.iter().map(unknown).collect();
    if unknown.iter().all(Option::is_none) {
        return;
    }
    let leveled = leveled(summaries);
    let those: Vec<(&PathBuf, &Read)> =
        files.iter().zip(read).filter_map(|((path, _), r)| Some((path, r.as_ref()?))).filter(|(path, _)| counts(path)).collect();
    let refused = on_threads(&those, threads, |&(path, r)| {
        let views = tree.views(path).iter().filter(|(package, _)| unknown[*package].is_some());
        let of_package = views.clone().map(|(package, _)| *package).collect::<BTreeSet<_>>();
        let asked = |package: &usize| {
            let text = std::str::from_utf8(&r.bytes).ok()?;
            let views: Vec<(usize, View)> = views.clone().filter(|(of, _)| of == package).cloned().collect();
            // Most files are no crate's root and don't name the lint.
            if views.iter().all(|(_, view)| view.of_mod.is_some()) && !crate::config::may_name(lint, text) {
                return None;
            }
            let mut crates = crates_of(&views, packages, configs);
            look_below(&mut crates, path, (summaries, &leveled), packages.files);
            let year = crates.first()?.config.edition;
            let file = nesting::watch(|| nesting::tree_in(text, year)).0?;
            is_on_in(lint, text, &file, &crates).then(|| unknown[*package].clone()).flatten()
        };
        of_package.iter().filter_map(asked).collect::<Vec<_>>()
    });
    for (path, why) in refused.into_iter().flatten() {
        packages.refuse(&path, why, true);
    }
}

/// The files that could be read, as the lints that need a whole crate take them.
fn sources_of<'a>(files: &'a [(PathBuf, usize)], read: &'a [Option<Read>], tree: &ModTree) -> Vec<crate_lints::Source<'a>> {
    let known = files.iter().zip(read).filter_map(|((path, _), r)| {
        let Read { bytes, key, summary, .. } = r.as_ref()?;
        Some(crate_lints::Source { path, bytes, key, mods: &summary.mods, elsewhere: tree.elsewhere.contains(path) })
    });
    known.collect()
}

/// The crates that have a file in one of `views`, by their package's configuration among `configs`.
fn crates_of<'a>(views: &[(usize, View)], packages: &Packages<'_>, configs: &'a [Config]) -> Vec<Crates<'a>> {
    let mut crates: Vec<Crates<'_>> = Vec::new();
    for (package, view) in views {
        let Some(of) = packages.by_dir.get(&packages.dirs[*package]).copied().flatten() else { continue };
        let config = configs[of].for_crate(view.host);
        match crates.iter_mut().find(|c| std::ptr::eq(c.config, config)) {
            Some(same) if same.views.contains(view) => {}
            Some(same) => same.views.push(view.clone()),
            None => crates.push(Crates::new(config, vec![view.clone()], true)),
        }
    }
    crates
}

/// The outlines made with the answers, by the key of their file.
fn take_outlines<'a>(done: &mut [Linted], read: &'a [Option<Read>]) -> HashMap<&'a str, Outline> {
    let mut outlines = HashMap::new();
    for (answer, r) in done.iter_mut().zip(read) {
        let outline = answer.as_mut().and_then(|a| a.as_mut().ok()).and_then(|a| a.outline.take());
        if let (Some(outline), Some(r)) = (outline, r) {
            outlines.insert(r.key.as_str(), outline);
        }
    }
    outlines
}

/// Give each view of `path` in `crates` what the files of its `mod`s say of those.
fn look_below(crates: &mut [Crates<'_>], path: &Path, known: (&HashMap<PathBuf, Summary>, &HashSet<&OsStr>), files: &dyn Files) {
    let Some(summary) = known.0.get(path).filter(|s| !s.mods.is_empty()) else { return };
    for view in crates.iter_mut().flat_map(|c| &mut c.views) {
        view.look_below(path, summary, known, files);
    }
}

/// [`look_below`], for each file of `work` that is linted.
fn look_below_each(work: &mut [Work<'_>], files: &[(PathBuf, usize)], summaries: &HashMap<PathBuf, Summary>, source: &dyn Files) {
    let leveled = leveled(summaries);
    for (w, (path, _)) in work.iter_mut().zip(files).filter(|(w, _)| w.lint || w.by_macro) {
        look_below(&mut w.crates, path, (summaries, &leveled), source);
    }
}

/// Whether `dir`, a directory that couldn't be listed, may hold a file of a crate: one that a `mod` looks for there, a
/// target, or a package of the workspace.
fn may_hold_a_crate_s(dir: &Path, packages: &Packages<'_>, tree: &ModTree) -> bool {
    tree.is_empty() || tree.lacks(dir) || any_in(&packages.places, dir) || packages.files.members.may_be_in(dir)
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
    /// One that isn't, and that has a part in what a macro of one file writes in another.
    by_macro: bool,
    /// The macros of other files that it calls.
    given: Vec<Given<'a>>,
    /// Those of libraries that it may call.
    library: Option<LibraryCalls>,
    /// See [`Shared::handed`].
    handed: Vec<HandedOn>,
}

/// The macros that `files` export.
fn exported_macros<'a>(files: &'a [(PathBuf, usize)], summaries: &'a HashMap<PathBuf, Summary>) -> OfTree<'a> {
    let mut out = OfTree::default();
    for (path, _) in files {
        let items = summaries.get(path).map_or(&[][..], |summary| &summary.scopes.items);
        let mut exported = items.iter().filter_map(|item| match item {
            Scoped::Rules { name, exported: true, .. } => Some(name.as_str()),
            _ => None,
        });
        if let Some(first) = exported.next() {
            out.files.push(path);
            out.names.insert(first);
            out.names.extend(exported);
        }
    }
    out
}

/// Give each file of `work` the macros of libraries that it may call: those that are linted, and in a scoped run where a library of the tree
/// changed, those that call one of the tree's. `counts` says whether a file is one that some crate may have.
fn add_library_calls(
    work: &mut [Work<'_>],
    files: &[(PathBuf, usize)],
    (packages, tree, summaries): (&Packages<'_>, &ModTree, &HashMap<PathBuf, Summary>),
    (libraries, cache): (&LibraryMacros<'_>, &Cache),
    scope: Option<&Scope>,
    counts: &(dyn Fn(&PathBuf) -> bool + Sync),
    threads: usize,
) {
    let of_tree = scope.is_none_or(|s| s.all).then(|| exported_macros(files, summaries));
    let one = |((path, _), w): &(&(PathBuf, usize), &Work<'_>)| {
        let is_built = || counts(path) && !w.crates.iter().all(Crates::is_left_out);
        let asked = w.lint || scope.is_some_and(|s| s.by_library) && is_built();
        let calls = asked.then(|| library_calls(path, w, (libraries, cache), (packages, tree), of_tree.as_ref())).flatten();
        calls.filter(|calls| w.lint || calls.of_tree)
    };
    let called = on_threads(&files.iter().zip(&*work).collect::<Vec<_>>(), threads, one);
    for (w, calls) in work.iter_mut().zip(called) {
        w.by_macro |= !w.lint && calls.is_some();
        w.library = calls;
    }
}

/// The macros of libraries that the file `path` may call: of the one package that has it. Before edition 2018 a path to a crate starts elsewhere.
fn library_calls(
    path: &Path,
    work: &Work<'_>,
    (libraries, cache): (&LibraryMacros<'_>, &Cache),
    (packages, tree): (&Packages<'_>, &ModTree),
    of_tree: Option<&OfTree<'_>>,
) -> Option<LibraryCalls> {
    let [(package, _), others @ ..] = tree.views(path) else { return None };
    if others.iter().any(|(other, _)| other != package) || work.crates.iter().any(|c| c.config.edition < 2018) {
        return None;
    }
    let (dir, Read { bytes, key, .. }) = (&packages.dirs[*package], work.read?);
    if let Some(outline) = cache.outline(key) {
        return libraries.calls(dir, outline.calls.iter().map(String::as_str), &work.given, of_tree);
    }
    libraries.calls(dir, names_called(std::str::from_utf8(bytes).ok()?), &work.given, of_tree)
}

/// The macros that files call and that other files of their crates define ([`shared_macros`]).
struct Shared<'a> {
    given: HashMap<&'a Path, Vec<Given<'a>>>,
    /// Where each of those is defined.
    places: HashMap<&'a Path, Vec<Option<Defined<'a>>>>,
    /// The files that have one.
    called: HashSet<&'a Path>,
    /// The names that a file gives to its own macros and calls, where one of its `mod`s hands on another of the name.
    handed: HashMap<&'a Path, Vec<HandedOn>>,
}

impl<'a> Shared<'a> {
    /// Those of `only`, for the modules that they write, or of all `files`.
    fn of(
        files: &'a [(PathBuf, usize)],
        read: &'a [Option<Read>],
        roots: &[PathBuf],
        summaries: &'a HashMap<PathBuf, Summary>,
        source: &Whole<'_>,
        only: Option<&HashSet<&Path>>,
    ) -> Shared<'a> {
        let mut out = Shared { given: HashMap::new(), places: HashMap::new(), called: HashSet::new(), handed: HashMap::new() };
        let (mut all, paths) = shared_macros::shared(files, roots, summaries, source, &source.cut);
        if all.is_empty() && paths.is_empty() {
            return out;
        }
        let text = |r: &'a Option<Read>| std::str::from_utf8(&r.as_ref()?.bytes).ok();
        let texts: HashMap<&Path, &str> = files.iter().zip(read).filter_map(|((path, _), r)| Some((path.as_path(), text(r)?))).collect();
        // What a `clippy::msrv` is on isn't followed into what a macro writes: one that has it isn't expanded, but for its modules.
        let text_of = |of: &Defined<'a>| {
            let text: &'a str = texts.get(of.file)?.get(of.from as usize..of.to as usize)?;
            Some(text).filter(|text| only.is_some() || !text.contains("msrv"))
        };
        for (path, _) in files.iter().filter(|(path, _)| only.is_none_or(|only| only.contains(path.as_path()))) {
            let (names, here) = (all.remove(path.as_path()).unwrap_or_default(), paths.module_of(path));
            let Some(&file) = texts.get(path.as_path()).filter(|_| !names.is_empty() || here.is_some()) else { continue };
            // Those that it calls, and those that what these write may call.
            let known: HashSet<&str> = names.iter().map(|one| one.name).collect();
            let is_own = |name: &str| {
                let items = summaries.get(path).map_or(&[][..], |s| &s.scopes.items);
                items.iter().any(|item| matches!(item, Scoped::Rules { name: own, .. } if own == name))
            };
            // What the file has at its start is before its own. One that a `mod` hands on may be the last of its name, and count where only the
            // file's own would be seen: `outer!(m)` calls it when `outer` writes `$n!()`, and no text has `m!`.
            let is_handed = |one: &shared_macros::Shared<'_>| one.scope.start > 0 && is_own(one.name);
            let mut called: HashSet<&str> = names.iter().filter(|one| is_handed(one)).map(|one| one.name).collect();
            let mut by_path: BTreeMap<&str, _> = BTreeMap::new();
            // Each name is looked for once in a text, however often it is called.
            let mut asked: HashSet<(&str, *const str)> = HashSet::new();
            let mut todo = vec![file];
            todo.extend(names.iter().filter(|one| called.contains(one.name)).filter_map(|one| text_of(one.of.as_ref()?)));
            while let Some(text) = todo.pop() {
                for name in shared_macros::called(text) {
                    if known.contains(name) && called.insert(name) {
                        todo.extend(names.iter().filter(|one| one.name == name).filter_map(|one| text_of(one.of.as_ref()?)));
                    }
                    let Some(here) = here.filter(|_| !by_path.contains_key(name)) else { continue };
                    let having = paths.having(path, name);
                    // An exported one of another file has its name alone in the root.
                    let in_root = |(module, of): &(String, Defined<'_>)| module == here && of.file != path;
                    let mut is_named = || {
                        let mut texts = [text, file].into_iter().filter(|text| asked.insert((name, std::ptr::from_ref(*text))));
                        texts.any(|text| shared_macros::may_name_by_path(text, name))
                    };
                    if having.iter().any(in_root) || !having.is_empty() && is_named() {
                        todo.extend(having.iter().filter_map(|(_, of)| text_of(of)));
                        by_path.insert(name, having);
                    }
                }
            }
            let names: Vec<_> = names.into_iter().filter(|one| called.contains(one.name)).collect();
            let handed = names.iter().filter(|one| is_handed(one));
            let handed: Vec<_> = handed.map(|one| HandedOn { name: one.name.to_string(), scope: one.scope.clone() }).collect();
            if !handed.is_empty() {
                out.handed.insert(path, handed);
            }
            if by_path.is_empty() && names.iter().all(|one| one.of.is_none()) {
                continue;
            }
            let by_name = |one: shared_macros::Shared<'a>| {
                (one.of, Given { text: one.of.as_ref().and_then(text_of), name: one.name, scope: one.scope, by: None, library: None })
            };
            let mut given: Vec<(Option<Defined<'a>>, Given<'a>)> = names.into_iter().map(by_name).collect();
            for (name, having) in &by_path {
                given.extend(having.iter().map(|(module, of)| {
                    let by = Some(ByPath { here: here.unwrap_or_default().to_string(), module: module.clone() });
                    (Some(*of), Given { text: text_of(of), name, scope: 0..u32::MAX, by, library: None })
                }));
            }
            out.called.extend(given.iter().filter_map(|(of, _)| Some(of.as_ref()?.file)));
            let (places, given) = given.into_iter().unzip();
            out.places.insert(path, places);
            out.given.insert(path, given);
        }
        out
    }

    /// Take the macros of `path`, and what its `mod`s hand on ([`Shared::handed`]). None of the first when it doesn't count, or for a file
    /// that no build of `crates` has, such as one for another system: there is nothing to find in what they write.
    fn given_to(&mut self, path: &Path, crates: &[Crates<'_>], counts: bool) -> (Vec<Given<'a>>, Vec<HandedOn>) {
        let given = self.given.remove(path).filter(|_| counts && !crates.iter().all(Crates::is_left_out));
        (given.unwrap_or_default(), self.handed.remove(path).unwrap_or_default())
    }

    /// Take what the answers `done` have by these macros, each once, with the file that has it, and the answers of the files that aren't
    /// `linted`: nobody asks for what those have by themselves. What is new goes to `cache`.
    fn found(
        &self,
        files: &'a [(PathBuf, usize)],
        read: &[Option<Read>],
        (done, linted): (&mut [Linted], &[bool]),
        cache: &mut Cache,
    ) -> Vec<(PathBuf, Finding)> {
        let mut out: Vec<(PathBuf, Finding)> = Vec::new();
        let mut in_macros: BTreeMap<&Path, Vec<(u32, Finding)>> = BTreeMap::new();
        for ((path, _), answer) in files.iter().zip(&mut *done) {
            let Some(Ok(Answer { shared: Some(shared), .. })) = answer else { continue };
            let BySharedAnswer { key, found, hit } = std::mem::take(shared);
            for one in &found.found {
                match one.of.checked_sub(1).map(|at| self.places[path.as_path()][at]) {
                    None => out.push((path.clone(), one.finding.clone())),
                    Some(Some(of)) => in_macros.entry(of.file).or_default().push((of.from + one.at, one.finding.clone())),
                    Some(None) => {}
                }
            }
            if !hit {
                cache.insert_shared(key, found);
            }
        }
        for (((path, _), read), answer) in files.iter().zip(read).zip(&*done) {
            let (Some(found), Some(read)) = (in_macros.remove(path.as_path()), read) else { continue };
            let text = std::str::from_utf8(&read.bytes).unwrap_or_default();
            let own = answer.as_ref().and_then(|a| a.as_ref().ok()).map_or(&[][..], |a| &a.found);
            let mut known: BTreeSet<_> = own.iter().map(|f| (f.lint, f.level, f.line, f.column)).collect();
            let lines = LineIndex::new(text);
            for (at, finding) in found {
                let (line, column) = lines.position(text, at.into());
                if known.insert((finding.lint, finding.level, line, column)) {
                    out.push((path.clone(), Finding { line, column, ..finding }));
                }
            }
        }
        for (answer, _) in done.iter_mut().zip(linted).filter(|(_, linted)| !**linted) {
            if let Some(Ok(Answer { key, found, hit: false, .. })) = answer.take() {
                cache.insert(key, found);
            }
        }
        out
    }
}

/// For each of `files` that calls macros of others, those and what the answers `done` say of them.
fn lent_to<'a>(
    files: &'a [(PathBuf, usize)],
    work: &'a [Work<'a>],
    done: &[Linted],
    shared: &'a Shared<'a>,
) -> HashMap<&'a Path, LentTo<'a>> {
    let one = |(((path, _), work), answer): ((&'a (PathBuf, usize), &'a Work<'a>), &Linted)| {
        if work.given.is_empty() && work.library.is_none() {
            return None;
        }
        let Some(Ok(Answer { shared: by_shared, .. })) = answer else { return None };
        let places = shared.places.get(path.as_path()).filter(|_| !work.given.is_empty()).map_or(&[][..], Vec::as_slice);
        let writes = by_shared.as_ref().is_some_and(|by| by.found.writes);
        Some((path.as_path(), LentTo { given: &work.given, places, handed: &work.handed, library: work.library.as_ref(), writes }))
    };
    files.iter().zip(work).zip(done).filter_map(one).collect()
}

/// Why a file has no answer.
enum Unchecked {
    /// It can't be read as UTF-8 text.
    Unreadable,
    /// It, or the arguments of a macro in it, nests too deep.
    TooDeep,
}

/// The answer of a file, if it is linted.
type Linted = Option<Result<Answer, Unchecked>>;

/// The answer of each file that is linted. The files of a package share a configuration, whose part of their keys is made once.
fn lint_all(work: &[Work<'_>], libraries: &LibraryMacros<'_>, known: &Cache, threads: usize) -> Vec<Linted> {
    let mut keys = HashMap::new();
    for Crates { config, .. } in work.iter().filter(|w| w.lint || w.by_macro).flat_map(|w| &w.crates) {
        keys.entry(std::ptr::from_ref(*config).addr()).or_insert_with(|| Cache::config_key(config));
    }
    on_threads(work, threads, |w| (w.lint || w.by_macro).then(|| lint_one(w, &keys, libraries, known)))
}

/// One file's findings, from the cache when it knows them. `keys` has the [`Cache::config_key`] of each
/// configuration, by its address.
fn lint_one(work: &Work<'_>, keys: &HashMap<usize, String>, libraries: &LibraryMacros<'_>, known: &Cache) -> Result<Answer, Unchecked> {
    let Read { bytes, key: bytes_key, .. } = work.read.ok_or(Unchecked::Unreadable)?;
    // What a file inherits (its test-ness, the allows above it) in each crate that has it is part of the answer, so
    // of the key, and so is each crate's configuration.
    let mut key = String::new();
    for Crates { config, views, seen, .. } in &work.crates {
        let _ = write!(key, "{}{views:?}{seen}", Cache::key_under(&keys[&std::ptr::from_ref(*config).addr()], bytes_key));
    }
    if !work.macros.is_empty() {
        let _ = write!(key, "{:?}", work.macros);
    }
    if !work.handed.is_empty() {
        let _ = write!(key, "{:?}", work.handed);
    }
    let of_libraries = work.library.as_ref().map_or("", |calls| &calls.key);
    let calls = !work.given.is_empty() || work.library.is_some();
    let by_shared = calls.then(|| Cache::key_with(&key, &work.given, of_libraries));
    let had = known.get(&key);
    let had_shared = by_shared.as_ref().map(|key| known.shared(key));
    if let Some(found) = had
        && had_shared != Some(None)
    {
        let shared = by_shared.zip(had_shared.flatten()).map(|(key, found)| BySharedAnswer { key, found: found.clone(), hit: true });
        return Ok(Answer { key, found: found.to_vec(), hit: true, outline: None, shared });
    }
    // Also one that no `mod` nagz sees reaches: an `include!`, a macro's `mod` or a build script may, and a run that stays
    // silent would say that the file was checked.
    let text = std::str::from_utf8(bytes).map_err(|_| Unchecked::Unreadable)?;
    // In the edition of its package: of two packages that load it, the first's.
    let year = work.crates.first().map_or(2024, |c| c.config.edition);
    let (found, too_deep) = nesting::watch(|| {
        let file = known.tree(text, bytes_key, year)?;
        // Cheap beside the parse, which a crate that turns out to need it would otherwise do again. The cache keeps an
        // outline by the file's bytes alone, as edition 2024 reads them, so one of another edition's tree is kept only
        // when the two trees are the same.
        let fresh = known.outline(bytes_key).is_none() && nesting::parses_as_2024(text, year);
        let outline = fresh.then(|| metered("crate_lints", || outline_of(text, &file)));
        let found = had.map_or_else(|| lint_syntax(text, &file, &work.crates, &work.macros, &work.handed), <[Finding]>::to_vec);
        let shared = by_shared.map(|key| {
            let lent = work.library.as_ref().map_or_default(|calls| libraries.lent(calls, text, &work.given));
            let of_libraries = lent.given();
            let calls_one = !work.given.is_empty() || !of_libraries.is_empty();
            let given = (work.given.as_slice(), work.handed.as_slice(), of_libraries.as_slice());
            let found = if calls_one { lint_shared(text, &file, &work.crates, &work.macros, given, &found) } else { Vec::new() };
            let writes = || {
                let lent = [given.0, given.2].concat();
                let mut config = Config::default();
                config.edition = year;
                let is_on = |lint: &Lint| work.crates.iter().any(|c| c.config.on.has(*lint));
                let on: Vec<Lint> = crate::exported_items::OF_CALLS.iter().copied().filter(is_on).collect();
                !on.is_empty() && metered("crate_lints", || writes_findings_by(text, &file, &config, (&lent, given.1), &on))
            };
            let found = AllByShared { found, writes: calls_one && writes() };
            BySharedAnswer { key, found, hit: false }
        });
        Some((found, outline, shared))
    });
    let (found, outline, shared) = found.filter(|_| !too_deep).ok_or(Unchecked::TooDeep)?;
    Ok(Answer { key, found, hit: false, outline, shared })
}

#[cfg(test)]
mod tests {
    use super::on_threads;
    use crate::{Cache, Config, Memory, lint_files};
    use std::path::PathBuf;

    /// What the binary says of a tree on disk, said of one in memory: a `mod` with no file, a pattern in `members` that
    /// matches a directory with no manifest, and a member that is a link out of the tree.
    #[test]
    fn a_tree_in_memory_has_what_was_not_checked() {
        let package = "[package]\nname = \"a\"\n";
        for (files, links, unchecked) in [
            (vec![("Cargo.toml", package), ("src/lib.rs", "mod m;\n")], vec![], "src/lib.rs"),
            (
                vec![
                    ("Cargo.toml", "[workspace]\nmembers = [\"c/*\"]\n"),
                    ("c/a/Cargo.toml", package),
                    ("c/a/src/lib.rs", ""),
                    ("c/d/x.md", ""),
                ],
                vec![],
                "Cargo.toml",
            ),
            (
                vec![("Cargo.toml", "[workspace]\nmembers = [\"c/*\"]\n"), ("c/a/Cargo.toml", package), ("c/a/src/lib.rs", "")],
                vec![("c/o", "../../out")],
                "c/o",
            ),
            (vec![("Cargo.toml", package), ("src/lib.rs", "")], vec![("tests", "/out/t")], "tests"),
        ] {
            let bytes = files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()));
            let memory = Memory::with_links(bytes, links.iter().map(|(p, to)| (PathBuf::from(p), PathBuf::from(to))));
            let report = lint_files(&memory, &Config::with_every_preview(), &mut Cache::default(), 1);
            let paths: Vec<String> = report.unchecked().into_iter().map(|(p, _)| p).collect();
            assert_eq!(paths, [unchecked], "{files:?} {links:?}");
        }
    }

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

    /// #302: a file is parsed for its summary when it has the word `macro_rules`, so the cache has the summary, and the next run parses none.
    #[test]
    fn a_summary_that_took_a_parse_is_kept() {
        let deep = format!("// macro_rules\nconst A: u8 = {}1{};\n", "(".repeat(2000), ")".repeat(2000));
        for (text, kept) in [
            ("fn f() {\n    macro_rules! m { () => {}; }\n    m!();\n}\n", true),
            ("// No macro_rules here.\nfn f() {}\n", true),
            ("const A: &str = \"macro_rules\";\n", true),
            ("fn f() {}\n", false),
            // The next run has to say again that it isn't checked.
            (&deep, false),
        ] {
            let files = [("Cargo.toml", "[package]\nname = \"p\"\n"), ("src/lib.rs", text)];
            let files = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
            let mut cache = Cache::default();
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), &mut cache, 1);
            assert_eq!(report.too_deep.is_empty(), text.len() < 1000, "{text}");
            assert_eq!(cache.summary(&Cache::bytes_key(text.as_bytes())).is_some(), kept, "{text}");
        }
    }

    /// #42 (2): each file is read in its package's edition, where `gen` is a name before 2024 and `async` before 2018; clippy
    /// 1.100.1 reports both `unwrap`s in 2021 (2026-12-21). A member takes the root's `[workspace.package]` edition.
    #[test]
    fn a_file_is_parsed_in_its_package_s_edition() {
        use crate::Lint;
        use crate::crate_lints::tests::found;
        let text = "pub fn f(gen: Option<u8>) -> u8 {\n    gen.unwrap()\n}\npub unsafe fn gen() {}\n";
        let package = |edition: &str| format!("[package]\nname = \"p\"\n{edition}[lints.clippy]\nunwrap_used = \"warn\"\n");
        for (edition, unwrap) in [
            ("edition = \"2021\"\n", &["src/lib.rs:2"][..]),
            ("edition = \"2018\"\n", &["src/lib.rs:2"]),
            ("", &["src/lib.rs:2"]),
            // Where `gen` is a keyword, and the crate doesn't compile.
            ("edition = \"2024\"\n", &[]),
        ] {
            let manifest = package(edition);
            let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", text)];
            assert_eq!(found(&files, Lint::UnwrapUsed), unwrap, "{edition}");
            // So is its outline, which the crate's lints read: in 2024 a function named `gen` is an error.
            if !edition.contains("2024") {
                assert_eq!(found(&files, Lint::MissingSafetyDoc), ["src/lib.rs:4"], "{edition}");
            }
        }
        let async_name = "pub fn f(async: Option<u8>) -> u8 {\n    async.unwrap()\n}\n";
        assert_eq!(found(&[("Cargo.toml", &package("")), ("src/lib.rs", async_name)], Lint::UnwrapUsed), ["src/lib.rs:2"]);
        let workspace = "[workspace]\nmembers = [\"m\"]\n[workspace.package]\nedition = \"2021\"\n";
        let member = "[package]\nname = \"m\"\nedition.workspace = true\n[lints.clippy]\nunwrap_used = \"warn\"\n";
        let files = [("Cargo.toml", workspace), ("m/Cargo.toml", member), ("m/src/lib.rs", text)];
        assert_eq!(found(&files, Lint::UnwrapUsed), ["m/src/lib.rs:2"]);
    }
}
