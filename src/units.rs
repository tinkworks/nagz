//! What one `cargo clippy` with flags of its own compiles: its features, its target, its packages and which of their targets.
//!
//! [`Build`] is the flags, and [`Units`] what cargo makes of them for one target: for each package, the crates that clippy looks at,
//! each in a build with `cfg(test)`, one without or both, and the features that are on there. All that a run over the tree asks of a
//! build is answered from it: [`crate::targets::built`] gives the crates, [`crate::builds::enabled`] the features, and
//! [`crate::cfg`] judges each predicate by them.
//!
//! The rules are those of cargo 1.100.1: `resolver/features.rs` for the features, `compiler/unit_dependencies.rs` for the crates, and
//! `ops/cargo_compile/` for what the flags choose. clippy looks at each crate of a *member* that such a run compiles, so with `-p a`
//! also at the library of the member `b` that `a` depends on, but not at `b`'s tests.
//!
//! What a package of a registry asks of one in the tree isn't seen (a `[patch]` makes that possible): its features aren't known then.

use crate::builds::{Features, asked_by_patches, configured, is_proc_macro, workspace};
use crate::cfg::{self, ANY_NAME, asked_for, of_cfg};
use crate::files::{Files, named_in, normalize};
use crate::manifest;
use crate::needed::{Whole, expand, fits, listed};
use crate::setters::{by_profiles, by_table, in_packages, in_profile, is_of_a_profile};
use crate::targets::{Builds, Kind, Target, scripts, targets};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The flags of one `cargo clippy` that say what it compiles, as cargo has them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Build {
    /// `--features`: names, and `package/feature`.
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    /// `--target`: triples, or `host-tuple`. Without one, what `CARGO_BUILD_TARGET` and cargo's configuration name counts.
    pub targets: Vec<String>,
    /// `--package`: names, or patterns of them.
    pub packages: Vec<String>,
    pub workspace: bool,
    /// `--exclude`, as [`Build::packages`].
    pub exclude: Vec<String>,
    pub lib: bool,
    pub bins: bool,
    /// `--bin`: names.
    pub bin: Vec<String>,
    pub tests: bool,
    pub examples: bool,
    pub benches: bool,
    pub all_targets: bool,
    /// `--profile`, or `release` for `--release`: it decides `debug_assertions`, and `test` builds what is asked for with `cfg(test)`.
    pub profile: Option<String>,
    /// `--locked`, or `--frozen`, which is this and `--offline`. They count where cargo runs, which is with `--types` alone.
    pub locked: bool,
    /// `--offline`, or `--frozen`.
    pub offline: bool,
}

impl Build {
    /// Take the argument `arg` when it is one of these flags, with its value from `next` when it has none of its own (`--target=x`).
    /// Whether it was one.
    ///
    /// # Errors
    ///
    /// The flag has no value, or one that it doesn't take.
    pub fn take(&mut self, arg: &str, next: &mut dyn FnMut() -> Option<String>) -> Result<bool, String> {
        let (flag, own) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg, None),
        };
        let switch = match flag {
            "--all-features" => &mut self.all_features,
            "--no-default-features" => &mut self.no_default_features,
            "--workspace" | "--all" => &mut self.workspace,
            "--lib" => &mut self.lib,
            "--bins" => &mut self.bins,
            "--tests" => &mut self.tests,
            "--examples" => &mut self.examples,
            "--benches" => &mut self.benches,
            "--all-targets" => &mut self.all_targets,
            "--locked" => &mut self.locked,
            "--offline" => &mut self.offline,
            "--frozen" => {
                self.locked = true;
                &mut self.offline
            }
            "--release" | "-r" if own.is_none() => {
                self.profile = Some("release".into());
                return Ok(true);
            }
            _ => {
                let what = match flag {
                    "--features" => "a feature",
                    "--target" => "a target",
                    "--package" | "-p" | "--exclude" => "a package's name",
                    "--bin" => "a binary's name",
                    "--profile" => "a profile's name",
                    _ => return Ok(false),
                };
                let value = own.or_else(next).filter(|v| !v.starts_with('-') && !v.is_empty());
                let value = value.ok_or_else(|| format!("{flag} needs {what}"))?;
                match flag {
                    // Cargo splits them at both.
                    "--features" => {
                        self.features.extend(value.split([',', ' ']).filter(|f| !f.is_empty()).map(String::from));
                    }
                    "--target" => self.targets.push(value),
                    "--bin" => self.bin.push(value),
                    "--profile" => self.profile = Some(value),
                    _ if value.contains(['@', ':', '/', '#']) => {
                        return Err(format!("{flag} {value}: nagz takes a package's name, or a pattern of names"));
                    }
                    "--exclude" => self.exclude.push(value),
                    _ => self.packages.push(value),
                }
                return Ok(true);
            }
        };
        if own.is_some() {
            return Err(format!("{flag} takes no value"));
        }
        *switch = true;
        Ok(true)
    }

    /// The one with `--package` for each of `packages` and nothing else.
    #[must_use]
    pub fn of_packages(packages: Vec<String>) -> Build {
        Build { packages, ..Build::default() }
    }

    /// The build that `args` name, which has nothing but these flags.
    ///
    /// # Errors
    ///
    /// One of them is something else, or isn't right.
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Build, String> {
        let mut out = Build::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if !out.take(&arg, &mut || args.next())? {
                return Err(format!("{arg}: not a flag of cargo's that says what is compiled"));
            }
        }
        Ok(out)
    }

    /// Whether a flag says which targets of a package.
    fn names_targets(&self) -> bool {
        self.lib || self.bins || !self.bin.is_empty() || self.tests || self.examples || self.benches || self.all_targets
    }

    /// Whether each crate that is asked for is built with `cfg(test)` alone: `cargo check` does so for the profile with this very name, not
    /// for one that inherits it.
    fn is_of_tests(&self) -> bool {
        self.profile.as_deref() == Some("test")
    }

    /// Whether cargo has the dependencies that only tests, benchmarks and examples need.
    fn has_dev(&self) -> bool {
        self.is_of_tests() || self.tests || self.examples || self.benches || self.all_targets
    }
}

/// What a manifest says of one dependency.
struct Dependency<'a> {
    /// The name that the package gives it.
    key: &'a str,
    /// The name that it has itself.
    package: &'a str,
    /// The package, when it is one of the tree.
    to: Option<usize>,
    features: Vec<&'a str>,
    default: bool,
    optional: bool,
    dev: bool,
    build: bool,
    /// The `[target.<this>]` that it is in.
    when: Option<&'a str>,
}

struct Package<'a> {
    dir: &'a Path,
    name: &'a str,
    doc: &'a Table,
    member: bool,
    proc_macro: bool,
    /// Its `[features]`, with those that cargo makes of its optional dependencies.
    features: BTreeMap<&'a str, Vec<String>>,
    dependencies: Vec<Dependency<'a>>,
    targets: Vec<Target>,
}

impl<'a> Package<'a> {
    fn new(dir: &'a Path, doc: &'a Table, places: &HashMap<&Path, usize>, docs: &'a BTreeMap<&'a Path, Table>, files: &Whole<'_>) -> Self {
        let (root, of_root) = workspace(docs, dir).map_or((dir, None), |(root, doc)| (root, Some(doc)));
        let shared = of_root.and_then(|doc| doc.get("workspace")?.get("dependencies")?.as_table());
        let mut dependencies = Vec::new();
        for (table, key, own) in manifest::dependency_tables(doc) {
            let inherits = own.get("workspace").and_then(Value::as_bool) == Some(true);
            let of_workspace = shared.filter(|_| inherits).and_then(|s| s.get(key));
            let text = |name: &str| [of_workspace, Some(own)].into_iter().flatten().find_map(|d| d.get(name)?.as_str());
            let default = |d: &Value| d.get("default-features").or_else(|| d.get("default_features")).and_then(Value::as_bool);
            let features = of_workspace.into_iter().chain([own]).filter_map(|d| d.get("features")?.as_array()).flatten();
            let from = if inherits { root } else { dir };
            dependencies.push(Dependency {
                key,
                package: text("package").unwrap_or(key),
                to: text("path").and_then(|path| places.get(named_in(from, path).as_path()).copied()),
                features: features.filter_map(Value::as_str).collect(),
                default: match of_workspace {
                    // A package can't turn off what the workspace has on.
                    Some(shared) => default(own) == Some(true) || default(shared) != Some(false),
                    None => default(own) != Some(false),
                },
                optional: own.get("optional").and_then(Value::as_bool) == Some(true),
                dev: table.dev,
                build: table.build,
                when: table.target,
            });
        }
        let table = doc.get("features").and_then(Value::as_table).into_iter().flatten();
        let mut features: BTreeMap<&str, Vec<String>> = table
            .map(|(name, values)| {
                let values = values.as_array().into_iter().flatten().filter_map(Value::as_str);
                (name.as_str(), values.map(String::from).collect())
            })
            .collect();
        let named: BTreeSet<String> = features.values().flatten().filter_map(|v| v.strip_prefix("dep:")).map(String::from).collect();
        for dependency in dependencies.iter().filter(|d| d.optional && !named.contains(d.key)) {
            features.entry(dependency.key).or_insert_with(|| vec![format!("dep:{}", dependency.key)]);
        }
        Package {
            dir,
            name: doc.get("package").and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or_default(),
            doc,
            member: files.members.has(dir),
            proc_macro: is_proc_macro(doc),
            features,
            dependencies,
            targets: targets(dir, files),
        }
    }

    fn lib(&self) -> Option<usize> {
        self.targets.iter().position(|t| t.kind == Kind::Lib)
    }

    /// Whether a flag of cargo's may name the feature `name` of it.
    fn has_feature(&self, name: &str) -> bool {
        self.features.contains_key(name)
    }
}

/// The packages of a tree, and the target that a run builds for.
struct Graph<'a> {
    packages: Vec<Package<'a>>,
    /// The triple, or `None` for this machine.
    target: Option<&'a str>,
    /// All of the run's: the features are those that any of them needs.
    targets: &'a [Option<String>],
    /// Cargo's old resolver: one set of features for all that a package is built for, on every target.
    old: bool,
    dev: bool,
}

/// A package in a build for the crate that is asked for, or (`true`) for a build script or a proc macro.
type For = (usize, bool);

/// The features that are on.
#[derive(Default)]
struct Resolved {
    on: BTreeMap<For, BTreeSet<String>>,
    /// The optional dependencies that are there, by their keys.
    there: BTreeSet<(usize, bool, String)>,
    /// What is asked of a dependency by a `x?/y`, until it is there.
    waiting: BTreeMap<(usize, bool, String), BTreeSet<String>>,
    done: BTreeSet<For>,
    /// The features that are asked of the packages from outside of the tree, by their names.
    outside: BTreeMap<String, BTreeSet<String>>,
    /// A feature that something asks for and that isn't there: cargo fails.
    lost: Option<String>,
}

impl Graph<'_> {
    /// Whether `[target.<when>]` counts for the target `triple`. What can't be told does.
    fn counts(when: &str, triple: Option<&str>) -> bool {
        let Some(predicate) = when.trim().strip_prefix("cfg(").and_then(|w| w.strip_suffix(')')) else {
            return triple.map_or_else(|| cfg::may_be_here(when), |triple| triple == when);
        };
        let plain: String = predicate.chars().filter(|c| !c.is_whitespace()).collect();
        cfg::on_target(&plain, triple) != Some(false)
    }

    /// The dependencies of a package in the resolution of features, and what each is for.
    fn dependencies(&self, (at, host): For) -> impl Iterator<Item = (&Dependency<'_>, bool)> {
        let selected = self.packages[at].member;
        let active = move |d: &&Dependency<'_>| {
            let on_any = |when: &str| {
                if host { Graph::counts(when, None) } else { self.targets.iter().any(|t| Graph::counts(when, t.as_deref())) }
            };
            (!d.dev || (selected && (self.dev || self.old))) && (self.old || d.when.is_none_or(on_any))
        };
        self.packages[at].dependencies.iter().filter(active).map(move |d| {
            let apart = d.build || d.to.is_some_and(|to| self.packages[to].proc_macro);
            (d, !self.old && (host || apart))
        })
    }

    /// Ask the dependency `d` for the feature `name`.
    fn ask(&self, d: &Dependency<'_>, host: bool, name: &str, out: &mut Resolved) {
        match d.to {
            Some(to) => self.feature((to, host), name, out),
            None => drop(out.outside.entry(d.package.to_string()).or_default().insert(name.to_string())),
        }
    }

    /// The dependency `d` is there, with what its package's manifest asks of it.
    fn depend(&self, d: &Dependency<'_>, host: bool, out: &mut Resolved) {
        for feature in &d.features {
            self.ask(d, host, feature, out);
        }
        if let Some(to) = d.to {
            if d.default && self.packages[to].features.contains_key("default") {
                self.feature((to, host), "default", out);
            }
            self.package((to, host), out);
        }
    }

    /// The package is built.
    fn package(&self, of: For, out: &mut Resolved) {
        if out.done.insert(of) {
            for (d, host) in self.dependencies(of).filter(|(d, _)| !d.optional) {
                self.depend(d, host, out);
            }
        }
    }

    /// One value of a `[features]` entry, or a flag's.
    fn value(&self, of: For, value: &str, out: &mut Resolved) {
        if let Some(key) = value.strip_prefix("dep:") {
            out.there.insert((of.0, of.1, key.to_string()));
            let waiting = out.waiting.remove(&(of.0, of.1, key.to_string())).unwrap_or_default();
            for (d, host) in self.dependencies(of).filter(|(d, _)| d.key == key) {
                for feature in &waiting {
                    self.ask(d, host, feature, out);
                }
                self.depend(d, host, out);
            }
            return;
        }
        let Some((key, feature)) = value.split_once('/') else { return self.feature(of, value, out) };
        let (key, weak) = key.strip_suffix('?').map_or((key, false), |key| (key, true));
        // Cargo looks for it whether the dependency is there or not: one for another target or for tests, and by a `?`.
        let package = &self.packages[of.0];
        let named = package.dependencies.iter().filter(|d| d.key == key && (!d.dev || package.member));
        for to in named.filter_map(|d| d.to).filter(|to| !self.packages[*to].has_feature(feature)) {
            self.lose(to, feature, out);
        }
        for (d, host) in self.dependencies(of).filter(|(d, _)| d.key == key) {
            if d.optional {
                let id = (of.0, of.1, key.to_string());
                if weak && !out.there.contains(&id) {
                    out.waiting.entry(id).or_default().insert(feature.to_string());
                    continue;
                }
                self.value(of, &format!("dep:{key}"), out);
                if !weak && self.packages[of.0].has_feature(key) {
                    self.feature(of, key, out);
                }
            }
            self.ask(d, host, feature, out);
        }
    }

    /// Something asks the package `at` for the feature `name`, which it doesn't have.
    fn lose(&self, at: usize, name: &str, out: &mut Resolved) {
        out.lost
            .get_or_insert_with(|| format!("the package `{}` has no feature `{name}`, and something asks for it", self.packages[at].name));
    }

    fn feature(&self, of: For, name: &str, out: &mut Resolved) {
        if !self.packages[of.0].has_feature(name) {
            self.lose(of.0, name, out);
        }
        if out.on.entry(of).or_default().insert(name.to_string()) {
            for value in self.packages[of.0].features.get(name).into_iter().flatten() {
                self.value(of, value, out);
            }
        }
    }

    /// The features of a run that builds `selected`, each with the features that the flags ask of it.
    fn resolve(&self, selected: &[(usize, Vec<String>)]) -> Resolved {
        let mut out = Resolved::default();
        for (at, asked) in selected {
            // A proc macro's own tests are built as any other's.
            let both: &[bool] = if self.packages[*at].proc_macro && !self.old { &[false, true] } else { &[false] };
            for &host in both {
                for value in asked {
                    self.value((*at, host), value, &mut out);
                }
                self.package((*at, host), &mut out);
            }
        }
        out
    }

    /// Whether a target that needs the features `needs` is built, or why that isn't known.
    fn has_what_it_needs(&self, at: usize, needs: &[String], resolved: &Resolved) -> Result<bool, String> {
        let own = resolved.on.get(&(at, false));
        for name in needs {
            let Some((key, feature)) = name.split_once('/') else {
                if own.is_some_and(|on| on.contains(name)) {
                    continue;
                }
                return Ok(false);
            };
            let is_there = |d: &Dependency<'_>| !d.optional || resolved.there.contains(&(at, false, key.to_string()));
            let mut known = true;
            let on = self.dependencies((at, false)).filter(|(d, _)| d.key == key && is_there(d)).any(|(d, host)| {
                known &= d.to.is_some();
                let on = d.to.map_or_else(|| resolved.outside.get(d.package), |to| resolved.on.get(&(to, host)));
                on.is_some_and(|on| on.contains(feature))
            });
            if !on {
                return if known { Ok(false) } else { Err(format!("whether `{name}` is on isn't known: the package isn't in the tree")) };
            }
        }
        Ok(true)
    }

    /// The crates that a crate needs built.
    fn needs(&self, unit: Unit, resolved: &Resolved) -> Vec<Unit> {
        let package = &self.packages[unit.package];
        let target = &package.targets[unit.target];
        let script = target.kind == Kind::Script;
        let has_dev = unit.test || matches!(target.kind, Kind::Test | Kind::Bench | Kind::Example);
        let triple = if unit.host { None } else { self.target };
        let of_library = target.kind == Kind::Lib && package.proc_macro;
        let mut out = Vec::new();
        for d in &package.dependencies {
            let id = (unit.package, unit.for_host && !self.old, d.key.to_string());
            if d.build != script
                || (d.dev && !has_dev)
                || !d.when.is_none_or(|when| Graph::counts(when, triple))
                || (d.optional && !resolved.there.contains(&id))
            {
                continue;
            }
            if let Some((to, lib)) = d.to.and_then(|to| Some((to, self.packages[to].lib()?))) {
                let proc_macro = self.packages[to].proc_macro;
                let for_host = unit.for_host || script || of_library || proc_macro;
                out.push(Unit { package: to, target: lib, test: false, host: unit.host || proc_macro, for_host });
            }
        }
        if script {
            return out;
        }
        if target.kind != Kind::Lib
            && let Some(lib) = package.lib()
        {
            let proc_macro = package.proc_macro;
            let for_host = unit.for_host || proc_macro;
            out.push(Unit { target: lib, test: false, host: unit.host || proc_macro, for_host, ..unit });
        }
        let own = package.targets.iter().enumerate().filter(|(_, t)| t.kind == Kind::Script);
        out.extend(own.map(|(target, _)| Unit { target, test: false, host: true, ..unit }));
        out
    }
}

/// One run of rustc.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Unit {
    package: usize,
    /// Its place among those of the package.
    target: usize,
    /// With `cfg(test)`.
    test: bool,
    /// Built for this machine, whatever the run's target.
    host: bool,
    /// With the features that build scripts and proc macros ask for.
    for_host: bool,
}

/// What clippy looks at in a run that a [`Build`] names, for one target.
#[derive(Clone, Debug, Default)]
pub struct Units {
    crates: BTreeMap<PathBuf, Vec<Target>>,
    /// The features of the crates that are for the target, by package directory, with the names that [`crate::cfg`] reads.
    on: BTreeMap<PathBuf, Features>,
    /// Those of the crates that are for this machine ([`Target::host`]).
    on_host: BTreeMap<PathBuf, Features>,
    /// The triple, or `None` for this machine.
    target: Option<String>,
    /// The targets of which it isn't known whether they are built, by their manifest.
    unsure: Vec<(PathBuf, String)>,
}

impl Units {
    /// The crates of the package in `dir`.
    pub(crate) fn of(&self, dir: &Path) -> &[Target] {
        self.crates.get(dir).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn target(&self) -> Option<&String> {
        self.target.as_ref()
    }

    pub(crate) fn unsure(&self) -> &[(PathBuf, String)] {
        &self.unsure
    }

    pub(crate) fn features(&self) -> &BTreeMap<PathBuf, Features> {
        &self.on
    }

    pub(crate) fn features_on_host(&self, dir: &Path) -> Features {
        self.on_host.get(dir).cloned().unwrap_or_default()
    }

    /// This, where each predicate that isn't known holds, in place of none ([`cfg::UNKNOWN_IS_ON`]).
    pub(crate) fn where_unknown_is_on(mut self) -> Units {
        for on in self.on.values_mut().chain(self.on_host.values_mut()) {
            on.insert(cfg::UNKNOWN_IS_ON.to_string());
        }
        self
    }

    /// What `build` compiles of the tree `files`: a part or more for each of its targets. `by_environment` is `CARGO_BUILD_TARGET`.
    ///
    /// # Errors
    ///
    /// What cargo refuses, such as a package or a feature that isn't there, and what nagz can't follow.
    pub(crate) fn of_build(files: &Whole<'_>, build: &Build, by_environment: Option<&str>) -> Result<Vec<Units>, String> {
        let root = files.root();
        let paths = files.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"));
        let docs: BTreeMap<&Path, Table> = paths.filter_map(|p| Some((p.parent()?, manifest::table(&files.text(p)?)))).collect();
        let Some(of_root) = docs.get(root).filter(|_| !files.members.any) else {
            return Err("cargo's flags need a `Cargo.toml` in the root that cargo reads".into());
        };
        if !of_root.contains_key("workspace") && files.in_a_workspace_above() {
            return Err("the root may be a member of a workspace above it: run nagz on that one, with `-p` for this package".into());
        }
        let has_package = |doc: &Table| doc.contains_key("package");
        let dirs: Vec<&Path> = docs.iter().filter(|(_, doc)| has_package(doc)).map(|(dir, _)| *dir).collect();
        let places: HashMap<&Path, usize> = dirs.iter().enumerate().map(|(i, dir)| (*dir, i)).collect();
        let packages: Vec<Package<'_>> = dirs.iter().map(|dir| Package::new(dir, &docs[dir], &places, &docs, files)).collect();
        let targets = triples(files, build, by_environment)?;
        let old = is_old_resolver(of_root);
        let mut graph = Graph { packages, target: None, targets: &targets, old, dev: build.has_dev() };
        let selected = graph.selected(build, root, of_root, files)?;
        let asked = graph.asked(build, &selected, places.get(root).copied())?;
        let resolved = graph.resolve(&asked);
        if let Some(why) = resolved.lost {
            return Err(why);
        }
        let common = Common::of(files, &docs, of_root, build.profile.as_deref().unwrap_or("dev"))?;
        let mut out = Vec::new();
        for target in &targets {
            graph.target = target.as_deref();
            out.extend(graph.units(build, &selected, &resolved, &common, files)?);
        }
        Ok(out)
    }
}

/// Whether cargo resolves features as it did before edition 2021.
fn is_old_resolver(root: &Table) -> bool {
    let of = |table: &str, key: &str| root.get(table).and_then(|t| t.get(key));
    let said = of("workspace", "resolver").or_else(|| of("package", "resolver")).and_then(Value::as_str);
    let edition = of("package", "edition").map(|e| {
        // `edition.workspace = true`
        e.as_str().or_else(|| root.get("workspace")?.get("package")?.get("edition")?.as_str()).unwrap_or("2015")
    });
    said.map_or_else(|| edition.is_none_or(|e| matches!(e, "2015" | "2018")), |resolver| resolver == "1")
}

/// The targets that a run builds for: the flags', or those of the environment and of cargo's configuration.
fn triples(files: &Whole<'_>, build: &Build, by_environment: Option<&str>) -> Result<Vec<Option<String>>, String> {
    let named = if build.targets.is_empty() {
        crate::builds::configured_targets(files, by_environment).ok_or(
            "which target cargo builds for isn't known: a configuration of cargo's has an `include` or can't be read. Name it with \
             `--target`, which takes `host-tuple` for this machine",
        )?
    } else {
        build.targets.clone()
    };
    let mut out: Vec<Option<String>> = Vec::new();
    for name in named {
        let target = if name == "host-tuple" {
            None
        } else if cfg::is_a_target(&name) {
            Some(name)
        } else {
            return Err(format!("the target `{name}` isn't one that rustc has built in, so nagz doesn't know its `cfg`s"));
        };
        if !out.contains(&target) {
            out.push(target);
        }
    }
    Ok(if out.is_empty() { vec![None] } else { out })
}

/// What decides a `cfg` in every package of the run, and in some.
struct Common {
    names: Features,
    /// Something from outside of the tree may ask them for a feature.
    patched: BTreeSet<PathBuf>,
    /// A profile may say otherwise of `debug_assertions` for what is built for this machine: its `build-override`.
    host_differs: bool,
    /// The packages for which one may, as it names them.
    differ: Vec<String>,
}

/// Whether the package id specification `spec`, as a profile has it, is of a package named `package`, in some version: `name`,
/// `name@1.2`, `name:1.2`, `url#name@1.2`, or `url` and `url#1.2`, which name it by the end of the path. `*` is of no member.
fn is_named(spec: &str, package: &str) -> bool {
    let (url, name) = match spec.split_once('#') {
        Some((url, name)) => (url, Some(name).filter(|name| !name.starts_with(|c: char| c.is_ascii_digit()))),
        None if spec.contains("://") => (spec, None),
        None => ("", Some(spec)),
    };
    let last = || url.split('?').next().unwrap_or(url).trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    name.map_or_else(last, |name| name.split(['@', ':']).next().unwrap_or(name)) == package
}

impl Common {
    fn of(files: &Whole<'_>, docs: &BTreeMap<&Path, Table>, root: &Table, profile: &str) -> Result<Common, String> {
        let mut names = configured(files);
        names.retain(|name| !cfg::names_a_target(name));
        names.insert(cfg::EXACT.to_string());
        // Cargo's configuration and the environment go before the manifest.
        let outside: Features = names.iter().filter(|name| is_of_a_profile(name)).cloned().collect();
        names.retain(|name| !is_of_a_profile(name));
        let profiles = root.get("profile").and_then(Value::as_table);
        let mut name = profile;
        let (mut debug, mut seen, mut chain) = (None, BTreeSet::new(), Vec::new());
        // Whether they have a profile inherit another than the manifest does.
        let mut inherits_other = false;
        let has_debug = loop {
            let table = profiles.and_then(|p| p.get(name));
            debug = debug.or_else(|| table?.get("debug-assertions")?.as_bool());
            for (key, may_be) in [("overflow-checks", of_cfg("overflow_checks")), ("panic", cfg::PANIC_OF_PROFILE.to_string())] {
                if table.is_some_and(|t| t.get(key).is_some()) || in_profile(&outside, name, key).next().is_some() {
                    names.insert(may_be);
                }
            }
            let inherits = table.and_then(|t| t.get("inherits")).and_then(Value::as_str);
            inherits_other |= in_profile(&outside, name, "inherits").any(|other| Some(other) != inherits);
            chain.push(name);
            name = match (name, inherits) {
                ("dev", _) => break debug.unwrap_or(true),
                ("release", _) => break debug.unwrap_or(false),
                (_, Some(from)) if seen.insert(name) => from,
                ("test", _) => "dev",
                ("bench", _) => "release",
                _ => return Err(format!("--profile {profile}: the root's `Cargo.toml` has no such profile that inherits one")),
            };
        };
        if !has_debug {
            names.insert(cfg::NO_DEBUG_ASSERTIONS.to_string());
        }
        if let Some(profiles) = profiles {
            by_table(profiles, &mut names);
        }
        // Where all that say something of it say the same, it doesn't matter which one cargo takes.
        let differs = |value: &str| value != if has_debug { "true" } else { "false" };
        let key = "debug-assertions";
        if inherits_other || chain.iter().any(|name| in_profile(&outside, name, key).any(differs)) {
            names.insert(of_cfg("debug_assertions"));
        }
        names.extend(inherits_other.then(|| cfg::PANIC_OF_PROFILE.to_string()));
        // A wrapper, a file of flags or a configuration that isn't read may set these too.
        if names.contains(ANY_NAME) {
            names.extend(["debug_assertions", "overflow_checks", "panic", "target_feature"].map(of_cfg));
        }
        let said: Features = profiles.map(by_profiles).into_iter().flatten().chain(outside).collect();
        let host_differs = chain.iter().any(|name| in_profile(&said, name, "build-override:debug-assertions").any(differs));
        let of_packages = chain.iter().flat_map(|name| in_packages(&said, name, key));
        let differ = of_packages.filter(|(_, value)| differs(value)).map(|(spec, _)| spec.to_string()).collect();
        Ok(Common { names, patched: asked_by_patches(files, docs), host_differs, differ })
    }

    /// The names for one package.
    fn of_package(&self, package: &Package<'_>, files: &Whole<'_>) -> Features {
        let mut out = self.names.clone();
        for script in scripts(package.doc).iter().map(|path| normalize(&package.dir.join(path), files)).filter(|path| files.has(path)) {
            out.insert(ANY_NAME.to_string());
            let text = files.text(&script).unwrap_or_default();
            out.extend(cfg::of_tools_in(&text).map(of_cfg));
            // A script hardly ever turns on a feature, which cargo does. One that may has the words for it.
            if text.contains("rustc-cfg") && text.contains("feature") {
                out.insert(asked_for("*"));
            }
        }
        if package.proc_macro {
            out.insert(of_cfg("proc_macro"));
        }
        if self.patched.contains(package.dir) {
            out.insert(asked_for("*"));
        }
        if self.differ.iter().any(|spec| is_named(spec, package.name)) {
            out.insert(of_cfg("debug_assertions"));
        }
        out
    }
}

impl Graph<'_> {
    /// The packages that the flags name.
    fn selected(&self, build: &Build, root: &Path, of_root: &Table, files: &Whole<'_>) -> Result<Vec<usize>, String> {
        let members = || (0..self.packages.len()).filter(|&i| self.packages[i].member);
        let named = |pattern: &String| members().filter(|&i| fits(pattern, self.packages[i].name)).collect::<Vec<usize>>();
        if !build.exclude.is_empty() && !build.workspace {
            return Err("--exclude goes with --workspace".into());
        }
        let mut out = BTreeSet::new();
        for pattern in &build.packages {
            let found = named(pattern);
            if found.is_empty() {
                return Err(format!("--package {pattern}: the workspace has no such member"));
            }
            out.extend(found);
        }
        if build.workspace {
            let excluded: BTreeSet<usize> = build.exclude.iter().flat_map(named).collect();
            out = members().filter(|i| !excluded.contains(i)).collect();
        } else if build.packages.is_empty() {
            let defaults = of_root.get("workspace").is_some_and(|w| w.get("default-members").is_some());
            if defaults {
                let dirs: BTreeSet<PathBuf> =
                    listed(of_root, "default-members", root).iter().flat_map(|pattern| expand(pattern, root, files)).collect();
                out = members().filter(|&i| dirs.contains(self.packages[i].dir)).collect();
            } else {
                let of_the_root = members().find(|&i| self.packages[i].dir == root);
                out = of_the_root.map_or_else(|| members().collect(), |i| BTreeSet::from([i]));
            }
        }
        if out.is_empty() { Err("no package of the workspace is left to check".into()) } else { Ok(out.into_iter().collect()) }
    }

    /// Each package whose features the flags decide, with what they ask of it. `root` is the package in the root.
    ///
    /// The old resolver, where there is one, gives the flags to that package alone, but `package/feature` and `--all-features`, and has it
    /// in every run.
    fn asked(&self, build: &Build, selected: &[usize], root: Option<usize>) -> Result<Vec<(usize, Vec<String>)>, String> {
        let root = root.filter(|_| self.old);
        let mut found: BTreeSet<&str> = BTreeSet::new();
        let mut out = Vec::new();
        for at in root.into_iter().chain(selected.iter().copied().filter(|at| Some(*at) != root)) {
            let package = &self.packages[at];
            let counts = root.is_none_or(|root| root == at);
            let mut asked: Vec<String> = Vec::new();
            for feature in &build.features {
                let of = feature.split_once('/');
                let is_there = match of {
                    Some((name, own)) if name == package.name && root != Some(at) => {
                        asked.extend(Some(own.to_string()).filter(|own| package.has_feature(own)));
                        package.has_feature(own)
                    }
                    _ if !counts => false,
                    None => {
                        asked.extend(Some(feature.clone()).filter(|own| package.has_feature(own)));
                        package.has_feature(feature)
                    }
                    Some((key, _)) => {
                        let there = package.dependencies.iter().any(|d| d.key == key.trim_end_matches('?'));
                        asked.extend(there.then(|| feature.clone()));
                        there
                    }
                };
                if is_there {
                    found.insert(feature);
                }
            }
            if build.all_features {
                asked.extend(package.features.keys().map(|name| (*name).to_string()));
            }
            if (!build.no_default_features || !counts) && package.has_feature("default") {
                asked.push("default".to_string());
            }
            out.push((at, asked));
        }
        let lost: Vec<&str> = build.features.iter().map(String::as_str).filter(|f| !found.contains(f)).collect();
        if lost.is_empty() { Ok(out) } else { Err(format!("--features {}: no package that is selected has it", lost.join(","))) }
    }

    /// The crates that the flags name, before what they need.
    fn roots(
        &self,
        build: &Build,
        selected: &[usize],
        resolved: &Resolved,
        unsure: &mut Vec<(PathBuf, String)>,
    ) -> Result<BTreeSet<Unit>, String> {
        let mut out = BTreeSet::new();
        let mut no_lib = build.lib;
        let names_all = build.bins || build.all_targets;
        let mut no_bin: BTreeSet<&str> = build.bin.iter().filter(|_| !names_all).map(String::as_str).collect();
        for &at in selected {
            let package = &self.packages[at];
            for (i, target) in package.targets.iter().enumerate() {
                let kind = target.kind;
                // With all of them asked for, cargo looks at no name.
                let by_name = kind == Kind::Bin && !names_all && target.names.iter().any(|name| build.bin.contains(name));
                let (plain, tests) = if build.names_targets() {
                    let all = build.all_targets;
                    (
                        (kind == Kind::Lib && (build.lib || all))
                            || (kind == Kind::Bin && (build.bins || all || by_name))
                            || (kind == Kind::Example && (build.examples || all)),
                        ((build.tests || all) && target.tested) || ((build.benches || all) && target.benched),
                    )
                } else {
                    (matches!(kind, Kind::Lib | Kind::Bin), false)
                };
                let (plain, tests) = if build.is_of_tests() { (false, plain || tests) } else { (plain, tests) };
                if !(plain || tests) {
                    continue;
                }
                if by_name {
                    no_bin.retain(|name| !target.names.iter().any(|own| own == name));
                }
                match self.has_what_it_needs(at, &target.needs, resolved) {
                    Ok(true) => {}
                    Ok(false) if by_name => {
                        let name = target.names.join(", ");
                        return Err(format!("--bin {name}: it needs the features {}, and one is off", target.needs.join(", ")));
                    }
                    Ok(false) => continue,
                    Err(why) => {
                        let why = format!("its target `{}` wasn't checked: {why}", target.names.join(", "));
                        unsure.push((package.dir.join("Cargo.toml"), why));
                        continue;
                    }
                }
                no_lib &= kind != Kind::Lib;
                let host = kind == Kind::Lib && package.proc_macro;
                let ways = [(plain, false), (tests, true)].into_iter().filter(|(is_built, _)| *is_built);
                // A proc macro has the features that are for this machine, also where it is asked for itself.
                out.extend(ways.map(|(_, test)| Unit { package: at, target: i, test, host, for_host: host }));
            }
        }
        if let Some(name) = no_bin.first() {
            return Err(format!("--bin {name}: no package that is selected has such a binary"));
        }
        if no_lib && !build.all_targets {
            return Err("--lib: no package that is selected has a library".into());
        }
        Ok(out)
    }

    /// What the run compiles for [`Graph::target`]. A package that it compiles with different features, for a build script and for
    /// another crate, has each in a part of its own where one can't hold both: what clippy finds is what it finds in any part.
    fn units(
        &self,
        build: &Build,
        selected: &[usize],
        resolved: &Resolved,
        common: &Common,
        files: &Whole<'_>,
    ) -> Result<Vec<Units>, String> {
        let new = || Units { target: self.target.map(String::from), ..Units::default() };
        let mut out = vec![new()];
        let mut units = self.roots(build, selected, resolved, &mut out[0].unsure)?;
        let mut todo: Vec<Unit> = units.iter().copied().collect();
        while let Some(unit) = todo.pop() {
            for needed in self.needs(unit, resolved) {
                if units.insert(needed) {
                    todo.push(needed);
                }
            }
        }
        for (at, package) in self.packages.iter().enumerate().filter(|(_, p)| p.member) {
            let is_host = |unit: &Unit| {
                let target = &package.targets[unit.target];
                target.kind == Kind::Script || unit.host || unit.for_host || (target.kind == Kind::Lib && package.proc_macro)
            };
            // By whether they are for this machine, and by their features.
            let mut sets: [BTreeMap<BTreeSet<String>, Vec<Unit>>; 2] = Default::default();
            for unit in units.iter().filter(|u| u.package == at) {
                let on = resolved.on.get(&(at, unit.for_host && !self.old)).into_iter().flatten();
                let on = on.filter(|name| !name.contains(':')).cloned().collect();
                sets[usize::from(is_host(unit))].entry(on).or_default().push(*unit);
            }
            let names = common.of_package(package, files);
            let mut names_on_host = names.clone();
            names_on_host.extend(common.host_differs.then(|| of_cfg("debug_assertions")));
            let [other, host] = sets.map(|sets| sets.into_iter().collect::<Vec<_>>());
            for part in 0..other.len().max(host.len()) {
                if out.len() == part {
                    out.push(new());
                }
                out[part].add(package, other.get(part), host.get(part), [&names, &names_on_host]);
            }
        }
        Ok(out)
    }
}

/// The features of some crates of one package, and the crates.
type Alike = (BTreeSet<String>, Vec<Unit>);

impl Units {
    /// Add the crates of `package` that are for the target, and those that are for this machine.
    fn add(&mut self, package: &Package<'_>, other: Option<&Alike>, host: Option<&Alike>, names: [&Features; 2]) {
        let with_names = |of: Option<&Alike>, names: &Features| of.map(|(on, _)| names.iter().chain(on).cloned().collect::<Features>());
        let (on_target, on_host) = (with_names(other, names[0]), with_names(host, names[1]));
        // Where nothing tells the two apart, a library is one crate.
        let same = other.is_none() || (on_host == on_target && self.target.is_none());
        let mut crates = Vec::new();
        for (i, target) in package.targets.iter().enumerate() {
            let tests = |of: Option<&Alike>| {
                let units = of.into_iter().flat_map(|(_, units)| units).filter(|u| u.target == i);
                units.map(|u| u.test).collect::<BTreeSet<bool>>()
            };
            let (mut of_host, mut of_target) = (tests(host), tests(other));
            if same && !target.host {
                of_target.append(&mut of_host);
            }
            for (tests, host) in [(of_target, false), (of_host, true)] {
                let builds = match (tests.contains(&false), tests.contains(&true)) {
                    (false, false) => continue,
                    (true, false) if target.kind == Kind::Script => Builds::Script,
                    (true, false) => Builds::Plain,
                    (false, true) => Builds::Test,
                    (true, true) => Builds::Both,
                };
                // It has what it needs.
                crates.push(Target { builds, host, needs: Vec::new(), ..target.clone() });
            }
        }
        let dir = package.dir.to_path_buf();
        self.crates.insert(dir.clone(), crates);
        self.on.extend(on_target.or_else(|| on_host.clone()).map(|on| (dir.clone(), on)));
        self.on_host.extend(on_host.map(|on| (dir, on)));
    }
}

/// The crates of a run that one database of rust-analyzer's can hold, which has each crate once.
#[cfg(feature = "types")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Part {
    /// The triple, or `None` for this machine.
    pub(crate) target: Option<String>,
    /// The crates to read, by the directory of their package and their root.
    pub(crate) read: BTreeMap<(PathBuf, PathBuf), Built>,
    /// The other crates of the run, which these may need.
    pub(crate) others: BTreeMap<(PathBuf, PathBuf), Built>,
}

#[cfg(feature = "types")]
impl Part {
    /// Whether the types of its crates may hang on something that isn't known.
    pub(crate) fn is_unsure(&self) -> bool {
        self.read.values().chain(self.others.values()).any(Built::is_unsure)
    }

    /// This, and where what isn't known is on, also the same with it off: code may be under a name or under its `not`, and a type may
    /// hang on it.
    fn in_each_way(self) -> Vec<Part> {
        let mut off = self.clone();
        for built in off.read.values_mut().chain(off.others.values_mut()) {
            built.on.remove(cfg::UNKNOWN_IS_ON);
        }
        if off == self { vec![self] } else { vec![off, self] }
    }
}

/// How a run has a crate.
#[cfg(feature = "types")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Built {
    /// Its features, with the names that [`crate::cfg`] reads.
    pub(crate) on: Features,
    /// In a build with `cfg(test)`, and in one without.
    pub(crate) tests: bool,
    pub(crate) plain: bool,
}

#[cfg(feature = "types")]
impl Built {
    /// Whether what a profile, a flag or something outside of the tree may set isn't known, of what rust-analyzer isn't told by cargo.
    fn is_unsure(&self) -> bool {
        self.panic_of_profile()
            || self.on.iter().any(|name| cfg::is_asked_for(name))
            || ["debug_assertions", "panic"].iter().any(|name| self.on.contains(&of_cfg(name)))
    }

    /// Whether a profile may set the `panic` of its build without `cfg(test)`: cargo gives a test none.
    pub(crate) fn panic_of_profile(&self) -> bool {
        self.plain && self.on.contains(cfg::PANIC_OF_PROFILE)
    }

    /// Leaves out [`cfg::UNKNOWN_IS_ON`] where nothing hangs on it: two builds that are the same are read once.
    fn keep_what_counts(&mut self) {
        if !self.is_unsure() {
            self.on.remove(cfg::UNKNOWN_IS_ON);
        }
    }
}

#[cfg(feature = "types")]
impl Units {
    /// These in parts: more than one where some crates are for another target than others, or a crate is there twice, for the target and
    /// for this machine, with other features. Each is there in the ways that it may be: two where something isn't known.
    pub(crate) fn parts(&self) -> Vec<Vec<Part>> {
        let mut parts: [BTreeMap<(PathBuf, PathBuf), Built>; 2] = Default::default();
        for (dir, crates) in &self.crates {
            for target in crates.iter().filter(|target| target.builds != Builds::Never) {
                let on = if target.host { &self.on_host } else { &self.on };
                let built = parts[usize::from(target.host)].entry((dir.clone(), target.root.clone())).or_default();
                built.on.extend(on.get(dir).into_iter().flatten().cloned());
                built.tests |= matches!(target.builds, Builds::Test | Builds::Both);
                built.plain |= !matches!(target.builds, Builds::Test);
            }
        }
        parts.iter_mut().flat_map(BTreeMap::values_mut).for_each(Built::keep_what_counts);
        let [mut other, mut host] = parts;
        if self.target.is_none() && host.keys().all(|key| !other.contains_key(key)) {
            other.append(&mut host);
        }
        let of = |target: Option<&String>, read: &BTreeMap<_, _>, others: &BTreeMap<_, _>| Part {
            target: target.cloned(),
            read: read.clone(),
            others: others.clone(),
        };
        let both = [of(self.target.as_ref(), &other, &host), of(None, &host, &other)];
        both.into_iter().filter(|part| !part.read.is_empty()).map(Part::in_each_way).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Memory;

    /// The crates that `args` compile of a workspace, as `package target builds features`, with a `*` for one for this machine.
    fn units(files: &[(&str, &str)], args: &str) -> Vec<String> {
        let memory = Memory::new(files.iter().map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec())));
        let build = Build::from_args(args.split_whitespace().map(String::from)).expect("flags");
        let parts = Units::of_build(&Whole::new(&memory), &build, None).expect("cargo takes them");
        let mut out = BTreeSet::new();
        for part in parts {
            for (dir, crates) in &part.crates {
                for target in crates {
                    let on = if target.host { part.features_on_host(dir) } else { part.on[dir].clone() };
                    let on: Vec<String> = on.into_iter().filter(|name| !name.contains(':')).collect();
                    let mark = if target.host { "*" } else { "" };
                    out.insert(
                        format!("{} {:?}{mark} {:?} {}", dir.display(), target.kind, target.builds, on.join(",")).trim_end().to_string(),
                    );
                }
            }
        }
        out.into_iter().collect()
    }

    const EDITION: &str = "version = \"0.0.0\"\nedition = \"2021\"\n";

    fn workspace(resolver: &str, a: &str, b: &str) -> Vec<(String, String)> {
        vec![
            ("Cargo.toml".into(), format!("[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"{resolver}\"\n")),
            ("a/Cargo.toml".into(), format!("[package]\nname = \"a\"\n{EDITION}{a}")),
            ("a/src/lib.rs".into(), String::new()),
            ("a/tests/t.rs".into(), String::new()),
            ("b/Cargo.toml".into(), format!("[package]\nname = \"b\"\n{EDITION}{b}")),
            ("b/src/lib.rs".into(), String::new()),
        ]
    }

    fn of(files: &[(String, String)], args: &str) -> Vec<String> {
        units(&files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect::<Vec<_>>(), args)
    }

    /// Each as `cargo check --unit-graph` 1.100.1 has it (2026-12-25).
    #[test]
    fn a_member_that_a_selected_package_needs_is_there_without_its_tests() {
        let files = workspace("2", "[dependencies]\nb = { path = \"../b\" }\n", "[features]\ndefault = [\"x\"]\nx = []\n");
        assert_eq!(of(&files, "-p a"), ["a Lib Plain", "b Lib Plain default,x"]);
        assert_eq!(of(&files, "-p b --tests"), ["b Lib Test default,x"]);
        assert_eq!(of(&files, "-p a --tests"), ["a Lib Both", "a Test Test", "b Lib Plain default,x"]);
        assert_eq!(of(&files, "--workspace --exclude a --no-default-features"), ["b Lib Plain"]);
    }

    #[test]
    fn a_dev_dependency_s_features_count_only_where_tests_are_built() {
        let a = "[dependencies]\nb = { path = \"../b\" }\n[dev-dependencies]\nb = { path = \"../b\", features = [\"x\"] }\n";
        let files = |resolver| workspace(resolver, a, "[features]\nx = []\n");
        assert_eq!(of(&files("2"), ""), ["a Lib Plain", "b Lib Plain"]);
        assert_eq!(of(&files("2"), "-p a --examples --lib"), ["a Lib Plain", "b Lib Plain x"]);
        assert_eq!(of(&files("1"), ""), ["a Lib Plain", "b Lib Plain x"]);
    }

    /// Each as `cargo check` 1.100.1 has it (2026-12-25).
    #[test]
    fn the_profile_test_builds_what_is_asked_for_as_tests_and_no_other_does() {
        let a = "[lib]\ntest = false\n[dev-dependencies]\nb = { path = \"../b\", features = [\"x\"] }\n";
        let mut files = workspace("2", a, "[features]\nx = []\n");
        files[0].1 += "[profile.mine]\ninherits = \"test\"\n";
        files.push(("a/examples/e.rs".into(), String::new()));
        assert_eq!(of(&files, "-p a --profile test"), ["a Lib Test", "b Lib Plain x"]);
        assert_eq!(of(&files, "-p a --profile test --lib"), ["a Lib Test", "b Lib Plain x"]);
        assert_eq!(of(&files, "-p a --profile test --examples"), ["a Example Test", "a Lib Plain", "b Lib Plain x"]);
        assert_eq!(of(&files, "-p a --profile mine"), ["a Lib Plain"]);
    }

    #[test]
    fn a_weak_feature_waits_for_its_dependency() {
        let a = "[dependencies]\nb = { path = \"../b\", optional = true }\n[features]\nweak = [\"b?/x\"]\non = [\"dep:b\"]\n";
        let files = workspace("2", a, "[features]\nx = []\n");
        assert_eq!(of(&files, "-p a --features weak"), ["a Lib Plain weak"]);
        assert_eq!(of(&files, "-p a --features weak,on"), ["a Lib Plain on,weak", "b Lib Plain x"]);
    }

    /// The weekly run's, at seed 12789399047349626848 (#275). Each as `cargo check` 1.100.1 has it, with either resolver (2026-12-30).
    #[test]
    fn a_feature_that_a_dependency_lacks_is_refused_where_the_dependency_is_not_built_too() {
        // One that no machine is, so that the test says the same on each.
        let other = "target.'cfg(target_os = \"none\")'.dependencies";
        let ask = |resolver: &str, table: &str, optional: bool, b: &str, feature: &str| {
            let files = workspace(resolver, &format!("[{table}]\nb = {{ path = \"../b\", optional = {optional} }}\n"), b);
            let memory = Memory::new(files.into_iter().map(|(path, text)| (PathBuf::from(path), text.into_bytes())));
            let build = Build::from_args(["-p", "a", "--features", feature].map(String::from)).expect("flags");
            Units::of_build(&Whole::new(&memory), &build, None).map(|_| ())
        };
        for resolver in ["1", "2"] {
            for (table, optional) in [(other, true), (other, false), ("dev-dependencies", false), ("dependencies", true)] {
                for feature in ["b/x", "b?/x"].into_iter().filter(|f| optional || !f.contains('?')) {
                    let why = ask(resolver, table, optional, "", feature).expect_err("cargo refuses it");
                    assert_eq!(why, "the package `b` has no feature `x`, and something asks for it", "{resolver} {table} {feature}");
                    assert_eq!(ask(resolver, table, optional, "[features]\nx = []\n", feature), Ok(()), "{resolver} {table} {feature}");
                }
            }
        }
        // It is looked for, and nothing is turned on or built by that.
        let files = workspace("2", &format!("[{other}]\nb = {{ path = \"../b\", optional = true }}\n"), "[features]\nx = []\n");
        assert_eq!(of(&files, "-p a --features b/x"), ["a Lib Plain"]);
    }

    #[test]
    fn a_library_that_a_build_script_needs_is_built_apart_from_the_member() {
        let a = "[build-dependencies]\nb = { path = \"../b\", features = [\"x\"] }\n";
        let files = |resolver: &str, a: &str| {
            let mut files = workspace(resolver, a, "[features]\nx = []\n");
            files.push(("a/build.rs".into(), "fn main() {}".into()));
            files
        };
        assert_eq!(of(&files("2", a), ""), ["a Lib Plain", "a Script* Script", "b Lib Plain", "b Lib* Plain x"]);
        assert_eq!(of(&files("1", a), ""), ["a Lib Plain", "a Script* Script", "b Lib Plain x"]);
        // What a proc macro that is asked for itself needs is for both.
        let a = "[lib]\nproc-macro = true\n[dependencies]\nb = { path = \"../b\", features = [\"x\"] }\n";
        assert_eq!(of(&workspace("2", a, "[features]\nx = []\n"), ""), ["a Lib* Plain", "b Lib Plain x"]);
    }
}
