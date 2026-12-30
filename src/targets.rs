//! A package's targets, as cargo finds them: what `Cargo.toml` names, and the files in the usual places unless
//! `autobins = false` and the like turn those off.

use crate::builds::{Features, is_proc_macro};
use crate::files::{Files, named_in, normalize};
use crate::manifest;
use std::path::{Component, Path, PathBuf};
use toml::{Table, Value};

/// The builds of a crate that `cargo clippy --all-targets` lints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Builds {
    /// None: a test with `test = false`, a benchmark with `bench = false`.
    Never,
    /// One without `cfg(test)`: an example.
    Plain,
    /// One without `cfg(test)`, and that cargo runs: a build script, whose crate name clippy knows by.
    Script,
    /// One with it: an integration test, a benchmark, each without its harness too.
    Test,
    /// One of each: a library, a binary.
    #[default]
    Both,
}

impl Builds {
    /// The values `cfg(test)` has.
    pub(crate) fn all(self) -> &'static [bool] {
        match self {
            Builds::Never => &[],
            Builds::Plain | Builds::Script => &[false],
            Builds::Test => &[true],
            Builds::Both => &[false, true],
        }
    }
}

/// What a target is, as cargo's flags have it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Lib,
    Bin,
    Test,
    Bench,
    Example,
    Script,
}

/// A crate's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) root: PathBuf,
    pub(crate) kind: Kind,
    /// Its name: more than one where the manifest has the same file for some that don't differ otherwise.
    pub(crate) names: Vec<String>,
    /// `cargo test` builds it, and `cargo bench` does.
    pub(crate) tested: bool,
    pub(crate) benched: bool,
    pub(crate) builds: Builds,
    /// An integration test: all of it is test code.
    pub(crate) test: bool,
    /// Edition 2015, where the path of a `use` starts at the crate's root.
    pub(crate) edition_2015: bool,
    /// The library: the package's other crates may call a macro that it exports.
    pub(crate) lib: bool,
    /// A program: its `main` in the root is where it starts.
    pub(crate) entry: bool,
    /// Its build with `cfg(test)` starts at the harness's `main`, not at its own: it has no `harness = false`.
    pub(crate) harness: bool,
    /// A build script or a proc macro, which cargo builds for this machine whatever the target.
    pub(crate) host: bool,
    /// Its `required-features`.
    pub(crate) needs: Vec<String>,
}

/// Whether an `edition` is the first, as it is where there is none.
fn is_2015(edition: Option<&Value>) -> bool {
    edition.is_none_or(|e| e.as_str() == Some("2015"))
}

impl Target {
    /// The target of a `kind` that `table` describes, if anything does, in a package that is in edition 2015 as `package_2015` says.
    ///
    /// `cargo clippy --all-targets` builds one with `cfg(test)` when it is tested or benchmarked, which its table may say.
    fn new(root: PathBuf, kind: Kind, table: Option<&Table>, package_2015: bool) -> Target {
        let both = matches!(kind, Kind::Lib | Kind::Bin);
        let says = |key: &str| table.and_then(|t| t.get(key)).and_then(Value::as_bool);
        let tested = says("test").unwrap_or(both || kind == Kind::Test);
        let benched = says("bench").unwrap_or(both || kind == Kind::Bench);
        let builds = match (matches!(kind, Kind::Test | Kind::Bench), tested || benched) {
            (false, false) if kind == Kind::Script => Builds::Script,
            (false, false) => Builds::Plain,
            (false, true) => Builds::Both,
            (true, false) => Builds::Never,
            (true, true) => Builds::Test,
        };
        let edition = table.and_then(|t| t.get("edition"));
        let needs = table.and_then(|t| t.get("required-features")).and_then(Value::as_array).into_iter().flatten();
        // An example or a binary that is built as a library has no entry point.
        let types = table.and_then(|t| t.get("crate-type").or_else(|| t.get("crate_type"))).and_then(Value::as_array);
        let is_bin = types.is_none_or(|types| types.iter().any(|t| t.as_str() == Some("bin")));
        let harness = says("harness").unwrap_or(true);
        Target {
            root,
            kind,
            names: Vec::new(),
            tested,
            benched,
            builds,
            test: kind == Kind::Test,
            edition_2015: if edition.is_some() { is_2015(edition) } else { package_2015 },
            lib: false,
            // A test or a benchmark without the harness is a program like any other.
            entry: match kind {
                Kind::Bin | Kind::Example | Kind::Script => is_bin,
                Kind::Test | Kind::Bench => !harness,
                Kind::Lib => false,
            },
            harness,
            host: builds == Builds::Script,
            needs: needs.filter_map(Value::as_str).map(String::from).collect(),
        }
    }

    /// Whether cargo builds it when the features `on` are on.
    pub(crate) fn is_built(&self, on: &Features) -> bool {
        self.needs.iter().all(|f| on.contains(f))
    }
}

/// The targets of the package in `package`: none when its `Cargo.toml` has no package. A target that needs a feature
/// is one of them.
pub(crate) fn targets(package: &Path, files: &dyn Files) -> Vec<Target> {
    look(package, &files.text(&package.join("Cargo.toml")).map_or_default(|t| manifest::table(&t)), files).targets
}

/// The crates of the package in `package` that clippy looks at: all of its targets, or those that a run with flags of cargo's compiles
/// ([`crate::units`]), where a library is there twice when a build script needs it too.
pub(crate) fn built(package: &Path, files: &dyn Files) -> Vec<Target> {
    files.units().map_or_else(|| targets(package, files), |units| units.of(package).to_vec())
}

/// A target that a manifest names and whose file the tree doesn't have.
pub(crate) struct Lost {
    /// `[[bin]] a`.
    pub(crate) target: String,
    /// Where the manifest says it is; `None` when it says nothing, and it is in none of the usual places.
    pub(crate) path: Option<PathBuf>,
}

/// What cargo makes of a package's manifest and files.
#[derive(Default)]
pub(crate) struct Found {
    pub(crate) targets: Vec<Target>,
    /// The targets that the manifest names and that aren't there: cargo fails for one.
    pub(crate) lost: Vec<Lost>,
    /// Why cargo refuses the manifest otherwise.
    pub(crate) wrong: Vec<String>,
    /// The files in the usual places that cargo takes for no target, as the manifest says: with `autobins = false`, a `path`
    /// elsewhere, `build = false`, or in edition 2015 a `[[bin]]`. None when cargo refuses the manifest, which says nothing then.
    pub(crate) idle: Vec<PathBuf>,
}

/// [`targets`] by the package's manifest, and what is wrong with it. The rules are those of cargo 1.100.1
/// (`src/workspace/parser/targets.rs` in its source).
pub(crate) fn look(package: &Path, manifest: &Table, files: &dyn Files) -> Found {
    let about = manifest.get("package").and_then(Value::as_table);
    if about.is_none() && manifest.contains_key("workspace") {
        return Found::default();
    }
    let mut bad = Bad::default();
    let about = |key: &str| about.and_then(|t| t.get(key));
    // `edition.workspace = true` is a table.
    let edition_2015 = match about("edition") {
        Some(Value::Table(_)) => workspace_edition(package, manifest, files).is_some_and(|e| e == "2015"),
        own => is_2015(own),
    };
    let reader = Reader { package, files, manifest, edition_2015 };
    let auto = |key: &str| about(key).and_then(Value::as_bool);
    let mut out: Vec<Target> = Vec::new();
    let mut add = |found: Vec<Named<'_>>, kind: Kind| {
        for (name, root, table) in found.into_iter().filter(|(_, root, _)| files.has(root)) {
            let target = Target::new(root, kind, table, reader.edition_2015);
            let same = |t: &&mut Target| Target { names: Vec::new(), ..(**t).clone() } == target;
            if let Some(there) = out.iter_mut().find(same) {
                there.names.push(name);
            } else {
                out.push(Target { names: vec![name], ..target });
            }
        }
    };

    let lib = manifest.get("lib").and_then(Value::as_table);
    let name = about("name").and_then(Value::as_str).unwrap_or_default();
    let usual_lib = reader.at("src/lib.rs");
    let lib_path = lib.and_then(|t| t.get("path")).and_then(Value::as_str).map_or_else(
        || {
            // Where edition 2015 also looks for a library.
            let named = lib.and_then(|t| t.get("name")).and_then(Value::as_str).map_or_else(|| name.replace('-', "_"), String::from);
            let old = Some(reader.at(&format!("src/{named}.rs"))).filter(|p| lib.is_some() && edition_2015 && files.has(p));
            old.filter(|_| !files.has(&usual_lib)).unwrap_or_else(|| usual_lib.clone())
        },
        |path| reader.at(path),
    );
    let has_lib = (lib.is_some() || auto("autolib") != Some(false)) && files.has(&lib_path);
    if has_lib {
        add(vec![(name.to_string(), lib_path, lib)], Kind::Lib);
    } else if lib.is_some() {
        bad.lost.push(Lost { target: "[lib]".into(), path: Some(lib_path) });
    }
    let main = Some(package.join("src/main.rs")).filter(|p| files.has(p)).map(|p| (name.to_string(), p));
    let bins: Vec<_> = main.into_iter().chain(reader.inferred("src/bin")).collect();
    let [tests, benches, examples] = ["tests", "benches", "examples"].map(|dir| reader.inferred(dir));
    let mut usual: Vec<PathBuf> = [&bins, &tests, &benches, &examples].into_iter().flatten().map(|(_, path)| path.clone()).collect();
    usual.extend([usual_lib, reader.at("build.rs")].into_iter().filter(|p| files.has(p)));
    // Where edition 2015 also looks for a binary: `src/<name>.rs` only without a library.
    let old_bin = |name: &str| {
        let own = (lib.is_none() && !has_lib).then(|| format!("src/{name}.rs"));
        own.into_iter().chain(["src/main.rs", "src/bin/main.rs"].map(String::from)).collect()
    };
    add(reader.of_kind("bin", bins, auto("autobins"), &old_bin, &mut bad), Kind::Bin);
    let scripts = scripts(manifest);
    if about("build").is_some() {
        let gone = scripts.iter().map(|p| reader.at(p)).filter(|p| !files.has(p));
        bad.lost.extend(gone.map(|path| Lost { target: "build script".into(), path: Some(path) }));
    }
    add(scripts.into_iter().map(|p| (String::new(), reader.at(p), None)).collect(), Kind::Script);
    let nowhere = |_: &str| Vec::new();
    let old_bench = |name: &str| if name == "bench" { vec!["src/bench.rs".to_string()] } else { Vec::new() };
    add(reader.of_kind("test", tests, auto("autotests"), &nowhere, &mut bad), Kind::Test);
    add(reader.of_kind("bench", benches, auto("autobenches"), &old_bench, &mut bad), Kind::Bench);
    add(reader.of_kind("example", examples, auto("autoexamples"), &nowhere, &mut bad), Kind::Example);
    if let Some(first) = out.first_mut() {
        first.lib = has_lib;
        first.host |= has_lib && is_proc_macro(manifest);
    }
    let Bad { lost, mut wrong } = bad;
    if lost.is_empty() && out.iter().all(|t| t.builds == Builds::Script) && about("name").is_some() {
        wrong.push("the package has no target, such as a `src/lib.rs` or a `src/main.rs`".into());
    }
    let sound = lost.is_empty() && wrong.is_empty();
    usual.retain(|path| sound && !out.iter().any(|t| t.root == *path));
    Found { targets: out, lost, wrong, idle: usual }
}

/// Where the build scripts of the package with this manifest are, from its directory; there may be no file.
pub(crate) fn scripts(manifest: &Table) -> Vec<&str> {
    match manifest.get("package").and_then(|p| p.get("build")) {
        Some(Value::Boolean(false)) => Vec::new(),
        Some(Value::String(path)) => vec![path.as_str()],
        Some(Value::Array(paths)) => paths.iter().filter_map(Value::as_str).collect(),
        _ => vec!["build.rs"],
    }
}

/// The edition that the workspace of `package` hands down: its own manifest's, that of the `workspace` it names, or
/// that of the nearest directory above it with one. None when that isn't in the tree.
fn workspace_edition(package: &Path, manifest: &Table, files: &dyn Files) -> Option<String> {
    let read = |dir: &Path| -> Option<Table> { files.text(&normalize(&dir.join("Cargo.toml"), files))?.parse().ok() };
    let named = manifest.get("package").and_then(|p| p.get("workspace")).and_then(Value::as_str);
    let root = if manifest.contains_key("workspace") {
        manifest.clone()
    } else if let Some(dir) = named {
        read(&package.join(dir))?
    } else {
        let above = package.ancestors().skip(1).take_while(|d| d.starts_with(files.root()));
        above.filter_map(read).find(|m| m.contains_key("workspace"))?
    };
    Some(root.get("workspace")?.get("package")?.get("edition")?.as_str()?.to_string())
}

/// Where cargo looks for targets of the package in `package`, whose manifest is `doc`: the usual directories, and the paths
/// that it names.
pub(crate) fn places(package: &Path, doc: &Table) -> Vec<PathBuf> {
    let usual = ["", "src", "src/bin", "tests", "benches", "examples"].into_iter();
    let tables = ["bin", "test", "bench", "example"].into_iter().filter_map(|kind| doc.get(kind)?.as_array()).flatten();
    let paths = tables.chain(doc.get("lib")).filter_map(|t| t.get("path")?.as_str());
    let script = doc.get("package").and_then(|p| p.get("build")).and_then(Value::as_str);
    usual.chain(paths).chain(script).map(|p| named_in(package, p)).collect()
}

/// A target by its name, its root and its table.
type Named<'a> = (String, PathBuf, Option<&'a Table>);

/// What cargo fails for.
#[derive(Default)]
struct Bad {
    lost: Vec<Lost>,
    wrong: Vec<String>,
}

struct Reader<'a> {
    package: &'a Path,
    files: &'a dyn Files,
    manifest: &'a Table,
    edition_2015: bool,
}

impl<'a> Reader<'a> {
    fn at(&self, path: &str) -> PathBuf {
        normalize(&self.package.join(path), self.files)
    }

    /// The targets cargo finds in `dir` by themselves, by name: each `x.rs` and `x/main.rs`.
    fn inferred(&self, dir: &str) -> Vec<(String, PathBuf)> {
        let dir = self.package.join(dir);
        let paths = self.files.paths();
        let from = paths.partition_point(|p| p < &dir);
        let mut out = Vec::new();
        for path in paths[from..].iter().take_while(|p| p.starts_with(&dir)) {
            let Ok(rest) = path.strip_prefix(&dir) else { continue };
            let parts: Vec<_> = rest.components().map(|c| c.as_os_str().to_string_lossy()).collect();
            match parts.as_slice() {
                [file] => out.extend(file.strip_suffix(".rs").map(|name| (name.to_string(), path.clone()))),
                [name, main] if main == "main.rs" => out.push((name.to_string(), path.clone())),
                _ => {}
            }
        }
        out
    }

    /// The targets of one kind: the manifest's `[[kind]]`s, and those of `inferred` that none of them is, by name or
    /// by path; `bad` gets what cargo refuses. `auto` is the manifest's `auto<kind>s`; in edition 2015 a `[[kind]]` turns the
    /// others off by itself, and `old` says where cargo also looks there for one of a name.
    fn of_kind(
        &self,
        kind: &str,
        inferred: Vec<(String, PathBuf)>,
        auto: Option<bool>,
        old: &dyn Fn(&str) -> Vec<String>,
        bad: &mut Bad,
    ) -> Vec<Named<'a>> {
        let listed = self.manifest.get(kind).and_then(Value::as_array);
        let tables = listed.into_iter().flatten().filter_map(Value::as_table);
        let mut named = Vec::new();
        let mut out = Vec::new();
        // As cargo compares them: `src/../tests/a.rs` isn't `tests/a.rs`, which is a target of its own too.
        let as_written = |path: &Path| path.components().filter(|c| *c != Component::CurDir).collect::<PathBuf>();
        let mut paths: Vec<PathBuf> = Vec::new();
        for table in tables {
            let name = table.get("name").and_then(Value::as_str).unwrap_or_default();
            paths.extend(table.get("path").and_then(Value::as_str).map(|path| as_written(&self.package.join(path))));
            let path = if let Some(path) = table.get("path").and_then(Value::as_str) {
                Some(self.at(path))
            } else {
                let mut usual = inferred.iter().filter(|(n, _)| n == name).map(|(_, path)| path.clone());
                let (first, second) = (usual.next(), usual.next());
                let places = if self.edition_2015 && (first.is_none() || second.is_some()) { old(name) } else { Vec::new() };
                let legacy = places.iter().map(|p| self.at(p)).find(|p| self.files.has(p));
                if second.is_some() && legacy.is_none() {
                    bad.wrong.push(format!("its target `[[{kind}]] {name}` has no `path` and two files in the usual places"));
                }
                legacy.or(first)
            };
            if !path.as_ref().is_some_and(|p| self.files.has(p)) {
                bad.lost.push(Lost { target: format!("[[{kind}]] {name}"), path: path.clone() });
            }
            if name.trim().is_empty() {
                bad.wrong.push(format!("a `[[{kind}]]` has no `name`"));
            }
            named.push(name);
            out.extend(path.map(|path| (name.to_string(), path, Some(table))));
        }
        let mut names: Vec<String> = named.iter().map(|n| (*n).to_string()).collect();
        if auto.unwrap_or(!self.edition_2015 || listed.is_none()) {
            let more = inferred.into_iter().filter(|(name, path)| !named.contains(&name.as_str()) && !paths.contains(&as_written(path)));
            for (name, path) in more {
                names.push(name.clone());
                out.push((name, path, None));
            }
        }
        names.sort();
        if let Some([name, _]) = names.array_windows().find(|[a, b]| a == b) {
            bad.wrong.push(format!("it has two `[[{kind}]]`s with the name `{name}`"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Memory;

    /// The roots of a package with this manifest and these files, a test's with a `*`.
    fn roots(manifest: &str, files: &[&str]) -> Vec<String> {
        let sources = files.iter().map(|p| (PathBuf::from(p), Vec::new()));
        let files = Memory::new(sources.chain([(PathBuf::from("Cargo.toml"), manifest.as_bytes().to_vec())]));
        targets(Path::new(""), &files).iter().map(|t| format!("{}{}", t.root.display(), if t.test { "*" } else { "" })).collect()
    }

    #[test]
    fn a_target_s_kind_says_how_it_is_built() {
        use Builds::{Both, Never, Plain, Script, Test};
        let files = ["src/lib.rs", "src/main.rs", "build.rs", "tests/t.rs", "benches/b.rs", "examples/e.rs"];
        let sources = files.iter().map(|p| (PathBuf::from(p), Vec::new()));
        let sources: Vec<(PathBuf, Vec<u8>)> = sources.collect();
        let of = |more: &str| {
            let manifest = (PathBuf::from("Cargo.toml"), format!("{PACKAGE}{more}").into_bytes());
            let files = Memory::new(sources.iter().cloned().chain([manifest]));
            targets(Path::new(""), &files).iter().map(|t| t.builds).collect::<Vec<_>>()
        };
        // The library, the binary, the build script, the test, the benchmark and the example, as cargo 1.100.1 builds them
        // for `clippy --all-targets` (2026-12-20).
        assert_eq!(of(""), [Both, Both, Script, Test, Test, Plain]);
        for (table, at, builds) in [
            ("[lib]\ntest = false\n", 0, Both),
            ("[lib]\ntest = false\nbench = false\n", 0, Plain),
            ("[lib]\nharness = false\n", 0, Both),
            ("[[bin]]\nname = \"a\"\ntest = false\nbench = false\n", 1, Plain),
            ("[[test]]\nname = \"t\"\nharness = false\n", 3, Test),
            ("[[test]]\nname = \"t\"\ntest = false\n", 3, Never),
            ("[[test]]\nname = \"t\"\ntest = false\nbench = true\n", 3, Test),
            ("[[bench]]\nname = \"b\"\ntest = false\n", 4, Test),
            ("[[bench]]\nname = \"b\"\nbench = false\n", 4, Never),
            ("[[example]]\nname = \"e\"\ntest = true\n", 5, Both),
            ("[[example]]\nname = \"e\"\nbench = true\n", 5, Both),
            ("[[example]]\nname = \"e\"\ntest = false\n", 5, Plain),
        ] {
            assert_eq!(of(table)[at], builds, "{table}");
        }
    }

    const PACKAGE: &str = "[package]\nname = \"a\"\nedition = \"2024\"\n";

    #[test]
    fn the_usual_places_hold_targets() {
        let files = [
            "src/lib.rs",
            "src/main.rs",
            "src/other.rs",
            "src/bin/b.rs",
            "src/bin/c/main.rs",
            "src/bin/c/d.rs",
            "build.rs",
            "tests/t.rs",
            "tests/u/mod.rs",
            "benches/b.rs",
            "examples/e.rs",
        ];
        let want =
            ["src/lib.rs", "src/main.rs", "src/bin/b.rs", "src/bin/c/main.rs", "build.rs", "tests/t.rs*", "benches/b.rs", "examples/e.rs"];
        assert_eq!(roots(PACKAGE, &files), want);
        assert_eq!(roots("[workspace]\n", &files), [""; 0]);
    }

    #[test]
    fn the_manifest_turns_the_usual_places_off() {
        let files = ["src/lib.rs", "src/main.rs", "build.rs", "src/bin/b.rs", "tests/t.rs", "benches/b.rs", "examples/e.rs"];
        let off = "build = false\nautolib = false\nautobins = false\nautotests = false\nautobenches = false\nautoexamples = false\n";
        assert_eq!(roots(&format!("{PACKAGE}{off}"), &files), [""; 0]);
        // One that is named is still looked for there.
        let named = "[lib]\n[[bin]]\nname = \"a\"\n[[test]]\nname = \"t\"\n[[bench]]\nname = \"b\"\n[[example]]\nname = \"e\"\n";
        let want = ["src/lib.rs", "src/main.rs", "tests/t.rs*", "benches/b.rs", "examples/e.rs"];
        assert_eq!(roots(&format!("{PACKAGE}{off}{named}"), &files), want);
    }

    #[test]
    fn the_manifest_s_paths_are_targets_once() {
        let files = ["lib.rs", "src/lib.rs", "b.rs", "x/t.rs", "tests/t.rs", "tests/u.rs", "tests/v.rs"];
        let more = "build = \"b.rs\"\n[lib]\npath = \"lib.rs\"\n[[test]]\nname = \"t\"\npath = \"x/t.rs\"\n[[test]]\nname = \"w\"\npath = \"tests/u.rs\"\n";
        assert_eq!(roots(&format!("{PACKAGE}{more}"), &files), ["lib.rs", "b.rs", "x/t.rs*", "tests/u.rs*", "tests/v.rs*"]);
    }

    #[test]
    fn in_edition_2015_a_named_target_turns_the_others_of_its_kind_off() {
        let files = ["src/a.rs", "tests/t.rs", "tests/u.rs", "examples/e.rs"];
        let manifest = "[package]\nname = \"a\"\n[[bin]]\nname = \"a\"\n[[test]]\nname = \"t\"\n";
        assert_eq!(roots(manifest, &files), ["src/a.rs", "tests/t.rs*", "examples/e.rs"]);
        let on = manifest.replace("[[bin]]", "autotests = true\n[[bin]]");
        assert_eq!(roots(&on, &files), ["src/a.rs", "tests/t.rs*", "tests/u.rs*", "examples/e.rs"]);
    }

    /// What cargo 1.100.1 makes of each (2026-12-22): the roots, and whether it refuses the package.
    #[test]
    fn targets_are_found_as_cargo_finds_them() {
        let of = |edition: &str, manifest: &str, files: &[&str]| {
            let manifest = format!("[package]\nname = \"my-a\"\nedition = \"{edition}\"\n{manifest}");
            let sources = files.iter().map(|p| (PathBuf::from(p), Vec::new()));
            let files = Memory::new(sources.chain([(PathBuf::from("Cargo.toml"), manifest.as_bytes().to_vec())]));
            let found = look(Path::new(""), &manifest.parse().expect("TOML"), &files);
            let shown = |paths: Vec<&PathBuf>| paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" ");
            let refused = !found.lost.is_empty() || !found.wrong.is_empty();
            (shown(found.targets.iter().map(|t| &t.root).collect()), shown(found.idle.iter().collect()), refused)
        };
        let is = |roots: &str, idle: &str| (roots.to_string(), idle.to_string(), false);
        // Edition 2015 looks for a library by its name, and for a binary by its name only without a library.
        assert_eq!(of("2015", "[lib]\n", &["src/my_a.rs"]), is("src/my_a.rs", ""));
        assert_eq!(of("2015", "[lib]\nname = \"b\"\n", &["src/b.rs"]), is("src/b.rs", ""));
        assert!(of("2018", "[lib]\nname = \"b\"\n", &["src/b.rs"]).2);
        let bin = "[[bin]]\nname = \"b\"\n";
        assert_eq!(of("2015", bin, &["src/b.rs", "src/main.rs"]), is("src/b.rs", "src/main.rs"));
        assert_eq!(of("2015", bin, &["src/lib.rs", "src/b.rs", "src/main.rs"]), is("src/lib.rs src/main.rs", ""));
        assert_eq!(of("2015", "[[bench]]\nname = \"bench\"\n", &["src/lib.rs", "src/bench.rs"]), is("src/lib.rs src/bench.rs", ""));
        assert!(of("2015", "[[bench]]\nname = \"b\"\n", &["src/lib.rs", "src/bench.rs"]).2);
        // Two files of one name: refused, unless edition 2015 has another place.
        let two = ["src/lib.rs", "src/bin/b.rs", "src/bin/b/main.rs"];
        assert!(of("2024", "", &two).2);
        assert!(of("2024", bin, &two).2);
        assert_eq!(of("2024", "autobins = false\n", &two), is("src/lib.rs", "src/bin/b/main.rs src/bin/b.rs"));
        assert_eq!(of("2015", bin, &[&two[..], &["src/main.rs"]].concat()), is("src/lib.rs src/main.rs", "src/bin/b/main.rs src/bin/b.rs"));
        // A `path` is compared as it is written.
        let test = |path: &str| format!("[[test]]\nname = \"t\"\npath = \"{path}\"\ntest = false\n");
        let files = ["src/lib.rs", "tests/b.rs"];
        assert_eq!(of("2024", &test("./tests/b.rs"), &files), is("src/lib.rs tests/b.rs", ""));
        assert_eq!(of("2024", &test("src/../tests/b.rs"), &files), is("src/lib.rs tests/b.rs tests/b.rs", ""));
        // A build script alone is no package.
        assert!(of("2024", "autobins = false\n", &["build.rs", "src/main.rs"]).2);
        assert_eq!(of("2024", "build = \"x.rs\"\n", &["build.rs", "x.rs", "src/main.rs"]), is("src/main.rs x.rs", "build.rs"));
    }

    #[test]
    fn an_edition_comes_from_the_workspace() {
        let old = |files: &[(&str, &str)], package: &str| {
            let files = Memory::new(files.iter().map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
            let found = targets(Path::new(package), &files);
            assert_eq!(found.len(), 1);
            found[0].edition_2015
        };
        let of = |edition: &str| format!("[workspace.package]\nedition = \"{edition}\"\n");
        let member = "[package]\nname = \"a\"\nedition.workspace = true\n";
        for (edition, want) in [("2015", true), ("2018", false)] {
            let root = of(edition);
            assert_eq!(old(&[("Cargo.toml", &root), ("x/a/Cargo.toml", member), ("x/a/src/lib.rs", "")], "x/a"), want);
            assert_eq!(old(&[("Cargo.toml", &format!("{member}{root}")), ("src/lib.rs", "")], ""), want);
            // Not the nearest one, when the package names another.
            let named = member.replace("edition", "workspace = \"../w\"\nedition");
            let files = [("Cargo.toml", of("2021")), ("w/Cargo.toml", root), ("a/Cargo.toml", named), ("a/src/lib.rs", String::new())];
            assert_eq!(old(&files.each_ref().map(|(p, t)| (*p, t.as_str())), "a"), want);
        }
        // A workspace that isn't in the tree: no package there is taken for an old one.
        assert!(!old(&[("a/Cargo.toml", member), ("a/src/lib.rs", "")], "a"));
    }
}
