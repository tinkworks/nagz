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
//! `cfg` that is off. For two crates that load one file, the levels that count are:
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
//! Two things that look like Perhaps are known, from the workspace's manifests ([`enabled`]):
//!
//! - `any(test, feature = "x")` in the build without `cfg(test)` is No when nothing turns `x` on. The crate's test build
//!   has the code, so a level for the other would only add what clippy doesn't say. With `cfg(any(test, windows))` it is
//!   Perhaps, and so it is with a name that a build script or `RUSTFLAGS` may set, such as `has_x`.
//! - A target whose `required-features` aren't all on isn't built: every build of it says No. One that needs a feature of a
//!   dependency from outside of the tree, `tokio/net`, is taken for built when the package has that dependency.

use crate::cfg;
use crate::files::{Files, lexical};
use crate::manifest;
use crate::needed::{Members, Whole};
use crate::targets::Builds;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The features of a package that are on in a run over its workspace.
pub(crate) type Features = BTreeSet<String>;

/// The predicate that nothing satisfies, on a crate that isn't built.
pub(crate) const NEVER: &str = "any()";

/// Whether a build with or without `cfg(test)`, as `test` says, has or may have what is under the predicate `cfg`: Yes or
/// Perhaps.
pub(crate) fn may_have(cfg: &str, test: bool, on: &Features) -> bool {
    match cfg::holds(cfg, test) {
        Some(holds) => holds,
        None if cfg::holds(cfg, !test) == Some(true) => cfg::holds_with(cfg, test, on) != Some(false),
        None => true,
    }
}

/// Whether some build may lack what is under the predicate `cfg`, whatever the features: the other predicates change no
/// answer here.
pub(crate) fn may_lack(cfg: &str) -> bool {
    [false, true].iter().any(|&test| match cfg::holds(cfg, test) {
        Some(holds) => !holds,
        None => cfg::holds(cfg, !test) == Some(true),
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
}

/// The dependencies of the manifest `doc`, for every target; `shared` is the `[workspace.dependencies]` it takes some from.
fn dependencies<'a>(doc: &'a Table, shared: Option<&'a Table>) -> Vec<Dependency<'a>> {
    let mut out = Vec::new();
    for (dev, key, own) in manifest::dependency_tables(doc) {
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
/// `required-features` name and that is on, or may be, is among them. A package with none isn't in it.
///
/// The run has the workspace's members and what they depend on by a `path`. A package that is in neither, such as one in a
/// workspace of its own, turns on nothing in them; its own features are those of a run over every package of the tree.
pub(crate) fn enabled(files: &Whole<'_>) -> BTreeMap<PathBuf, Features> {
    let paths = files.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"));
    let docs: BTreeMap<&Path, Table> = paths.filter_map(|p| Some((p.parent()?, manifest::table(&files.text(p)?)))).collect();
    let in_run = in_run(&docs, &files.members);
    let mut out = turned_on(&docs, &|dir| in_run.contains(dir), &|dir| files.members.has(dir));
    if docs.keys().any(|dir| !in_run.contains(*dir)) {
        for (dir, features) in turned_on(&docs, &|_| true, &|_| true) {
            if !in_run.contains(&dir) {
                out.insert(dir, features);
            }
        }
    }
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
        todo.extend(paths.map(|(path, from_root)| lexical(&if from_root { root } else { &dir }.join(path))));
    }
    out
}

/// The nearest manifest from `dir` up that has a `[workspace]`, and its directory.
fn workspace<'a>(docs: &'a BTreeMap<&Path, Table>, dir: &'a Path) -> Option<(&'a Path, &'a Table)> {
    dir.ancestors().find_map(|d| docs.get(d).filter(|doc| doc.contains_key("workspace")).map(|doc| (d, doc)))
}

/// The features that are on in a run over the packages of `docs` that `counts` names, which builds the tests of those that
/// `tested` names.
fn turned_on(docs: &BTreeMap<&Path, Table>, counts: &dyn Fn(&Path) -> bool, tested: &dyn Fn(&Path) -> bool) -> BTreeMap<PathBuf, Features> {
    let packages = docs.iter().filter(|(dir, _)| counts(dir)).filter_map(|(&dir, doc)| {
        let shared = workspace(docs, dir).and_then(|(_, root)| root.get("workspace")?.get("dependencies")?.as_table());
        let name = doc.get("package")?.get("name")?.as_str()?;
        let features = doc.get("features").and_then(Value::as_table);
        Some(Package { dir, name, doc, features, dependencies: dependencies(doc, shared) })
    });
    let packages: Vec<Package<'_>> = packages.collect();
    let known: BTreeMap<&str, &Package<'_>> = packages.iter().map(|p| (p.name, p)).collect();
    let mut todo: Vec<Feature> = Vec::new();
    for package in &packages {
        if package.features.is_some_and(|f| f.contains_key("default")) {
            todo.push((package.name.to_string(), "default".to_string()));
        }
        // Cargo leaves out what only the tests of a package that is no member need.
        let used = package.dependencies.iter().filter(|d| !d.dev || tested(package.dir));
        todo.extend(used.flat_map(|d| d.features.iter().map(|f| (d.package.to_string(), (*f).to_string()))));
    }
    let mut on: BTreeMap<&str, Features> = BTreeMap::new();
    while let Some((name, feature)) = todo.pop() {
        // What is on in a package that isn't among them, nobody asks.
        let Some(package) = known.get(name.as_str()) else { continue };
        if !on.entry(package.name).or_default().insert(feature.clone()) {
            continue;
        }
        let leads_to = package.features.and_then(|f| f.get(&feature)).and_then(Value::as_array);
        for value in leads_to.into_iter().flatten().filter_map(Value::as_str) {
            let Some((dependency, of_it)) = value.split_once('/') else {
                // `dep:x` too, which says that the dependency is there.
                todo.push((name.clone(), value.to_string()));
                continue;
            };
            let key = dependency.trim_end_matches('?');
            let mut named = package.dependencies.iter().filter(|d| d.key == key).map(|d| d.package).peekable();
            if named.peek().is_none() {
                todo.push((key.to_string(), of_it.to_string()));
            }
            todo.extend(named.map(|p| (p.to_string(), of_it.to_string())));
            if key == dependency {
                // An optional dependency is a feature of its name.
                todo.extend([key.to_string(), format!("dep:{key}")].map(|f| (name.clone(), f)));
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

    /// What a crate's builds say under `cfg` with the features `on`: the one without `cfg(test)`, then the one with it.
    fn may(cfg: &str, on: &[&str]) -> (bool, bool) {
        let on = on.iter().map(ToString::to_string).collect();
        (may_have(cfg, false, &on), may_have(cfg, true, &on))
    }

    #[test]
    fn a_target_or_a_feature_is_perhaps_and_only_no_is_left_out() {
        for perhaps in ["unix", "windows", "feature=\"a\"", "not(feature=\"a\")", "debug_assertions", "all(unix,not(miri))"] {
            assert_eq!(may(perhaps, &[]), (true, true), "{perhaps}");
            assert!(!may_lack(perhaps), "{perhaps}");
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
            assert!(may_lack(no), "{no}");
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
        // What only a target decides isn't known, nor a name that a build script may set; one that a fuzzer sets is off.
        for perhaps in ["windows", "has_x", "proc_macro", "tokio_unstable"] {
            assert_eq!(may(&format!("any(test,{perhaps})"), &[]), (true, true), "{perhaps}");
        }
        assert_eq!(may("any(test,fuzzing)", &[]), (false, true));
        assert!(may_lack(either) && may_lack(off));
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

    #[test]
    fn features_are_on_by_default_or_where_a_manifest_asks_for_them() {
        let a = "[package]\nname = \"a\"\n[features]\ndefault = [\"x\"]\nx = [\"y\", \"dep:z\", \"b/far\", \"c?/weak\"]\ny = []\noff = []\n\
                 testing = []\n[dev-dependencies]\na = { path = \".\", features = [\"testing\"] }\n";
        let b = "[package]\nname = \"b\"\n[features]\nfar = [\"a/q\"]\nnear = []\nnone = []\n";
        let c = "[package]\nname = \"c\"\n[target.'cfg(unix)'.dependencies]\nbee = { package = \"b\", path = \"../b\", features = [\"near\"] }\n";
        let files = [("a/Cargo.toml", a), ("b/Cargo.toml", b), ("c/Cargo.toml", c)];
        let on = of_files(&files);
        let of = |dir: &str| on.get(dir).map(|f| f.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(of("a"), Some(vec!["b", "default", "q", "testing", "x", "y"]));
        assert_eq!(of("b"), Some(vec!["a", "far", "near"]));
        // It has no `[features]`, and still what is asked of it.
        assert_eq!(of("c"), Some(vec!["weak"]));
    }

    /// The features of `a`, whose manifest is `a` after its name, beside the files `others`.
    fn of_a(a: &str, others: &[(&str, &str)]) -> Vec<String> {
        let a = format!("[package]\nname = \"a\"\n{a}");
        let mut files = vec![("a/Cargo.toml", a.as_str())];
        files.extend(others);
        of_files(&files).remove("a").unwrap_or_default().into_iter().collect()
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
            let all = of_files(&[("Cargo.toml", root), ("b/Cargo.toml", &b), ("x/Cargo.toml", &x)]);
            assert_eq!(all.get("").is_some_and(|f| f.contains("std")), on, "{x}{b}");
        }
        // A package in a workspace of its own still has its own features.
        let y = "[package]\nname = \"y\"\n[features]\ndefault = [\"q\"]\nq = []\ntesting = []\n[workspace]\n\
                 [dev-dependencies]\ny = { path = \".\", features = [\"testing\"] }\n";
        let all = of_files(&[("Cargo.toml", root), ("b/Cargo.toml", &b("")), ("y/Cargo.toml", y)]);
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
}
