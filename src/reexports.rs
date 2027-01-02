//! What of std's the libraries of the tree hand on by a `pub use`, for `disallowed_methods`: `clock::Instant::now` is
//! `std::time::Instant::now` where `clock` has `pub use std::time::Instant;`.
//!
//! A library is read when a crate that depends on it by a `path` names it, and only one with a `pub use` of std's. A name counts
//! when the library gives it to std's item in a build for each host that clippy commonly runs on ([`cfg::on_hosts`]). One that
//! may be something else has no path here, and the lint is silent: another item or import of the name, a glob of another crate,
//! a macro that may write it, a `cfg` that isn't known.

use crate::builds::Features;
use crate::cfg;
use crate::files::{Files, named_in};
use crate::krate::{Crate, Cut};
use crate::manifest::{self, dependency_tables};
use crate::modtree::inside;
use crate::outline::{Attrs, Item, Mod, Outline, Use, Vis};
use crate::syntax::scan::places;
use crate::targets::targets;
use crate::trail::Trail;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use toml::{Table, Value};

/// A path as other crates write it, from the crate's name, and the path in std of the item that it leads to.
pub(crate) type Reexport = (Vec<String>, Vec<String>);

/// The [`Reexport`]s of all the libraries that a package names, for the lint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reexports {
    paths: BTreeMap<Vec<String>, Vec<String>>,
    /// The names of the libraries.
    pub(crate) crates: BTreeSet<String>,
    /// The last names of the paths that end in another one in std.
    pub(crate) renamed: BTreeSet<String>,
    /// The libraries that may hand on more than `paths` says, by their names.
    unsure: BTreeMap<String, Unsure>,
}

/// What a library may hand on, in a way that nagz doesn't follow or that its source isn't there to tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unsure {
    /// How a path through the library may end, and the item in std that it is then.
    pub(crate) ends: BTreeSet<Reexport>,
    /// The paths of the library's own items, with its name, which are no other's.
    pub(crate) own: BTreeSet<Vec<String>>,
    /// The library's source isn't there.
    pub(crate) missing: bool,
}

/// How the message of a finding starts that stands for a call of which nagz can't tell what it is: the run says it among what it
/// didn't check ([`crate::Report::maybe_disallowed`]), and it is no finding there.
pub(crate) const UNDECIDED: char = '\0';

impl Reexports {
    pub(crate) fn of(paths: BTreeSet<Reexport>) -> Reexports {
        let crates = paths.iter().filter_map(|(path, _)| path.first().cloned()).collect();
        let renamed = paths.iter().filter(|(path, item)| path.last() != item.last()).filter_map(|(path, _)| path.last().cloned()).collect();
        Reexports { paths: paths.into_iter().collect(), crates, renamed, unsure: BTreeMap::new() }
    }

    /// This, and what the libraries `unsure` may hand on.
    pub(crate) fn and_maybe(mut self, unsure: BTreeMap<String, Unsure>) -> Reexports {
        self.crates.extend(unsure.keys().cloned());
        let ends = unsure.values().flat_map(|one| &one.ends);
        self.renamed.extend(ends.filter(|(end, item)| end.last() != item.last()).filter_map(|(end, _)| end.last().cloned()));
        self.unsure = unsure;
        self
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.unsure.is_empty()
    }

    /// The items in std that `path` may be by what its library hands on, when nagz can't tell, and whether that is since the
    /// library's source isn't there.
    pub(crate) fn may_be(&self, path: &[String]) -> Option<(impl Iterator<Item = &Vec<String>>, bool)> {
        let (first, rest) = path.split_first()?;
        let one = self.unsure.get(first).filter(|one| !(2..=path.len()).any(|n| one.own.contains(&path[..n])))?;
        Some((one.ends.iter().filter(|(end, _)| rest.ends_with(end)).map(|(_, item)| item), one.missing))
    }

    /// The path in std that `path` is, by the longest start of it that a library hands on: what is below that is std's.
    pub(crate) fn of_std(&self, path: &[String]) -> Option<Vec<String>> {
        let (item, rest) = (1..=path.len()).rev().find_map(|n| Some((self.paths.get(&path[..n])?, &path[n..])))?;
        Some(item.iter().chain(rest).cloned().collect())
    }
}

/// The names of a module, one set for all of its globs.
type Hidden = Arc<BTreeSet<String>>;

/// What a library hands on, by paths from its root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Exports {
    names: BTreeMap<Vec<String>, Vec<String>>,
    /// The modules with a glob of std's: the module, the path of the glob, and the names there that hide the glob's.
    globs: Vec<(Vec<String>, Vec<String>, Hidden)>,
    /// The items of its own that have one of the names in [`Suspects::names`].
    pub(crate) own: BTreeSet<Vec<String>>,
}

/// What [`exports`] looks out for among a library's own items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Suspects {
    /// The names under which the library may hand on something of std's.
    pub(crate) names: BTreeSet<String>,
    /// The files that may do so: what one has that isn't parsed isn't known to be its own.
    pub(crate) files: HashSet<PathBuf>,
}

impl Exports {
    /// Those that the configured paths `wanted` go through, under the crate's name `krate`.
    pub(crate) fn under<'w>(&self, krate: &str, wanted: impl Iterator<Item = &'w Vec<String>>) -> BTreeSet<Reexport> {
        let named = |path: &[String]| std::iter::once(krate.to_string()).chain(path.iter().cloned()).collect::<Vec<_>>();
        let wanted: Vec<&Vec<String>> = wanted.collect();
        let mut out = BTreeSet::new();
        for (path, item) in &self.names {
            if wanted.iter().any(|w| w.starts_with(&of_std(item))) {
                out.insert((named(path), item.clone()));
            }
        }
        for (module, glob, hidden) in &self.globs {
            let given =
                wanted.iter().filter_map(|w| w.strip_prefix(of_std(glob).as_slice())?.first()).filter(|name| !hidden.contains(*name));
            for name in given {
                let more = |path: &[String]| path.iter().chain([name]).cloned().collect::<Vec<_>>();
                out.insert((named(&more(module)), more(glob)));
            }
        }
        out
    }
}

/// `path` with `core` and `alloc` as `std`.
pub(crate) fn of_std(path: &[String]) -> Vec<String> {
    let mut out = path.to_vec();
    if let Some(first) = out.first_mut().filter(|f| matches!(f.as_str(), "core" | "alloc")) {
        *first = "std".to_string();
    }
    out
}

pub(crate) fn is_std(name: &str) -> bool {
    matches!(name, "std" | "core" | "alloc")
}

/// How far a text is looked through for what is around a `pub`: each has its own look, and there may be as many as the text is long.
const NEAR: usize = 256;

/// Where what follows the `pub` or `pub(..)` at `at` starts, after the spaces.
pub(crate) fn after_vis(text: &str, at: usize) -> Option<usize> {
    let skip = |at: usize| text.len() - text[at..].trim_start().len();
    let from = skip(at + 3);
    if !text[from..].starts_with('(') {
        return Some(from);
    }
    let end = text.as_bytes()[from..].iter().take(NEAR).position(|b| *b == b')')?;
    Some(skip(from + end + 1))
}

/// What follows each `pub` or `pub(..)` of `text`, without the spaces before it.
fn after_pub(text: &str) -> impl Iterator<Item = &str> {
    places(text, *b"pub").filter_map(|at| Some(&text[after_vis(text, at)?..]))
}

/// May an item start at `at`, by what is before it on its line? What a string or a sentence quotes has something else there.
pub(crate) fn may_start_an_item(text: &str, at: usize) -> bool {
    let (mut quotes, mut last) = (0, None);
    for b in text.as_bytes()[..at].iter().rev().take(NEAR).take_while(|b| **b != b'\n') {
        quotes += usize::from(*b == b'"');
        last = last.or(Some(*b).filter(|b| !b.is_ascii_whitespace()));
    }
    quotes % 2 == 0 && last.is_none_or(|b| b"{};])/".contains(&b))
}

/// Which of some modules of std's a text may hand something of on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MayHandOn {
    /// Std itself, by a name or a glob: any module.
    all: bool,
    modules: BTreeSet<String>,
}

impl MayHandOn {
    /// Of `modules`. A scan, not a parse: a `use` of std's under another name first, one with a comment after its `pub`, and one
    /// after an odd number of quotes on its line are missed. An import is stepped over to its end, so that no byte is in two.
    pub(crate) fn of(text: &str, modules: &BTreeSet<String>) -> MayHandOn {
        let mut out = MayHandOn::default();
        let mut done = 0;
        for at in places(text, *b"pub") {
            if at < done {
                continue;
            }
            let Some(from) = after_vis(text, at) else { continue };
            let rest = &text[from..];
            let is_import = ["use", "extern"].iter().any(|word| rest.strip_prefix(word).is_some_and(|r| !r.starts_with(in_word)));
            // Asked before the end is looked for: a text may have many of these and no end.
            if !is_import || !may_start_an_item(text, at) {
                continue;
            }
            let import = &rest[..rest.find(';').unwrap_or(rest.len())];
            done = from + import.len();
            out.add(import, modules);
        }
        out
    }

    fn add(&mut self, import: &str, modules: &BTreeSet<String>) {
        let (mut below_std, mut in_braces) = (false, false);
        for root in ["std", "core", "alloc"] {
            for (at, _) in import.match_indices(root).filter(|(at, _)| !import[..*at].ends_with(in_word)) {
                let after = &import[at + root.len()..];
                if after.starts_with(in_word) {
                    continue;
                }
                let below = after.trim_start().strip_prefix("::").map(str::trim_start);
                self.all |= below.is_none_or(|b| b.starts_with('*'));
                in_braces |= below.is_some_and(|b| b.starts_with('{'));
                below_std |= below.is_some();
            }
        }
        self.all |= in_braces && (has_word(import, "self") || import.contains('*'));
        if below_std {
            self.modules.extend(import.split(|c| !in_word(c)).filter(|word| modules.contains(*word)).map(String::from));
        }
    }

    pub(crate) fn and(mut self, other: MayHandOn) -> MayHandOn {
        self.all |= other.all;
        self.modules.extend(other.modules);
        self
    }

    /// Something of one of `modules`?
    pub(crate) fn one_of(&self, modules: &BTreeSet<String>) -> bool {
        (self.all && !modules.is_empty()) || !self.modules.is_disjoint(modules)
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.all && self.modules.is_empty()
    }
}

/// Is one of `items` a `use` of std's that others may see?
pub(crate) fn hands_on_std(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Use(u) => u.vis != Vis::Private && u.path.iter().find(|name| !name.is_empty()).is_some_and(|name| is_std(name)),
        Item::Mod(m) => m.items.as_deref().is_some_and(hands_on_std),
        _ => false,
    })
}

/// All that [`exports`] asks of the `items` of a file, and not where they are: each with how many modules it is in, those of a
/// module after it. One list, as a text of a module's that has the texts of what is in it doubles with each level.
pub(crate) fn given(items: &[Item]) -> Vec<(usize, String)> {
    fn add(items: &[Item], depth: usize, out: &mut Vec<(usize, String)>) {
        for item in items {
            let one = match item {
                Item::Mod(m) => format!("{} {:?} {:?} {:?} {}", m.name, m.vis, m.attrs, m.paths, m.items.is_some()),
                Item::Use(u) => format!("{u:?}"),
                Item::Trait { name, vis, attrs, .. } => format!("{name} {vis:?} {:?}", attrs.cfg),
                Item::Fn { name, vis, cfg, .. } | Item::Type { name, vis, cfg, .. } | Item::Value { name, vis, cfg, .. } => {
                    format!("{name} {vis:?} {cfg:?}")
                }
                Item::Macro { mods, .. } => format!("! {mods:?}"),
                _ => continue,
            };
            out.push((depth, one));
            if let Item::Mod(Mod { items: Some(items), .. }) = item {
                add(items, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    add(items, 0, &mut out);
    out
}

/// The items of std's that the paths in `text`, one or a file of them, name: each path from `std`.
pub(crate) fn items_of(text: &str) -> BTreeSet<Vec<String>> {
    let starts = ["std::", "core::", "alloc::"].into_iter().flat_map(|root| text.match_indices(root).map(|(at, _)| at));
    let starts = starts.filter(|at| !text[..*at].ends_with(|c| in_word(c) || c == ':'));
    let paths = starts.map(|at| &text[at..]).map(|rest| &rest[..rest.find(|c| !in_word(c) && c != ':').unwrap_or(rest.len())]);
    let paths = paths.map(|path| of_std(&path.split("::").map(String::from).collect::<Vec<_>>()));
    paths.filter(|path| path.len() > 2 && path.iter().all(|name| !name.is_empty())).collect()
}

/// The modules of std's that the paths in `text`, one or a file of them, start in.
pub(crate) fn modules_of(text: &str) -> BTreeSet<String> {
    let after =
        ["std::", "core::", "alloc::"].into_iter().flat_map(|root| text.match_indices(root).map(|(at, root)| &text[at + root.len()..]));
    let first = after.map(|rest| &rest[..rest.find(|c| !in_word(c)).unwrap_or(rest.len())]);
    first.filter(|module| !module.is_empty()).map(String::from).collect()
}

pub(crate) fn in_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// Is `word` in `text`, and not as a part of a longer one?
pub(crate) fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| !text[..at].ends_with(in_word) && !text[at + word.len()..].starts_with(in_word))
}

/// The text of each `use` of `text` up to its `;`, and what a comment or a string may have after such a word.
pub(crate) fn imports(text: &str) -> impl Iterator<Item = &str> {
    let mut done = 0;
    places(text, *b"use").filter_map(move |at| {
        let rest = &text[at + 3..];
        if at < done || text[..at].ends_with(in_word) || rest.starts_with(in_word) {
            return None;
        }
        let import = &rest[..rest.find(';').unwrap_or(rest.len())];
        done = at + 3 + import.len();
        Some(import)
    })
}

/// May the crate with a file of this text have a module of its own named `name`, which hides the crate of that name? A `mod`, an
/// `as`, or a `use` of something of another module that is named so.
pub(crate) fn may_name_a_module(text: &str, name: &str) -> bool {
    let places = |text: &str| -> Vec<usize> {
        let all = text.match_indices(name).map(|(at, _)| at);
        all.filter(|at| !text[..*at].ends_with(in_word) && !text[at + name.len()..].starts_with(in_word)).collect()
    };
    let declared = |at: usize| {
        let before = text[..at].trim_end();
        ["mod", "as"].iter().any(|word| before.len() < at && before.strip_suffix(word).is_some_and(|b| !b.ends_with(in_word)))
    };
    let imported = |import: &str| {
        // `name::{self, ..}`. Any `self` of the import counts: one look for all the places in it.
        let itself = has_word(import, "self");
        places(import).into_iter().any(|at| {
            let (before, after) = (import[..at].trim_end(), import[at + name.len()..].trim_start());
            let of_another = before.ends_with(['{', ',']) || before.strip_suffix("::").is_some_and(|b| b.trim_end().ends_with(in_word));
            let of_a_path = after.strip_prefix("::").is_some_and(|below| !(itself && below.trim_start().starts_with('{')));
            of_another && !of_a_path && after.strip_prefix("as").is_none_or(|rest| rest.starts_with(in_word))
        })
    };
    let all = places(text);
    !all.is_empty() && (all.into_iter().any(declared) || imports(text).any(imported))
}

/// The manifests of a tree, each read once.
pub(crate) struct Manifests<'a> {
    files: &'a dyn Files,
    read: HashMap<PathBuf, Table>,
}

impl<'a> Manifests<'a> {
    pub(crate) fn new(files: &'a dyn Files) -> Manifests<'a> {
        Manifests { files, read: HashMap::new() }
    }

    pub(crate) fn of(&mut self, dir: &Path) -> &Table {
        let read = || self.files.text(&dir.join("Cargo.toml")).map_or_default(|text| manifest::table(&text));
        self.read.entry(dir.to_path_buf()).or_insert_with(read)
    }

    /// The names that the package in `dir` gives its dependencies.
    pub(crate) fn names(&mut self, dir: &Path) -> BTreeSet<String> {
        dependency_tables(self.of(dir)).map(|(_, key, _)| key.replace('-', "_")).collect()
    }

    /// The libraries of the tree that the crates of the package in `dir` name: its dependencies by a `path`, and its own. Each
    /// name has the directories of the packages that it may be, more than one where the targets differ.
    pub(crate) fn libraries(&mut self, dir: &Path) -> BTreeMap<String, BTreeSet<PathBuf>> {
        let root = self.files.root();
        let shared = self.of(root).get("workspace").and_then(|w| w.get("dependencies")).cloned();
        let text = |d: Option<&Value>, key: &str| d.and_then(|d| d.get(key)).and_then(Value::as_str).map(String::from);
        let mut named = Vec::new();
        for (_, key, own) in dependency_tables(self.of(dir)) {
            let inherits = own.get("workspace").and_then(Value::as_bool) == Some(true);
            let (from, says) = if inherits { (root, shared.as_ref().and_then(|s| s.get(key))) } else { (dir, Some(own)) };
            let to = text(says, "path").map(|path| named_in(from, path)).filter(|to| inside(root, to));
            let renamed = text(says, "package").is_some_and(|package| package != key);
            named.extend(to.map(|to| (key.replace('-', "_"), renamed, to)));
        }
        let mut out: BTreeMap<String, BTreeSet<PathBuf>> = BTreeMap::new();
        for (key, renamed, to) in named {
            let name = if renamed { None } else { library_name(self.of(&to)) };
            out.entry(name.unwrap_or(key)).or_default().insert(to);
        }
        if let Some(own) = library_name(self.of(dir)) {
            out.entry(own).or_default().insert(dir.to_path_buf());
        }
        out
    }
}

/// The name that the manifest `doc` gives the package's library.
pub(crate) fn library_name(doc: &Table) -> Option<String> {
    let of = |table: &str| doc.get(table)?.get("name")?.as_str();
    of("lib").or_else(|| of("package")).map(|name| name.replace('-', "_"))
}

/// What the library of the package in `dir` hands on, with the features `on`. `text` gives the text of a file, and `outline` its
/// outline.
/// `suspects` says which of its own items are asked for.
pub(crate) fn exports<T: AsRef<str>>(
    dir: &Path,
    (files, cut): (&dyn Files, &Cut),
    on: &Features,
    text: &dyn Fn(&Path) -> Option<T>,
    outline: &dyn Fn(&Path, &str) -> Outline,
    suspects: &Suspects,
) -> Exports {
    // In edition 2015 a path starts elsewhere.
    let Some(lib) = targets(dir, files).into_iter().find(|t| t.lib && !t.edition_2015) else { return Exports::default() };
    let mut outlines: HashMap<PathBuf, Outline> = HashMap::new();
    // The files that hand nothing on: what they have of a name is their own, and they aren't parsed.
    let mut own: HashSet<PathBuf> = HashSet::new();
    let krate = loop {
        let krate = Crate::walk(&lib.root, &Attrs::default(), &outlines, files, cut);
        let missing: Vec<PathBuf> = krate.missing.iter().filter(|p| !outlines.contains_key(*p)).cloned().collect();
        if missing.is_empty() {
            break krate;
        }
        for path in missing {
            // One of another package may change without this one.
            let text = if inside(lib.root.parent().unwrap_or(dir), &path) { text(&path) } else { None };
            let hands_on = |text: &str| after_pub(text).any(|rest| ["use", "extern", "mod"].iter().any(|word| rest.starts_with(word)));
            let found = if let Some(text) = text.as_ref().map(AsRef::as_ref).filter(|text| hands_on(text)) {
                outline(&path, text)
            } else {
                own.insert(path.clone());
                Outline::default()
            };
            outlines.insert(path, found);
        }
    };
    let tables = krate.modules.iter().map(|m| Given::of(m.items)).collect();
    let names = Names { tables, krate: &krate, on, own: &own, suspects, fuel: Cell::new(FUEL) };
    let mut out = Exports::default();
    names.export(0, &mut Vec::new(), &mut vec![0], &mut out);
    // One that isn't read to its end may lack the name that hides another.
    if names.fuel.get() == 0 { Exports::default() } else { out }
}

/// How much is looked at in one library, at most: names, the items and the globs that may give them, and the text of their `cfg`s and paths.
const FUEL: usize = 100_000;

/// How many modules the globs of one may lead to.
const MOST_GLOBS: usize = 256;

/// How many modules and imports may lead to a name.
const DEEPEST: usize = 16;

/// What a name is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Meaning {
    /// The item of this path in std, or in `core` or `alloc`.
    Std(Vec<String>),
    /// A module of the library.
    Module(usize),
    /// An item that the library itself has: it is none of std's.
    Own,
    /// Something else, or nobody can tell.
    Other,
}

/// The names that a module gives by itself.
#[derive(Default)]
struct Given<'a> {
    /// The places of its items, by their names.
    items: BTreeMap<&'a str, Vec<usize>>,
    globs: Vec<&'a Use>,
    /// A macro is called in the place of an item, which may give any name.
    has_macro: bool,
}

impl<'a> Given<'a> {
    fn of(items: &'a [Item]) -> Given<'a> {
        let mut out = Given::default();
        for (i, item) in items.iter().enumerate() {
            let name = match item {
                Item::Mod(m) => &m.name,
                Item::Use(Use { name: Some(name), .. })
                | Item::Fn { name, .. }
                | Item::Trait { name, .. }
                | Item::Type { name, .. }
                | Item::Value { name, .. } => name,
                Item::Use(u) => {
                    out.globs.push(u);
                    continue;
                }
                Item::Macro { .. } => {
                    out.has_macro = true;
                    continue;
                }
                _ => continue,
            };
            out.items.entry(name).or_default().push(i);
        }
        out
    }
}

struct Names<'c, 'a> {
    krate: &'c Crate<'a>,
    tables: Vec<Given<'a>>,
    on: &'c Features,
    own: &'c HashSet<PathBuf>,
    suspects: &'c Suspects,
    fuel: Cell<usize>,
}

impl Names<'_, '_> {
    /// Takes `steps` from what is left of the work, unless none is.
    fn spend(&self, steps: usize) -> bool {
        self.fuel.set(self.fuel.get().saturating_sub(steps));
        self.fuel.get() > 0
    }

    /// Takes what a copy of `path` costs: one may be as long as the file, and many names may lead to it.
    fn spend_on(&self, path: &[String]) -> bool {
        self.spend(path.iter().map(String::len).sum::<usize>() / 64)
    }

    /// `None` too when no work is left.
    fn holds(&self, cfgs: &Trail) -> Option<bool> {
        // A predicate is read for each host.
        if !self.spend(1 + cfgs.weight() / 16) {
            return None;
        }
        cfg::on_hosts(cfgs.iter().map(String::as_str), self.on)
    }

    /// What `name` is in the module `m`, `None` when nothing there gives it. `public` asks for what other crates see.
    fn lookup(&self, m: usize, name: &str, public: bool, depth: usize) -> Option<Meaning> {
        if depth > DEEPEST || !self.spend(1) {
            return Some(Meaning::Other);
        }
        let file = self.krate.modules[m].file;
        if self.own.contains(file) {
            return Some(if self.suspects.files.contains(file) { Meaning::Other } else { Meaning::Own });
        }
        let mut found: Vec<Meaning> = Vec::new();
        // An item that only some builds have hides nothing in the others.
        let mut is_sure = true;
        for &i in self.tables[m].items.get(name).into_iter().flatten() {
            let (vis, meanings) = self.meanings(m, i, depth);
            for (holds, meaning) in meanings {
                let is_seen = !public || vis == Vis::Public;
                is_sure &= holds.is_some();
                match holds {
                    Some(false) => {}
                    Some(true) if is_seen => found.push(meaning()),
                    // Where it is there and seen, it is the library's own: a constructor may be private where its type isn't.
                    _ => found.push(if meaning() == Meaning::Own { Meaning::Own } else { Meaning::Other }),
                }
            }
        }
        if found.is_empty() || !is_sure {
            let is_there = !found.is_empty();
            for glob in &self.tables[m].globs {
                // It gives others nothing in the builds that lack the item.
                if is_there && public && glob.vis != Vis::Public {
                    continue;
                }
                match self.holds(&glob.cfg) {
                    Some(false) => continue,
                    Some(true) => {}
                    None => return Some(Meaning::Other),
                }
                match self.resolve(m, &glob.path.names(), depth + 1) {
                    Meaning::Module(t) => found.extend(self.lookup(t, name, true, depth + 1)),
                    // Whether std has the name isn't known here, only when it is asked for ([`Exports::globs`]).
                    Meaning::Std(_) if is_sure => {}
                    Meaning::Std(_) | Meaning::Own | Meaning::Other => found.push(Meaning::Other),
                }
                if public && glob.vis != Vis::Public && !found.is_empty() {
                    return Some(Meaning::Other);
                }
            }
            if self.tables[m].has_macro {
                found.push(Meaning::Other);
            }
        }
        let first = found.pop()?;
        Some(if found.iter().all(|other| *other == first) { first } else { Meaning::Other })
    }

    /// Who sees the item `i` of the module `m`, and what it may be: whether the hosts' builds have it so, and what it is then.
    #[expect(clippy::type_complexity, reason = "what a name leads to is only looked for when a build has it")]
    fn meanings<'s>(&'s self, m: usize, i: usize, depth: usize) -> (Vis, Vec<(Option<bool>, Box<dyn Fn() -> Meaning + 's>)>) {
        let module = &self.krate.modules[m];
        let other =
            |cfg: &Trail| -> Vec<(Option<bool>, Box<dyn Fn() -> Meaning + 's>)> { vec![(self.holds(cfg), Box::new(|| Meaning::Other))] };
        let own =
            |cfg: &Trail| -> Vec<(Option<bool>, Box<dyn Fn() -> Meaning + 's>)> { vec![(self.holds(cfg), Box::new(|| Meaning::Own))] };
        match &module.items[i] {
            Item::Mod(found) => {
                let children = module.children.get(&i).map_or(&[][..], Vec::as_slice);
                if children.is_empty() {
                    return (found.vis, other(&found.attrs.cfg));
                }
                let one = |&child: &usize| -> (Option<bool>, Box<dyn Fn() -> Meaning + 's>) {
                    (self.holds(&self.krate.modules[child].attrs.cfg), Box::new(move || Meaning::Module(child)))
                };
                (found.vis, children.iter().map(one).collect())
            }
            Item::Use(u) => (u.vis, vec![(self.holds(&u.cfg), Box::new(move || self.resolve(m, &u.path.names(), depth + 1)))]),
            // Another name for something.
            Item::Type { vis, cfg, alias, .. } if !alias.is_empty() => (*vis, other(cfg)),
            Item::Fn { vis, cfg, .. } | Item::Type { vis, cfg, .. } | Item::Value { vis, cfg, .. } => (*vis, own(cfg)),
            Item::Trait { vis, attrs, .. } => (*vis, own(&attrs.cfg)),
            _ => (Vis::Private, other(&Trail::new())),
        }
    }

    /// What the path of a `use` in the module `m` leads to.
    fn resolve(&self, m: usize, path: &[&str], depth: usize) -> Meaning {
        if !self.spend(path.iter().map(|name| name.len()).sum::<usize>() / 64) {
            return Meaning::Other;
        }
        let mut at = m;
        let mut rest = path;
        let mut from_here = false;
        while let Some((first, more)) = rest.split_first() {
            at = match *first {
                "crate" => 0,
                "self" => at,
                "super" => match self.krate.modules[at].parent {
                    Some(parent) => parent,
                    None => return Meaning::Other,
                },
                _ => break,
            };
            (rest, from_here) = (more, true);
        }
        let Some((first, more)) = rest.split_first() else { return Meaning::Module(at) };
        let (first, more, external) = match more.split_first() {
            // `::std::time`.
            Some((name, more)) if first.is_empty() => (name, more, true),
            _ => (first, more, false),
        };
        // A glob or a macro that gave the name of a crate would make it ambiguous, which rustc refuses.
        let is_the_crate = is_std(first) && !from_here && (external || !self.tables[at].items.contains_key(first));
        let mut meaning = match () {
            () if is_the_crate => Meaning::Std(vec![(*first).to_string()]),
            () if external => return Meaning::Other,
            () => self.lookup(at, first, false, depth).unwrap_or(Meaning::Other),
        };
        for name in more {
            meaning = match meaning {
                Meaning::Std(mut path) => {
                    path.push((*name).to_string());
                    Meaning::Std(path)
                }
                Meaning::Module(t) => self.lookup(t, name, false, depth + 1).unwrap_or(Meaning::Other),
                // What an item of the library's has below it is the library's too.
                Meaning::Own => return Meaning::Own,
                Meaning::Other => return Meaning::Other,
            };
        }
        meaning
    }

    /// The names that the module `m` may give, those of the modules that its globs name too, and the globs of std's among those.
    /// False when a glob or a macro may give others.
    fn given(&self, m: usize, seen: &mut HashSet<usize>, names: &mut BTreeSet<String>, globs: &mut BTreeSet<Vec<String>>) -> bool {
        if !seen.insert(m) {
            return true;
        }
        // Each is a call in the one before.
        if seen.len() > MOST_GLOBS {
            return false;
        }
        let table = &self.tables[m];
        names.extend(table.items.keys().map(|name| (*name).to_string()));
        let mut all = !table.has_macro && !self.own.contains(self.krate.modules[m].file);
        for glob in &table.globs {
            all &= match (self.holds(&glob.cfg), glob.vis == Vis::Public) {
                (Some(false), _) => true,
                (Some(true), public) => match self.resolve(m, &glob.path.names(), 1) {
                    Meaning::Module(t) if public => self.given(t, seen, names, globs),
                    Meaning::Std(path) if public => {
                        globs.insert(path);
                        true
                    }
                    _ => false,
                },
                (None, _) => false,
            };
        }
        all
    }

    /// Put what other crates see of the module `m`, at `path`, in `out`. `around` has the modules on the way to it.
    fn export(&self, m: usize, path: &mut Vec<String>, around: &mut Vec<usize>, out: &mut Exports) {
        let (mut names, mut globs) = (BTreeSet::new(), BTreeSet::new());
        let all = self.given(m, &mut HashSet::new(), &mut names, &mut globs);
        for name in &names {
            path.push(name.clone());
            match self.lookup(m, name, true, 0) {
                Some(Meaning::Std(item)) if self.spend_on(path) => drop(out.names.insert(path.clone(), item)),
                Some(Meaning::Module(t)) if !around.contains(&t) && around.len() < DEEPEST => {
                    around.push(t);
                    self.export(t, path, around, out);
                    around.pop();
                }
                Some(Meaning::Own) if self.suspects.names.contains(name) && self.spend_on(path) => drop(out.own.insert(path.clone())),
                _ => {}
            }
            path.pop();
        }
        if all {
            let names = Arc::new(names);
            out.globs.extend(globs.into_iter().take_while(|_| self.spend_on(path)).map(|glob| (path.clone(), glob, Arc::clone(&names))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Exports, MayHandOn, after_pub, exports, given, imports, may_name_a_module, modules_of};
    use crate::outline::outline;
    use crate::{Cache, Config, Files, Lint, Memory, lint_change, lint_files, lint_located, subtract};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    /// What a library of `files` hands on.
    fn exported(files: &[(&str, &str)], features: &[&str]) -> Exports {
        let manifest = ("Cargo.toml", "[package]\nname = \"shim\"\nedition = \"2024\"\n");
        let all = files.iter().chain([&manifest]).map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()));
        let files = Memory::new(all);
        let on: BTreeSet<String> = features.iter().map(ToString::to_string).collect();
        let text = |path: &Path| files.text(path);
        exports(
            Path::new(""),
            (&files, &crate::krate::Cut::default()),
            &on,
            &text,
            &|_, text| outline(text, 2024),
            &super::Suspects::default(),
        )
    }

    /// What a library of `files` hands on of `Instant` and `sleep`, as `path = item`.
    fn handed_on(files: &[(&str, &str)], features: &[&str]) -> Vec<String> {
        let found = exported(files, features);
        found
            .under("shim", super::items_of("std::time::Instant::now std::thread::sleep").iter())
            .into_iter()
            .map(|(p, i)| format!("{} = {}", p.join("::"), i.join("::")))
            .collect()
    }

    fn of(text: &str) -> Vec<String> {
        handed_on(&[("src/lib.rs", text)], &[])
    }

    const INSTANT: [&str; 1] = ["shim::Instant = std::time::Instant"];

    #[test]
    fn a_pub_use_of_std_is_handed_on() {
        assert_eq!(of("pub use std::time::{Instant, SystemTime};"), INSTANT);
        assert_eq!(of("pub use ::std::time::Instant;"), INSTANT);
        assert_eq!(of("pub use core::time::Instant;"), ["shim::Instant = core::time::Instant"]);
        assert_eq!(of("pub use std::time::Instant as Clock;"), ["shim::Clock = std::time::Instant"]);
        assert_eq!(of("pub use std::thread::sleep;"), ["shim::sleep = std::thread::sleep"]);
        assert_eq!(of("pub use std::time;"), ["shim::time = std::time"]);
        assert_eq!(of("pub extern crate std as s;"), ["shim::s = std"]);
        assert_eq!(of("pub mod a { pub mod b { pub use std::time::Instant; } }"), ["shim::a::b::Instant = std::time::Instant"]);
        assert_eq!(of("pub use std::time::*;"), INSTANT);
        assert_eq!(of("mod a { pub use std::time::*; } pub use a::*;"), INSTANT);
    }

    #[test]
    fn a_name_is_followed_through_the_library() {
        for text in [
            "mod imp { pub use std::time::Instant; } pub use imp::Instant;",
            "mod imp { pub use std::time::Instant; } pub use self::imp::*;",
            "mod imp { pub(crate) mod a { pub use std::time::Instant; } pub use super::imp::a::Instant; } pub use crate::imp::Instant;",
        ] {
            assert_eq!(of(text), INSTANT, "{text}");
        }
        let files = [("src/lib.rs", "mod imp;\npub use imp::Instant;"), ("src/imp.rs", "pub use std::time::Instant;")];
        assert_eq!(handed_on(&files, &[]), INSTANT);
        // A file that hands nothing on isn't read for its names.
        let files = [("src/lib.rs", "mod imp;\npub use imp::*;\npub use std::thread::sleep;"), ("src/imp.rs", "pub struct Instant;")];
        assert_eq!(handed_on(&files, &[]), ["shim::sleep = std::thread::sleep"]);
    }

    #[test]
    fn what_may_be_something_else_is_not_handed_on() {
        for text in [
            "use std::time::Instant;",
            "pub(crate) use std::time::Instant;",
            "mod a { pub use std::time::Instant; }",
            "pub use other::Instant; pub use std::fmt;",
            "pub struct Instant; pub use std::time::*;",
            "use other::Instant; pub use std::time::*;",
            "pub use other::*; pub use std::time::*;",
            "m! {} pub use std::time::*;",
            "#[cfg(windows)] pub struct Instant; pub use a::*; mod a { pub use std::time::Instant; }",
            "mod a { pub struct Instant; } pub use a::*; pub use std::time::*;",
            "mod std { pub mod time { pub struct Instant; } } pub use std::time::Instant;",
            "mod time { pub struct Instant; } pub use time::Instant; pub use std::fmt;",
            "pub use a::Instant; mod a { pub use super::Instant; } pub use std::fmt;",
            "pub use self::std::time::Instant;",
            "mod a; pub use a::Instant; pub use std::fmt;",
            "#[cfg(target_arch = \"wasm32\")] pub use std::time::Instant;",
            "#[cfg(windows)] pub use std::time::Instant;",
            "#[cfg(not(target_os = \"macos\"))] pub use std::time::Instant; #[cfg(target_os = \"macos\")] pub use mac::Instant;",
            "#[cfg(feature = \"std\")] pub use std::time::Instant; #[cfg(not(feature = \"std\"))] pub use fake::Instant;",
        ] {
            assert_eq!(of(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_cfg_picks_what_the_common_hosts_have() {
        let wasm =
            "#[cfg(not(target_arch = \"wasm32\"))] pub use std::time::Instant; #[cfg(target_arch = \"wasm32\")] pub use web::Instant;";
        assert_eq!(of(wasm), INSTANT);
        let modules = "#[cfg(target_family = \"wasm\")] mod imp { pub struct Instant; } #[cfg(not(target_family = \"wasm\"))] mod imp { pub use std::time::Instant; } pub use imp::Instant;";
        assert_eq!(of(modules), INSTANT);
        let feature = "#[cfg(feature = \"std\")] pub use std::time::Instant; #[cfg(not(feature = \"std\"))] pub use fake::Instant;";
        assert_eq!(handed_on(&[("src/lib.rs", feature)], &["std"]), INSTANT);
        // The library is built without `cfg(test)` for another crate.
        assert_eq!(of("#[cfg(not(test))] pub use std::time::Instant; #[cfg(test)] pub use fake::Instant;"), INSTANT);
        assert_eq!(of("#[cfg(test)] pub use std::time::Instant; #[cfg(not(test))] pub use fake::Instant;"), [""; 0]);
    }

    #[test]
    fn modules_that_lead_to_each_other_end() {
        assert_eq!(of("pub mod a { pub use super::b; pub use std::time::Instant; } pub mod b { pub use super::a; }").len(), 2);
        // As deep as the modules are many.
        let chain: String = (0..20_000).map(|i| format!("pub mod m{i} {{ pub use super::m{}::*; }} ", i + 1)).collect();
        assert_eq!(
            of(&format!("{chain} pub mod m20000 {{ pub use std::time::Instant; }} pub use m0::*; pub use std::thread::sleep;")).len(),
            0
        );
        let many: String = (0..60)
            .map(|i| format!("pub mod m{i} {{ {} }} ", (0..60).map(|j| format!("pub use super::m{j}::*; ")).collect::<String>()))
            .collect();
        assert_eq!(of(&format!("{many} pub use std::time::Instant;")), [""; 0]);
    }

    #[test]
    fn the_scans_find_what_they_look_for() {
        for text in ["pub", "ppub u", "pupub(crate)  x pub", "p\u{e9}pub\u{e9}pubpub", "pu b", "puub pbub upub bpub", ""] {
            let want: Vec<&str> =
                text.match_indices("pub").map(|(at, _)| text[at + 3..].trim_start().trim_start_matches("(crate)").trim_start()).collect();
            assert_eq!(after_pub(text).collect::<Vec<_>>(), want, "{text}");
        }
        let modules = modules_of("a = [\"std::time::Instant::now\", { path = \"core::mem::take\" }, \"std::\", \"other::x\"]");
        assert_eq!(modules.iter().map(String::as_str).collect::<Vec<_>>(), ["mem", "time"]);
        let one_of = |text: &str| MayHandOn::of(text, &modules).one_of(&modules);
        for text in [
            "pub use std::time;",
            "pub(crate) use {b::c, core::{fmt, mem}};",
            "pub\n  extern crate alloc;",
            "pub use ::std as s;",
            "pub use std::*;",
            "pub use std::{self as s, fmt};",
            "pub use b::c; pub use std :: time::Instant;",
            "#[cfg(unix)] pub use std::time;",
            "mod a { pub use std::time; }",
            "/// What `pub use` is.\npub use std::time;",
            "let a = \"b\"; pub use std::time;",
        ] {
            assert!(one_of(text), "{text}");
        }
        for text in [
            "use std::time;",
            "pub use a::b; use std::time;",
            "pub use my_std::time;",
            "pub user: std::time",
            "pub use std::fmt;",
            "pub use stdx;",
            "pub",
            "/// As `pub use std::time;` has it.",
            "let a = \"pub use std::time;\";",
            "let a = \"mod a { pub use std::time; }\";",
        ] {
            assert!(!one_of(text), "{text}");
        }
        // Not what another list of the run asks for.
        assert!(!MayHandOn::of("pub use std::time;", &modules).one_of(&modules_of("std::mem::take")));
        assert!(may_name_a_module("pub mod  shim {", "shim") && may_name_a_module("use a::b as shim;", "shim"));
        assert_eq!(imports("use a; reuse b; use c::{d, use e}; user; use").collect::<Vec<_>>(), [" a", " c::{d, use e}", ""]);
        for text in [
            "use a::shim;",
            "pub use a :: {b, shim};",
            "use a::{shim, b};",
            "use a::{b::c, d::{shim}};",
            "// use it\nuse a::shim;",
            "use a::shim::{self, b as c};",
            "use a::{shim :: {b, self}};",
        ] {
            assert!(may_name_a_module(text, "shim"), "{text}");
        }
        for text in [
            "use shim::a; mod shims; amod shim",
            "use shim;",
            "use ::shim;",
            "use shim as a;",
            "use a::shim as b;",
            "use a::{shim::b};",
            "use a::shims;",
            "f(a, shim, b)",
        ] {
            assert!(!may_name_a_module(text, "shim"), "{text}");
        }
    }

    /// `work` takes a moment where it grows with the text, and minutes where it grows with its square.
    fn is_quick<T>(what: &str, work: impl FnOnce() -> T) -> T {
        let started = std::time::Instant::now();
        let out = work();
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{what} took {:?}", started.elapsed());
        out
    }

    #[test]
    fn a_text_of_many_starts_and_no_end_is_read_once() {
        let modules = modules_of("std::time::Instant::now std::mem::take");
        for part in [
            "pub use std::x ",
            "pub use ",
            "pub(",
            "pub (a) use std::{",
            "use shim ",
            "use a::shim, ",
            "pub  ",
            "\"pub use std::time ",
            ";pub use std::",
            "mod ",
        ] {
            for start in ["// ", "", "\""] {
                let text = format!("{start}{}", part.repeat(400_000 / part.len()));
                is_quick(part, || {
                    (MayHandOn::of(&text, &modules), after_pub(&text).count(), imports(&text).count(), may_name_a_module(&text, "shim"))
                });
            }
        }
        // The run, and the file's own scan for the names that an `as` gives.
        let text =
            format!("pub fn f() {{ println!(\"{{:?}}\", clock_shim::Instant::now()); }}\n{}", "// use pub use std::x,\n".repeat(20_000));
        assert_eq!(is_quick("a run", || found(&[("gallery/src/lib.rs", &text)])), ["gallery/src/lib.rs:1:31"]);
    }

    #[test]
    fn a_library_of_many_items_of_a_name_ends() {
        let n = 3_000;
        let items = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
        let same = items(&|_| "#[cfg(feature = \"x\")] pub fn X() {} ".into());
        let users = items(&|i| format!("pub use self::X as Y{i}; "));
        let cfg = format!("#[cfg(any({}))]", items(&|i| format!("feature = \"a{i}\", ")));
        for text in [
            format!("{same}{users}pub use std::time::Instant;"),
            format!("{cfg} pub fn X() {{}} {users}pub use std::time::Instant;"),
            format!(
                "pub mod a {{ {} }} {} pub use std::time::Instant;",
                items(&|i| format!("pub fn x{i}() {{}} ")),
                items(&|i| format!("pub mod m{i} {{ pub use super::a::*; }} "))
            ),
        ] {
            assert_eq!(is_quick(&text[..40], || of(&text)), [""; 0]);
        }
        // Many names for one item, and as many calls.
        let lib = items(&|i| format!("pub use std::time::Instant as Y{i};\n"));
        let calls = format!("pub fn f() {{ {} }}\n", items(&|i| format!("clock_shim::Y{i}::now(); ")));
        let all = is_quick("many names", || found(&[("clock-shim/src/lib.rs", &lib), ("gallery/src/lib.rs", &calls)]));
        assert_eq!(all.len(), n);
    }

    /// The bytes of the names in `found`, those that are shared once.
    fn held(found: &Exports) -> usize {
        let of = |path: &[String]| path.iter().map(String::len).sum::<usize>();
        let shared: BTreeMap<_, usize> =
            found.globs.iter().map(|(.., hidden)| (std::sync::Arc::as_ptr(hidden), hidden.iter().map(String::len).sum())).collect();
        let globs = found.globs.iter().map(|(module, glob, _)| of(module) + of(glob)).sum::<usize>();
        found.names.iter().map(|(path, item)| of(path) + of(item)).sum::<usize>() + globs + shared.values().sum::<usize>()
    }

    #[test]
    fn what_a_library_hands_on_is_not_held_many_times() {
        let n = 2_000;
        let items = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
        let long = "x".repeat(50_000);
        let names = items(&|i| format!("pub use self::Z{i}; "));
        for (what, text) in [
            ("one glob", format!("{}{names}", "pub use std::time::*; ".repeat(n))),
            ("globs", format!("{}{names}", items(&|i| format!("pub use std::m{i}::*; ")))),
            ("a long item", format!("pub use std::{long} as X; {}", items(&|i| format!("pub use self::X as Y{i}; ")))),
            ("a long glob", format!("pub mod m {{ pub use std::{long}::*; }} {}", items(&|i| format!("pub use self::m as Y{i}; ")))),
            ("a long module", format!("pub mod {long} {{ {} }}", items(&|i| format!("pub use std::time as Y{i}; ")))),
            ("globs in a long module", format!("pub mod {long} {{ {} }}", items(&|i| format!("pub use std::m{i}::*; ")))),
        ] {
            let found = is_quick(what, || exported(&[("src/lib.rs", &text)], &[]));
            assert!(held(&found) <= 8_000_000, "{what} holds {}", held(&found));
        }
        // A glob that is there twice still gives its names.
        assert_eq!(of("pub use std::time::*; pub use std::time::*;"), ["shim::Instant = std::time::Instant"]);
    }

    /// As clippy 1.100.1 has it (2026-12-23).
    #[test]
    fn a_function_that_the_library_renames_is_found() {
        let lib = ("clock-shim/src/lib.rs", "pub use std::thread::sleep as nap;\npub mod imp { pub use std::thread::sleep as rest; }\n");
        let text = "use clock_shim::nap;\nuse clock_shim::nap as n;\nfn f(d: std::time::Duration) {\n    clock_shim::nap(d);\n    clock_shim::imp::rest(d);\n    nap(d);\n    n(d);\n    println!(\"{:?}\", clock_shim::nap(d));\n    println!(\"{:?}\", n(d));\n    other::nap(d);\n}\n";
        let want: Vec<String> = ["4:5", "5:5", "6:5", "7:5", "8:22", "9:22"].iter().map(|at| format!("gallery/src/lib.rs:{at}")).collect();
        assert_eq!(found(&[lib, ("gallery/src/lib.rs", text)]), want);
    }

    const CLIPPY: &str = "disallowed-methods = [\"std::time::Instant::now\", \"std::thread::sleep\"]\n";
    const SHIM: &str = "[package]\nname = \"clock-shim\"\nedition = \"2024\"\n";
    const GALLERY: &str = "[package]\nname = \"gallery\"\nedition = \"2024\"\n[dependencies]\nclock-shim = { path = \"../clock-shim\" }\n";

    fn tree(files: &[(&str, &str)]) -> Memory {
        let mut all: BTreeMap<&str, &str> = BTreeMap::from([
            ("Cargo.toml", "[workspace]\nmembers = [\"clock-shim\", \"gallery\"]\nresolver = \"3\"\n"),
            ("clippy.toml", CLIPPY),
            ("clock-shim/Cargo.toml", SHIM),
            ("clock-shim/src/lib.rs", "pub use std::time::Instant;\n"),
            ("gallery/Cargo.toml", GALLERY),
            ("gallery/src/lib.rs", "use clock_shim::Instant;\npub fn f() { Instant::now(); }\n"),
        ]);
        all.extend(files.iter().copied());
        Memory::new(all.into_iter().filter(|(_, text)| !text.is_empty()).map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())))
    }

    /// The places of `disallowed_methods` in a workspace of a library and a crate that depends on it, with `files` in the place of
    /// the usual ones, or without those that are empty.
    fn found(files: &[(&str, &str)]) -> Vec<String> {
        let (files, config) = (tree(files), Config::with_every_preview());
        let mut cache = Cache::default();
        let first = lint_files(&files, &config, &mut cache, 2);
        let again = lint_files(&files, &config, &mut Cache::from_bytes(&cache.to_bytes()), 1);
        assert_eq!((&first.findings, again.hits), (&again.findings, again.files));
        let ours = first.findings.iter().filter(|(_, f)| f.lint == Lint::DisallowedMethods);
        ours.map(|(path, f)| format!("{path}:{}:{}", f.line, f.column)).collect()
    }

    /// Each as clippy 1.100.1 has it (2026-12-23), but for the misses that are named.
    #[test]
    fn a_path_through_a_library_of_the_tree_is_std_s() {
        assert_eq!(found(&[]), ["gallery/src/lib.rs:2:14"]);
        let text = "mod a { pub fn f() { clock_shim::Instant::now(); ::clock_shim::Instant::now(); } }\npub fn g() { println!(\"{:?}\", clock_shim::Instant::now()); }\n";
        assert_eq!(
            found(&[("gallery/src/lib.rs", text)]),
            ["gallery/src/lib.rs:1:22", "gallery/src/lib.rs:1:50", "gallery/src/lib.rs:2:31"]
        );
        // By the name that the package gives it, and as the workspace has it.
        let renamed = "[package]\nname = \"gallery\"\nedition = \"2021\"\n[dependencies]\nmy-clock = { workspace = true }\n";
        let root = "[workspace]\nmembers = [\"clock-shim\", \"gallery\"]\n[workspace.dependencies]\nmy-clock = { path = \"clock-shim\", package = \"clock-shim\" }\n";
        let text = "pub fn f() { my_clock::Instant::now(); }\n";
        assert_eq!(
            found(&[("Cargo.toml", root), ("gallery/Cargo.toml", renamed), ("gallery/src/lib.rs", text)]),
            ["gallery/src/lib.rs:1:14"]
        );
        // By the name of its library.
        let lib = format!("{SHIM}[lib]\nname = \"tick\"\n");
        assert_eq!(
            found(&[("clock-shim/Cargo.toml", &lib), ("gallery/src/lib.rs", "pub fn f() { tick::Instant::now(); }\n")]),
            ["gallery/src/lib.rs:1:14"]
        );
        // A program of the library's own package.
        let main = ("clock-shim/src/main.rs", "fn main() { clock_shim::Instant::now(); }\n");
        assert_eq!(found(&[main]), ["clock-shim/src/main.rs:1:13", "gallery/src/lib.rs:2:14"]);
    }

    #[test]
    fn what_the_crate_itself_names_so_is_its_own() {
        let own = "mod clock_shim { pub struct Instant; impl Instant { pub fn now() {} } }\n";
        for text in [
            format!("{own}pub fn f() {{ clock_shim::Instant::now(); }}\n"),
            format!("{own}mod m {{ use super::*; pub fn f() {{ clock_shim::Instant::now(); }} }}\n"),
            "use other::clock_shim;\nmod m { use super::*; pub fn f() { clock_shim::Instant::now(); } }\n".to_string(),
            "use other::clock_shim::{self, Instant as I};\nmod m { use super::*; pub fn f() { clock_shim::Instant::now(); } }\n"
                .to_string(),
            "use other::{a, clock_shim};\nmod m { use super::*; pub fn f() { clock_shim::Instant::now(); } }\n".to_string(),
            "use other::clock_shim;\nuse clock_shim::Instant;\npub fn f() { Instant::now(); }\n".to_string(),
            "use clock_shim::Instant; mod m { pub struct Instant; impl Instant { fn now() { Instant::now(); } } }".to_string(),
            "mod up;\nmod clock_shim { pub struct Instant; impl Instant { pub fn now() {} } }\n".to_string(),
        ] {
            let up = ("gallery/src/up.rs", "use super::*;\npub fn f() { clock_shim::Instant::now(); }\n");
            let files = [("gallery/src/lib.rs", text.as_str()), up];
            let files = if text.contains("mod up;") { &files[..] } else { &files[..1] };
            assert_eq!(found(files), [""; 0], "{text}");
        }
        // Edition 2015, where the path starts at the crate's root.
        let old = GALLERY.replace("2024", "2015");
        assert_eq!(found(&[("gallery/Cargo.toml", &old)]), [""; 0]);
        // A package that doesn't depend on the library, and one that isn't there.
        assert_eq!(found(&[("gallery/Cargo.toml", "[package]\nname = \"gallery\"\nedition = \"2024\"\n")]), [""; 0]);
        assert_eq!(found(&[("clock-shim/Cargo.toml", ""), ("clock-shim/src/lib.rs", "")]), [""; 0]);
    }

    #[test]
    fn a_change_to_a_library_is_a_finding_in_what_depends_on_it() {
        let std = "pub use std::time::Instant;\n";
        let own = "pub struct Instant;\nimpl Instant { pub fn now() {} }\n";
        let features = |default: &str| format!("{SHIM}[features]\ndefault = [{default}]\nreal = []\n");
        let by_feature = "#[cfg(feature = \"real\")] pub use std::time::Instant;\n#[cfg(not(feature = \"real\"))] mod imp;\n#[cfg(not(feature = \"real\"))] pub use imp::Instant;\n";
        let moved = format!("{SHIM}[lib]\npath = \"src/imp.rs\"\n");
        let (on, off) = (features("\"real\""), features(""));
        let (lib, imp, manifest) = ("clock-shim/src/lib.rs", "clock-shim/src/imp.rs", "clock-shim/Cargo.toml");
        let states: Vec<Vec<(&str, &str)>> = vec![
            vec![],
            vec![(lib, own)],
            vec![(lib, "mod imp;\npub use imp::Instant;\n"), (imp, std)],
            vec![(lib, "mod imp;\npub use imp::Instant;\n"), (imp, own)],
            vec![(lib, "mod imp;\npub use imp::Instant;\n"), (imp, "#![cfg(windows)]\npub use std::time::Instant;\n")],
            vec![(lib, own), (imp, std), (manifest, &moved)],
            vec![(lib, by_feature), (imp, own), (manifest, &on)],
            vec![(lib, by_feature), (imp, own), (manifest, &off)],
            vec![("clippy.toml", "")],
            vec![("gallery/Cargo.toml", "[package]\nname = \"gallery\"\nedition = \"2024\"\n")],
        ];
        let config = Config::with_every_preview();
        let mut any = 0;
        for base in states.iter().map(|files| tree(files)) {
            for head in states.iter().map(|files| tree(files)) {
                let all: BTreeSet<PathBuf> = base.paths().iter().chain(head.paths()).cloned().collect();
                let changed: Vec<PathBuf> = all.into_iter().filter(|p| base.read(p) != head.read(p)).collect();
                let [was, now] = [&base, &head].map(|side| lint_located(side, &config, &mut Cache::default(), 1));
                let change = lint_change(&base, &head, &changed, &config, &mut Cache::default(), 1);
                let places = |added: Vec<crate::Added>| {
                    let mut all: Vec<_> = added.into_iter().map(|a| (a.at.path, a.at.finding.line, a.at.finding.lint.name())).collect();
                    all.sort_unstable();
                    all
                };
                let (got, want) = (places(change.added), places(subtract(&was, &now)));
                assert_eq!(got, want, "{changed:?}");
                any += got.iter().filter(|(path, _, lint)| path == "gallery/src/lib.rs" && *lint == Lint::DisallowedMethods.name()).count();
            }
        }
        // From each of the six states without a finding to each of the four with one.
        assert_eq!(any, 24);
    }

    /// What two versions of a file give is compared in memory that grows with the file, not twofold with each module in another.
    #[test]
    fn a_change_to_a_library_with_deep_modules_is_seen() {
        let nested = |inside: &str, times: usize| format!("{}{inside}{}\n", "pub mod a { ".repeat(times), " }".repeat(times));
        let size = |times| given(&outline(&nested("pub fn f() {}", times), 2024).items).iter().map(|(_, one)| one.len()).sum::<usize>();
        assert!(size(20) <= 3 * size(10), "{} then {}", size(10), size(20));
        let lib = "clock-shim/src/lib.rs";
        let own = "pub struct Instant;\nimpl Instant { pub fn now() {} }\n";
        let before = tree(&[(lib, &format!("{}{own}", nested("pub fn f() {}", 100)))]);
        let after = tree(&[(lib, &format!("{}pub use std::time::Instant;\n", nested("pub fn g() {}", 100)))]);
        let change = lint_change(&before, &after, &[PathBuf::from(lib)], &Config::with_every_preview(), &mut Cache::default(), 1);
        assert_eq!((change.unchecked, change.unchecked_base), (Vec::new(), Vec::new()));
        let got = change.added.iter().filter(|a| a.at.finding.lint == Lint::DisallowedMethods);
        assert_eq!(got.map(|a| a.at.path.as_str()).collect::<Vec<_>>(), ["gallery/src/lib.rs"]);
    }

    /// Where a module ends is a part of what a file gives.
    #[test]
    fn an_item_that_leaves_its_module_is_a_change() {
        let of = |text: &str| given(&outline(text, 2024).items);
        assert_ne!(of("mod a { mod b { } fn f() {} }"), of("mod a { mod b { fn f() {} } }"));
        assert_ne!(of("mod a { } fn f() {}"), of("mod a { fn f() {} }"));
        assert_ne!(of("mod a;"), of("mod a {}"));
        assert_eq!(of("mod a { fn f() {} }"), of("\nmod a {\n    fn f() {}\n}"));
    }

    /// The module of the library's name hid it in another file of the package.
    #[test]
    fn a_module_that_goes_is_a_finding_in_the_files_beside_it() {
        let up = ("gallery/src/up.rs", "use super::*;\npub fn f() { clock_shim::Instant::now(); }\n");
        let own = ("gallery/src/own.rs", "pub mod clock_shim { pub struct Instant; impl Instant { pub fn now() {} } }\n");
        let lib = ("gallery/src/lib.rs", "mod own;\nmod up;\npub use own::*;\n");
        let (base, head) = (tree(&[lib, own, up]), tree(&[lib, (own.0, "pub fn f() {}\n"), up]));
        let changed = [PathBuf::from(own.0)];
        let change = lint_change(&base, &head, &changed, &Config::with_every_preview(), &mut Cache::default(), 1);
        let got: Vec<_> =
            change.added.iter().filter(|a| a.at.finding.lint == Lint::DisallowedMethods).map(|a| a.at.path.as_str()).collect();
        assert_eq!(got, ["gallery/src/up.rs"]);
    }

    /// A change to that file is seen in the package that it is in, not in the library's.
    #[test]
    fn a_module_from_another_package_is_not_read() {
        let lib = "#[path = \"../../gallery/src/made.rs\"]\nmod made;\npub use made::Instant;\npub use std::thread::sleep;\n";
        assert_eq!(found(&[("clock-shim/src/lib.rs", lib), ("gallery/src/made.rs", "pub use std::time::Instant;\n")]), [""; 0]);
    }
}
