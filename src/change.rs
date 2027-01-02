//! A change against its base: lint, on both sides, only the files the change can reach, and report only the
//! findings it adds (#15).
//!
//! Findings are counted by lint, file and item path (`impl Foo::bar`), not by line: an edit above a finding
//! moves its line, not the finding. A finding is the change's when its count under that key rose.
//!
//! What a file's answer depends on, in this tier, is its own text, the levels of its package (its
//! `Cargo.toml`, the root's, the nearest `clippy.toml`, the crate root's inner attributes) and what the
//! module tree hands down to it. So a change reaches:
//!
//! - every `.rs` file it changed;
//! - every file that a crate loads, by any number of `mod`s, below a changed file whose module summary changed (its
//!   `mod x;`s or its kept inner attributes), or in a package whose `Cargo.toml` did;
//! - every `.rs` file under a changed `Cargo.toml` or `clippy.toml`, and in the package of a changed crate
//!   root (`src/lib.rs`, `src/main.rs`);
//! - every `.rs` file in and below the directory of a changed file whose module summary changed (its `mod x;`s
//!   or its kept inner attributes), and the whole package when either side's summary has a `#[path]` or it gives
//!   another of std's macro names to a macro of its own;
//! - the files of its package whose `mod` loads a changed file with other inner attributes that set a level: those hold for the `mod` too;
//! - every `.rs` file when the `clippy.toml` that the root's own package gets is another, also one above the root;
//! - every file that is no target of the package of a changed file, though it is in one of cargo's usual places, or that is one on
//!   one side only, with the files that it loads: a crate may have it by what the changed file says to a macro;
//! - every file of the packages read of which another module, or none, is guessed to load it now ([`crate::generated`]), or in which a
//!   name such as `dbg!` may be another macro now, by a file that is a crate's on one side only. Only the two runs tell that
//!   ([`Elsewhere`]), so both are made again with these files: rare, and the cache has the others.
//!
//! `missing_safety_doc` and `duplicate_mod` depend on a file's whole crate. They run on every file of the packages
//! of the reached files, and their findings count in all of those files.
//!
//! What a macro writes may use a function or build a variant of a file that calls it, so a change to a macro is also looked for in the
//! packages that depend on its own by a path ([`mod@crate::dependents`]), and a file is linted too when a macro takes back a finding of it
//! on one side alone.
//!
//! A library may hand on a function of std's that `disallowed-methods` names. When what it hands on is another, the packages that
//! depend on it by a path are linted too, and so is a package whose own module of the library's name comes or goes.
//!
//! What [`crate::cargo_metadata`] says is of all members of the workspace, when any package turns it on. So when a manifest, a `clippy.toml`, a build
//! script or the attributes of a file change, or a Rust file comes or goes, both sides ask the levels of every package for it, and else neither asks.
//!
//! The module tree of each side is walked over the packages of the reached files only, so the work grows
//! with the change and the packages it touches, not with the repository. So a crate of a package that has no reached file
//! isn't seen, though it may load one by a `#[path]` or an `include!`. All packages are read only when one of them may decide what the
//! change adds by a file that it names: one that no crate seen has, so that it is left out or guessed for, and that isn't the same on
//! both sides (its text, its levels or what is said of it), or that is idle ([`crate::idle`]) and has a macro that a call in
//! a linted file may be of, or a `#[macro_use]` that may hand one on. A file that didn't change, and that by the change a crate of another package loads by an `include!` or a macro, or
//! names in an attribute, is missed.

use crate::builds::{Features, enabled};
use crate::check_cfg::CheckCfg;
use crate::conf::CARGO;
use crate::dependents::dependents;
use crate::files::{Files, named_in};
use crate::manifest;
use crate::modtree::{Loaders, Summary, may_load, summarize};
use crate::needed::Whole;
use crate::targets::{Found, look, scripts};
use crate::tree::{Elsewhere, Scope, Skip, by_reexports, lint_files, lint_scoped};
use crate::{Cache, Config, Finding, nesting};
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, TextSize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A finding with its file and the item it's in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    /// Relative to the tree's root.
    pub path: String,
    /// The items around the finding, outermost first, joined by `::`; empty at a file's top level.
    pub item: String,
    pub finding: Finding,
}

/// A finding the change added: one of the head's findings under a key whose count rose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Added {
    pub at: Located,
    /// How many findings the key has on each side.
    pub base: usize,
    pub head: usize,
}

/// What a change adds, and how much work that took.
#[derive(Debug, Default)]
pub struct Change {
    /// Files linted on the base side and on the head side.
    pub base_files: usize,
    pub head_files: usize,
    /// Files answered from the cache, both sides.
    pub hits: usize,
    /// The files of a crate that couldn't be read as UTF-8 text, as they are at the head: what is added may lack theirs.
    pub unreadable: Vec<String>,
    /// The others that couldn't be read at the head, which no crate is seen to use: see [`Report::skipped`](crate::Report::skipped).
    pub skipped: Vec<String>,
    /// The files that a crate has in more ways than nagz follows, at the head: see [`Report::cut`](crate::Report::cut).
    pub cut: Vec<String>,
    /// The others that couldn't be read at the base: what is added may have what they had already.
    pub unreadable_base: Vec<String>,
    /// The others that a crate has in more ways than nagz follows at the base.
    pub cut_base: Vec<String>,
    /// Every path at the head that wasn't checked, those of [`Change::unreadable`] and [`Change::cut`] included, and why: see
    /// [`Report::unchecked`](crate::Report::unchecked). While there is one, what is added may lack findings.
    pub unchecked: Vec<(String, String)>,
    /// The others at the base: what is added may have what they had already.
    pub unchecked_base: Vec<(String, String)>,
    /// See [`Report::warnings`](crate::Report::warnings), at the head.
    pub warnings: Vec<(String, String)>,
    /// See [`Report::lints`](crate::Report::lints), at the head.
    pub lints: crate::Checked,
    /// See [`Report::guessed`](crate::Report::guessed), at the head.
    pub guessed: Vec<(String, String)>,
    /// Those of [`Report::alone`](crate::Report::alone) at the head that have one of the findings in [`Change::added`].
    pub alone: Vec<String>,
    /// See [`Report::skips`](crate::Report::skips): the files are those of the change at the head, and one of the
    /// caller's paths is there when either side has a Rust file in it. The table is the head's.
    pub skips: Vec<Skip>,
    /// Every head finding under a key whose count rose, in path then source order.
    pub added: Vec<Added>,
}

/// The file a finding's key names, its item and its lint.
type Key = (String, String, crate::Lint);

/// The findings of `head` under keys whose count is higher than in `base`.
#[must_use]
pub fn subtract(base: &[Located], head: &[Located]) -> Vec<Added> {
    let count = |side: &[Located]| {
        let mut n: BTreeMap<Key, usize> = BTreeMap::new();
        for l in side {
            *n.entry((l.path.clone(), l.item.clone(), l.finding.lint)).or_default() += 1;
        }
        n
    };
    let (before, after) = (count(base), count(head));
    head.iter()
        .filter_map(|l| {
            let key = (l.path.clone(), l.item.clone(), l.finding.lint);
            let (b, h) = (before.get(&key).copied().unwrap_or(0), after[&key]);
            (h > b).then(|| Added { at: l.clone(), base: b, head: h })
        })
        .collect()
}

/// The `Cargo.toml` and `clippy.toml` names that change a package's levels.
fn is_config(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "Cargo.toml" || n == "clippy.toml" || n == ".clippy.toml")
}

/// Whether nagz may take names in a `cfg` for on or off by one of the files `changed`: a build script of a package of either side,
/// whatever its name, or cargo's configuration.
fn sets_names(sides: [&Whole<'_>; 2], changed: &[PathBuf]) -> bool {
    if changed.iter().any(|p| p.file_name().is_some_and(|n| n == "build.rs") || CARGO.iter().any(|name| p == Path::new(name))) {
        return true;
    }
    let names: BTreeSet<&str> = changed.iter().filter_map(|p| p.file_name()?.to_str()).collect();
    // A package may name a script outside of its directory, so each manifest counts; few have the name of a changed file in them.
    sides.iter().any(|side| {
        side.paths().iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml")).any(|path| {
            let Some(text) = side.text(path).filter(|text| names.iter().any(|name| text.contains(name))) else { return false };
            let dir = path.parent().unwrap_or(Path::new(""));
            scripts(&manifest::table(&text)).into_iter().any(|script| changed.contains(&named_in(dir, script)))
        })
    })
}

/// Whether a build script of the package in `dir`, one of the files `changed`, declares other names for a `cfg` on one side than on the
/// other. [`enabled`] has only those that it may set.
fn declares_another(sides: [&Whole<'_>; 2], dir: &Path, changed: &[PathBuf]) -> bool {
    let docs = sides.map(|side| manifest::table(&side.text(&dir.join("Cargo.toml")).unwrap_or_default()));
    let is_changed = docs.iter().flat_map(scripts).any(|script| changed.contains(&named_in(dir, script)));
    is_changed && {
        let [was, now] = [0, 1].map(|side| CheckCfg::in_tree(dir, &docs[side], None, &Features::new(), sides[side]));
        was != now
    }
}

/// `src/lib.rs` or `src/main.rs`: its inner attributes are part of its package's levels.
fn is_crate_root(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "lib.rs" || n == "main.rs") && path.parent().and_then(Path::file_name).is_some_and(|d| d == "src")
}

/// Where the files a `mod x;` in `path` names can be: beside it (a crate root, a `mod.rs` or a file reached
/// through a `#[path]`, which only the walk knows) or in the directory of its stem. Its directory holds both.
fn children(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).to_path_buf()
}

/// The directory of the nearest `Cargo.toml` above `path` on either side, or the root.
fn package_of(path: &Path, sides: &[&Whole<'_>]) -> PathBuf {
    let root = sides[0].root();
    let mut at = path.parent();
    while let Some(dir) = at {
        let manifest = dir.join("Cargo.toml");
        if sides.iter().any(|s| s.lists(&manifest)) {
            return dir.to_path_buf();
        }
        if dir == root {
            break;
        }
        at = dir.parent();
    }
    root.to_path_buf()
}

/// Those of `paths`, which are sorted, that are in `dir`: they are together.
fn files_in<'a>(paths: &'a [PathBuf], dir: &Path) -> impl Iterator<Item = &'a PathBuf> {
    paths[paths.partition_point(|p| p.as_path() < dir)..].iter().take_while(move |p| p.starts_with(dir))
}

/// What one side makes of the paths in `reach`: the summaries of the files, read once for all the links that lead to one (there
/// may be many to one directory), and where the directories lead, so that a file below a link costs no walk of its own.
#[derive(Default)]
struct Summaries {
    known: HashMap<PathBuf, Summary>,
    dirs: HashMap<PathBuf, PathBuf>,
}

impl Summaries {
    /// The summary of the file `path` leads to. A file that a link's directory has is looked for where its directory leads, by its name: a key that is known
    /// is no link, and one that is none is asked.
    fn of(&mut self, side: &Whole<'_>, path: &Path) -> &Summary {
        let by_dir = path.parent().zip(path.file_name()).map(|(dir, name)| {
            if !self.dirs.contains_key(dir) {
                self.dirs.insert(dir.to_path_buf(), side.real(dir));
            }
            self.dirs[dir].join(name)
        });
        let real = match by_dir {
            Some(real) if self.known.contains_key(&real) || side.link_to(&real).is_none() => real,
            _ => side.real(path),
        };
        self.known.entry(real).or_insert_with(|| side.text(path).map_or_default(|t| summarize(&t)))
    }
}

/// `changed` with the paths by which a symbolic link of either side leads to one of them: the link itself when it leads
/// somewhere else now.
fn through_links(sides: [&Whole<'_>; 2], changed: &[PathBuf]) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = changed.to_vec();
    for link in sides.iter().flat_map(|side| side.links()).collect::<BTreeSet<_>>() {
        let leads = sides.map(|side| side.real(link));
        if leads[0] != leads[1] {
            all.push(link.clone());
            // Of a directory, every file may be another.
            all.extend(sides.iter().flat_map(|side| files_in(side.paths(), link)).cloned());
        }
        for path in changed {
            let below = leads.iter().find_map(|to| path.strip_prefix(to).ok());
            all.extend(below.map(|rest| if rest.as_os_str().is_empty() { link.clone() } else { link.join(rest) }));
        }
    }
    all.sort_unstable();
    all.dedup();
    all
}

/// Add what each file of `loads` includes, or loads by a macro, on one side alone: it may be in builds that its `mod` isn't in. The
/// files go to `named`, and the directories in which any may be one to `within`.
fn loaded_in_another_way(
    sides: [&Whole<'_>; 2],
    loads: &[(&PathBuf, Loaders)],
    named: (&mut HashSet<PathBuf>, &mut BTreeSet<PathBuf>),
    within: (&mut Vec<PathBuf>, &mut Vec<PathBuf>),
) {
    let mut all = Loaders::default();
    for (path, loaders) in loads {
        if loaders.any || loaders.made {
            let of = if loaders.any { sides[1].root().to_path_buf() } else { package_of(path, &sides) };
            within.0.push(of.clone());
            within.1.push(of);
        }
        all.extend(loaders);
    }
    if !all.is_empty() {
        for side in sides {
            all.follow_links(side);
        }
        for path in sides.iter().flat_map(|side| side.paths()).filter(|p| all.name(p)) {
            named.0.insert(path.clone());
            named.1.insert(path.clone());
        }
    }
}

/// The files with a `mod` that may load one of `changed` whose inner attributes differ between the sides, in the package of that one.
/// `seen` has what is known of each side.
fn loading<'a>(sides: [&Whole<'_>; 2], seen: [&mut Summaries; 2], changed: impl Iterator<Item = &'a PathBuf>) -> HashSet<PathBuf> {
    let [before, after] = seen;
    let differs = |path: &&PathBuf| before.of(sides[0], path).inner != after.of(sides[1], path).inner;
    let files: HashSet<&Path> = changed.filter(differs).map(PathBuf::as_path).collect();
    let packages: BTreeSet<PathBuf> = files.iter().map(|p| package_of(p, &sides)).collect();
    let mut all = HashSet::new();
    for (side, seen) in sides.into_iter().zip([before, after]) {
        let within = packages.iter().flat_map(|dir| files_in(side.paths(), dir)).filter(|p| p.extension().is_some_and(|e| e == "rs"));
        let loads_one = |path: &&PathBuf| {
            // Whether a file's modules live beside it isn't known here, so both places count.
            let mut ways = seen.of(side, path).mods.iter().flat_map(|m| [true, false].map(|beside| (m, beside)));
            ways.any(|(m, beside)| may_load(path, beside, m, side).iter().any(|(child, _)| files.contains(child.as_path())))
        };
        all.extend(within.filter(loads_one).cloned());
    }
    all
}

/// Whether one of the files `changed` may alter the levels of a crate beside what a manifest says: by its attributes, or as a crate's root, or
/// a package's only file, that comes or goes. `seen` has what is known of each side.
fn sets_other_levels<'a>(sides: [&Whole<'_>; 2], seen: [&mut Summaries; 2], mut changed: impl Iterator<Item = &'a PathBuf>) -> bool {
    let [before, after] = seen;
    changed.any(|path| {
        let (was, now) = (before.of(sides[0], path), after.of(sides[1], path));
        (&was.inner, &was.cfgs) != (&now.inner, &now.cfgs) || sides[0].lists(path) != sides[1].lists(path)
    })
}

/// Add to `lint` the files that those of `from` load on either side, by any number of `mod`s.
fn add_loaded_below(sides: [&Whole<'_>; 2], from: &BTreeSet<PathBuf>, lint: &mut HashSet<PathBuf>) {
    for side in sides {
        let mut todo: Vec<PathBuf> = from.iter().cloned().collect();
        let mut seen: HashSet<PathBuf> = from.iter().cloned().collect();
        while let Some(path) = todo.pop() {
            let Some(text) = side.text(&path) else { continue };
            // Whether a file's modules live beside it isn't known here, so both places count.
            let Summary { mods, in_macros, .. } = summarize(&text);
            let decls = mods.iter().chain(&in_macros);
            let below = decls.flat_map(|m| [true, false].into_iter().flat_map(|beside| may_load(&path, beside, m, side)));
            let new: Vec<PathBuf> = below.map(|(child, _)| child).filter(|p| seen.insert(p.clone())).collect();
            lint.extend(new.iter().cloned());
            todo.extend(new);
        }
    }
}

/// What `changed` (paths as both sides name them) reaches: the files to lint on both sides and the
/// packages to read for their module trees.
pub(crate) fn reach(base: &Whole<'_>, head: &Whole<'_>, changed: &[PathBuf], threads: usize) -> Scope {
    let sides = [base, head];
    let mut lint = HashSet::new();
    let mut under: Vec<PathBuf> = Vec::new();
    let changed = &through_links(sides, changed);
    let of_package: Vec<(&PathBuf, PathBuf)> =
        changed.iter().filter(|p| is_config(p) || p.extension().is_some_and(|e| e == "rs")).map(|p| (p, package_of(p, &sides))).collect();
    let mut libraries: BTreeSet<PathBuf> = of_package.iter().filter(|(p, _)| is_config(p)).map(|(_, dir)| dir.clone()).collect();
    // Where what is handed down changed: these files, and every file in these directories.
    let mut from: BTreeSet<PathBuf> = BTreeSet::new();
    let mut all_from: Vec<PathBuf> = Vec::new();
    let (mut before, mut after) = (Summaries::default(), Summaries::default());
    let mut loads: Vec<(&PathBuf, Loaders)> = Vec::new();
    for path in changed {
        if is_config(path) {
            let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
            under.push(dir.clone());
            all_from.push(dir);
            continue;
        }
        // A `#[path]` may give any name to a module.
        let in_sources = || path.components().any(|c| ["src", "tests", "benches", "examples"].iter().any(|d| c.as_os_str() == *d));
        if path.extension().is_none_or(|e| e != "rs") && !in_sources() {
            continue;
        }
        lint.insert(path.clone());
        if is_crate_root(path) {
            under.push(package_of(path, &sides));
        }
        let (was, now) = (before.of(base, path), after.of(head, path));
        if !was.hands_down_the_same(now) {
            let moved = [was, now].iter().any(|s| s.mods.iter().chain(&s.in_macros).any(|m| m.path.is_some()));
            under.push(if moved { package_of(path, &sides) } else { children(path) });
            from.insert(path.clone());
            loads.push((path, was.loaders.differ(&now.loaders)));
            let macros = |s: &Summary| (s.macros.clone(), s.mods.iter().any(|m| m.macro_use));
            if macros(was) != macros(now) {
                under.push(package_of(path, &sides));
                all_from.push(package_of(path, &sides));
            }
        }
    }
    lint.extend(loading(sides, [&mut before, &mut after], loads.iter().map(|(path, _)| *path)));
    loaded_in_another_way(sides, &loads, (&mut lint, &mut from), (&mut under, &mut all_from));
    // The root's `clippy.toml` may be outside of the tree or where `CLIPPY_CONF_DIR` says, and then no path in `changed` tells
    // which packages it is for. When the root has one of its own, no package reads one from above.
    let [was, now] = sides.map(|side| side.clippy_toml(side.root()).map(|found| (side.clippy_text(&found.path), found.path)));
    if was != now {
        under.push(head.root().to_path_buf());
        all_from.push(head.root().to_path_buf());
    }
    let by_config = changed.iter().any(|p| is_config(p)) || sets_names(sides, changed);
    if by_config {
        // A manifest may turn on a feature of another package, and a new build script or cargo's configuration names in a `cfg`.
        let [was, now] = sides.map(|side| enabled(side));
        for dir in was.keys().chain(now.keys()).filter(|dir| was.get(*dir) != now.get(*dir) || declares_another(sides, dir, changed)) {
            under.push(dir.clone());
            all_from.push(dir.clone());
            libraries.insert(dir.clone());
        }
    }
    under.extend(by_reexports(sides, &libraries, &of_package, threads));
    // Which files are targets depends on which are there, and whether an idle file counts on what the others of its package name.
    let dirs: BTreeSet<&Path> = changed.iter().filter(|p| lint.contains(*p)).filter_map(|p| p.parent()).collect();
    // A name is given, as a package is looked for above it.
    for dir in dirs.into_iter().map(|dir| package_of(&dir.join("a"), &sides)).collect::<BTreeSet<_>>() {
        let [was, now] = sides.map(|side| {
            let doc = side.text(&dir.join("Cargo.toml")).map_or_default(|text| manifest::table(&text));
            look(&dir, &doc, side)
        });
        let roots = |found: &Found| found.targets.iter().map(|t| t.root.clone()).collect::<BTreeSet<PathBuf>>();
        let mut other: BTreeSet<PathBuf> = roots(&was).symmetric_difference(&roots(&now)).cloned().collect();
        other.extend(was.idle.into_iter().chain(now.idle));
        lint.extend(other.iter().cloned());
        from.extend(other);
    }
    // Then no file has to be looked for: each that a side's crates have is linted, one in a `vendor/` too.
    let all = all_from.iter().any(|d| d == base.root() || d == head.root());
    if all {
        all_from.clear();
    }
    for side in sides {
        for path in side.paths().iter().filter(|p| p.extension().is_some_and(|e| e == "rs")) {
            if under.iter().any(|d| path.starts_with(d)) {
                lint.insert(path.clone());
            }
            if all_from.iter().any(|d| path.starts_with(d)) {
                from.insert(path.clone());
            }
        }
    }
    add_loaded_below(sides, &from, &mut lint);
    let dirs: HashSet<&Path> = lint.iter().filter_map(|p| p.parent()).collect();
    let mut read: BTreeSet<PathBuf> = dirs.into_iter().map(|dir| package_of(&dir.join("a"), &sides)).collect();
    let (packages, by_library) = if all { Default::default() } else { dependents([base, head], changed, &|path| package_of(path, &sides)) };
    read.extend(packages);
    let members = by_config || sets_other_levels(sides, [&mut before, &mut after], changed.iter().filter(|p| lint.contains(*p)));
    Scope { read: read.into_iter().collect(), all, by_library, lint, members }
}

/// The item path of each `(line, column)` in `text` (1-based, column in characters): empty for a place in no item, and for
/// every place of a text that nests too deep to be parsed ([`Report::too_deep`](crate::Report::too_deep)).
#[must_use]
pub fn items_at(text: &str, at: &[(u32, u32)]) -> Vec<String> {
    let Some(file) = nesting::tree(text) else { return vec![String::new(); at.len()] };
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    at.iter()
        .map(|&(line, column)| {
            let start = starts.get((line as usize).saturating_sub(1)).copied().unwrap_or(text.len());
            let rest = &text[start..];
            let skip = rest.char_indices().nth((column as usize).saturating_sub(1)).map_or(rest.len(), |(i, _)| i);
            let offset = TextSize::try_from(start + skip).unwrap_or_default();
            let Some(token) = file.syntax().token_at_offset(offset).right_biased() else { return String::new() };
            let mut names: Vec<String> = token.parent_ancestors().filter_map(|n| item_name(&n)).collect();
            names.reverse();
            names.join("::")
        })
        .collect()
}

/// The name an item adds to a path: `f`, `mod m`, `impl Trait for T`.
fn item_name(node: &ra_ap_syntax::SyntaxNode) -> Option<String> {
    let squash = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(i) = ast::Impl::cast(node.clone()) {
        let ty = i.self_ty().map_or_default(|t| squash(t.to_string()));
        return Some(match i.trait_() {
            Some(t) => format!("impl {} for {ty}", squash(t.to_string())),
            None => format!("impl {ty}"),
        });
    }
    let named: Option<ast::Name> = match_ast_name(node);
    named.map(|n| n.text().to_string())
}

fn match_ast_name(node: &ra_ap_syntax::SyntaxNode) -> Option<ast::Name> {
    if let Some(i) = ast::Fn::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Module::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Struct::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Enum::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Union::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Trait::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Const::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::Static::cast(node.clone()) {
        return i.name();
    }
    if let Some(i) = ast::TypeAlias::cast(node.clone()) {
        return i.name();
    }
    None
}

/// A report's findings with their item paths, reading each file with findings from `source` once.
fn locate(source: &dyn Files, findings: Vec<(String, Finding)>) -> Vec<Located> {
    let mut by_file: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    for (path, f) in findings {
        by_file.entry(path).or_default().push(f);
    }
    let mut out = Vec::new();
    for (path, found) in by_file {
        let text = source.text(&source.root().join(&path)).unwrap_or_default();
        // A manifest has no items.
        let items = if Path::new(&path).extension().is_some_and(|e| e == "rs") {
            items_at(&text, &found.iter().map(|f| (f.line, f.column)).collect::<Vec<_>>())
        } else {
            vec![String::new(); found.len()]
        };
        out.extend(found.into_iter().zip(items).map(|(finding, item)| Located { path: path.clone(), item, finding }));
    }
    out
}

/// Every finding of a full run on `source`, with its item path: what [`lint_change`] is checked against.
#[must_use]
pub fn lint_located(source: &dyn Files, base: &Config, cache: &mut Cache, threads: usize) -> Vec<Located> {
    let report = lint_files(source, base, cache, threads);
    locate(source, report.findings)
}

/// Lint the change from `base` to `head` and keep what it adds. `changed` names every path that differs
/// between the two, as both name it (a deleted or added file included); the two sides share a root.
#[must_use]
pub fn lint_change(base: &dyn Files, head: &dyn Files, changed: &[PathBuf], config: &Config, cache: &mut Cache, threads: usize) -> Change {
    let [base, head] = &[base, head].map(|side| Whole::of_run(side, config));
    let mut scope = reach(base, head, changed, threads);
    let (mut before, mut was) = lint_scoped(base, config, cache, threads, Some(&scope));
    let (mut after, mut now) = lint_scoped(head, config, cache, threads, Some(&scope));
    // What another file says of one, such as a macro that takes back its finding, may differ though the file didn't change: the few
    // there are, are linted too.
    let all = scope.all;
    let differ = |was: &Elsewhere, now: &Elsewhere| if all { HashSet::new() } else { was.differ(now, |path| head.text(path)) };
    let mut more = differ(&was, &now);
    if !scope.read.iter().any(|dir| dir == head.root()) && was.is_unsure(&now, |path| scope.lint.contains(path) || more.contains(path)) {
        // Rare enough to read all packages, on both sides alike.
        scope.read = vec![head.root().to_path_buf()];
        (before, was) = lint_scoped(base, config, cache, threads, Some(&scope));
        (after, now) = lint_scoped(head, config, cache, threads, Some(&scope));
        more = differ(&was, &now);
    }
    more.retain(|path| !scope.lint.contains(path));
    if !more.is_empty() {
        scope.lint.extend(more);
        before = lint_scoped(base, config, cache, threads, Some(&scope)).0;
        after = lint_scoped(head, config, cache, threads, Some(&scope)).0;
    }
    let others = |base: Vec<String>, head: &[String]| base.into_iter().filter(|p| !head.contains(p)).collect();
    // The caller's come first on both sides. The table's are each side's own.
    for (now, was) in after.skips.iter_mut().zip(&before.skips).filter(|(now, was)| !now.by_table && !was.by_table) {
        now.there |= was.there;
    }
    let unchecked = after.unchecked();
    // A lint that the base didn't check has no finding there: all of its findings at the head are the change's, which turned it on.
    let unchecked_base = before.unchecked_files().into_iter().filter(|u| !unchecked.contains(u)).collect();
    let mut change = Change {
        base_files: before.files,
        head_files: after.files,
        hits: before.hits + after.hits,
        unreadable_base: others(before.unreadable, &after.unreadable),
        cut_base: others(before.cut, &after.cut),
        unchecked_base,
        unchecked,
        warnings: after.warnings,
        lints: after.lints,
        guessed: after.guessed,
        alone: after.alone,
        skips: after.skips,
        unreadable: after.unreadable,
        skipped: after.skipped,
        cut: after.cut,
        added: Vec::new(),
    };
    change.added = subtract(&locate(base, before.findings), &locate(head, after.findings));
    change.alone.retain(|path| change.added.iter().any(|a| a.at.path == *path));
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Memory;
    use crate::{Level, Lint};

    #[test]
    fn items_name_the_path_down_to_the_finding() {
        let text = "mod m {\n    impl  Foo {\n        fn bar() { x.unwrap(); }\n    }\n}\nfn top() {}\n";
        assert_eq!(items_at(text, &[(3, 20), (6, 1), (1, 1)]), ["m::impl Foo::bar", "top", "m"]);
    }

    #[test]
    fn a_moved_finding_is_not_added_and_a_second_one_in_the_item_is() {
        let f = |line| Finding { lint: Lint::UnwrapUsed, level: Level::Warn, line, column: 1, message: String::new(), suggestion: None };
        let at = |line, item: &str| Located { path: "a.rs".into(), item: item.into(), finding: f(line) };
        assert_eq!(subtract(&[at(3, "f")], &[at(9, "f")]), []);
        let added = subtract(&[at(3, "f")], &[at(9, "f"), at(10, "f"), at(11, "g")]);
        assert_eq!(added.iter().map(|a| (a.at.finding.line, a.base, a.head)).collect::<Vec<_>>(), [(9, 1, 2), (10, 1, 2), (11, 0, 1)]);
    }

    #[test]
    fn a_changed_summary_reaches_the_files_below_and_nothing_else() {
        let files = |lib: &str| {
            Memory::new([
                (PathBuf::from("Cargo.toml"), b"[package]\nname = \"a\"\n".to_vec()),
                (PathBuf::from("src/lib.rs"), lib.as_bytes().to_vec()),
                (PathBuf::from("src/a.rs"), b"mod b;\n".to_vec()),
                (PathBuf::from("src/a/b.rs"), Vec::new()),
                (PathBuf::from("src/c.rs"), Vec::new()),
                (PathBuf::from("src/c/d.rs"), Vec::new()),
            ])
        };
        let (base, head) = (files("mod a;\nmod c;\n"), files("mod a;\nmod c;\n"));
        let one = |changed: &str| {
            let mut got: Vec<PathBuf> =
                reach(&Whole::new(&base), &Whole::new(&head), &[PathBuf::from(changed)], 1).lint.into_iter().collect();
            got.sort();
            got
        };
        assert_eq!(one("src/c/d.rs"), [PathBuf::from("src/c/d.rs")]);
        let head = files("#![allow(clippy::todo)]\nmod a;\nmod c;\n");
        let all = reach(&Whole::new(&base), &Whole::new(&head), &[PathBuf::from("src/lib.rs")], 1).lint;
        assert_eq!(all.len(), 5, "a crate root reaches its package");
    }

    #[test]
    fn a_file_below_a_link_has_the_summary_of_what_it_leads_to() {
        let link = |a: &str, b: &str| (PathBuf::from(a), PathBuf::from(b));
        let files = [("docs/x.rs", "mod m;\n"), ("docs/y.rs", "")].map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec()));
        // `docs/z.rs` is a link too: what is below another link may lead somewhere else than its name says.
        let tree = Memory::with_links(files, [link("src/d1", "../docs"), link("src/d2", "../docs"), link("docs/z.rs", "y.rs")]);
        let side = Whole::new(&tree);
        let mut seen = Summaries::default();
        let mods = |seen: &mut Summaries, path: &str| seen.of(&side, Path::new(path)).mods.len();
        let got = ["src/d1/x.rs", "src/d2/x.rs", "src/d1/z.rs", "src/d2/z.rs", "docs/z.rs", "docs/x.rs", "src/d1/y.rs"]
            .map(|p| mods(&mut seen, p));
        assert_eq!(got, [1, 1, 0, 0, 0, 1, 0]);
        assert_eq!(seen.known.len(), 2, "one summary for each file that the links lead to");
    }
}
