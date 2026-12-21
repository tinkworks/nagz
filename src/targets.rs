//! A package's targets, as cargo finds them: what `Cargo.toml` names, and the files in the usual places unless
//! `autobins = false` and the like turn those off.

use crate::builds::Features;
use crate::files::{Files, lexical, normalize};
use crate::manifest;
use std::path::{Path, PathBuf};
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

/// A crate's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) root: PathBuf,
    pub(crate) builds: Builds,
    /// An integration test: all of it is test code.
    pub(crate) test: bool,
    /// Edition 2015, where the path of a `use` starts at the crate's root.
    pub(crate) edition_2015: bool,
    /// The library: the package's other crates may call a macro that it exports.
    pub(crate) lib: bool,
    /// A program: its `main` in the root is where it starts.
    pub(crate) entry: bool,
    /// Its `required-features`.
    pub(crate) needs: Vec<String>,
}

impl Target {
    /// Whether cargo builds it when the features `on` are on.
    pub(crate) fn is_built(&self, on: &Features) -> bool {
        self.needs.iter().all(|f| on.contains(f))
    }
}

/// The targets of the package in `package`: none when its `Cargo.toml` has no package. A target that needs a feature
/// is one of them.
pub(crate) fn targets(package: &Path, files: &dyn Files) -> Vec<Target> {
    look(package, &files.text(&package.join("Cargo.toml")).map_or_default(|t| manifest::table(&t)), files).0
}

/// A target that a manifest names and whose file the tree doesn't have.
pub(crate) struct Lost {
    /// `[[bin]] a`.
    pub(crate) target: String,
    /// Where the manifest says it is; `None` when it says nothing, and it is in none of the usual places.
    pub(crate) path: Option<PathBuf>,
}

/// [`targets`] by the package's manifest, with those that it names and that aren't there: cargo fails for one.
pub(crate) fn look(package: &Path, manifest: &Table, files: &dyn Files) -> (Vec<Target>, Vec<Lost>) {
    let about = manifest.get("package").and_then(Value::as_table);
    if about.is_none() && manifest.contains_key("workspace") {
        return (Vec::new(), Vec::new());
    }
    let mut lost = Vec::new();
    let about = |key: &str| about.and_then(|t| t.get(key));
    let old = |edition: Option<&Value>| edition.is_none_or(|e| e.as_str() == Some("2015"));
    // `edition.workspace = true` is a table.
    let edition_2015 = match about("edition") {
        Some(Value::Table(_)) => workspace_edition(package, manifest, files).is_some_and(|e| e == "2015"),
        own => old(own),
    };
    let reader = Reader { package, files, manifest, edition_2015 };
    let auto = |key: &str| about(key).and_then(Value::as_bool);
    let mut out: Vec<Target> = Vec::new();
    // `cargo clippy --all-targets` builds a target with `cfg(test)` when it is tested or benchmarked, which its table
    // may say. `usual` is what its kind is built as.
    let mut add = |found: Vec<(PathBuf, Option<&Table>)>, test: bool, usual: Builds, entry: bool| {
        for (root, table) in found {
            let edition = table.and_then(|t| t.get("edition"));
            let says = |key: &str| table.and_then(|t| t.get(key)).and_then(Value::as_bool);
            let tested = says("test").unwrap_or(usual == Builds::Both || test);
            let measured = says("bench").unwrap_or(usual == Builds::Both || (usual == Builds::Test && !test));
            let builds = match (usual == Builds::Test, tested || measured) {
                (false, false) if usual == Builds::Script => Builds::Script,
                (false, false) => Builds::Plain,
                (false, true) => Builds::Both,
                (true, false) => Builds::Never,
                (true, true) => Builds::Test,
            };
            let edition_2015 = if edition.is_some() { old(edition) } else { reader.edition_2015 };
            let needs = table.and_then(|t| t.get("required-features")).and_then(Value::as_array).into_iter().flatten();
            let needs = needs.filter_map(Value::as_str).map(String::from).collect();
            // An example or a binary that is built as a library has no entry point.
            let types = table.and_then(|t| t.get("crate-type").or_else(|| t.get("crate_type"))).and_then(Value::as_array);
            let entry = entry && types.is_none_or(|types| types.iter().any(|t| t.as_str() == Some("bin")));
            let target = Target { root, builds, test, edition_2015, lib: false, needs, entry };
            if files.has(&target.root) && !out.contains(&target) {
                out.push(target);
            }
        }
    };

    let lib = manifest.get("lib").and_then(Value::as_table);
    let lib_path = reader.at(lib.and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("src/lib.rs"));
    let has_lib = (lib.is_some() || auto("autolib") != Some(false)) && files.has(&lib_path);
    if has_lib {
        add(vec![(lib_path, lib)], false, Builds::Both, false);
    } else if lib.is_some() {
        lost.push(Lost { target: "[lib]".into(), path: Some(lib_path) });
    }
    let name = about("name").and_then(Value::as_str).unwrap_or_default();
    let main = Some(package.join("src/main.rs")).filter(|p| files.has(p)).map(|p| (name.to_string(), p));
    let bins = main.into_iter().chain(reader.inferred("src/bin")).collect();
    add(reader.of_kind("bin", bins, auto("autobins"), &mut lost), false, Builds::Both, true);
    let scripts = match about("build") {
        Some(Value::Boolean(false)) => Vec::new(),
        Some(Value::String(path)) => vec![path.as_str()],
        Some(Value::Array(paths)) => paths.iter().filter_map(Value::as_str).collect(),
        _ => vec!["build.rs"],
    };
    if about("build").is_some() {
        let gone = scripts.iter().map(|p| reader.at(p)).filter(|p| !files.has(p));
        lost.extend(gone.map(|path| Lost { target: "build script".into(), path: Some(path) }));
    }
    add(scripts.into_iter().map(|p| (reader.at(p), None)).collect(), false, Builds::Script, true);
    add(reader.of_kind("test", reader.inferred("tests"), auto("autotests"), &mut lost), true, Builds::Test, false);
    add(reader.of_kind("bench", reader.inferred("benches"), auto("autobenches"), &mut lost), false, Builds::Test, false);
    add(reader.of_kind("example", reader.inferred("examples"), auto("autoexamples"), &mut lost), false, Builds::Plain, true);
    if let Some(first) = out.first_mut() {
        first.lib = has_lib;
    }
    (out, lost)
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
    usual.chain(paths).chain(script).map(|p| lexical(&package.join(p))).collect()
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
    /// by path; `lost` gets the former that aren't there. `auto` is the manifest's `auto<kind>s`; in edition 2015 a `[[kind]]` turns the others off by itself.
    fn of_kind(
        &self,
        kind: &str,
        inferred: Vec<(String, PathBuf)>,
        auto: Option<bool>,
        lost: &mut Vec<Lost>,
    ) -> Vec<(PathBuf, Option<&'a Table>)> {
        let tables = self.manifest.get(kind).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_table);
        let mut named = Vec::new();
        let mut out = Vec::new();
        for table in tables {
            let name = table.get("name").and_then(Value::as_str).unwrap_or_default();
            let path = match table.get("path").and_then(Value::as_str) {
                Some(path) => Some(self.at(path)),
                None => inferred.iter().find(|(n, _)| n == name).map(|(_, path)| path.clone()).or_else(|| {
                    // Where edition 2015 also looks for a binary.
                    let old = self.edition_2015 && kind == "bin";
                    let places = [self.at(&format!("src/{name}.rs")), self.at("src/main.rs"), self.at("src/bin/main.rs")];
                    places.into_iter().find(|p| old && self.files.has(p))
                }),
            };
            if !path.as_ref().is_some_and(|p| self.files.has(p)) {
                lost.push(Lost { target: format!("[[{kind}]] {name}"), path: path.clone() });
            }
            named.push(name);
            out.extend(path.map(|path| (path, Some(table))));
        }
        if auto.unwrap_or(!self.edition_2015 || named.is_empty()) {
            let more = inferred.into_iter().filter(|(name, path)| !named.contains(&name.as_str()) && !out.iter().any(|(p, _)| p == path));
            let more: Vec<_> = more.map(|(_, path)| (path, None)).collect();
            out.extend(more);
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
