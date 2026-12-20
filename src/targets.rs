//! A package's targets, as cargo finds them: what `Cargo.toml` names, and the files in the usual places unless
//! `autobins = false` and the like turn those off.

use crate::files::{Files, normalize};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// A crate's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) root: PathBuf,
    /// An integration test: all of it is test code.
    pub(crate) test: bool,
    /// Edition 2015, where the path of a `use` starts at the crate's root.
    pub(crate) edition_2015: bool,
}

/// The targets of the package in `package`: none when its `Cargo.toml` has no package. A target that needs a feature
/// is one of them.
pub(crate) fn targets(package: &Path, files: &dyn Files) -> Vec<Target> {
    let manifest: Table = files.text(&package.join("Cargo.toml")).and_then(|t| t.parse().ok()).unwrap_or_default();
    let about = manifest.get("package").and_then(Value::as_table);
    if about.is_none() && manifest.contains_key("workspace") {
        return Vec::new();
    }
    let about = |key: &str| about.and_then(|t| t.get(key));
    let old = |edition: Option<&Value>| edition.is_none_or(|e| e.as_str() == Some("2015"));
    // `edition.workspace = true` is a table.
    let edition_2015 = match about("edition") {
        Some(Value::Table(_)) => workspace_edition(package, &manifest, files).is_some_and(|e| e == "2015"),
        own => old(own),
    };
    let reader = Reader { package, files, manifest: &manifest, edition_2015 };
    let auto = |key: &str| about(key).and_then(Value::as_bool);
    let mut out: Vec<Target> = Vec::new();
    let mut add = |found: Vec<(PathBuf, Option<&Table>)>, test: bool| {
        for (root, table) in found {
            let edition = table.and_then(|t| t.get("edition"));
            let edition_2015 = if edition.is_some() { old(edition) } else { reader.edition_2015 };
            let target = Target { root, test, edition_2015 };
            if files.has(&target.root) && !out.contains(&target) {
                out.push(target);
            }
        }
    };

    let lib = manifest.get("lib").and_then(Value::as_table);
    if lib.is_some() || auto("autolib") != Some(false) {
        let path = lib.and_then(|t| t.get("path")).and_then(Value::as_str).unwrap_or("src/lib.rs");
        add(vec![(reader.at(path), lib)], false);
    }
    let name = about("name").and_then(Value::as_str).unwrap_or_default();
    let main = Some(package.join("src/main.rs")).filter(|p| files.has(p)).map(|p| (name.to_string(), p));
    let bins = main.into_iter().chain(reader.inferred("src/bin")).collect();
    add(reader.of_kind("bin", bins, auto("autobins")), false);
    let scripts = match about("build") {
        Some(Value::Boolean(false)) => Vec::new(),
        Some(Value::String(path)) => vec![path.as_str()],
        Some(Value::Array(paths)) => paths.iter().filter_map(Value::as_str).collect(),
        _ => vec!["build.rs"],
    };
    add(scripts.into_iter().map(|p| (reader.at(p), None)).collect(), false);
    add(reader.of_kind("test", reader.inferred("tests"), auto("autotests")), true);
    add(reader.of_kind("bench", reader.inferred("benches"), auto("autobenches")), false);
    add(reader.of_kind("example", reader.inferred("examples"), auto("autoexamples")), false);
    out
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
    /// by path. `auto` is the manifest's `auto<kind>s`; in edition 2015 a `[[kind]]` turns the others off by itself.
    fn of_kind(&self, kind: &str, inferred: Vec<(String, PathBuf)>, auto: Option<bool>) -> Vec<(PathBuf, Option<&'a Table>)> {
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
