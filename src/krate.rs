//! A crate as its [`Outline`]s give it: the files its `mod`s load, its modules and the names in them, and what it
//! exports. The syntax's answer to rustc's `EffectiveVisibilities::is_exported`.
//!
//! [`crate::modtree`] keeps what a file inherits, once per file; here a file is a module each time one loads it.

use crate::files::Files;
use crate::modtree::normalize;
use crate::outline::{At, Attrs, Item, Mod, Outline};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A module, or a block with items in it.
pub(crate) struct Module<'a> {
    pub(crate) file: &'a Path,
    pub(crate) items: &'a [Item],
    /// Its own attributes and those of everything around it, outermost first.
    pub(crate) attrs: Attrs,
    parent: Option<usize>,
    /// A block: a name that isn't in it is looked for in what is around it.
    block: bool,
    /// The module each `mod` item is, by the item's index; several when a `cfg_attr` picks the file.
    children: HashMap<usize, Vec<usize>>,
}

/// A file loaded as a module.
pub(crate) struct Load {
    pub(crate) file: PathBuf,
    /// The file with the `mod`, and where it starts.
    pub(crate) from: PathBuf,
    pub(crate) at: At,
    pub(crate) attrs: Attrs,
}

#[derive(Default)]
pub(crate) struct Crate<'a> {
    /// The root first; a module before those in it, in source order.
    pub(crate) modules: Vec<Module<'a>>,
    /// In the order clippy visits them.
    pub(crate) loads: Vec<Load>,
    /// Files it loads that weren't in the outlines: it is whole when there are none.
    pub(crate) missing: BTreeSet<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Space {
    Type,
    Value,
}

/// An item, by its module and its place in it.
pub(crate) type Place = (usize, usize);

/// The lookups under way: an import that leads back to itself has no answer there.
type Seen = HashSet<(usize, String, Space, bool)>;

/// Where a module's `mod x;`s are looked for: `dir`, or `dir/<stem>` without a `#[path]`.
#[derive(Clone)]
struct Dir {
    dir: PathBuf,
    stem: Option<String>,
}

impl Dir {
    fn children(&self) -> PathBuf {
        self.stem.as_ref().map_or_else(|| self.dir.clone(), |s| self.dir.join(s))
    }
}

/// How deep modules nest before a walk gives up: a `#[path]` can lead back to its own file.
const DEEPEST: usize = 64;

impl<'a> Crate<'a> {
    /// The crate of `root`, whose modules inherit `above`, from the outlines of its files.
    pub(crate) fn walk(root: &'a Path, above: &Attrs, outlines: &'a HashMap<PathBuf, Outline>, files: &dyn Files) -> Crate<'a> {
        let mut out = Crate::default();
        let Some(outline) = outlines.get(root) else {
            out.missing.insert(root.to_path_buf());
            return out;
        };
        let dir = Dir { dir: root.parent().unwrap_or(Path::new("")).to_path_buf(), stem: None };
        let mut walk = Walk { outlines, files, out, active: vec![root] };
        walk.module(root, &outline.items, above.then(&outline.attrs), None, false, &dir);
        walk.out
    }

    /// The nearest module at or around `m` that isn't a block.
    fn module_of(&self, mut m: usize) -> usize {
        while self.modules[m].block {
            let Some(parent) = self.modules[m].parent else { break };
            m = parent;
        }
        m
    }

    /// The items called `name` in the module `m`, through its imports. With `exported`, only what a `pub` gives
    /// those outside it.
    fn lookup(&self, m: usize, name: &str, space: Space, exported: bool, seen: &mut Seen) -> Vec<Place> {
        if !seen.insert((m, name.to_string(), space, exported)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut named = false;
        for (i, item) in self.modules[m].items.iter().enumerate() {
            let (found, public) = match item {
                Item::Use(u) if u.name.as_deref() == Some(name) => {
                    let found = self.resolve(m, &u.path, space, seen);
                    (if u.public { self.only_public(found) } else { found }, u.public)
                }
                Item::Mod(x) if x.name == name && space == Space::Type => (vec![(m, i)], x.public),
                Item::Trait { name: n, public, .. } | Item::Type { name: n, public, .. } if n == name && space == Space::Type => {
                    (vec![(m, i)], *public)
                }
                Item::Fn { name: n, public, .. } | Item::Value { name: n, public } if n == name && space == Space::Value => {
                    (vec![(m, i)], *public)
                }
                _ => continue,
            };
            named |= !found.is_empty();
            if public || !exported {
                out.extend(found);
            }
        }
        // A name that a module has itself hides a glob's.
        if !named {
            for u in self.globs(m, exported) {
                for target in self.modules_at(m, u, seen) {
                    let found = self.lookup(target, name, space, exported, seen);
                    out.extend(found);
                }
            }
        }
        seen.remove(&(m, name.to_string(), space, exported));
        out
    }

    /// The paths of the globs in `m`, or of its `pub` ones.
    fn globs(&self, m: usize, public: bool) -> impl Iterator<Item = &'a [String]> {
        self.modules[m].items.iter().filter_map(move |i| match i {
            Item::Use(u) if u.name.is_none() && (u.public || !public) => Some(u.path.as_slice()),
            _ => None,
        })
    }

    fn only_public(&self, mut places: Vec<Place>) -> Vec<Place> {
        places.retain(|&(m, i)| match &self.modules[m].items[i] {
            Item::Mod(Mod { public, .. })
            | Item::Fn { public, .. }
            | Item::Trait { public, .. }
            | Item::Type { public, .. }
            | Item::Value { public, .. } => *public,
            _ => false,
        });
        places
    }

    /// The modules `path` names from `m`.
    fn modules_at(&self, m: usize, path: &[String], seen: &mut Seen) -> Vec<usize> {
        match path {
            // `use crate::*`, `use super::*`: no item, so not one `resolve` finds.
            [.., last] if matches!(last.as_str(), "crate" | "self" | "super") => {
                self.start(m, path).map(|(at, _)| at).into_iter().collect()
            }
            _ => self.children(&self.resolve(m, path, Space::Type, seen)),
        }
    }

    fn children(&self, places: &[Place]) -> Vec<usize> {
        places.iter().flat_map(|&(m, i)| self.modules[m].children.get(&i).into_iter().flatten().copied()).collect()
    }

    /// Where a path that starts with `crate`, `self` or `super` goes on from, and how many names that took.
    fn start(&self, m: usize, path: &[String]) -> Option<(usize, usize)> {
        let mut at = match path.first()?.as_str() {
            "crate" => 0,
            "self" | "super" => self.module_of(m),
            _ => return None,
        };
        let mut used = usize::from(path[0] != "super");
        while path.get(used).is_some_and(|s| s == "super") {
            at = self.module_of(self.modules[at].parent?);
            used += 1;
        }
        Some((at, used))
    }

    /// The items `path` names from `m`; none for another crate's.
    fn resolve(&self, m: usize, path: &[String], space: Space, seen: &mut Seen) -> Vec<Place> {
        let space_of = |i: usize| if i + 1 == path.len() { space } else { Space::Type };
        let (mut found, mut next) = if let Some((at, used)) = self.start(m, path) {
            let Some(name) = path.get(used) else { return Vec::new() };
            (self.lookup(at, name, space_of(used), false, seen), used + 1)
        } else {
            let Some(name) = path.first().filter(|n| !n.is_empty()) else { return Vec::new() };
            let mut at = m;
            loop {
                let found = self.lookup(at, name, space_of(0), false, seen);
                match self.modules[at].parent {
                    Some(parent) if found.is_empty() && self.modules[at].block => at = parent,
                    _ => break (found, 1),
                }
            }
        };
        while next < path.len() {
            found = self.children(&found).into_iter().flat_map(|at| self.lookup(at, &path[next], space_of(next), false, seen)).collect();
            next += 1;
        }
        found
    }

    /// The types and traits `path` names from `m`, through type aliases.
    pub(crate) fn types(&self, m: usize, path: &[String]) -> Vec<Place> {
        let mut out = Vec::new();
        let mut todo = vec![(m, path)];
        let mut done = HashSet::new();
        while let Some((m, path)) = todo.pop() {
            for place in self.resolve(m, path, Space::Type, &mut Seen::new()) {
                if !done.insert(place) {
                    continue;
                }
                match &self.modules[place.0].items[place.1] {
                    Item::Type { alias, .. } if !alias.is_empty() => todo.push((place.0, alias)),
                    _ => out.push(place),
                }
            }
        }
        out
    }

    /// Every name a glob of `m` can give, in both spaces.
    fn names(&self, m: usize, seen: &mut HashSet<usize>, out: &mut BTreeSet<&'a str>) {
        if !seen.insert(m) {
            return;
        }
        for item in self.modules[m].items {
            match item {
                Item::Mod(Mod { name, public: true, .. })
                | Item::Fn { name, public: true, .. }
                | Item::Trait { name, public: true, .. }
                | Item::Type { name, public: true, .. }
                | Item::Value { name, public: true } => {
                    out.insert(name);
                }
                Item::Use(u) if u.public => match &u.name {
                    Some(name) => {
                        out.insert(name);
                    }
                    None => {
                        for target in self.modules_at(m, &u.path, &mut Seen::new()) {
                            self.names(target, seen, out);
                        }
                    }
                },
                _ => {}
            }
        }
    }

    /// The items that other crates can name: `pub` ones in modules that they can name, and what those modules
    /// `pub use`.
    pub(crate) fn exports(&self) -> HashSet<Place> {
        let mut out = HashSet::new();
        let mut done = HashSet::new();
        let mut todo = vec![0];
        while let Some(m) = todo.pop() {
            if m >= self.modules.len() || !done.insert(m) {
                continue;
            }
            let mut names = BTreeSet::new();
            self.names(m, &mut HashSet::new(), &mut names);
            for name in names {
                for space in [Space::Type, Space::Value] {
                    for place in self.lookup(m, name, space, true, &mut Seen::new()) {
                        if out.insert(place) {
                            todo.extend(self.children(&[place]));
                        }
                    }
                }
            }
        }
        out
    }
}

struct Walk<'a, 'f> {
    outlines: &'a HashMap<PathBuf, Outline>,
    files: &'f dyn Files,
    out: Crate<'a>,
    /// The files being loaded: rustc refuses one that loads itself.
    active: Vec<&'a Path>,
}

impl<'a> Walk<'a, '_> {
    fn module(&mut self, file: &'a Path, items: &'a [Item], attrs: Attrs, parent: Option<usize>, block: bool, dir: &Dir) -> usize {
        let me = self.out.modules.len();
        self.out.modules.push(Module { file, items, attrs: attrs.clone(), parent, block, children: HashMap::new() });
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Block { attrs: own, items } => {
                    self.module(file, items, attrs.then(own), Some(me), true, dir);
                }
                Item::Mod(m) => {
                    let children = self.child(file, m, &attrs.then(&m.attrs), me, dir);
                    self.out.modules[me].children.insert(i, children);
                }
                _ => {}
            }
        }
        me
    }

    /// The modules that `m`, in the module `parent` of `file`, can be: one for each file a `cfg_attr` may pick.
    fn child(&mut self, file: &'a Path, m: &'a Mod, attrs: &Attrs, parent: usize, dir: &Dir) -> Vec<usize> {
        let mut children = Vec::new();
        // The predicates of the paths before: the first one that is on wins.
        let mut not: Vec<String> = Vec::new();
        let paths = m.paths.iter().map(|(when, path)| (when.as_ref(), Some(path))).chain([(None, None)]);
        for (when, path) in paths {
            let mut attrs = attrs.clone();
            attrs.cfg.extend(not.iter().cloned());
            attrs.cfg.extend(when.cloned());
            if let Some(items) = &m.items {
                let dir = match path {
                    Some(path) => Dir { dir: normalize(&dir.dir.join(path)), stem: None },
                    None => Dir { dir: dir.children().join(&m.name), stem: None },
                };
                children.push(self.module(file, items, attrs, Some(parent), false, &dir));
            } else if let Some((found, inside)) = self.find(&m.name, path, dir) {
                children.extend(self.load(file, m, &found, attrs, parent, &inside));
            }
            match when {
                Some(when) => not.push(format!("not({when})")),
                None => break,
            }
        }
        children
    }

    /// The file of `mod name;`, and where its own `mod`s are.
    fn find(&self, name: &str, path: Option<&String>, dir: &Dir) -> Option<(PathBuf, Dir)> {
        let beside = |file: &Path, stem: Option<String>| Dir { dir: file.parent().unwrap_or(Path::new("")).to_path_buf(), stem };
        if let Some(path) = path {
            let file = normalize(&dir.dir.join(path));
            let inside = beside(&file, None);
            return self.files.has(&file).then_some((file, inside));
        }
        let base = dir.children();
        let (flat, nested) = (normalize(&base.join(format!("{name}.rs"))), normalize(&base.join(name).join("mod.rs")));
        if self.files.has(&flat) {
            let inside = beside(&flat, Some(name.to_string()));
            return Some((flat, inside));
        }
        let inside = beside(&nested, None);
        self.files.has(&nested).then_some((nested, inside))
    }

    fn load(&mut self, from: &'a Path, m: &Mod, file: &Path, attrs: Attrs, parent: usize, dir: &Dir) -> Option<usize> {
        let Some((file, outline)) = self.outlines.get_key_value(file) else {
            self.out.missing.insert(file.to_path_buf());
            return None;
        };
        if self.active.len() > DEEPEST || self.active.contains(&file.as_path()) {
            return None;
        }
        let attrs = attrs.then(&outline.attrs);
        self.out.loads.push(Load { file: file.clone(), from: from.to_path_buf(), at: m.start, attrs: attrs.clone() });
        self.active.push(file);
        let child = self.module(file, &outline.items, attrs, Some(parent), false, dir);
        self.active.pop();
        Some(child)
    }
}
