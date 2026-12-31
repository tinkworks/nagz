//! The `macro_rules!` of the libraries that a package depends on: those of the tree's other packages, and those that cargo put in its own
//! directory ([`crate::outside`]). clippy says nothing of what such a macro writes itself, and lints what the call gives it as it lints
//! what the call of a macro of the crate gives.
//!
//! Only what has a `#[macro_export]` counts, by its library's name (`cfg_if::cfg_if!`) or by a `use` of that in the calling file. Nothing here
//! runs cargo or asks the network: of a library whose source isn't there, no macro is known, and its calls are left alone.

use crate::Cache;
use crate::expansion::rules::Body;
use crate::expansion::{Given, InLibrary, Shelf as Rules, defined};
use crate::files::Files;
use crate::macros::rust_files_in;
use crate::maybe_std::{self, Dependencies, Library};
use crate::modtree::{Scoped, summarize};
use crate::needed::Whole;
use crate::outside;
use crate::reexports::{Manifests, has_word, imports};
use crate::shared_macros::called;
use crate::targets::targets;
use crate::tree::on_threads;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use toml::{Table, Value};

/// The macros of std's, sorted, which few libraries give a name of: a call of one by its name alone is no reason to look for a library.
pub(crate) const OF_STD: &[&str] = &[
    "addr_of",
    "addr_of_mut",
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "global_asm",
    "include",
    "include_bytes",
    "include_str",
    "is_x86_feature_detected",
    "line",
    "macro_rules",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "pin",
    "print",
    "println",
    "ready",
    "stringify",
    "thread_local",
    "todo",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
    "yield",
];

/// A macro that a library exports.
struct Macro {
    /// The definition, without its attributes. `None` where it isn't known which one the name has.
    text: Option<String>,
    /// `#[macro_export(local_inner_macros)]`: the calls in what it writes are of its library's macros first.
    inner: bool,
    /// Its rules, once a file calls it.
    read: OnceLock<Option<Arc<Body>>>,
}

/// What a library exports, by name.
#[derive(Default)]
pub(crate) struct Exported {
    macros: BTreeMap<String, Macro>,
    /// The library's edition.
    year: u16,
}

impl Exported {
    /// Of the library of the package in `dir`, one of `files`, whose edition is `year`.
    fn of(dir: &Path, files: &dyn Files, year: u16) -> Exported {
        let root = targets(dir, files).into_iter().find(|t| t.lib).map(|t| t.root);
        // As [`crate::macros::library`] has it.
        let below = root.as_ref().map(|root| root.parent().unwrap_or(Path::new("")));
        let mut found: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
        let mut unsure: HashSet<String> = HashSet::new();
        let (mut texts, mut of_root) = (Vec::new(), None);
        for path in below.map_or_default(|below| rust_files_in(below, files)) {
            let Some(text) = files.text(&path) else { continue };
            if text.contains("macro_export") {
                texts.push(text);
            } else if Some(&path) == root.as_ref() {
                of_root = Some(text);
            }
        }
        // The root may give another macro one of the names, which is read last: most don't have one of them, and needn't be parsed.
        let exported: Vec<&str> = texts.iter().flat_map(|text| defined(text)).collect();
        let of_root = of_root.filter(|text| exported.iter().any(|name| has_word(text, name)));
        for text in texts.iter().chain(&of_root) {
            let mut read: HashMap<String, usize> = HashMap::new();
            for item in summarize(text).scopes.items {
                match item {
                    Scoped::Rules { name, at, exported, .. } => {
                        *read.entry(name.clone()).or_default() += 1;
                        let (from, to) = (at.start as usize, at.end as usize);
                        if exported && let (Some(before), Some(own)) = (text.get(..from), text.get(from..to)) {
                            let inner = before.rfind("macro_export").is_some_and(|at| before[at..].contains("local_inner_macros"));
                            found.entry(name).or_default().push((own.to_string(), inner));
                        }
                    }
                    // Another library's macro, or a proc macro, by the same name.
                    Scoped::Use { path, name: Some(name), .. }
                        if !path.first().is_some_and(|first| matches!(first.as_str(), "crate" | "self" | "super")) =>
                    {
                        unsure.insert(name);
                    }
                    _ => {}
                }
            }
            // One that another macro writes or takes isn't read.
            let mut there: HashMap<&str, usize> = HashMap::new();
            defined(text).for_each(|name| *there.entry(name).or_default() += 1);
            let more = there.into_iter().filter(|(name, times)| read.get(*name).copied().unwrap_or_default() < *times);
            unsure.extend(more.map(|(name, _)| name.to_string()));
        }
        let one = |(name, mut all): (String, Vec<(String, bool)>)| {
            all.dedup();
            // The code compiles, so one under a `cfg` is there. Of two, a `cfg` picks one.
            let (text, inner) = all.pop().filter(|_| all.is_empty() && !unsure.contains(&name)).unzip();
            (name, Macro { text, inner: inner == Some(true), read: OnceLock::new() })
        };
        Exported { macros: found.into_iter().map(one).collect(), year }
    }
}

/// The definitions that a file with the text `text` exports, for a change to compare.
pub(crate) fn exported_by(text: &str) -> Vec<String> {
    if !text.contains("macro_export") {
        return Vec::new();
    }
    let of_item = |item: &Scoped| match item {
        Scoped::Rules { at, exported: true, .. } => text.get(at.start as usize..at.end as usize).map(String::from),
        _ => None,
    };
    let read = || summarize(text).scopes.items.iter().filter_map(of_item).collect();
    // On a worker, whose stack is deep enough for a parse.
    on_threads(&[()], 1, |()| read()).pop().unwrap_or_default()
}

/// The edition that the manifest `doc` says, whose workspace's is `root`.
fn edition(doc: &Table, root: Option<&Table>) -> u16 {
    let own = doc.get("package").and_then(|p| p.get("edition"));
    let of_root = || root?.get("workspace")?.get("package")?.get("edition")?.as_str();
    let said =
        own.and_then(|own| own.as_str().or_else(|| own.get("workspace").and_then(Value::as_bool).filter(|is| *is).and_then(|_| of_root())));
    said.and_then(|year| year.parse().ok()).unwrap_or(2015)
}

/// The libraries that a package may name, each by the name that its code has for it. One that may be several isn't there.
type Named = BTreeMap<String, Library>;

/// The macros that the files of the tree export.
#[derive(Default)]
pub(crate) struct OfTree<'a> {
    pub(crate) names: HashSet<&'a str>,
    /// The files that have one.
    pub(crate) files: Vec<&'a Path>,
}

type Shelf = Arc<OnceLock<Exported>>;

/// The macros of the libraries of a run's packages, each library read once and only when a file may call one of them.
pub(crate) struct Libraries<'a> {
    files: &'a Whole<'a>,
    manifests: Mutex<(Dependencies<'a>, Manifests<'a>)>,
    named: Mutex<HashMap<PathBuf, Arc<Named>>>,
    exported: Mutex<HashMap<Library, Shelf>>,
    /// See [`Libraries::outside`].
    outside: OnceLock<String>,
    /// A hash of that, and of what the manifest of each package says.
    said: Mutex<HashMap<PathBuf, Arc<str>>>,
}

/// What `of` guards: a worker that panicked ends the run.
fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The names of the macros that a file with the text `text` may call, but for std's.
pub(crate) fn names_called(text: &str) -> BTreeSet<&str> {
    called(text).filter(|name| !OF_STD.contains(name)).collect()
}

/// The macros of libraries that one file may call.
pub(crate) struct Calls {
    /// The package that the file is of.
    package: PathBuf,
    /// The names of the macros that it may call, but for std's.
    names: BTreeSet<String>,
    /// What its findings by them hang on beside its text: which libraries there are, and what those of the tree export by these names.
    pub(crate) key: Arc<str>,
    /// Whether a library of the tree may have one of them.
    pub(crate) of_tree: bool,
}

/// A library by the name that a file has for it, what it exports, and which of that the file may need.
struct Shelved {
    library: String,
    exported: Shelf,
    names: BTreeSet<String>,
}

/// The macros of libraries that a file may call, for as long as their texts are lent out.
#[derive(Default)]
pub(crate) struct Lent(Vec<Shelved>);

impl Lent {
    pub(crate) fn given(&self) -> Vec<Given<'_>> {
        let mut out = Vec::new();
        for Shelved { library, exported, names } in &self.0 {
            let Some(exported) = exported.get() else { continue };
            for (name, of) in exported.macros.iter().filter(|(name, _)| names.contains(*name)) {
                let library = Some(InLibrary { name: library, year: exported.year, inner: of.inner, read: Rules(&of.read) });
                out.push(Given { name, scope: 0..u32::MAX, by: None, text: of.text.as_deref(), library });
            }
        }
        out
    }
}

/// The names in `text` that may be a library's which has one of the macros `names`: what is before `::` in the path of a call of one, and each word
/// of a `use` that may bring one in. A scan that may give more: all of a library's files are read for one that is among them.
fn may_be_libraries<'t>(text: &'t str, names: &BTreeSet<String>) -> HashSet<&'t str> {
    let is_other = |c: char| !(c == '_' || c.is_alphanumeric());
    let last_word = |text: &'t str| text.rsplit(is_other).next().unwrap_or_default();
    let mut out = HashSet::new();
    for (at, _) in text.match_indices('!') {
        let before = text[..at].trim_end();
        let name = last_word(before);
        let path = before[..before.len() - name.len()].trim_end().strip_suffix("::");
        if let Some(path) = path.filter(|_| names.contains(name)) {
            out.insert(last_word(path.trim_end()));
        }
    }
    for import in imports(text) {
        let words = || import.split(is_other);
        if import.contains('*') || words().any(|word| names.contains(word)) {
            out.extend(words());
        }
    }
    out
}

/// `names` and those that the macros of these names call, where `texts` has what the macro of a name is.
fn with_called<'t>(names: impl IntoIterator<Item = &'t str>, texts: &dyn Fn(&str) -> Vec<&'t str>) -> BTreeSet<&'t str> {
    let mut out: BTreeSet<&str> = names.into_iter().filter(|name| !texts(name).is_empty()).collect();
    let mut todo: Vec<&str> = out.iter().copied().collect();
    while let Some(name) = todo.pop() {
        let more = texts(name).into_iter().flat_map(called);
        todo.extend(more.filter(|name| !texts(name).is_empty() && out.insert(name)));
    }
    out
}

impl<'a> Libraries<'a> {
    pub(crate) fn new(files: &'a Whole<'a>) -> Libraries<'a> {
        Libraries {
            files,
            manifests: Mutex::new((Dependencies::new(files, files.cargo_home.clone(), BTreeSet::new()), Manifests::new(files))),
            named: Mutex::default(),
            exported: Mutex::default(),
            outside: OnceLock::new(),
            said: Mutex::default(),
        }
    }

    /// The macros of libraries that a file which calls the macros `own` ([`names_called`]), of the package in the directory `package`, may call by itself or in what the
    /// macros with the texts `given` write. When `of_tree` is known, the package's libraries that export one are read, and only for a name that is there.
    /// `None` when it calls nothing but std's.
    pub(crate) fn calls<'t>(
        &self,
        package: &Path,
        own: impl IntoIterator<Item = &'t str>,
        given: &'t [Given<'_>],
        of_tree: Option<&OfTree<'_>>,
    ) -> Option<Calls> {
        let by_given = given.iter().filter_map(|given| given.text).flat_map(names_called);
        let names: BTreeSet<&str> = own.into_iter().chain(by_given).collect();
        if names.is_empty() {
            return None;
        }
        let said = self.said(package);
        let may_be_there = of_tree.is_none_or(|all| names.iter().any(|name| all.names.contains(name)));
        let named = if may_be_there { self.named(package) } else { Arc::default() };
        let of_the_tree = named.iter().filter(|(_, of)| self.may_export(of, of_tree));
        let shelves: Vec<(&str, Shelf)> = of_the_tree.map(|(name, of)| (name.as_str(), self.exported(of))).collect();
        let exported = || shelves.iter().filter_map(|(library, shelf)| Some((*library, shelf.get()?)));
        let texts =
            |name: &str| exported().filter_map(|(_, all)| Some(all.macros.get(name)?.text.as_deref().unwrap_or_default())).collect();
        // By the library too, as code names it: another one may have the same macro, and one that isn't sure is left alone.
        let mut of_macros = Vec::new();
        for name in with_called(names.iter().copied(), &texts) {
            let of_name = exported().filter_map(|(library, all)| Some((library, all.year, all.macros.get(name)?)));
            of_macros.extend(of_name.map(|(library, year, of)| (library, name, year, of.inner, of.text.as_deref())));
        }
        // Few files call a macro of the tree's, and the others of a package have one key together.
        let of_tree = !of_macros.is_empty();
        let key = if of_tree { Cache::bytes_key(format!("{said}\n{of_macros:?}").as_bytes()).into() } else { said };
        let names = names.iter().map(ToString::to_string).collect();
        Some(Calls { package: package.to_path_buf(), names, key, of_tree })
    }

    /// The macros that `calls` may be of, in a file that has the texts `texts`. On a worker, whose stack is deep enough for a parse.
    pub(crate) fn lent(&self, calls: &Calls, text: &str, given: &[Given<'_>]) -> Lent {
        let mut out = Vec::new();
        let texts = [text].into_iter().chain(given.iter().filter_map(|given| given.text));
        let named: HashSet<&str> = texts.flat_map(|text| may_be_libraries(text, &calls.names)).collect();
        if named.is_empty() {
            return Lent(out);
        }
        for (library, of) in self.named(&calls.package).iter() {
            if !named.contains(library.as_str()) {
                continue;
            }
            let shelf = self.exported(of);
            let Some(exported) = shelf.get() else { continue };
            let texts = |name: &str| -> Vec<&str> {
                exported.macros.get(name).map(|of| of.text.as_deref().unwrap_or_default()).into_iter().collect()
            };
            let names = with_called(calls.names.iter().map(String::as_str), &texts);
            let names: BTreeSet<String> = names.into_iter().map(String::from).collect();
            if !names.is_empty() {
                out.push(Shelved { library: library.clone(), exported: Arc::clone(&shelf), names });
            }
        }
        Lent(out)
    }

    fn named(&self, package: &Path) -> Arc<Named> {
        if let Some(known) = locked(&self.named).get(package) {
            return Arc::clone(known);
        }
        let of_package = {
            let (dependencies, manifests) = &mut *locked(&self.manifests);
            dependencies.of_package(package, manifests)
        };
        let one = |(name, of): (String, maybe_std::Named)| {
            let mut all = of.all.into_iter();
            all.next().filter(|_| !of.missing && all.next().is_none()).map(|library| (name, library))
        };
        let named = Arc::new(of_package.into_iter().filter_map(one).collect::<Named>());
        locked(&self.named).insert(package.to_path_buf(), Arc::clone(&named));
        named
    }

    /// Whether `library` is one of the tree's that may export a macro, where `of_tree` says which files do. To know that of one whose manifest
    /// says where its root is, it is read.
    fn may_export(&self, library: &Library, of_tree: Option<&OfTree<'_>>) -> bool {
        let Library::Tree(dir) = library else { return false };
        let Some(of_tree) = of_tree else { return true };
        let has_a_path = || locked(&self.manifests).1.of(dir).get("lib").is_some_and(|lib| lib.get("path").is_some());
        of_tree.files.iter().any(|file| file.starts_with(dir)) || has_a_path()
    }

    fn exported(&self, library: &Library) -> Shelf {
        let shelf = Arc::clone(locked(&self.exported).entry(library.clone()).or_default());
        shelf.get_or_init(|| match library {
            Library::Tree(dir) => {
                let year = {
                    let (_, manifests) = &mut *locked(&self.manifests);
                    let root = manifests.of(self.files.root()).clone();
                    edition(manifests.of(dir), Some(&root))
                };
                Exported::of(dir, self.files, year)
            }
            Library::Outside(package) => {
                let source = locked(&self.manifests).0.source(*package);
                let read = source.as_ref().and_then(|source| Some(Exported::of(&source.dir, source.files()?, edition(&source.doc, None))));
                read.unwrap_or_default()
            }
        });
        shelf
    }

    /// Which packages the lock has, which of them cargo's directory has, and what the root's manifest says.
    fn outside(&self) -> &str {
        self.outside.get_or_init(|| {
            let lock = self.files.text(&self.files.root().join("Cargo.lock")).unwrap_or_default();
            let there = self.files.cargo_home.as_deref().map_or_default(|home| outside::there(&lock, home));
            let root = self.files.text(&self.files.root().join("Cargo.toml")).unwrap_or_default();
            Cache::bytes_key(format!("{lock}\n{there}\n{root}").as_bytes())
        })
    }

    fn said(&self, package: &Path) -> Arc<str> {
        let text = || self.files.text(&package.join("Cargo.toml")).unwrap_or_default();
        let read = || Cache::bytes_key(format!("{}\n{}", self.outside(), text()).as_bytes()).into();
        Arc::clone(locked(&self.said).entry(package.to_path_buf()).or_insert_with(read))
    }
}

#[cfg(test)]
mod tests {
    use super::{Exported, edition};
    use crate::crate_lints::tests::{found, found_here};
    use crate::{Cache, Config, Lint, Memory, lint_files};
    use std::path::{Path, PathBuf};

    const ROOT: &str = "[package]\nname = \"a\"\nedition = \"2024\"\n[dependencies]\nout-side = { path = \"lib\" }\n\
                        [lints.clippy]\nrestriction = \"warn\"\n";
    const LIBRARY: &str = "[package]\nname = \"out-side\"\nedition = \"2021\"\n";
    const MACROS: &str = include_str!("../tests/library-macros/lib.rs.txt");
    const CALLS: &str = include_str!("../tests/library-macros/calls.rs.txt");

    fn crate_with<'t>(library: &'t str, calls: &'t str) -> [(&'t str, &'t str); 4] {
        [("Cargo.toml", ROOT), ("lib/Cargo.toml", LIBRARY), ("lib/src/lib.rs", library), ("src/lib.rs", calls)]
    }

    /// The lines of `src/lib.rs` where a call of `calls` gives a `01` that is a constant of the crate then.
    fn zeros(library: &str, calls: &str) -> Vec<String> {
        let all = found(&crate_with(library, calls), Lint::ZeroPrefixedLiteral).into_iter();
        all.filter_map(|at| at.strip_prefix("src/lib.rs:").map(String::from)).collect()
    }

    const PASS: &str = "#[macro_export]\nmacro_rules! pass { ($($t:tt)*) => { $($t)* } }\n";
    const GIVEN: &str = "{ pub const A: u8 = 01; }\n";

    /// Each `//~` is where clippy 1.100.1 has the lint, run on these two files (2026-12-31).
    #[test]
    fn a_library_s_macro_has_the_findings_that_clippy_has() {
        let mut lints: Vec<Lint> = Vec::new();
        for (line, text) in CALLS.lines().zip(1..).filter_map(|(text, line)| Some((line, text.split_once("//~ ")?.1))) {
            for name in text.split_whitespace() {
                let lint = Lint::ALL.iter().copied().find(|l| l.name() == format!("clippy::{name}")).expect(name);
                let there = found(&crate_with(MACROS, CALLS), lint);
                assert!(there.contains(&format!("src/lib.rs:{line}")), "{line}: {name}: {there:?}");
                lints.push(lint);
            }
        }
        lints.sort_unstable();
        lints.dedup();
        for lint in lints {
            let name = lint.name().trim_start_matches("clippy::");
            let marked = |text: &str| text.split_once("//~ ").is_some_and(|(_, names)| names.split_whitespace().any(|n| n == name));
            let more = found(&crate_with(MACROS, CALLS), lint).into_iter().filter(|at| {
                let line = at.strip_prefix("src/lib.rs:").and_then(|line| line.parse::<usize>().ok());
                line.is_some_and(|line| !marked(CALLS.lines().nth(line - 1).unwrap_or_default()))
            });
            assert_eq!(more.collect::<Vec<_>>(), [""; 0], "{name}");
        }
    }

    #[test]
    fn a_library_s_macro_is_known_by_its_path_and_by_a_use() {
        for call in ["out_side::pass! ", "::out_side::pass! ", "use out_side::pass; pass! ", "use out_side::*; pass! "] {
            assert_eq!(zeros(PASS, &format!("{call}{GIVEN}")), ["1"], "{call}");
        }
        let inside = |uses: &str, call: &str| zeros(PASS, &format!("{uses} mod m {{ {call} {GIVEN} }}\n"));
        assert_eq!(inside("use out_side::pass;", "use super::*; pass!"), ["1"]);
        // rustc finds no macro by the name there.
        assert_eq!(inside("use out_side::pass;", "pass!"), [""; 0]);
    }

    /// What another thing may have the name of is left alone.
    #[test]
    fn a_call_that_may_be_of_another_macro_is_left_alone() {
        for before in [
            "mod out_side { macro_rules! pass { ($($t:tt)*) => {} } pub(crate) use pass; }\n",
            "use std::fmt as out_side;\n",
            "#[cfg(x)]\nuse std::fmt as out_side;\n",
        ] {
            assert_eq!(zeros(PASS, &format!("{before}out_side::pass! {GIVEN}")), [""; 0], "{before}");
        }
        // Nor is one looked for by a name that a `use` here gives it.
        assert_eq!(zeros(PASS, &format!("use out_side::pass as p; p! {GIVEN}")), [""; 0]);
        for before in ["use other::*; use out_side::*;", "#[cfg(x)] use out_side::pass;", "use other::pass;"] {
            assert_eq!(zeros(PASS, &format!("{before} pass! {GIVEN}")), [""; 0], "{before}");
        }
        // The file's own comes first.
        let own = format!("use out_side::*;\nmacro_rules! pass {{ ($($t:tt)*) => {{}} }}\npass! {GIVEN}");
        assert_eq!(zeros(PASS, &own), [""; 0]);
    }

    #[test]
    fn only_what_a_library_exports_and_what_is_sure_is_known() {
        let call = format!("out_side::pass! {GIVEN}");
        let drops = "macro_rules! pass { ($($t:tt)*) => {} }\n";
        for (library, want) in [
            (PASS.to_string(), true),
            // Its code compiles, so the one that there is is there.
            (format!("#[cfg(feature = \"x\")]\n{PASS}"), true),
            (format!("#[cfg(feature = \"x\")]\nmod m {{ {PASS} }}\n"), true),
            (format!("{PASS}mod tests {{ {drops} }}\n"), true),
            (PASS.replace("#[macro_export]\n", ""), false),
            (format!("#[cfg(x)]\n{PASS}#[cfg(not(x))]\n#[macro_export]\n{drops}"), false),
            (format!("{PASS}macro_rules! make {{ () => {{ #[macro_export] {} }} }}\n", drops.replace('$', "$$")), false),
            (format!("{PASS}pub use other::pass;\n"), false),
            (format!("{PASS}pub use crate::pass as again;\n"), true),
        ] {
            assert_eq!(!zeros(&library, &call).is_empty(), want, "{library}");
        }
        // A library in more than one file, and one before edition 2018 that calls it.
        let mut files = crate_with("mod m;\n", &call).to_vec();
        files.push(("lib/src/m.rs", PASS));
        assert_eq!(found(&files, Lint::ZeroPrefixedLiteral), ["src/lib.rs:1"]);
        files[0].1 = "[package]\nname = \"a\"\nedition = \"2015\"\n[dependencies]\nout-side = { path = \"lib\" }\n";
        assert_eq!(found(&files, Lint::ZeroPrefixedLiteral), [""; 0]);
    }

    /// The modules that a library's `cfg_if!` writes have their place in the module tree.
    #[test]
    fn what_a_file_exports_is_its_definitions_alone() {
        let private = PASS.replace("#[macro_export]\n", "").replace("pass", "own");
        assert_eq!(super::exported_by(&format!("//! A text.\n{private}{PASS}")), [PASS.trim_start_matches("#[macro_export]\n").trim_end()]);
        assert_eq!(super::exported_by(&private), [""; 0]);
    }

    #[test]
    fn a_module_that_a_library_s_macro_writes_has_the_levels_above_it() {
        let library = "#[macro_export]\nmacro_rules! pick { ($(if #[cfg($m:meta)] { $($t:item)* })*) => { $($(#[cfg($m)] $t)*)* } }\n";
        let (off, here) = if cfg!(windows) { ("unix", "windows") } else { ("windows", "unix") };
        let calls = format!(
            "out_side::pick! {{\n    if #[cfg({here})] {{ #[allow(clippy::unwrap_used)] mod a; mod b; }}\n    if #[cfg({off})] {{ mod c; }}\n}}\n"
        );
        let one = "pub fn f(o: Option<u8>) -> u8 { o.unwrap() }\n";
        let mut files = crate_with(library, &calls).to_vec();
        files.extend([("src/a.rs", one), ("src/b.rs", one), ("src/c.rs", one)]);
        assert_eq!(found_here(&files, Lint::UnwrapUsed), ["src/b.rs:1"]);
    }

    /// `disallowed-names` of `clippy.toml` are names that a lint is about, wherever a call gives them.
    #[test]
    fn a_configured_name_that_a_call_gives_is_found() {
        let library = "#[macro_export]\nmacro_rules! bind { ($n:ident) => { pub fn f() { let $n = 1; g($n); } } }\n";
        let mut files = crate_with(library, "out_side::bind!(widget);\n").to_vec();
        assert_eq!(found(&files, Lint::DisallowedNames), [""; 0]);
        files.push(("clippy.toml", "disallowed-names = [\"widget\"]\n"));
        assert_eq!(found(&files, Lint::DisallowedNames), ["src/lib.rs:1"]);
    }

    #[test]
    fn a_library_is_looked_for_by_what_a_call_or_a_use_names() {
        let names = ["pass".to_string()].into();
        for (text, want) in [
            ("a::pass!()", true),
            ("::a :: pass ! ()", true),
            ("use a::pass;", true),
            ("use { b::c, a::* };", true),
            ("a::other!()", false),
            ("use a::other;", false),
            ("a::pass()", false),
            ("aa::pass!()", false),
        ] {
            assert_eq!(super::may_be_libraries(text, &names).contains("a"), want, "{text}");
        }
    }

    /// The cache has the names in the file's outline: a run that reads them there must have those that the text has.
    #[test]
    fn an_outline_has_the_macros_that_its_file_calls() {
        let calls = "fn f() { println!(); a::one!(); two! {} }\n";
        // Of the second, the attributes say that no build has it, and its outline has no items.
        for text in [calls.to_string(), format!("#![cfg(miri)]\n{calls}")] {
            assert_eq!(crate::outline::outline(&text, 2024).calls, ["one", "two"], "{text}");
        }
    }

    /// Review of #332: the same macro in another package, or one that isn't sure any more, is another answer though no text of it changes.
    #[test]
    fn a_cached_answer_knows_whose_a_macro_is_and_whether_it_is_sure() {
        let package = |name: &str, more: &str| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n[dependencies]\n{more}");
        let manifests = [
            ("Cargo.toml", package("c", "a = { path = \"a\" }\n") + "[lints.clippy]\nzero_prefixed_literal = \"warn\"\n"),
            ("a/Cargo.toml", package("a", "b = { path = \"../b\" }\n")),
            ("b/Cargo.toml", package("b", "")),
            ("src/lib.rs", format!("a::pass! {GIVEN}")),
        ];
        let run = |a: &str, b: &str, cache: &mut Cache| -> Vec<String> {
            let texts = [("a/src/lib.rs", a.to_string()), ("b/src/lib.rs", b.to_string())];
            let files = manifests.iter().chain(&texts).map(|(path, text)| (PathBuf::from(path), text.clone().into_bytes()));
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), cache, 1);
            let zeros = report.findings.iter().filter(|(_, f)| f.lint == Lint::ZeroPrefixedLiteral);
            zeros.map(|(path, f)| format!("{path}:{}", f.line)).collect()
        };
        let unsure = [format!("{PASS}mod m {{ pub use other::pass; }}\n"), format!("/// `macro_rules! pass`\npub fn f() {{}}\n{PASS}")];
        let without = [("pub use b::pass;\n", PASS), (&unsure[0], ""), (&unsure[1], "")];
        for (a, b) in without {
            let mut cache = Cache::default();
            // Each twice: made, and from the cache.
            for _ in 0..2 {
                assert_eq!(run(a, b, &mut cache), [""; 0], "{a}");
                assert_eq!(run(PASS, "", &mut cache), ["src/lib.rs:1"], "{a}");
            }
        }
    }

    /// A library whose root is in no directory of its package.
    #[test]
    fn a_cached_answer_knows_a_macro_whose_library_s_manifest_has_a_path() {
        let library = format!("{LIBRARY}[lib]\npath = \"../shared/lib.rs\"\n");
        let run = |rule: &str, cache: &mut Cache| {
            let text = PASS.replace("$($t)* }", &format!("{rule} }}"));
            let calls = format!("out_side::pass! {GIVEN}");
            let files = [("Cargo.toml", ROOT), ("lib/Cargo.toml", &library), ("shared/lib.rs", &text), ("src/lib.rs", &calls)];
            let files = files.map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
            let report = lint_files(&Memory::new(files), &Config::with_every_preview(), cache, 1);
            report.findings.iter().filter(|(path, f)| path == "src/lib.rs" && f.lint == Lint::ZeroPrefixedLiteral).count()
        };
        let mut cache = Cache::default();
        assert_eq!(["", "$($t)*", "", "$($t)*"].map(|rule| run(rule, &mut cache)), [0, 1, 0, 1]);
    }

    #[test]
    fn an_edition_may_be_the_workspace_s() {
        let table = |text: &str| crate::manifest::table(text);
        let root = table("[workspace.package]\nedition = \"2021\"\n");
        assert_eq!(edition(&table("[package]\nedition.workspace = true\n"), Some(&root)), 2021);
        assert_eq!(edition(&table("[package]\nedition = \"2018\"\n"), Some(&root)), 2018);
        assert_eq!(edition(&table("[package]\n"), Some(&root)), 2015);
    }

    #[test]
    fn a_library_s_own_calls_are_told_by_its_attribute() {
        let text = "#[macro_export]\nmacro_rules! a { () => {} }\n#[macro_export(local_inner_macros)]\nmacro_rules! b { () => { a!() } }\n";
        let files = [("Cargo.toml", LIBRARY), ("src/lib.rs", text)].map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec()));
        let exported = Exported::of(Path::new(""), &Memory::new(files), 2021);
        let inner: Vec<_> = exported.macros.iter().map(|(name, of)| (name.as_str(), of.inner, of.text.is_some())).collect();
        assert_eq!(inner, [("a", false, true), ("b", true, true)]);
    }
}
