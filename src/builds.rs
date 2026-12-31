//! Which builds of a file count, and so which levels a finding in it has. Every lint asks here.
//!
//! `cargo clippy --all-targets` lints a file once in each build of each crate that loads it, and prints what differs. Of
//! a place in a file, a crate's build (one with `cfg(test)` or one without) says one of three things:
//!
//! - **Yes**: no `cfg` on the way to the place depends on anything but `cfg(test)` and what a clippy run settles.
//! - **Perhaps**: a feature or a target decides. `cfg(unix)` and a default feature are on in most runs.
//! - **No**: a `cfg` leaves it out, as `cfg(test)` does in a build without it.
//!
//! A build that says Yes or Perhaps gives the place its level. One that says No gives none, unless no build of any crate
//! says more: such code is reported at the levels of every crate that loads it, since nagz doesn't hide code under a
//! `cfg` that it can't tell to be off. For two crates that load one file, the levels that count are:
//!
//! | A \ B       | Yes  | Perhaps | No   |
//! | ----------- | ---- | ------- | ---- |
//! | **Yes**     | A, B | A, B    | A    |
//! | **Perhaps** | A, B | A, B    | A    |
//! | **No**      | B    | B       | A, B |
//!
//! Clippy agrees wherever each Perhaps is on. Where one is off, it lacks that crate's level and nagz has it, as it has
//! any code under a `cfg` that is off. In the last cell clippy has nothing.
//!
//! Then, unless `check-cfg-off` is set, a build of the machine at hand that is known not to have the place gives no level either
//! ([`Config::leaves_out`](crate::Config)): a Perhaps that is off here, and what the last cell has.
//!
//! A `cfg_attr` that sets a level is judged more closely, by what is known of a run here: [`cfg::holds_here`].
//!
//! Two things that look like Perhaps are known, from the workspace's manifests ([`enabled`]):
//!
//! - `any(test, feature = "x")` in the build without `cfg(test)` is No when nothing turns `x` on. The crate's test build
//!   has the code, so a level for the other would only add what clippy doesn't say. With `cfg(any(test, windows))` it is
//!   Perhaps, and so it is with a name such as `has_x` where something may set it: the package's build script, a
//!   `rustflags` in cargo's configuration or the environment ([`crate::setters`]), or rustc (`proc_macro`). Elsewhere it is off.
//! - A target whose `required-features` aren't all on isn't built: every build of it says No. One that needs a feature of a
//!   dependency from outside of the tree, `tokio/net`, is taken for built when the package has that dependency.

use crate::cfg::{self, ANY_NAME, OLD_CLIPPY, asked_for, built_for, of_cfg, unsure_of};
use crate::conf::CARGO;
use crate::files::{Files, named_in, normalize};
use crate::manifest;
use crate::modtree::inside;
use crate::needed::{Members, Whole, listed};
use crate::setters::{Assertions, build_targets, by_configuration, by_table, is_of_a_profile};
use crate::source::{cfg_attr, predicate};
use crate::targets::{Builds, scripts};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The features of a package that are on in a run over its workspace. Beside them, what else its `cfg`s and its targets ask
/// for: each `dep/feature` that is on or may be, and the names that may be set, as [`of_cfg`] and [`ANY_NAME`] write them.
pub(crate) type Features = BTreeSet<String>;

/// The predicate that nothing satisfies, on a crate that isn't built.
pub(crate) const NEVER: &str = "any()";

/// Whether a build with or without `cfg(test)`, as `test` says, has or may have what is under the predicate `cfg`: Yes or
/// Perhaps.
pub(crate) fn may_have(cfg: &str, test: bool, on: &Features) -> bool {
    match cfg::holds_in(cfg, test, on) {
        Some(holds) => holds,
        None if cfg::holds_in(cfg, !test, on) == Some(true) => cfg::holds_with(cfg, test, on) != Some(false),
        None => true,
    }
}

/// Whether the build with `cfg(test)` that `cargo clippy --all-targets` makes here is known to have what is under all of `attrs`, as
/// [`attr_text`](crate::modtree::attr_text) writes them: a `cfg` that isn't known to hold may leave it out, and so may one that a
/// `cfg_attr` gives. `target` is the caller's.
pub(crate) fn surely_has<'a>(mut attrs: impl Iterator<Item = &'a str>, on: &Features, target: Option<&str>) -> bool {
    let holds = |cfg: &str| cfg::holds_here(cfg, true, on, target);
    attrs.all(|attr| match (predicate(attr), cfg_attr(attr)) {
        (Some(cfg), _) => holds(cfg) == Some(true),
        (_, Some((when, given))) => surely_has(given.into_iter(), on, target) || holds(when) == Some(false),
        _ => true,
    })
}

/// What one crate's builds say of a place.
pub(crate) struct Having {
    /// The builds that say Yes or Perhaps, by whether they have `cfg(test)`.
    may: Vec<bool>,
    /// The builds whose levels count when no crate has the place.
    otherwise: Vec<bool>,
}

impl Having {
    /// What the `builds` of a crate with the features `on` say of a place under the predicates `cfgs`, those on the `mod`s
    /// that load its file included. `only_tests` says that it is under a `#[cfg(test)]` or a `#[test]`, or in an integration
    /// test.
    pub(crate) fn of<'a>(builds: Builds, only_tests: bool, cfgs: impl Iterator<Item = &'a str> + Clone, on: &Features) -> Having {
        let all = builds.all();
        let has = |test: bool| (test || !only_tests) && cfgs.clone().all(|cfg| may_have(cfg, test, on));
        let otherwise = if only_tests && !all.is_empty() { vec![true] } else { all.to_vec() };
        Having { may: all.iter().copied().filter(|&test| has(test)).collect(), otherwise }
    }

    /// Whether one of them says Yes or Perhaps.
    pub(crate) fn any(&self) -> bool {
        !self.may.is_empty()
    }

    /// Whether the build without `cfg(test)` says Yes or Perhaps.
    pub(crate) fn has_a_build_without_test(&self) -> bool {
        self.may.contains(&false)
    }

    /// The builds whose levels count, where `some_crate` says whether a build of any crate says Yes or Perhaps.
    pub(crate) fn count(&self, some_crate: bool) -> &[bool] {
        if some_crate { &self.may } else { &self.otherwise }
    }
}

/// A feature by its package's name and its own.
type Feature = (String, String);

/// What a manifest says of one dependency, with what it takes from the workspace's.
struct Dependency<'a> {
    /// The name that the package gives it.
    key: &'a str,
    /// The name that it has itself.
    package: &'a str,
    features: Vec<&'a str>,
    optional: bool,
    /// It has a `path`, so its manifest may be in the tree.
    local: bool,
    /// Only the package's own tests, benchmarks and examples have it.
    dev: bool,
    /// It is in a `[target]` table.
    some_targets: bool,
    /// A build script or a proc macro has it, and cargo builds it apart for them, with the features that those ask for.
    apart: bool,
}

/// The dependencies of the manifest `doc`, for every target; `shared` is the `[workspace.dependencies]` it takes some from.
fn dependencies<'a>(doc: &'a Table, shared: Option<&'a Table>) -> Vec<Dependency<'a>> {
    let mut out = Vec::new();
    let host = is_proc_macro(doc);
    for (manifest::TableKind { dev, build, target }, key, own) in manifest::dependency_tables(doc) {
        let inherits = own.get("workspace").and_then(Value::as_bool) == Some(true);
        let both = [Some(own), shared.filter(|_| inherits).and_then(|s| s.get(key))];
        let text = |name: &str| both.iter().flatten().find_map(|d| d.get(name)?.as_str());
        let features = both.iter().flatten().filter_map(|d| d.get("features")?.as_array()).flatten().filter_map(Value::as_str);
        out.push(Dependency {
            key,
            package: text("package").unwrap_or(key),
            features: features.collect(),
            optional: own.get("optional").and_then(Value::as_bool) == Some(true),
            local: text("path").is_some(),
            dev,
            some_targets: target.is_some(),
            apart: host || build,
        });
    }
    out
}

/// A package of the tree, for the features that a run turns on.
struct Package<'a> {
    dir: &'a Path,
    name: &'a str,
    doc: &'a Table,
    /// Its `[features]`.
    features: Option<&'a Table>,
    dependencies: Vec<Dependency<'a>>,
}

impl Package<'_> {
    /// The package with only the dependencies that it has on every target and in its own builds, and that are packages of the tree:
    /// a registry's may have the name of one.
    fn everywhere(mut self) -> Self {
        self.dependencies.retain(|d| d.local && !d.some_targets && !d.apart);
        self
    }

    /// Whether `key/x` turns on a feature `key` too: of an optional dependency, one that `[features]` has, or else the one that
    /// cargo makes of its name when nothing there says `dep:key`.
    fn has_feature_of(&self, key: &str) -> bool {
        let named = format!("dep:{key}");
        let values = || self.features.into_iter().flat_map(Table::values).filter_map(Value::as_array).flatten();
        self.dependencies.iter().any(|d| d.optional && d.key == key)
            && (self.features.is_some_and(|f| f.contains_key(key)) || !values().any(|v| v.as_str() == Some(&named)))
    }

    /// Whether the dependency is there when the features `on` of this package are on.
    fn has(&self, dependency: &Dependency<'_>, on: &Features) -> bool {
        let key = dependency.key;
        // One that no `[features]` entry has the name of is a feature by itself.
        let by_name = || on.contains(key) && !self.features.is_some_and(|f| f.contains_key(key));
        !dependency.optional || on.contains(&format!("dep:{key}")) || by_name()
    }

    /// The `dep/feature`s in the `required-features` of its targets that are on or may be: cargo looks at the features that
    /// the dependency has in the run. What turns on those of a package that isn't in the tree, nobody sees here.
    fn required(&self, on: &BTreeMap<&str, Features>, known: &BTreeMap<&str, &Package<'_>>) -> Vec<String> {
        let none = Features::new();
        let own = on.get(self.name).unwrap_or(&none);
        let is_on = |needed: &str| {
            let Some((key, feature)) = needed.split_once('/') else { return false };
            self.dependencies.iter().filter(|d| d.key == key && self.has(d, own)).any(|d| {
                let seen = d.local && known.contains_key(d.package);
                !seen || on.get(d.package).is_some_and(|on| on.contains(feature))
            })
        };
        let tables = ["bin", "test", "bench", "example"].into_iter().filter_map(|kind| self.doc.get(kind)?.as_array()).flatten();
        let needed = tables.filter_map(|t| t.get("required-features")?.as_array()).flatten().filter_map(Value::as_str);
        needed.filter(|n| is_on(n)).map(String::from).collect()
    }
}

/// For each package directory, the features that `cargo clippy --workspace` turns on: those that its `default` leads to,
/// and those that another package of the run asks for, even one that only a test needs. Each `dep/feature` that a target's
/// `required-features` name and that is on, or may be, is among them, and so are the names in a `cfg` that something may set.
/// A package with none isn't in it. Where some build of a package may lack a feature that is on in another, a name says so, and so
/// do names for what else is needed to tell what a run here settles ([`cfg::holds_here`]).
///
/// The run has the workspace's members and what they depend on by a `path`. A package that is in neither, such as one in a
/// workspace of its own, turns on nothing in them; its own features are those of a run over every package of the tree.
///
/// With flags of cargo's ([`crate::units`]), those of that run.
pub(crate) fn enabled(files: &Whole<'_>) -> BTreeMap<PathBuf, Features> {
    if let Some(units) = &files.units {
        return units.features().clone();
    }
    let paths = files.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"));
    let docs: BTreeMap<&Path, Table> = paths.filter_map(|p| Some((p.parent()?, manifest::table(&files.text(p)?)))).collect();
    let in_run = in_run(&docs, &files.members);
    let mut out = turned_on(&docs, &|dir| in_run.contains(dir), &|dir| files.members.has(dir));
    unsure(&docs, &in_run, &files.members, &mut out);
    if docs.keys().any(|dir| !in_run.contains(*dir)) {
        let mut on = turned_on(&docs, &|_| true, &|_| true);
        for (dir, _) in docs.iter().filter(|(dir, doc)| doc.contains_key("package") && !in_run.contains(**dir)) {
            let mut features = on.remove(*dir).unwrap_or_default();
            features.insert(unsure_of("*"));
            out.insert(dir.to_path_buf(), features);
        }
    }
    let from_outside = asked_from_outside(files, &docs, &in_run);
    let mut configured = configured(files);
    // Cargo reads the profile in the root of the workspace, which has to be the root here for it to be known.
    let root = docs.get(files.root()).filter(|_| !files.members.any).filter(|doc| is_top(files, doc));
    let assertions = root.and_then(|doc| Assertions::of(doc.get("profile").and_then(Value::as_table), "dev", &mut configured));
    if assertions.is_none() {
        configured.retain(|name| !is_of_a_profile(name));
        for profiles in roots(files, &docs).filter_map(|(_, doc)| doc.get("profile")?.as_table()) {
            by_table(profiles, &mut configured);
        }
    }
    let mut names = BTreeSet::new();
    let named = docs
        .iter()
        .filter(|(dir, _)| in_run.contains(**dir))
        .filter_map(|(dir, doc)| Some((*dir, doc.get("package")?.get("name")?.as_str()?)));
    let twice: BTreeSet<&str> = named.filter(|(_, name)| !names.insert(*name)).map(|(_, name)| name).collect();
    for (dir, doc) in docs.iter().filter(|(_, doc)| doc.contains_key("package")) {
        let mut names = configured.clone();
        for script in scripts(doc).iter().map(|path| normalize(&dir.join(path), files)).filter(|path| files.has(path)) {
            names.insert(ANY_NAME.to_string());
            // Another tool's name is off all the same, unless the script has it.
            let text = files.text(&script).unwrap_or_default();
            names.extend(cfg::of_tools_in(&text).map(of_cfg));
            names.extend(text.contains(OLD_CLIPPY).then(|| asked_for(OLD_CLIPPY)));
        }
        // An optional dependency is a feature too.
        if doc.get("features").is_some_and(|f| f.get(OLD_CLIPPY).is_some())
            || manifest::dependency_tables(doc).any(|(_, key, _)| key == OLD_CLIPPY)
        {
            names.insert(cfg::declared(OLD_CLIPPY));
        }
        if is_proc_macro(doc) {
            names.insert(of_cfg("proc_macro"));
        }
        if from_outside.contains(dir) {
            names.insert(asked_for("*"));
        }
        let own = |key: &str| doc.get("package").and_then(|p| p.get(key)).and_then(Value::as_str);
        // A package may be built for this machine alone or for the target too, and one that isn't in the run has a profile of its own.
        let differs = |a: &Assertions| a.host_differs || own("name").is_none_or(|name| a.differ_in(name, files.members.has(dir)));
        if !in_run.contains(*dir) || assertions.as_ref().is_some_and(differs) {
            names.insert(of_cfg("debug_assertions"));
        }
        // Which of the two another package asks isn't followed.
        if own("name").is_some_and(|name| twice.contains(name)) {
            names.insert(unsure_of("*"));
        }
        // On a nightly compiler, a package may name its target.
        names.extend(["default-target", "forced-target"].into_iter().filter_map(own).map(built_for));
        if !names.is_empty() {
            out.entry(dir.to_path_buf()).or_default().extend(names);
        }
    }
    out
}

/// Adds to the features `on` of the packages in a run the names that say which of them some build of the package may lack.
fn unsure(docs: &BTreeMap<&Path, Table>, in_run: &BTreeSet<PathBuf>, members: &Members, on: &mut BTreeMap<PathBuf, Features>) {
    if on.is_empty() {
        return;
    }
    let packages = packages(docs, &|dir| in_run.contains(dir));
    // What a build script or a proc macro needs is built for them too, with what it needs itself.
    let by_name: BTreeMap<&str, &Package<'_>> = packages.iter().map(|p| (p.name, p)).collect();
    let apart = packages.iter().flat_map(|p| &p.dependencies).filter(|d| d.apart);
    let mut todo: Vec<&str> = apart.map(|d| d.package).collect();
    let mut built_apart = BTreeSet::new();
    while let Some(name) = todo.pop() {
        let Some(package) = by_name.get(name).filter(|_| built_apart.insert(name)) else { continue };
        todo.extend(package.dependencies.iter().map(|d| d.package));
    }
    let dirs: Vec<(&Path, &str)> = packages.iter().map(|p| (p.dir, p.name)).collect();
    let everywhere: Vec<Package<'_>> = packages.into_iter().filter(|p| members.has(p.dir)).map(Package::everywhere).collect();
    let sure = if members.any {
        // Without a workspace over them, each is run by itself.
        everywhere.iter().flat_map(|p| turned_on_in(std::slice::from_ref(p), &|_| true)).collect()
    } else {
        turned_on_in(&everywhere, &|dir| members.has(dir))
    };
    for (dir, name) in dirs {
        let Some(features) = on.get_mut(dir) else { continue };
        let sure = sure.get(dir).filter(|_| !built_apart.contains(name));
        let may_lack = |name: &&String| !name.contains('/') && sure.is_none_or(|sure| !sure.contains(*name));
        let names: Vec<String> = features.iter().filter(may_lack).map(|name| unsure_of(name)).collect();
        features.extend(names);
    }
}

/// Whether the library of the package with this manifest is a proc macro: rustc sets `proc_macro` for it.
pub(crate) fn is_proc_macro(doc: &Table) -> bool {
    let lib = |keys: [&str; 2]| keys.into_iter().find_map(|key| doc.get("lib")?.get(key));
    let types = lib(["crate-type", "crate_type"]).and_then(Value::as_array).into_iter().flatten();
    lib(["proc-macro", "proc_macro"]).and_then(Value::as_bool) == Some(true) || types.into_iter().any(|t| t.as_str() == Some("proc-macro"))
}

/// The texts of cargo's configuration where [`configured`] reads it; `None` for one that can't be read.
fn configurations(files: &Whole<'_>) -> Vec<Option<String>> {
    let here = CARGO.iter().map(|name| files.root().join(name)).filter(|path| files.has(path));
    here.map(|path| files.text(&path)).chain(files.cargo_configs_outside()).collect()
}

/// Whether cargo's configuration names a target to build for, this machine's own too: `RUSTFLAGS` isn't for build scripts and
/// proc macros then. One that an `include` of the configuration names isn't seen.
pub(crate) fn names_a_target(files: &Whole<'_>) -> bool {
    configurations(files).into_iter().flatten().filter_map(|text| text.parse::<Table>().ok()).any(|doc| !build_targets(&doc).is_empty())
}

/// The targets that `CARGO_BUILD_TARGET`, which is `by_environment`, and cargo's configuration name: one target where the nearest of them
/// that has any says it, or the lists of all, which cargo joins, with the variable's too. The files are those in the root, above it and then in
/// cargo's own directory. `None` when an `include`, or a file that can't be read, may name another.
pub(crate) fn configured_targets(files: &Whole<'_>, by_environment: Option<&str>) -> Option<Vec<String>> {
    let mut out: Vec<String> = by_environment.map(String::from).into_iter().collect();
    for text in configurations(files) {
        let doc: Table = text?.parse().ok()?;
        let named = build_targets(&doc).iter().map(|t| t.as_str().unwrap_or("?").to_string());
        // What a file says itself goes before what it includes.
        if doc.get("build").and_then(|build| build.get("target")).is_some_and(|target| !target.is_array()) {
            return Some(if out.is_empty() { named.collect() } else { out });
        }
        out.extend(named);
        if doc.contains_key("include") {
            return None;
        }
    }
    let of_home = cfg::targets_named(&files.environment);
    // As `by_configuration` has one that it can't tell.
    if of_home.iter().any(|name| name == "?") {
        return None;
    }
    // Whether one alone was in a list isn't kept. It is taken for a target that the variable replaces.
    if by_environment.is_none() || of_home.len() > 1 {
        out.extend(of_home);
    }
    Some(out)
}

/// What cargo's configuration sets for every package: the files that cargo reads when it runs in the root, and the environment
/// ([`Whole::environment`]).
pub(crate) fn configured(files: &Whole<'_>) -> Features {
    let mut out = files.environment.clone();
    for text in configurations(files) {
        by_configuration(text.as_deref(), &mut out);
    }
    out
}

/// Whether the root, whose manifest is `doc`, is that of its workspace: cargo looks above it for one, and where it says.
fn is_top(files: &Whole<'_>, doc: &Table) -> bool {
    doc.contains_key("workspace") || !(doc.get("package").is_some_and(|p| p.get("workspace").is_some()) || files.in_a_workspace_above())
}

/// The manifests whose `[patch]` and `[profile]` cargo reads: the root's, or any where that has none.
fn roots<'a>(files: &Whole<'_>, docs: &'a BTreeMap<&Path, Table>) -> impl Iterator<Item = (&'a Path, &'a Table)> {
    let (any, root) = (files.members.any, files.root().to_path_buf());
    docs.iter().map(|(&dir, doc)| (dir, doc)).filter(move |(dir, _)| any || *dir == root)
}

/// The directories that a `[patch]` puts in the place of a registry's packages.
fn patches(files: &Whole<'_>, docs: &BTreeMap<&Path, Table>) -> Vec<PathBuf> {
    let patches = roots(files, docs).flat_map(|(dir, doc)| {
        // `[patch.crates-io]` has a table for each registry, and `[replace]` is one.
        let of_registries = doc.get("patch").and_then(Value::as_table).into_iter().flat_map(Table::values);
        let all = of_registries.chain(doc.get("replace")).filter_map(Value::as_table).flat_map(Table::values);
        all.filter_map(|with| with.get("path")?.as_str()).map(|path| named_in(dir, path))
    });
    patches.collect()
}

/// The packages of `docs` that a registry's may ask for a feature: those that a `[patch]` names, and those that they depend on.
pub(crate) fn asked_by_patches(files: &Whole<'_>, docs: &BTreeMap<&Path, Table>) -> BTreeSet<PathBuf> {
    let (empty, mut todo, mut out) = (Table::new(), patches(files, docs), BTreeSet::new());
    while let Some(dir) = todo.pop() {
        let Some(doc) = docs.get(dir.as_path()).filter(|_| !out.contains(&dir)) else { continue };
        let (root, of_root) = workspace(docs, &dir).unwrap_or((&dir, &empty));
        let paths = manifest::path_dependencies(doc, of_root).into_iter();
        todo.extend(paths.map(|(path, from_root)| named_in(if from_root { root } else { &dir }, path)));
        out.insert(dir);
    }
    out
}

/// The packages of `docs` in which a feature may be on that no manifest here asks for, as something that isn't read may: another
/// workspace that has this one's root for a member or that it says it is in, a member outside of the tree, a package outside of the
/// tree that a `path` leads to and that may lead back, and,
/// of a package that a `[patch]` puts in the place of a registry's and of those that it depends on, any crate of the registry.
fn asked_from_outside<'a>(files: &Whole<'_>, docs: &'a BTreeMap<&Path, Table>, in_run: &BTreeSet<PathBuf>) -> BTreeSet<&'a Path> {
    let root = docs.get(files.root());
    // Cargo looks above a directory without a manifest too.
    let a_member = root.is_none_or(|doc| !doc.contains_key("workspace")) && files.in_a_workspace_above();
    let outside = |path: &Path| !inside(files.root(), path);
    // Or one has members outside of the tree, or says that it is in another workspace: whose members those are isn't followed,
    // wherever that is.
    let members_outside = roots(files, docs).any(|(dir, doc)| {
        doc.get("package").is_some_and(|p| p.get("workspace").is_some()) || listed(doc, "members", dir).iter().any(|m| outside(m))
    });
    let empty = Table::new();
    let by_path = |dir: &Path| -> Vec<PathBuf> {
        let Some(doc) = docs.get(dir) else { return Vec::new() };
        let (root, of_root) = workspace(docs, dir).unwrap_or((dir, &empty));
        let paths = manifest::path_dependencies(doc, of_root).into_iter();
        paths.map(|(path, from_root)| named_in(if from_root { root } else { dir }, path)).collect()
    };
    let mut todo = patches(files, docs);
    let mut leads = todo.iter().cloned().chain(in_run.iter().flat_map(|dir| by_path(dir)));
    if a_member || members_outside || leads.any(|dir| !docs.contains_key(dir.as_path())) {
        return docs.keys().copied().collect();
    }
    let mut out = BTreeSet::new();
    while let Some(dir) = todo.pop() {
        if let Some((&dir, _)) = docs.get_key_value(dir.as_path())
            && out.insert(dir)
        {
            todo.extend(by_path(dir));
        }
    }
    // A target that needs a feature of such a package may be built.
    let needs_one = |dir: &Path, doc: &Table| {
        let tables = ["bin", "test", "bench", "example"].into_iter().filter_map(|kind| doc.get(kind)?.as_array()).flatten();
        let mut needed = tables.filter_map(|t| t.get("required-features")?.as_array()).flatten().filter_map(Value::as_str);
        needed.any(|f| f.contains('/')) && by_path(dir).iter().any(|to| out.contains(to.as_path()))
    };
    let more: Vec<&Path> = docs.iter().filter(|(dir, doc)| needs_one(dir, doc)).map(|(&dir, _)| dir).collect();
    out.extend(more);
    out
}

/// The directories of the members among `docs`, and of the packages that they depend on by a `path`: one that the workspace
/// excludes is no member.
fn in_run(docs: &BTreeMap<&Path, Table>, members: &Members) -> BTreeSet<PathBuf> {
    let empty = Table::new();
    let mut todo: Vec<PathBuf> = docs.keys().filter(|dir| members.has(dir)).map(|dir| dir.to_path_buf()).collect();
    let mut out = BTreeSet::new();
    while let Some(dir) = todo.pop() {
        let Some(doc) = docs.get(dir.as_path()) else { continue };
        if !out.insert(dir.clone()) {
            continue;
        }
        let (root, of_root) = workspace(docs, &dir).unwrap_or((&dir, &empty));
        let paths = manifest::path_dependencies(doc, of_root).into_iter();
        todo.extend(paths.map(|(path, from_root)| named_in(if from_root { root } else { &dir }, path)));
    }
    out
}

/// The nearest manifest from `dir` up that has a `[workspace]`, and its directory.
pub(crate) fn workspace<'a>(docs: &'a BTreeMap<&Path, Table>, dir: &'a Path) -> Option<(&'a Path, &'a Table)> {
    dir.ancestors().find_map(|d| docs.get(d).filter(|doc| doc.contains_key("workspace")).map(|doc| (d, doc)))
}

/// The features that are on in a run over the packages of `docs` that `counts` names, which builds the tests of those that
/// `tested` names.
fn turned_on(docs: &BTreeMap<&Path, Table>, counts: &dyn Fn(&Path) -> bool, tested: &dyn Fn(&Path) -> bool) -> BTreeMap<PathBuf, Features> {
    turned_on_in(&packages(docs, counts), tested)
}

/// The packages of `docs` that `counts` names.
fn packages<'a>(docs: &'a BTreeMap<&'a Path, Table>, counts: &dyn Fn(&Path) -> bool) -> Vec<Package<'a>> {
    let packages = docs.iter().filter(|(dir, _)| counts(dir)).filter_map(|(&dir, doc)| {
        let shared = workspace(docs, dir).and_then(|(_, root)| root.get("workspace")?.get("dependencies")?.as_table());
        let name = doc.get("package")?.get("name")?.as_str()?;
        let features = doc.get("features").and_then(Value::as_table);
        Some(Package { dir, name, doc, features, dependencies: dependencies(doc, shared) })
    });
    packages.collect()
}

/// [`turned_on`], in a run over `packages`.
fn turned_on_in(packages: &[Package<'_>], tested: &dyn Fn(&Path) -> bool) -> BTreeMap<PathBuf, Features> {
    let known: BTreeMap<&str, &Package<'_>> = packages.iter().map(|p| (p.name, p)).collect();
    let mut on: BTreeMap<&str, Features> = BTreeMap::new();
    let mut todo: Vec<Feature> = Vec::new();
    // What is asked of an optional dependency, by the package and its name there, until something says that it is there.
    let mut waiting: BTreeMap<&str, BTreeMap<&str, Vec<Feature>>> = BTreeMap::new();
    for package in packages {
        if package.features.is_some_and(|f| f.contains_key("default")) {
            todo.push((package.name.to_string(), "default".to_string()));
        }
        // Cargo leaves out what only the tests of a package that is no member need.
        let used = package.dependencies.iter().filter(|d| !d.dev || tested(package.dir));
        for dependency in used {
            let asked = dependency.features.iter().map(|f| (dependency.package.to_string(), (*f).to_string()));
            if dependency.optional { waiting.entry(package.name).or_default().entry(dependency.key).or_default() } else { &mut todo }
                .extend(asked);
        }
    }
    while let Some((name, feature)) = todo.pop() {
        // What is on in a package that isn't among them, nobody asks.
        let Some(package) = known.get(name.as_str()) else { continue };
        if !on.entry(package.name).or_default().insert(feature.clone()) {
            continue;
        }
        // It may say that dependencies are there.
        let said = feature.strip_prefix("dep:").unwrap_or(&feature);
        let own = &on[package.name];
        if package.dependencies.iter().any(|d| d.optional && d.key == said && package.has(d, own)) {
            todo.extend(waiting.get_mut(package.name).and_then(|w| w.remove(said)).into_iter().flatten());
        }
        let leads_to = package.features.and_then(|f| f.get(&feature)).and_then(Value::as_array);
        for value in leads_to.into_iter().flatten().filter_map(Value::as_str) {
            let Some((dependency, of_it)) = value.split_once('/') else {
                // `dep:x` too, which says that the dependency is there.
                todo.push((name.clone(), value.to_string()));
                continue;
            };
            let key = dependency.trim_end_matches('?');
            for dependency in package.dependencies.iter().filter(|d| d.key == key) {
                let asked = (dependency.package.to_string(), of_it.to_string());
                if package.has(dependency, own) {
                    todo.push(asked);
                } else {
                    waiting.entry(package.name).or_default().entry(dependency.key).or_default().push(asked);
                }
            }
            if key == dependency {
                todo.push((name.clone(), format!("dep:{key}")));
                if package.has_feature_of(key) {
                    todo.push((name.clone(), key.to_string()));
                }
            }
        }
    }
    let of = |package: &Package<'_>| {
        let own = on.get(package.name).into_iter().flatten().filter(|f| !f.starts_with("dep:")).cloned();
        own.chain(package.required(&on, &known)).collect::<Features>()
    };
    packages.iter().map(|p| (p.dir.to_path_buf(), of(p))).filter(|(_, features)| !features.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Memory;
    use crate::cfg::DEBUG_ASSERTIONS;

    /// What a crate's builds say under `cfg` with the features `on`: the one without `cfg(test)`, then the one with it.
    fn may(cfg: &str, on: &[&str]) -> (bool, bool) {
        let on = on.iter().map(ToString::to_string).collect();
        (may_have(cfg, false, &on), may_have(cfg, true, &on))
    }

    #[test]
    fn a_target_or_a_feature_is_perhaps_and_only_no_is_left_out() {
        for perhaps in ["unix", "windows", "feature=\"a\"", "not(feature=\"a\")", "debug_assertions", "all(unix,not(miri))"] {
            assert_eq!(may(perhaps, &[]), (true, true), "{perhaps}");
        }
        for (no, want) in [
            ("test", (false, true)),
            ("not(test)", (true, false)),
            ("all(test,unix)", (false, true)),
            ("all(not(test),feature=\"a\")", (true, false)),
            ("miri", (false, false)),
            (NEVER, (false, false)),
        ] {
            assert_eq!(may(no, &[]), want, "{no}");
        }
    }

    #[test]
    fn code_for_tests_or_a_feature_is_in_the_other_build_when_the_feature_is_on() {
        let either = "any(test,feature=\"a\")";
        assert_eq!((may(either, &[]), may(either, &["a"])), ((false, true), (true, true)));
        let off = "any(test,not(feature=\"a\"))";
        assert_eq!((may(off, &[]), may(off, &["a"])), ((true, true), (false, true)));
        let plain = "any(not(test),feature=\"a\")";
        assert_eq!((may(plain, &[]), may(plain, &["a"])), ((true, false), (true, true)));
        // What only a target decides isn't known, nor a name that may be set; one that nothing sets is off, and so is a fuzzer's.
        assert_eq!(may("any(test,windows)", &[]), (true, true));
        for name in ["has_x", "proc_macro", "tokio_unstable"] {
            let cfg = format!("any(test,{name})");
            assert_eq!((may(&cfg, &[]), may(&cfg, &[ANY_NAME]), may(&cfg, &[&of_cfg(name)])), ((false, true), (true, true), (true, true)));
        }
        assert_eq!(may("any(test,fuzzing)", &[ANY_NAME]), (false, true));
        assert_eq!(may("any(test,fuzzing)", &[ANY_NAME, "cfg:fuzzing"]), (true, true));
        assert_eq!((may("docsrs", &[ANY_NAME]), may("docsrs", &[ANY_NAME, "cfg:docsrs"])), ((false, false), (true, true)));
    }

    /// Each cell of the table above.
    #[test]
    fn the_table() {
        let of = |cfg: &'static str| Having::of(Builds::Plain, false, [cfg].into_iter(), &Features::new());
        let (yes, perhaps, no) = ("not(miri)", "unix", "test");
        for (a, b, want) in [
            (yes, yes, (true, true)),
            (yes, perhaps, (true, true)),
            (yes, no, (true, false)),
            (perhaps, yes, (true, true)),
            (perhaps, perhaps, (true, true)),
            (perhaps, no, (true, false)),
            (no, yes, (false, true)),
            (no, perhaps, (false, true)),
            (no, no, (true, true)),
        ] {
            let (of_a, of_b) = (of(a), of(b));
            let some = of_a.any() || of_b.any();
            assert_eq!((!of_a.count(some).is_empty(), !of_b.count(some).is_empty()), want, "{a} {b}");
        }
    }

    /// [`enabled`] of these files, by the directory's name.
    fn of_files(files: &[(&str, &str)]) -> BTreeMap<String, Features> {
        let memory = Memory::new(files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
        let on = enabled(&Whole::new(&memory));
        on.into_iter().map(|(dir, features)| (dir.to_string_lossy().into_owned(), features)).collect()
    }

    /// Whether `name` says what is known of `debug_assertions`, or which names aren't known where the profile's aren't.
    fn of_assertions(name: &str) -> bool {
        name == DEBUG_ASSERTIONS || ["debug_assertions", "overflow_checks", "panic", "target_feature"].iter().any(|n| name == of_cfg(n))
    }

    /// Those of [`of_files`] that are on, without what isn't known of them and what the profile has.
    fn on_in(files: &[(&str, &str)]) -> BTreeMap<String, Features> {
        let mut on = of_files(files);
        for names in on.values_mut() {
            names.retain(|name| !name.starts_with("cfg:feature=") && !of_assertions(name));
        }
        on.retain(|_, names| !names.is_empty());
        on
    }

    #[test]
    fn features_are_on_by_default_or_where_a_manifest_asks_for_them() {
        let a = "[package]\nname = \"a\"\n[features]\ndefault = [\"x\"]\nx = [\"y\", \"dep:z\", \"b/far\", \"c?/weak\"]\ny = []\noff = []\n\
                 testing = []\n[dev-dependencies]\na = { path = \".\", features = [\"testing\"] }\n\
                 [dependencies]\nb.path = \"../b\"\nc.path = \"../c\"\n";
        let b = "[package]\nname = \"b\"\n[features]\nfar = [\"a/q\"]\nnear = []\nnone = []\n[dependencies]\na.path = \"../a\"\n";
        let c = "[package]\nname = \"c\"\n[target.'cfg(unix)'.dependencies]\nbee = { package = \"b\", path = \"../b\", features = [\"near\"] }\n";
        let files = [("a/Cargo.toml", a), ("b/Cargo.toml", b), ("c/Cargo.toml", c)];
        let on = on_in(&files);
        let of = |dir: &str| on.get(dir).map(|f| f.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(of("a"), Some(vec!["default", "q", "testing", "x", "y"]));
        assert_eq!(of("b"), Some(vec!["far", "near"]));
        // It has no `[features]`, and still what is asked of it.
        assert_eq!(of("c"), Some(vec!["weak"]));
    }

    /// The features of `a`, whose manifest is `a` after its name, beside the files `others`.
    fn of_a(a: &str, others: &[(&str, &str)]) -> Vec<String> {
        let a = format!("[package]\nname = \"a\"\n{a}");
        let mut files = vec![("a/Cargo.toml", a.as_str())];
        files.extend(others);
        on_in(&files).remove("a").unwrap_or_default().into_iter().collect()
    }

    /// Each is what cargo 1.100.1 turns on (2026-12-23), by clippy's findings in code under the feature.
    #[test]
    fn a_feature_is_on_however_another_package_asks_for_it() {
        const OFF: &str = "[features]\noff = []\n";
        let b = |rest: &str| format!("[package]\nname = \"b\"\n{rest}");
        // Under another name in `[features]`, and on one target.
        let renamed = "[dependencies]\naa = { package = \"a\", path = \"../a\" }\n[features]\ndefault = [\"x\"]\nx = [\"aa/off\"]\n";
        let on_a_target = "[target.aarch64-apple-darwin.dependencies]\na = { path = \"../a\", features = [\"off\"] }\n";
        for asks in [renamed, on_a_target] {
            assert_eq!(of_a(OFF, &[("b/Cargo.toml", &b(asks))]), ["off"], "{asks}");
        }
        // With a name that the workspace gives it, whose features count only where a package takes it.
        let root = "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.dependencies]\naa = { package = \"a\", path = \"a\", features = [\"off\"] }\n";
        for (asks, want) in [("[dependencies]\naa.workspace = true\n", &["off"][..]), ("", &[])] {
            assert_eq!(of_a(OFF, &[("Cargo.toml", root), ("b/Cargo.toml", &b(asks))]), want, "{asks}");
        }
        // The feature of an optional dependency's name, in a package with no `[features]`.
        let asks = b("[dependencies]\na = { path = \"../a\", features = [\"c\"] }\n");
        let optional = "[dependencies]\nc = { version = \"1\", optional = true }\n";
        assert_eq!(of_a(optional, &[("b/Cargo.toml", &asks)]), ["c"]);
    }

    #[test]
    fn a_package_outside_of_the_workspace_turns_nothing_on_in_it() {
        let root = "[package]\nname = \"r\"\n[features]\nstd = []\n[workspace]\nmembers = [\"b\"]\nexclude = [\"x\"]\n";
        let asks = |more: &str| format!("[package]\nname = \"x\"\n[{more}dependencies]\nr = {{ path = \"..\", features = [\"std\"] }}\n");
        let b = |rest: &str| format!("[package]\nname = \"b\"\n{rest}");
        let uses = b("[dependencies]\nx = { path = \"../x\" }\n");
        for (x, b, on) in [
            (asks(""), b(""), false),
            // One that a member depends on does, but not with what its own tests need.
            (asks(""), uses.clone(), true),
            (asks("dev-"), uses, false),
        ] {
            let all = on_in(&[("Cargo.toml", root), ("b/Cargo.toml", &b), ("x/Cargo.toml", &x)]);
            assert_eq!(all.get("").is_some_and(|f| f.contains("std")), on, "{x}{b}");
        }
        // A package in a workspace of its own still has its own features.
        let y = "[package]\nname = \"y\"\n[features]\ndefault = [\"q\"]\nq = []\ntesting = []\n[workspace]\n\
                 [dev-dependencies]\ny = { path = \".\", features = [\"testing\"] }\n";
        let all = on_in(&[("Cargo.toml", root), ("b/Cargo.toml", &b("")), ("y/Cargo.toml", y)]);
        assert!(all["y"].contains("q") && all["y"].contains("testing"), "{all:?}");
    }

    /// Nobody sees which features a package from a registry has on: a target that needs one is taken for built. The cases
    /// with a package of the tree are in `tests/cli.rs`.
    #[test]
    fn a_required_feature_of_a_package_from_a_registry_may_be_on() {
        let test = "[[test]]\nname = \"t\"\nrequired-features = [\"tokio/net\"]\n";
        let of = |more: &str| of_a(&format!("{more}{test}"), &[]);
        assert_eq!(of("[dependencies]\ntokio = \"1\"\n"), ["tokio/net"]);
        assert_eq!(of("[target.'cfg(unix)'.dev-dependencies]\ntokio = \"1\"\n"), ["tokio/net"]);
        // Without the dependency it isn't.
        assert_eq!(of("[dependencies]\ntokio = { version = \"1\", optional = true }\n"), [""; 0]);
        assert_eq!(of("[dependencies]\nother = { package = \"tokio\", version = \"1\" }\n"), [""; 0]);
    }

    /// Each is what cargo 1.100.1 turns on (2026-12-23), by clippy's findings in code under `feature = "b"`.
    #[test]
    fn a_feature_of_a_dependency_turns_on_one_of_the_dependency_s_name_only_when_there_is_one() {
        for (optional, rest, on) in [
            (true, "", true),
            (true, "b = [\"dep:b\"]\n", true),
            (true, "b = []\nt = [\"dep:b\"]\n", true),
            (true, "t = [\"dep:b\"]\n", false),
            (false, "", false),
            (false, "b = []\n", false),
        ] {
            let a = format!(
                "[dependencies]\nb = {{ path = \"../b\", optional = {optional} }}\n[features]\ndefault = [\"s\"]\ns = [\"b/q\"]\n{rest}"
            );
            let all = on_in(&[
                ("a/Cargo.toml", &format!("[package]\nname = \"a\"\n{a}")),
                ("b/Cargo.toml", "[package]\nname = \"b\"\n[features]\nq = []\n"),
            ]);
            assert_eq!(all["a"].contains("b"), on, "{a}");
            assert!(all["b"].contains("q"), "{a}");
        }
    }

    /// Cargo turns nothing on in a dependency that isn't there, whichever way it is asked for.
    #[test]
    fn what_is_asked_of_an_optional_dependency_waits_until_it_is_there() {
        const OFF: &str = "[features]\noff = []\n";
        let root = "[workspace]\nmembers = [\"a\", \"b\"]\n[workspace.dependencies]\na = { path = \"a\", features = [\"off\"] }\n";
        let own = "aa = { package = \"a\", path = \"../a\", features = [\"off\"], optional = true }";
        let weak = "aa = { package = \"a\", path = \"../a\", optional = true }";
        let plain = "a = { path = \"../a\", optional = true }";
        let shared = "a = { workspace = true, optional = true }";
        for (dependency, features, on) in [
            (own, "default = []", false),
            (own, "default = [\"dep:aa\"]", true),
            (own, "default = [\"aa\"]", true),
            // A feature of that name that doesn't turn it on, and then one that does.
            (own, "default = [\"aa\"]\naa = []\nz = [\"dep:aa\"]", false),
            (own, "default = [\"aa\"]\naa = [\"z\"]\nz = [\"dep:aa\"]", true),
            (weak, "default = [\"aa?/off\"]", false),
            (weak, "default = [\"aa?/off\", \"dep:aa\"]", true),
            (weak, "default = [\"dep:aa\", \"aa?/off\"]", true),
            (weak, "default = [\"aa/off\"]", true),
            (plain, "default = [\"a?/off\"]", false),
            (shared, "default = []", false),
            (shared, "default = [\"a\"]", true),
        ] {
            let b = format!("[package]\nname = \"b\"\n[dependencies]\n{dependency}\n[features]\n{features}\n");
            let found = of_a(OFF, &[("Cargo.toml", root), ("b/Cargo.toml", &b)]);
            assert_eq!(found, if on { &["off"][..] } else { &[] }, "{b}");
        }
        // One that doesn't say `workspace = true` takes nothing from there.
        let b = "[package]\nname = \"b\"\n[dependencies]\na = { path = \"../a\" }\n";
        assert_eq!(of_a(OFF, &[("Cargo.toml", root), ("b/Cargo.toml", b)]), [""; 0]);
    }

    /// Cargo builds a package apart for the build scripts and the proc macros that need it, with the features that they ask for.
    #[test]
    fn a_feature_that_some_build_may_lack_is_marked() {
        const X: &str = "[features]\nx = []\n";
        let ask = "a = { path = \"../a\", features = [\"x\"] }\n";
        let default = "[features]\ndefault = [\"x\"]\nx = []\n";
        let asks_default = "a = { path = \"../a\" }\n";
        for (a, b, marked) in [
            (X, format!("[dependencies]\n{ask}"), &[][..]),
            (X, format!("[dev-dependencies]\n{ask}"), &[]),
            (X, format!("[build-dependencies]\n{ask}"), &["cfg:feature=x"]),
            (X, format!("[target.'cfg(windows)'.dependencies]\n{ask}"), &["cfg:feature=x"]),
            (X, format!("[lib]\nproc-macro = true\n[dependencies]\n{ask}"), &["cfg:feature=x"]),
            (default, format!("[dependencies]\n{asks_default}"), &[]),
            (default, format!("[build-dependencies]\n{asks_default}"), &["cfg:feature=default", "cfg:feature=x"]),
        ] {
            let b = format!("[package]\nname = \"b\"\n{b}");
            let all = of_files(&[
                ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
                ("a/Cargo.toml", &format!("[package]\nname = \"a\"\n{a}")),
                ("b/Cargo.toml", &b),
            ]);
            let got: Vec<&String> = all["a"].iter().filter(|name| name.starts_with("cfg:") && !of_assertions(name)).collect();
            assert_eq!(got, marked, "{a}{b}");
            assert!(all["a"].contains("x"), "{a}{b}");
        }
        // Of a package that no run over the workspace builds, nothing is known.
        let excluded = of_files(&[("Cargo.toml", "[workspace]\nexclude = [\"a\"]\n"), ("a/Cargo.toml", "[package]\nname = \"a\"\n")]);
        let unknown = Features::from([unsure_of("*"), DEBUG_ASSERTIONS.to_string(), of_cfg("debug_assertions")]);
        assert_eq!(excluded.get("a"), Some(&unknown));
    }

    /// `package."*"` is for what a member depends on and that is no member, and `build-override` for what may be built for this machine.
    #[test]
    fn a_profile_for_some_packages_leaves_debug_assertions_unknown_in_them() {
        let known = |profile: &str| {
            let root = format!("[workspace]\nmembers = [\"a\"]\nexclude = [\"x\"]\n[profile.dev.{profile}]\ndebug-assertions = false\n");
            let a = "[package]\nname = \"a\"\n[dependencies]\nx = { path = \"../x\" }\n";
            let all = of_files(&[("Cargo.toml", &root), ("a/Cargo.toml", a), ("x/Cargo.toml", "[package]\nname = \"x\"\n")]);
            ["a", "x"].map(|dir| cfg::holds_here("debug_assertions", false, &all[dir], None))
        };
        assert_eq!(known("package.\"*\""), [Some(true), None]);
        assert_eq!(known("package.a"), [None, Some(true)]);
        assert_eq!(known("package.\"path+file:///x#0.0.0\""), [Some(true), None]);
        assert_eq!(known("build-override"), [None, None]);
        assert_eq!(known("package.other"), [Some(true); 2]);
    }

    #[test]
    fn a_name_may_be_set_only_where_something_sets_it() {
        for (more, path, text, want) in [
            ("", "a/x.rs", "", &[][..]),
            ("", "a/build.rs", "", &[ANY_NAME]),
            ("build = false\n", "a/build.rs", "", &[]),
            ("build = \"b/s.rs\"\n", "a/b/s.rs", "", &[ANY_NAME]),
            // Another tool's name counts when the script has it, but for telling cargo that there is one.
            ("", "a/build.rs", "fn main() { println!(\"cargo::rustc-cfg=docsrs\"); }\n", &[ANY_NAME, "cfg:docsrs"]),
            ("", "a/build.rs", "fn main() { println!(\"cargo::rustc-check-cfg=cfg(docsrs, loom)\"); }\n", &[ANY_NAME]),
            ("", "a/build.rs", "fn main() { set(\"docsrs_x\"); }\n", &[ANY_NAME]),
            // The feature that clippy once set: where the package has it, or its script may.
            ("[features]\ncargo-clippy = []\n", "a/x.rs", "", &["cfg:declared=cargo-clippy"]),
            ("[dependencies]\ncargo-clippy = { version = \"1\", optional = true }\n", "a/x.rs", "", &["cfg:declared=cargo-clippy"]),
            ("", "a/build.rs", "fn main() { set(\"cargo-clippy\"); }\n", &[ANY_NAME, "cfg:asked=cargo-clippy"]),
            ("[lib]\nproc-macro = true\n", "a/x.rs", "", &["cfg:proc_macro"]),
            ("[lib]\ncrate-type = [\"proc-macro\"]\n", "a/x.rs", "", &["cfg:proc_macro"]),
            ("[lib]\ncrate-type = [\"cdylib\"]\n", "a/x.rs", "", &[]),
            // Cargo runs in the root.
            ("", "a/.cargo/config.toml", "[build]\nrustflags = \"--cfg x\"\n", &[]),
            ("", ".cargo/config.toml", "[alias]\nc = \"check --cfg x\"\n", &[]),
            ("", ".cargo/config.toml", "[build]\nrustflags = \"-Dwarnings --cfg x --cfg=y\"\n", &["cfg:x", "cfg:y"]),
            ("", ".cargo/config", "[target.'cfg(unix)']\nrustflags = [\"--cfg\", \"x=\\\"1\\\"\"]\n", &["cfg:x"]),
            ("", ".cargo/config.toml", "[target.t.z]\nrustc-cfg = [\"x\"]\n", &["cfg:x"]),
            ("", ".cargo/config.toml", "[build]\nrustflags = [\"@flags\"]\n", &[ANY_NAME]),
            ("", ".cargo/config.toml", "include = [\"b.toml\"]\n", &[ANY_NAME, "cfg:asked=*", "cfg:target=?"]),
            ("", ".cargo/config.toml", "[build", &[ANY_NAME, "cfg:asked=*", "cfg:target=?"]),
            // The targets that it builds for, but for this machine's.
            ("", ".cargo/config.toml", "[build]\ntarget = \"a-b\"\n", &["cfg:target=a-b"]),
            ("", ".cargo/config.toml", "[build]\ntarget = [\"a-b\", \"host-tuple\"]\n", &["cfg:target=a-b"]),
        ] {
            assert_eq!(of_a(more, &[(path, text)]), want, "{more}{path} {text}");
        }
    }
}
