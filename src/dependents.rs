//! Which packages a change reaches through macros alone: a macro of a package may use a name of a crate that calls it, so when what it
//! writes changes, so may the findings of each package that depends on that one ([`crate::macros`] reads them for a full run).

use crate::files::{Files, named_in};
use crate::library_macros::exported_by;
use crate::macros::{is_proc, library};
use crate::manifest;
use crate::needed::dependencies;
use crate::syntax::uses::macros::all_said;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use toml::Value;

/// The changed files whose macros say something else on the two sides.
#[derive(Default)]
struct Differ<'c> {
    /// Those whose `macro_rules!` do.
    rules: Vec<&'c Path>,
    /// Those where only what a proc macro writes would, if they are code of one.
    code: Vec<&'c Path>,
    /// Whether one of them exports another definition: what it does with what a call gives it may differ, and so may the findings in the call.
    exports: bool,
    /// The packages where a manifest changed or a file came or went: whether they have a library may differ.
    touched: BTreeSet<PathBuf>,
}

impl<'c> Differ<'c> {
    fn find(sides: [&dyn Files; 2], changed: &'c [PathBuf], package_of: &dyn Fn(&Path) -> PathBuf) -> Differ<'c> {
        let mut out = Differ::default();
        for path in changed {
            if is_manifest(path) {
                out.touched.extend(path.parent().map(Path::to_path_buf));
            } else if path.extension().is_some_and(|e| e == "rs") {
                let texts = sides.map(|side| side.text(path));
                if texts.iter().any(Option::is_none) {
                    out.touched.insert(package_of(path));
                }
                let [before, after] = texts.map(Option::unwrap_or_default);
                let exports = before != after && exported_by(&before) != exported_by(&after);
                out.exports |= exports;
                let [was, now] = [before, after].map(|text| all_said(&text));
                if exports || was.0 != now.0 {
                    out.rules.push(path);
                } else if was.1 != now.1 {
                    out.code.push(path);
                }
            }
        }
        out
    }

    fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.code.is_empty() && self.touched.is_empty()
    }
}

/// A package on one side.
struct Package {
    /// The directories of those that it depends on by a path.
    named: Vec<PathBuf>,
    is_proc: bool,
    /// Its library may have a file whose rules, or whose code, differs.
    rules: bool,
    code: bool,
    /// The directory of its library, when it is one of [`Differ::touched`].
    library: Option<PathBuf>,
}

fn is_manifest(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "Cargo.toml")
}

fn packages(side: &dyn Files, differ: &Differ<'_>, package_of: &dyn Fn(&Path) -> PathBuf) -> BTreeMap<PathBuf, Package> {
    let root = side.root();
    let read = |path: &Path| side.text(path).map_or_default(|text| manifest::table(&text));
    let of_root = read(&root.join("Cargo.toml"));
    let one = |path: &PathBuf| {
        let (doc, dir) = (read(path), path.parent().unwrap_or(root));
        // A library may be elsewhere than in its package.
        let of_lib = doc.get("lib").and_then(|lib| lib.get("path")).and_then(Value::as_str);
        let of_lib = of_lib.and_then(|p| Some(named_in(dir, p).parent()?.to_path_buf()));
        let has = |path: &&Path| package_of(path) == dir || of_lib.as_ref().is_some_and(|of_lib| path.starts_with(of_lib));
        let package = Package {
            named: dependencies(&doc, dir, &of_root, root).into_iter().map(|(to, _)| to).collect(),
            is_proc: is_proc(&doc),
            rules: differ.rules.iter().any(has),
            code: differ.code.iter().any(has),
            library: if differ.touched.contains(dir) { library(dir, side) } else { None },
        };
        (dir.to_path_buf(), package)
    };
    side.paths().iter().filter(|p| is_manifest(p)).map(one).collect()
}

/// The packages of `of` whose code a proc macro may be written with, and that has some that differs.
fn of_proc_macros(of: &BTreeMap<PathBuf, Package>) -> BTreeSet<PathBuf> {
    let mut todo: Vec<&PathBuf> = of.iter().filter(|(_, p)| p.is_proc).map(|(dir, _)| dir).collect();
    let mut seen: HashSet<&PathBuf> = todo.iter().copied().collect();
    let mut out = BTreeSet::new();
    while let Some(dir) = todo.pop() {
        let Some(package) = of.get(dir) else { continue };
        todo.extend(package.named.iter().filter(|to| seen.insert(to)));
        if package.code {
            out.insert(dir.clone());
        }
    }
    out
}

/// The packages that depend by a path, themselves or through others, on one whose macros say something else on the two `sides`, for
/// the files `changed`, and whether what such a macro does with what it is given may be another. All manifests are read, but only when a macro may differ.
pub(crate) fn dependents(sides: [&dyn Files; 2], changed: &[PathBuf], package_of: &dyn Fn(&Path) -> PathBuf) -> (BTreeSet<PathBuf>, bool) {
    if sides.iter().all(|side| side.paths().iter().filter(|p| is_manifest(p)).nth(1).is_none()) {
        return (BTreeSet::new(), false);
    }
    let differ = Differ::find(sides, changed, package_of);
    if differ.is_empty() {
        return (BTreeSet::new(), false);
    }
    let both = sides.map(|side| packages(side, &differ, package_of));
    // The packages that name each, on either side.
    let mut from: BTreeMap<&Path, BTreeSet<&Path>> = BTreeMap::new();
    let mut todo: Vec<PathBuf> = Vec::new();
    for side in &both {
        for (dir, package) in side {
            for to in &package.named {
                from.entry(to).or_default().insert(dir);
            }
            if package.rules {
                todo.push(dir.clone());
            }
        }
        todo.extend(of_proc_macros(side));
    }
    let library = |side: &BTreeMap<PathBuf, Package>, dir: &PathBuf| {
        side.get(dir).map(|p| (p.library.clone(), p.is_proc, p.named.iter().cloned().collect::<BTreeSet<_>>()))
    };
    todo.extend(differ.touched.iter().filter(|dir| library(&both[0], dir) != library(&both[1], dir)).cloned());
    let mut out = BTreeSet::new();
    while let Some(dir) = todo.pop() {
        let by = from.get(dir.as_path()).into_iter().flatten().map(|by| by.to_path_buf());
        todo.extend(by.filter(|by| out.insert(by.clone())));
    }
    // A manifest may name another library too, or a file of one may be gone.
    (out, differ.exports || !differ.touched.is_empty())
}
