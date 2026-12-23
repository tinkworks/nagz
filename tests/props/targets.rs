//! Which files clippy reads (#66): packages with random manifest keys and files in cargo's usual places, against real clippy.
//! Each file has one finding, so the files with a finding are those that a target has.

use crate::vs_clippy::compare;
use std::collections::{BTreeMap, BTreeSet};
use tear_pbt::prelude::*;

/// The kinds of targets with a list in the manifest, and where cargo looks for each.
const KINDS: [(&str, &str); 4] = [("bin", "src/bin"), ("test", "tests"), ("bench", "benches"), ("example", "examples")];
const EDITIONS: [&str; 5] = ["", "edition = \"2015\"\n", "edition = \"2018\"\n", "edition = \"2024\"\n", "edition.workspace = true\n"];
const BUILDS: [&str; 4] = ["", "build = false\n", "build = \"build.rs\"\n", "build = \"script.rs\"\n"];

#[derive(Clone, Debug)]
struct Package {
    edition: usize,
    /// `autolib`, then those of `KINDS`: not there, `false` or `true`.
    auto: Vec<u8>,
    build: usize,
    /// Which files there are, by their place in [`places`].
    files: Vec<usize>,
    /// The library's `path`, among the files.
    lib: Option<usize>,
    /// The kind of a `[[..]]`, its name and its `path` among the files.
    tables: Vec<(usize, usize, Option<usize>)>,
    /// The kind of the one target that every package has.
    always: usize,
}

fn places() -> Vec<String> {
    let mut out: Vec<String> = ["src/lib.rs", "src/main.rs", "src/a.rs", "build.rs", "script.rs"].map(String::from).to_vec();
    for (_, dir) in KINDS {
        // A name with two files is refused.
        out.extend(["a.rs", "b/main.rs", "main.rs", "c.rs"].map(|file| format!("{dir}/{file}")));
    }
    out
}

/// Whether cargo reads the file only when the manifest or a `mod` names it: nagz lints such a file by itself, and clippy doesn't.
fn needs_a_name(file: &str) -> bool {
    matches!(file, "src/a.rs" | "script.rs")
}

impl Package {
    fn write(&self, name: &str) -> BTreeMap<String, String> {
        let places = places();
        let mut files: BTreeSet<&str> = self.files.iter().map(|&i| places[i].as_str()).filter(|f| !needs_a_name(f)).collect();
        files.extend(["build.rs", "script.rs"].iter().filter(|f| BUILDS[self.build].contains(**f)));
        let chosen = |at: &Option<usize>| at.map(|i| places[i].as_str()).filter(|f| files.contains(f));
        let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\n{}{}", EDITIONS[self.edition], BUILDS[self.build]);
        for (key, auto) in ["lib", "bins", "tests", "benches", "examples"].iter().zip(&self.auto) {
            manifest += ["", &format!("auto{key} = false\n"), &format!("auto{key} = true\n")][usize::from(*auto)];
        }
        manifest += "[lints.clippy]\nunwrap_used = \"warn\"\n";
        if let Some(path) = chosen(&self.lib) {
            manifest += &format!("[lib]\npath = \"{path}\"\n");
        }
        let mut named = BTreeSet::new();
        for (kind, at, path) in &self.tables {
            let ((kind, dir), target) = (KINDS[*kind], ["a", "b", "c", "main", "z"][*at]);
            let there = [format!("{dir}/{target}.rs"), format!("{dir}/{target}/main.rs")].iter().any(|f| files.contains(f.as_str()));
            let path = chosen(path).map(|path| format!("path = \"{path}\"\n"));
            // Cargo refuses one that it doesn't find, and two of one name.
            if (there || path.is_some()) && named.insert((kind, target)) {
                manifest += &format!("[[{kind}]]\nname = \"{target}\"\n{}", path.unwrap_or_default());
            }
        }
        manifest += &format!("[[{}]]\nname = \"always\"\npath = \"always.rs\"\n", KINDS[self.always].0);
        let text = |file: &str| {
            // One that is no target may be a module.
            let load = if file == "always.rs" && files.contains("tests/c.rs") { "#[path = \"tests/c.rs\"]\nmod c;\n" } else { "" };
            // And one may be in a crate by an `include!`.
            let include =
                if file == "always.rs" && files.contains("examples/c.rs") { "mod i { include!(\"examples/c.rs\"); }\n" } else { "" };
            format!("{load}{include}pub fn f(o: Option<u8>) -> u8 {{\n    o.unwrap()\n}}\nfn main() {{}}\n")
        };
        let sources = files.iter().chain(&["always.rs"]).map(|file| (file.to_string(), text(file)));
        sources.chain([("Cargo.toml".to_string(), manifest)]).collect()
    }
}

fn package() -> Gen<Package> {
    let index = |len: usize| gens::u8_range(0..=u8::try_from(len - 1).unwrap_or(0)).map(usize::from);
    let place = move || index(places().len());
    let maybe = move || gens::frequency([(2, gens::constant(None)), (1, place().map(Some))]);
    let table = gens::tuple((index(KINDS.len()), index(5), maybe()));
    gens::tuple((
        index(EDITIONS.len()),
        gens::vec(gens::u8_range(0..=2), 5..=5),
        index(BUILDS.len()),
        gens::vec(place(), 0..=12),
        maybe(),
        gens::vec(table, 0..=4),
        index(KINDS.len()),
    ))
    .map(|(edition, auto, build, files, lib, tables, always)| Package { edition, auto, build, files, lib, tables, always })
}

#[test]
fn nagz_reads_the_files_that_clippy_reads() {
    tuned!(
        property(gens::vec(package(), 1..=12), |_cx, packages: Vec<Package>| {
            let mut files = BTreeMap::new();
            let mut members = Vec::new();
            for (i, package) in packages.iter().enumerate() {
                let name = format!("p{i}");
                files.extend(package.write(&name).into_iter().map(|(file, text)| (format!("{name}/{file}"), text)));
                members.push(name);
            }
            let root = format!("[workspace]\nresolver = \"2\"\nmembers = {members:?}\n[workspace.package]\nedition = \"2021\"\n");
            files.insert("Cargo.toml".to_string(), root);
            let (theirs, ours) =
                compare(&files).unwrap_or_else(|e| panic!("GENERATOR ERROR: cargo refuses the packages:\n{e}\n{files:#?}"));
            assert_eq!(ours, theirs, "nagz on the left, clippy on the right:\n{files:#?}");
        }),
        6,
        300,
        66
    )
    .max_shrink_trials(200)
    .check();
}
