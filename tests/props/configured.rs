//! What a run with flags of cargo's compiles (#105): random workspaces, whose code is under `cfg(feature)`, `cfg(test)` and
//! `cfg(target_os)`, linted with random flags by nagz and by `cargo clippy`. Each piece of code has one finding, so the findings say
//! which features are on in which crate, and which crates there are.

use crate::Scratch;
use crate::vs_clippy::{Found, clippy};
use nagz::{Build, Cache, Config, Configuration, Dir, Report, lint_builds};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use tear_pbt::prelude::*;

const FEATURES: [&str; 3] = ["f", "g", "default"];

/// A dependency on a later package of the list.
#[derive(Clone, Debug)]
struct Dependency {
    to: usize,
    /// The table that it is in.
    table: usize,
    optional: bool,
    no_default: bool,
    /// The features that it asks for, by their bits.
    asks: u8,
}

const TABLES: [&str; 5] =
    ["dependencies", "dev-dependencies", "build-dependencies", "target.'cfg(unix)'.dependencies", "target.'cfg(windows)'.dependencies"];

#[derive(Clone, Debug)]
struct Package {
    dependencies: Vec<Dependency>,
    /// For each feature, whether it is there and what it turns on, by places in [`values`].
    features: Vec<Option<Vec<u8>>>,
    proc_macro: bool,
    /// Which of [`TARGETS`] there are.
    targets: u8,
    /// The feature that the binary, the test and the example need.
    needs: Option<usize>,
    /// It has a test whose docs are above two `cfg`s for the whole of it, by their places in [`CFGS`].
    head: Option<u8>,
}

const TARGETS: [&str; 6] = ["src/main.rs", "src/bin/other.rs", "tests/t.rs", "examples/e.rs", "benches/b.rs", "build.rs"];

#[derive(Clone, Debug)]
struct Workspace {
    packages: Vec<Package>,
    resolver: usize,
    /// The first package is in the root.
    in_root: bool,
    /// Its `default-members`, by their bits.
    defaults: Option<u8>,
    flags: Vec<Vec<(u8, u8)>>,
}

const CFGS: &[&str] = &[
    "all()",
    "feature = \"f\"",
    "not(feature = \"f\")",
    "feature = \"g\"",
    "test",
    "not(test)",
    "all(test, not(feature = \"g\"))",
    "target_os = \"linux\"",
    "not(target_os = \"linux\")",
    "windows",
    "debug_assertions",
    "any(windows, feature = \"g\")",
];

/// Code with a finding in each build that has it.
fn code(names: &[&str]) -> String {
    let mut out = String::from("#![allow(dead_code, unexpected_cfgs)]\n#![cfg_attr(feature = \"g\", deny(clippy::todo))]\n");
    for (i, cfg) in CFGS.iter().enumerate() {
        out += &format!("#[cfg({cfg})]\nfn f{i}(o: Option<u8>) -> u8 {{\n    o.unwrap()\n}}\n");
    }
    out += "#[cfg_attr(feature = \"f\", allow(clippy::unwrap_used))]\nfn g(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n";
    for name in names {
        out += &format!("{name}\n");
    }
    out
}

impl Workspace {
    fn dir(&self, at: usize) -> String {
        if at == 0 && self.in_root { String::new() } else { format!("p{at}/") }
    }

    /// The dependencies of the package `at` that there are: one for each other package and kind of table.
    fn dependencies(&self, at: usize) -> Vec<(usize, &Dependency)> {
        let mut seen = BTreeSet::new();
        let own = self.packages[at].dependencies.iter().map(|d| (at + 1 + d.to, d)).filter(|(to, _)| *to < self.packages.len());
        own.filter(|(to, _)| seen.insert(*to)).collect()
    }

    fn manifest(&self, at: usize) -> String {
        let package = &self.packages[at];
        let mut out = format!("[package]\nname = \"p{at}\"\nversion = \"0.0.0\"\nedition = \"2021\"\nautobins = true\n");
        out += "[lints.clippy]\nunwrap_used = \"warn\"\ndoc_markdown = \"warn\"\n";
        if package.proc_macro {
            out += "[lib]\nproc-macro = true\n";
        }
        let there = self.dependencies(at);
        let mut values: Vec<String> = vec!["f".into(), "g".into()];
        for (to, d) in &there {
            let to_has = |name: usize| self.packages[*to].features[name].is_some();
            for (i, name) in FEATURES.iter().enumerate().take(2).filter(|(i, _)| to_has(*i)) {
                let _ = i;
                values.push(format!("p{to}/{name}"));
                if d.optional && TABLES[d.table] != "dev-dependencies" {
                    values.push(format!("p{to}?/{name}"));
                    values.push(format!("dep:p{to}"));
                }
            }
        }
        out += "[features]\n";
        let has = |value: &str| match FEATURES.iter().position(|f| *f == value) {
            Some(i) => package.features[i].is_some(),
            None => true,
        };
        for (name, of) in FEATURES.iter().zip(&package.features) {
            let Some(of) = of else { continue };
            let on: BTreeSet<&String> =
                of.iter().map(|&i| &values[usize::from(i) % values.len()]).filter(|v| has(v) && v != name).collect();
            out += &format!("{name} = {on:?}\n").replace('{', "[").replace('}', "]");
        }
        for (to, d) in &there {
            let asks: Vec<&str> =
                (0..2).filter(|i| d.asks >> i & 1 == 1 && self.packages[*to].features[*i].is_some()).map(|i| FEATURES[i]).collect();
            let path = if self.dir(at).is_empty() { format!("p{to}") } else { format!("../p{to}") };
            let optional = d.optional && TABLES[d.table] != "dev-dependencies";
            out += &format!(
                "[{}.p{to}]\npath = \"{path}\"\noptional = {optional}\ndefault-features = {}\nfeatures = {asks:?}\n",
                TABLES[d.table], !d.no_default
            );
        }
        for (kind, name, path, bit) in
            [("bin", "other", "src/bin/other.rs", 1), ("test", "t", "tests/t.rs", 2), ("example", "e", "examples/e.rs", 3)]
        {
            if let Some(needs) = package.needs.filter(|&i| package.features[i].is_some() && package.targets >> bit & 1 == 1) {
                out += &format!("[[{kind}]]\nname = \"{name}\"\npath = \"{path}\"\nrequired-features = [\"{}\"]\n", FEATURES[needs]);
            }
        }
        out
    }

    fn files(&self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        let members: Vec<String> = (0..self.packages.len()).map(|at| self.dir(at)).filter(|d| !d.is_empty()).collect();
        let mut root = format!("[workspace]\nresolver = \"{}\"\nmembers = {members:?}\n", self.resolver + 1);
        if let Some(bits) = self.defaults {
            let of: Vec<String> = (0..self.packages.len())
                .filter(|i| bits >> i & 1 == 1)
                .map(|i| self.dir(i))
                .map(|d| if d.is_empty() { ".".into() } else { d })
                .collect();
            if !of.is_empty() {
                root += &format!("default-members = {of:?}\n");
            }
        }
        for (at, package) in self.packages.iter().enumerate() {
            let dir = self.dir(at);
            files.insert(format!("{dir}Cargo.toml"), self.manifest(at));
            files.insert(format!("{dir}src/lib.rs"), code(&["#[cfg(feature = \"g\")]\nmod m;", "#[cfg(windows)]\nmod w;"]));
            files.insert(format!("{dir}src/m.rs"), "#[cfg(not(test))]\nfn m(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n".into());
            files.insert(format!("{dir}src/w.rs"), "fn w(o: Option<u8>) -> u8 {\n    o.unwrap()\n}\n".into());
            if let Some([first, second]) = package.head.map(|at| [at % 16, at / 16].map(|at| CFGS[usize::from(at) % CFGS.len()])) {
                // The first `cfg` that is off leaves the docs above it, and no level that is set below it.
                let head = format!("//! a_b\n#![cfg({first})]\n//! a_b\n#![cfg({second})]\n//! a_b\n#![allow(clippy::doc_markdown)]\n");
                files.insert(format!("{dir}tests/head.rs"), head + "fn main() {}\n");
            }
            for (i, target) in TARGETS.iter().enumerate().filter(|(i, _)| package.targets >> i & 1 == 1) {
                let _ = i;
                files.insert(format!("{dir}{target}"), code(&["fn main() {}"]));
            }
        }
        *files.entry("Cargo.toml".to_string()).or_default() += &root;
        files
    }

    /// The arguments that `flags` stand for.
    fn arguments(&self, flags: &[(u8, u8)]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (kind, value) in flags {
            let package = usize::from(*value) % self.packages.len();
            let feature = FEATURES[usize::from(value / 8) % 2];
            let more: Vec<String> = match kind {
                0 => vec!["--features".into(), feature.into()],
                1 => vec![format!("--features=p{package}/{feature}")],
                2 => vec!["--all-features".into()],
                3 => vec!["--no-default-features".into()],
                4 | 5 => vec!["-p".into(), format!("p{package}")],
                6 | 7 => vec!["--workspace".into()],
                8 => vec!["--workspace".into(), "--exclude".into(), format!("p{package}")],
                9 => vec!["--target".into(), HOST.into()],
                n => vec![
                    ["--lib", "--bins", "--tests", "--examples", "--benches", "--all-targets", "--bin=other"][usize::from(n - 10)].into(),
                ],
            };
            if !more.iter().any(|m| m.starts_with("--") && m != "--features" && m != "--exclude" && out.contains(m)) {
                out.extend(more);
            }
        }
        out
    }
}

/// The target that a run may name: one whose `std` is there, as it is this machine's.
const HOST: &str = if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") { "aarch64-apple-darwin" } else { "x86_64-apple-darwin" }
} else if cfg!(target_arch = "aarch64") {
    "aarch64-unknown-linux-gnu"
} else {
    "x86_64-unknown-linux-gnu"
};

fn workspace() -> Gen<Workspace> {
    let small = |max: u8| gens::u8_range(0..=max);
    let maybe = move |max: u8| gens::frequency([(1, gens::constant(None)), (1, gens::u8_range(0..=max).map(Some))]);
    let dependency = gens::tuple((small(2), small(6), small(1).map(|b| b == 1), small(1).map(|b| b == 1), small(3)));
    let dependency = dependency.map(|(to, table, optional, no_default, asks)| Dependency {
        to: usize::from(to),
        table: usize::from(table.saturating_sub(2)),
        optional,
        no_default,
        asks,
    });
    let feature = gens::frequency([(1, gens::constant(None)), (3, gens::vec(small(11), 0..=2).map(Some))]);
    let package = gens::tuple((gens::vec(dependency, 0..=3), gens::vec(feature, 3..=3), small(4), small(63), maybe(1), maybe(191)));
    let package = package.map(|(dependencies, features, proc_macro, targets, needs, head)| Package {
        dependencies,
        features,
        proc_macro: proc_macro == 4,
        targets,
        needs: needs.map(usize::from),
        head,
    });
    let flags = gens::vec(gens::vec(gens::tuple((small(16), small(31))), 0..=4), 2..=2);
    gens::tuple((gens::vec(package, 1..=4), small(2), small(1).map(|b| b == 1), maybe(15), flags)).map(
        |(packages, resolver, in_root, defaults, flags)| Workspace { packages, resolver: usize::from(resolver), in_root, defaults, flags },
    )
}

fn by_syntax(root: &Path, set: &[Configuration]) -> Result<(Report, Vec<Vec<usize>>), String> {
    lint_builds(&Dir::new(root), &Config::with_every_preview(), set, &mut Cache::default(), 2)
}

/// How a run is linted: [`by_syntax`], or with types.
type Lint = fn(&Path, &[Configuration]) -> Result<(Report, Vec<Vec<usize>>), String>;

/// What nagz finds in one run of each of `builds`, for each.
fn nagz(root: &Path, builds: &[Vec<String>], lint: Lint) -> Result<Vec<BTreeSet<Found>>, String> {
    let set: Result<Vec<Configuration>, String> = builds
        .iter()
        .enumerate()
        .map(|(i, args)| Ok(Configuration { name: i.to_string(), build: Build::from_args(args.clone())? }))
        .collect();
    let (report, of) = lint(root, &set?)?;
    assert_eq!(report.unchecked(), [], "everything here is known");
    let mut out = vec![BTreeSet::new(); builds.len()];
    for ((path, f), of) in report.findings.iter().zip(of) {
        for at in of {
            out[at].insert((path.clone(), f.line, f.lint.name().to_string()));
        }
    }
    Ok(out)
}

/// The finding that each piece of code has.
fn marks(found: BTreeSet<Found>) -> BTreeSet<Found> {
    found
        .into_iter()
        .map(|(path, line, lint)| (path, line, lint.trim_start_matches("clippy::").to_string()))
        .filter(|(.., lint)| lint == "unwrap_used" || lint == "doc_markdown")
        .collect()
}

/// What only one of the two finds is all that a failure prints of the findings.
fn same(ours: &BTreeSet<Found>, theirs: &BTreeSet<Found>, shown: &dyn Fn() -> String) {
    let [nagz, clippy] = [ours.difference(theirs), theirs.difference(ours)].map(Iterator::collect::<Vec<_>>);
    assert!(nagz.is_empty() && clippy.is_empty(), "only nagz: {nagz:?}\nonly clippy: {clippy:?}\nwith {}", shown());
}

/// Fails where nagz, by `lint`, finds something else than clippy in `workspace` with its flags.
fn compare(workspace: &Workspace, lint: Lint) {
    let files = workspace.files();
    let dir = Scratch::new("configured");
    dir.write(&files);
    let toolchain = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("rust-toolchain.toml"));
    std::fs::write(dir.0.join("rust-toolchain.toml"), toolchain.expect("rust-toolchain.toml")).expect("a file");
    let builds: Vec<Vec<String>> = workspace.flags.iter().map(|flags| workspace.arguments(flags)).collect();
    let shown = || format!("{files:#?}");
    let mut sound = Vec::new();
    for args in &builds {
        let theirs = clippy(&dir.0, &args.iter().map(String::as_str).collect::<Vec<_>>(), &[]);
        match (nagz(&dir.0, std::slice::from_ref(args), lint), theirs) {
            (Ok(ours), Ok(theirs)) => {
                let theirs = marks(theirs);
                same(&marks(ours[0].clone()), &theirs, &|| format!("{args:?} {}", shown()));
                sound.push((args.clone(), theirs));
            }
            (Err(why), Ok(theirs)) => assert!(theirs.is_empty(), "nagz refuses {args:?}, {why}:\n{files:#?}"),
            (Err(_), Err(_)) => {}
            (Ok(_), Err(why)) => panic!("cargo refuses {args:?} and nagz doesn't: {why}\n{files:#?}"),
        }
    }
    if sound.is_empty() {
        return;
    }
    let together = nagz(&dir.0, &sound.iter().map(|(args, _)| args.clone()).collect::<Vec<_>>(), lint).expect("each was taken");
    for ((args, theirs), ours) in sound.into_iter().zip(together) {
        same(&marks(ours), &theirs, &|| format!("in one run {args:?} {}", shown()));
    }
}

#[test]
fn nagz_with_cargo_s_flags_finds_what_clippy_finds_with_them() {
    tuned!(property(workspace(), |_cx, workspace: Workspace| compare(&workspace, by_syntax)), 12, 300, 105).max_shrink_trials(150).check();
}

#[cfg(feature = "types")]
mod types {
    use super::*;

    fn by_types(root: &Path, set: &[Configuration]) -> Result<(Report, Vec<Vec<usize>>), String> {
        let found = nagz::types::lint_builds_typed(
            root,
            &Config::with_every_preview(),
            set,
            &mut Cache::default(),
            &nagz::types::Resources { threads: 2, max_memory: None },
        );
        found.map(|(found, _)| found).map_err(|e| e.to_string())
    }

    /// `unwrap_used` is by the types then, so each finding says that rust-analyzer had that crate, with those features.
    #[test]
    fn with_types_too_nagz_finds_what_clippy_finds_with_cargo_s_flags() {
        tuned!(property(workspace(), |_cx, workspace: Workspace| compare(&workspace, by_types)), 3, 100, 1105)
            .max_shrink_trials(40)
            .check();
    }
}
