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
//!   Perhaps.
//! - A target whose `required-features` aren't all on isn't built: every build of it says No.

use crate::cfg;
use crate::files::Files;
use crate::manifest;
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

/// For each package directory, the features that `cargo clippy --workspace` turns on: those that its `default` leads to,
/// and those that another manifest in the tree asks for, even one that only a test needs. A package without features isn't
/// in it. A dependency under another name is followed where it is declared, and not in another package's `[features]`.
pub(crate) fn enabled(files: &dyn Files) -> BTreeMap<PathBuf, Features> {
    let manifests = files.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"));
    let manifests: Vec<(&Path, Table)> = manifests.filter_map(|p| Some((p.parent()?, manifest::table(&files.text(p)?)))).collect();
    let name = |m: &Table| m.get("package")?.get("name")?.as_str().map(String::from);
    let table = |m: &Table| m.get("features").and_then(Value::as_table).cloned().unwrap_or_default();
    let features: BTreeMap<String, Table> = manifests.iter().filter_map(|(_, m)| Some((name(m)?, table(m)))).collect();
    let mut todo: Vec<Feature> = features.keys().map(|n| (n.clone(), "default".to_string())).collect();
    for (_, manifest) in &manifests {
        asked(manifest, &mut todo);
    }
    let mut on: BTreeMap<String, Features> = BTreeMap::new();
    while let Some((package, feature)) = todo.pop() {
        let Some(table) = features.get(&package) else { continue };
        if !on.entry(package.clone()).or_default().insert(feature.clone()) {
            continue;
        }
        for value in table.get(&feature).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if let Some((dependency, of_it)) = value.split_once('/') {
                let name = dependency.trim_end_matches('?');
                todo.push((name.to_string(), of_it.to_string()));
                if name == dependency {
                    // An optional dependency is a feature of its name.
                    todo.push((package.clone(), name.to_string()));
                }
            } else if !value.starts_with("dep:") {
                todo.push((package.clone(), value.to_string()));
            }
        }
    }
    let with_features = manifests.iter().filter(|(_, m)| m.contains_key("features"));
    with_features.filter_map(|(dir, m)| Some((dir.to_path_buf(), on.get(&name(m)?)?.clone()))).collect()
}

/// The features that the dependency tables anywhere in a manifest ask for.
fn asked(manifest: &Table, out: &mut Vec<Feature>) {
    for (key, value) in manifest {
        let Some(value) = value.as_table() else { continue };
        if matches!(key.as_str(), "dependencies" | "dev-dependencies" | "build-dependencies") {
            for (name, dependency) in value {
                let name = dependency.get("package").and_then(Value::as_str).unwrap_or(name);
                let features = dependency.get("features").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
                out.extend(features.map(|f| (name.to_string(), f.to_string())));
            }
        } else if matches!(key.as_str(), "workspace" | "target") || key.starts_with("cfg(") {
            asked(value, out);
        }
    }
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
        // What only a target decides isn't known; a name that a tool or a build script sets is taken for off.
        assert_eq!((may("any(test,windows)", &[]), may("any(test,fuzzing)", &[])), ((true, true), (false, true)));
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

    #[test]
    fn features_are_on_by_default_or_where_a_manifest_asks_for_them() {
        let a = "[package]\nname = \"a\"\n[features]\ndefault = [\"x\"]\nx = [\"y\", \"dep:z\", \"b/far\", \"c?/weak\"]\ny = []\noff = []\n\
                 testing = []\n[dev-dependencies]\na = { path = \".\", features = [\"testing\"] }\n";
        let b = "[package]\nname = \"b\"\n[features]\nfar = [\"a/q\"]\nnear = []\nnone = []\n";
        let c = "[package]\nname = \"c\"\n[target.'cfg(unix)'.dependencies]\nbee = { package = \"b\", path = \"../b\", features = [\"near\"] }\n";
        let files = [("a/Cargo.toml", a), ("b/Cargo.toml", b), ("c/Cargo.toml", c)];
        let on = enabled(&Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()))));
        let of = |dir: &str| on.get(Path::new(dir)).map(|f| f.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(of("a"), Some(vec!["b", "default", "q", "testing", "x", "y"]));
        assert_eq!(of("b"), Some(vec!["a", "default", "far", "near"]));
        assert_eq!(of("c"), None);
    }
}
