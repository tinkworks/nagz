//! What a library may hand on of std's by what its files say, for `disallowed_methods`: the ends of the paths by which others
//! may reach it. [`mod@crate::reexports`] says what a library does hand on, where it can tell; a call with such an end that it
//! can't tell of is one that nagz didn't decide, and the run says so.
//!
//! This follows no module: each `pub use`, `pub extern crate` and `pub type` of a file counts, in a macro's tokens too, with
//! whatever path leads to it. One of another library's asks that one, in the tree or outside of it ([`mod@crate::outside`]).

use crate::files::{Files, named_in};
use crate::krate::Cut;
use crate::macros::{library, rust_files_in};
use crate::manifest::dependency_tables;
use crate::modtree::inside;
use crate::nesting;
use crate::outline::{Item, Outline, Use, outline};
use crate::outside::{Lock, Source, source};
use crate::reexports::{
    Exports, Manifests, Reexport, Suspects, exports, has_word, imports, in_word, is_std, library_name, may_start_an_item, of_std,
};
use crate::syntax::scan::places;
use crate::tree::on_threads;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use toml::{Table, Value};

/// A library that a package may name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Library {
    /// Of the package in this directory of the tree.
    Tree(PathBuf),
    /// Of this package of the lock.
    Outside(usize),
}

/// The libraries that one name may be: more than one where the targets differ.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Named {
    pub(crate) all: BTreeSet<Library>,
    /// One of them isn't there to be read.
    pub(crate) missing: bool,
}

impl Named {
    /// Add the library of the package in `dir`, when the tree has it.
    fn add_of_tree(&mut self, tree: &dyn Files, dir: Option<PathBuf>) {
        match dir.filter(|dir| inside(tree.root(), dir) && tree.has(&dir.join("Cargo.toml"))) {
            Some(dir) => {
                self.all.insert(Library::Tree(dir));
            }
            None => self.missing = true,
        }
    }
}

/// What a library may hand on.
#[derive(Debug, Default)]
pub(crate) struct Maybe {
    pub(crate) ends: BTreeSet<Reexport>,
    /// The files that say so.
    files: HashSet<PathBuf>,
}

impl Maybe {
    pub(crate) fn suspects(&self) -> Suspects {
        Suspects { names: self.ends.iter().filter_map(|(end, _)| end.first().cloned()).collect(), files: self.files.clone() }
    }
}

/// The dependencies of a tree's packages, each looked at once.
pub(crate) struct Dependencies<'a> {
    tree: &'a dyn Files,
    home: Option<PathBuf>,
    /// The items of std's that are asked for.
    items: BTreeSet<Vec<String>>,
    /// The root's `Cargo.lock`, once something asks for it.
    lock: OnceLock<Lock>,
    sources: HashMap<usize, Option<Arc<Source>>>,
    may: HashMap<Library, Arc<Maybe>>,
    exports: HashMap<usize, Arc<Exports>>,
    pub(crate) threads: usize,
}

impl<'a> Dependencies<'a> {
    pub(crate) fn new(tree: &'a dyn Files, home: Option<PathBuf>, items: BTreeSet<Vec<String>>) -> Dependencies<'a> {
        let (sources, may, exports) = (HashMap::new(), HashMap::new(), HashMap::new());
        Dependencies { tree, home, items, lock: OnceLock::new(), sources, may, exports, threads: 1 }
    }

    pub(crate) fn lock(&self) -> &Lock {
        self.lock.get_or_init(|| self.tree.text(&self.tree.root().join("Cargo.lock")).map_or_default(|text| Lock::of(&text)))
    }

    /// The source of `package`, one of the lock, when cargo put it there.
    pub(crate) fn source(&mut self, package: usize) -> Option<Arc<Source>> {
        if !self.sources.contains_key(&package) {
            let found = self.home.as_deref().and_then(|home| source(self.lock(), package, home));
            self.sources.insert(package, found.map(Arc::new));
        }
        self.sources[&package].clone()
    }

    /// The libraries that the package in `dir`, one of the tree, depends on, by the names that its code has for them.
    pub(crate) fn of_package(&mut self, dir: &Path, manifests: &mut Manifests<'_>) -> BTreeMap<String, Named> {
        let doc = manifests.of(dir).clone();
        let own = Library::Tree(dir.to_path_buf());
        let mut out = self.names_of(&own, &doc, manifests);
        // The package's own library, for its other crates.
        if let Some(name) = library_name(&doc) {
            out.entry(name).or_default().all.insert(own);
        }
        out
    }

    /// The libraries that `of`, whose manifest is `doc`, depends on, by the names that its code has for them.
    fn names_of(&mut self, of: &Library, doc: &Table, manifests: &mut Manifests<'_>) -> BTreeMap<String, Named> {
        let keys: BTreeSet<&str> = dependency_tables(doc).map(|(_, key, _)| key).collect();
        let mut out: BTreeMap<String, Named> = BTreeMap::new();
        for key in keys {
            for (renamed, named) in self.named(of, doc, key, manifests) {
                let name = |library: &Library, this: &mut Self, manifests: &mut Manifests<'_>| {
                    let own = match library {
                        _ if renamed => None,
                        Library::Tree(dir) => library_name(manifests.of(dir)),
                        Library::Outside(package) => this.source(*package).and_then(|source| library_name(&source.doc)),
                    };
                    own.unwrap_or_else(|| key.replace('-', "_"))
                };
                for library in &named.all {
                    let gone = matches!(library, Library::Outside(package) if self.source(*package).is_none());
                    let one = out.entry(name(library, self, manifests)).or_default();
                    one.missing |= gone;
                    one.all.insert(library.clone());
                }
                if named.missing {
                    out.entry(key.replace('-', "_")).or_default().missing = true;
                }
            }
        }
        out
    }

    /// What the dependency `key` of the manifest `doc`, that of `of`, leads to, for each table that has it, and whether the
    /// manifest gives the package another name.
    fn named(&self, of: &Library, doc: &Table, key: &str, manifests: &mut Manifests<'_>) -> Vec<(bool, Named)> {
        let root = self.tree.root();
        let workspace = match of {
            Library::Tree(_) => manifests.of(root).get("workspace").and_then(|w| w.get("dependencies")?.get(key)).cloned(),
            Library::Outside(package) => self.sources.get(package).and_then(|source| source.as_ref()?.shared.as_ref()?.get(key)).cloned(),
        };
        let mut out = Vec::new();
        for (_, _, own) in dependency_tables(doc).filter(|(_, name, _)| *name == key) {
            let inherits = own.get("workspace").and_then(Value::as_bool) == Some(true);
            let says = if inherits { workspace.as_ref() } else { Some(own) };
            let text = |name: &str| says.and_then(|s| s.get(name)).and_then(Value::as_str);
            let package = text("package").unwrap_or(key);
            let mut named = Named::default();
            if let (Library::Tree(dir), Some(path)) = (of, text("path")) {
                let to = named_in(if inherits { root } else { dir }, path);
                named.add_of_tree(self.tree, Some(to));
            } else {
                self.locked(of, package, manifests, &mut named);
            }
            out.push((package != key, named));
        }
        out
    }

    /// Put in `named` what the lock picks for the dependency of `of` on `package`.
    fn locked(&self, of: &Library, package: &str, manifests: &mut Manifests<'_>, named: &mut Named) {
        let root = self.tree.root();
        let from = match of {
            Library::Tree(dir) => {
                let name = manifests.of(dir).get("package").and_then(|p| p.get("name")).and_then(Value::as_str);
                name.map_or_else(Vec::new, |name| self.lock().by_path(name))
            }
            Library::Outside(package) => vec![*package],
        };
        let found: BTreeSet<usize> = from.into_iter().flat_map(|from| self.lock().dependencies(from, package)).collect();
        // The lock leaves out what no feature turns on, but for the tree's own packages.
        named.missing |= found.is_empty() && matches!(of, Library::Tree(_));
        for to in found {
            if self.lock().is_by_path(to) {
                named.add_of_tree(self.tree, patched(manifests.of(root), package).map(|path| named_in(root, path)));
            } else {
                named.all.insert(Library::Outside(to));
            }
        }
    }

    /// What `library` may hand on of the items asked for. `text` gives the text of a file of the tree. Nothing, when its source
    /// isn't there: [`Dependencies::unknown`] is for that.
    pub(crate) fn may<'t>(
        &mut self,
        library: &Library,
        text: &(dyn Fn(&Path) -> Option<Cow<'t, str>> + Sync),
        manifests: &mut Manifests<'_>,
    ) -> Arc<Maybe> {
        if let Some(found) = self.may.get(library) {
            return Arc::clone(found);
        }
        // One that is asked for on its own way, by dependencies of tests that lead back, adds nothing.
        self.may.insert(library.clone(), Arc::default());
        let (named, given) = match library {
            Library::Tree(dir) => {
                let doc = manifests.of(dir).clone();
                let named = self.names_of(library, &doc, manifests);
                let given = self.given(dir, &named, self.tree, text);
                (named, given)
            }
            Library::Outside(package) => {
                let Some(source) = self.source(*package) else { return Arc::default() };
                let Some(files) = source.files() else {
                    let all = Arc::new(Maybe { ends: self.unknown(), files: HashSet::new() });
                    self.may.insert(library.clone(), Arc::clone(&all));
                    return all;
                };
                let named = self.names_of(library, &source.doc, manifests);
                let given = self.given(&source.dir, &named, files, &|path| files.text(path).map(Cow::Owned));
                (named, given)
            }
        };
        let mut out = Maybe::default();
        for (file, given) in given {
            let mut ends = BTreeSet::new();
            for Given { name, path } in given {
                let first = path[0].as_str();
                if is_std(first) {
                    let path = of_std(&path);
                    ends.extend(self.items.iter().filter_map(|item| end_of(item, &path, name.as_deref())));
                    continue;
                }
                let Some(Named { all, missing }) = named.get(first) else { continue };
                let mut below = if *missing { self.unknown() } else { BTreeSet::new() };
                for of in all {
                    below.extend(self.may(of, text, manifests).ends.iter().cloned());
                }
                ends.extend(below.into_iter().filter_map(|end| through(end, &path, name.as_deref())));
            }
            if !ends.is_empty() {
                out.files.insert(file);
                out.ends.extend(ends);
            }
        }
        let out = Arc::new(out);
        self.may.insert(library.clone(), Arc::clone(&out));
        out
    }

    /// What a library may hand on of which nothing is known: any path with the last name of an item may be it, and for a method,
    /// with the name of its type too. A type by another name is missed: `new` alone would be nearly every constructor there is.
    pub(crate) fn unknown(&self) -> BTreeSet<Reexport> {
        let is_a_type = |name: &str| name.starts_with(|c: char| c.is_uppercase());
        let least = |item: &[String]| if item.len() > 2 && is_a_type(&item[item.len() - 2]) { 2 } else { 1 };
        self.items.iter().flat_map(|item| (1..=item.len() - least(item)).map(|n| (item[n..].to_vec(), item.clone()))).collect()
    }

    /// What each file of the library of the package in `dir`, which depends on those in `named`, gives, those that give nothing left out.
    fn given<'t>(
        &self,
        dir: &Path,
        named: &BTreeMap<String, Named>,
        files: &dyn Files,
        text: &(dyn Fn(&Path) -> Option<Cow<'t, str>> + Sync),
    ) -> Vec<(PathBuf, Vec<Given>)> {
        // What another library gives may have any name.
        let mut names = names(&self.items);
        names.extend(named.keys().map(String::as_str));
        let of_library = library(dir, files).map_or_default(|dir| rust_files_in(&dir, files));
        let one = |path: &PathBuf| text(path).map_or_default(|text| given_by(&text, &names));
        let found = on_threads(&of_library, self.threads, one);
        of_library.into_iter().zip(found).filter(|(_, given)| !given.is_empty()).collect()
    }

    /// What a library outside of the tree hands on, as far as its source tells; `None` without one. What of it isn't walked is in `cut`.
    pub(crate) fn exports(&mut self, package: usize, suspects: &Suspects, cut: &Cut) -> Option<Arc<Exports>> {
        if let Some(found) = self.exports.get(&package) {
            return Some(Arc::clone(found));
        }
        let source = self.source(package)?;
        let (dir, files, on) = (&source.dir, source.files()?, &source.on);
        let outlined = |_: &Path, text: &str| -> Outline { nesting::watch(|| outline(text, 2024)).0 };
        // On a worker, whose stack is deep enough for a parse.
        let read = |(): &()| exports(dir, (files, cut), on, &|path| files.text(path), &outlined, suspects);
        let found = Arc::new(on_threads(&[()], 1, read).pop().unwrap_or_default());
        self.exports.insert(package, Arc::clone(&found));
        Some(found)
    }
}

/// What the text of a file may call by a path that ends in one of some names.
pub(crate) struct Calls<'t> {
    /// The first name of each path that does.
    heads: HashSet<&'t str>,
    /// What the file imports, each up to its `;`.
    imports: Vec<&'t str>,
    lasts: &'t BTreeSet<&'t str>,
}

impl<'t> Calls<'t> {
    /// A scan, not a parse: a comment and a string count too. `None` when nothing in `text` has one of the names.
    pub(crate) fn of(text: &'t str, lasts: &'t BTreeSet<&'t str>) -> Option<Calls<'t>> {
        let all = lasts.iter().flat_map(|last| text.match_indices(last).map(|(at, last)| (at, at + last.len())));
        let mut words = all.filter(|(at, end)| !text[..*at].ends_with(in_word) && !text[*end..].starts_with(in_word)).peekable();
        words.peek()?;
        let heads = words.filter_map(|(at, _)| head(&text[..at])).collect();
        Some(Calls { heads, imports: imports(text).collect(), lasts })
    }

    /// May one of the paths start in the crate `name`, by its own name or by what the file imports of it?
    pub(crate) fn go_through(&self, name: &str) -> bool {
        let is_one = |word: &str| self.heads.contains(word) || self.lasts.contains(word);
        self.heads.contains(name)
            || self
                .imports
                .iter()
                .any(|import| has_word(import, name) && import.split(|c| !in_word(c)).any(|word| word != name && is_one(word)))
    }
}

/// How many names a path has, at most.
const DEEPEST: usize = 64;

/// The first name of the path that `before` ends in, which goes on with another: `a` of `x(a::b::<C>::`.
fn head(before: &str) -> Option<&str> {
    let mut rest = before.strip_suffix("::")?;
    // A text may be one path, with the name at each step.
    for _ in 0..DEEPEST {
        if rest.ends_with('>') {
            // Its generic arguments.
            let mut depth = 0;
            let open = rest.bytes().enumerate().rev().take(NEAR).find(|(_, b)| {
                depth += i32::from(*b == b'>') - i32::from(*b == b'<');
                depth == 0
            });
            rest = &rest[..open?.0];
            rest = rest.strip_suffix("::").unwrap_or(rest);
        }
        let from = rest.trim_end_matches(in_word).len();
        match rest[..from].strip_suffix("::") {
            Some(more) if more.ends_with(|c| in_word(c) || c == '>') => rest = more,
            _ => return Some(&rest[from..]).filter(|name| !name.is_empty()),
        }
    }
    None
}

/// The names on the way to `items`, for [`given_by`], which those of the library's dependencies go with.
pub(crate) fn names(items: &BTreeSet<Vec<String>>) -> BTreeSet<&str> {
    items.iter().flat_map(|item| &item[1..]).map(String::as_str).collect()
}

/// Where the root's manifest `doc` puts the package `name` that it patches: a path from the root.
fn patched(doc: &Table, name: &str) -> Option<String> {
    let of_registry = doc.get("patch").and_then(Value::as_table).into_iter().flat_map(Table::values);
    let mut tables = of_registry.filter_map(Value::as_table).flatten();
    let is_it = |(key, one): &(&String, &Value)| one.get("package").and_then(Value::as_str).unwrap_or(key.as_str()) == name;
    tables.find(is_it)?.1.get("path")?.as_str().map(String::from)
}

/// One name that a file gives to others, or a glob without one, and the path that it is for: not empty, from a crate or from a
/// module that isn't known here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Given {
    name: Option<String>,
    path: Vec<String>,
}

/// How far the line that a `pub` is in is looked at.
const NEAR: usize = 256;

/// What the file `text` may give that is one of `names`, all that a module or a crate has, or a crate itself. A scan for the
/// words, and a parse of what they start.
pub(crate) fn given_by(text: &str, names: &BTreeSet<&str>) -> Vec<Given> {
    let mut found: Vec<Item> = Vec::new();
    let mut done = 0;
    for at in places(text, *b"pub") {
        let rest = text[at + 3..].trim_start();
        let import = ["use", "extern", "type"].into_iter().any(|w| rest.strip_prefix(w).is_some_and(|r| !r.starts_with(in_word)));
        if at < done || !import || !may_start_an_item(text, at) || in_a_comment(text, at) {
            continue;
        }
        // Without an end, no other after it has one.
        let Some(end) = rest.find(';') else { break };
        let given = &rest[..end];
        done = text.len() - rest.len() + end;
        let of_std = || ["std", "core", "alloc"].into_iter().any(|root| has_word(given, root));
        let is_whole = || !given.contains("::") && !given.starts_with("type");
        if of_std() || is_whole() || given.contains('*') || given.split(|c| !in_word(c)).any(|word| names.contains(word)) {
            found.extend(outline(&format!("pub {given};"), 2024).items);
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    let held = OnceCell::new();
    let read = || -> HashMap<String, Vec<String>> {
        let all = imports(text).flat_map(|import| outline(&format!("use{import};"), 2024).items);
        let named = all.filter_map(|item| match item {
            Item::Use(Use { name: Some(name), path, .. }) if path.names() != [name.as_str()] => {
                Some((name, path.iter().cloned().collect()))
            }
            _ => None,
        });
        named.collect()
    };
    let given = found.into_iter().filter_map(|item| match item {
        Item::Use(Use { name, path, .. }) => Some((name, path.iter().cloned().collect())),
        Item::Type { name, alias, .. } => Some((Some(name), alias)),
        _ => None,
    });
    given.filter_map(|(name, path)| Some(Given { name, path: from_a_crate(path, || held.get_or_init(read))? })).collect()
}

/// Is the place `at` in a comment of its line?
fn in_a_comment(text: &str, at: usize) -> bool {
    let before = &text.as_bytes()[at.saturating_sub(NEAR)..at];
    let line = before.rsplit(|b| *b == b'\n').next().unwrap_or_default();
    line.windows(2).any(|two| two == b"//")
}

/// `path` from the crate that it starts in, by what the file `imports`; `None` for one that says it starts in the library.
fn from_a_crate<'m>(mut path: Vec<String>, imports: impl Fn() -> &'m HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    // One may name another.
    for _ in 0..4 {
        match path.first()?.as_str() {
            "" => {
                path.remove(0);
                return (!path.is_empty()).then_some(path);
            }
            "crate" | "self" | "super" | "Self" => return None,
            first if is_std(first) => return Some(path),
            first => match imports().get(first) {
                Some(more) => path = more.iter().chain(&path[1..]).cloned().collect(),
                None => return Some(path),
            },
        }
    }
    None
}

/// How a path to `item` ends when a module gives `path` the name `name`, or all that is in it without one.
fn end_of(item: &[String], path: &[String], name: Option<&str>) -> Option<Reexport> {
    let below = item.strip_prefix(path)?;
    let end: Vec<String> = name.map(String::from).into_iter().chain(below.iter().cloned()).collect();
    (!end.is_empty()).then(|| (end, item.to_vec()))
}

/// The same where `path` starts in a library by which the item has the end `end`.
fn through((end, item): Reexport, path: &[String], name: Option<&str>) -> Option<Reexport> {
    let Some(name) = name.filter(|_| path.len() > 1) else { return Some((end, item)) };
    if end.first() == path.last() {
        return Some((std::iter::once(name.to_string()).chain(end.into_iter().skip(1)).collect(), item));
    }
    // A module, with what is below it.
    name.starts_with(|c: char| c.is_lowercase()).then_some((end, item))
}

#[cfg(test)]
mod tests {
    use super::{Dependencies, Library, given_by, names};
    use crate::Memory;
    use crate::reexports::{Manifests, items_of};
    use std::borrow::Cow;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn items() -> BTreeSet<Vec<String>> {
        items_of("std::time::Instant::now std::thread::sleep")
    }

    /// The ends that the library in `lib` may give, in a tree of `files`.
    fn ends(files: &[(&str, &str)]) -> Vec<String> {
        let files = Memory::new(files.iter().map(|(path, text)| (PathBuf::from(path), text.as_bytes().to_vec())));
        let mut all = Dependencies::new(&files, None, items());
        let text = |path: &Path| crate::Files::text(&files, path).map(Cow::Owned);
        let found = all.may(&Library::Tree(PathBuf::from("lib")), &text, &mut Manifests::new(&files));
        found.ends.iter().map(|(end, item)| format!("{} = {}", end.join("::"), item.join("::"))).collect()
    }

    const LIB: &str = "[package]\nname = \"lib\"\nedition = \"2021\"\n[dependencies]\nother = \"1\"\nnear = { path = \"../near\" }\n";

    fn of(text: &str) -> Vec<String> {
        ends(&[("lib/Cargo.toml", LIB), ("lib/src/lib.rs", text)])
    }

    #[test]
    fn what_a_file_may_hand_on_has_an_end() {
        let now = ["Instant::now = std::time::Instant::now"];
        for text in [
            "pub use std::time::Instant;",
            "pub use std::time::*;",
            "pub type Instant = std::time::Instant;",
            "use std::time::Instant as I;\npub type Instant = I;",
            "use std::time;\npub use time::Instant;",
            "m! { #[cfg(a)] pub use std::time::{Duration, Instant}; }",
            "pub use other::Instant;",
        ] {
            assert_eq!(of(text), now, "{text}");
        }
        assert_eq!(of("pub use std::time::Instant as Clock;"), ["Clock::now = std::time::Instant::now"]);
        assert_eq!(of("pub use std::time;"), ["time::Instant::now = std::time::Instant::now"]);
        assert_eq!(of("pub use std::thread::sleep as nap;"), ["nap = std::thread::sleep"]);
        assert_eq!(of("pub use other::*;").len(), 4);
        for text in [
            "use std::time::Instant;",
            "pub(crate) use std::time::Instant;",
            "pub use std::time::Duration;",
            "pub use self::instant::Instant;",
            "pub use instant::Instant;",
            "pub struct Instant;",
            "pub type Instant = u64;",
            "/// `pub use std::time::Instant;`\npub fn f() {}",
            "// ;pub use std::time::Instant;",
            "const A: &str = \"pub use std::time::Instant;\";",
        ] {
            assert_eq!(of(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_library_of_the_tree_is_asked_for_what_another_hands_on() {
        let with = |near: &str| {
            let near = [("near/Cargo.toml", "[package]\nname = \"near\"\nedition = \"2021\"\n"), ("near/src/lib.rs", near)];
            ends(&[&[("lib/Cargo.toml", LIB), ("lib/src/lib.rs", "pub use near::Instant as Clock;")], &near[..]].concat())
        };
        assert_eq!(with("pub use std::time::Instant;"), ["Clock::now = std::time::Instant::now"]);
        assert_eq!(with("pub struct Instant;"), [""; 0]);
        // By the name that the other gives it.
        let near = [
            ("lib/Cargo.toml", LIB),
            ("lib/src/lib.rs", "pub use near::Clock;"),
            ("near/Cargo.toml", "[package]\nname = \"near\"\nedition = \"2021\"\n"),
            ("near/src/lib.rs", "pub use std::time::Instant as Clock;"),
        ];
        assert_eq!(ends(&near), ["Clock::now = std::time::Instant::now"]);
        // By the name of the other's library, which isn't that of its package.
        let near = [
            ("lib/Cargo.toml", LIB),
            ("lib/src/lib.rs", "pub use clockx::Clock;"),
            ("near/Cargo.toml", "[package]\nname = \"near\"\nedition = \"2021\"\n[lib]\nname = \"clockx\"\n"),
            ("near/src/lib.rs", "pub use std::time::Instant as Clock;"),
        ];
        assert_eq!(ends(&near), ["Clock::now = std::time::Instant::now"]);
    }

    #[test]
    fn only_a_crate_that_a_call_may_go_through_is_asked() {
        let lasts = BTreeSet::from(["now", "sleep"]);
        let through = |text: &str| super::Calls::of(text, &lasts).is_some_and(|calls| calls.go_through("shim"));
        for text in [
            "shim::Instant::now()",
            "f(::shim::time::sleep(d))",
            "shim::Clock::<u8>::now()",
            "shim::a::Clock::<A<u8>>::now()",
            "use shim::Instant;\nfn f() { Instant::now(); }",
            "use shim::{time as t, b};\nfn f() { t::Instant::now(); }",
            "use shim::sleep;\nfn f() { sleep(d); }",
            "use shim as s;\nfn f() { s::Instant::now(); }",
        ] {
            assert!(through(text), "{text}");
        }
        for text in [
            "shim::f(); Instant::now()",
            "use shim::Other;\nfn f() { Instant::now(); Other::new(); }",
            "my_shim::Instant::now()",
            "shim::Instant::now_or_never()",
            "use shim::Instant;\nfn f(now: Instant) {}",
            "::now ::sleep <>::now",
        ] {
            assert!(!through(text), "{text}");
        }
    }

    #[test]
    fn a_text_of_many_starts_is_read_once() {
        let items = items();
        let lasts = BTreeSet::from(["now"]);
        for part in [
            "pub use std::x ",
            "pub use a::*; use b;",
            "pub type Instant = a::b;",
            "pub extern ",
            "//pub use std;",
            "a::now ",
            "a::now::",
            "<>::now",
            "a::",
        ] {
            let started = std::time::Instant::now();
            let text = part.repeat(100_000 / part.len());
            given_by(&text, &names(&items));
            assert!(super::Calls::of(&text, &lasts).is_none_or(|calls| !calls.go_through("shim")), "{part}");
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "{part}");
        }
    }
}
