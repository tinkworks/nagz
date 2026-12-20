//! A crate as its [`Outline`]s give it: the files its `mod`s load and its modules. [`crate::names`] is what the names
//! in them mean.
//!
//! [`crate::modtree`] keeps what a file inherits, once per file; here a file is a module each time one loads it.

use crate::files::Files;
use crate::modtree::normalize;
use crate::outline::{At, Attrs, Item, Mod, Outline};
use crate::targets::Builds;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// A module, or a block with items in it.
pub(crate) struct Module<'a> {
    pub(crate) file: &'a Path,
    /// Empty for the root and for a block.
    pub(crate) name: &'a str,
    pub(crate) items: &'a [Item],
    /// Its own attributes and those of everything around it, outermost first.
    pub(crate) attrs: Attrs,
    pub(crate) parent: Option<usize>,
    /// How many of the first predicates in `attrs` are on the `mod`s that load its file, and not in the file.
    pub(crate) outside: usize,
    /// The modules in it, at any depth, are those from the next one up to this.
    pub(crate) end: usize,
    /// A block: a name that isn't in it is looked for in what is around it.
    pub(crate) block: bool,
    /// The module each `mod` item is, by the item's index; several when a `cfg_attr` picks the file.
    pub(crate) children: HashMap<usize, Vec<usize>>,
}

/// A file loaded as a module.
pub(crate) struct Load {
    pub(crate) file: PathBuf,
    /// The module it is.
    pub(crate) module: usize,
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
    /// Files it loads that are in more files than a walk follows: it lacks them.
    pub(crate) cut: BTreeSet<PathBuf>,
    /// Edition 2015, where the path of a `use` starts at the root.
    pub(crate) edition_2015: bool,
    /// Those of its target.
    pub(crate) builds: Builds,
}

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

/// How many files a file may be in, as in [`crate::modtree`].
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
        walk.module(
            Place { file: root, name: "", parent: None, outside: above.cfg.len(), block: false },
            &outline.items,
            above.then(&outline.attrs),
            &dir,
        );
        walk.out
    }

    /// Whether the modules `a` and `b` are never in one build: they are, or are in, two `mod`s of one name in one
    /// module, which rustc refuses unless a `cfg` takes one of them out.
    pub(crate) fn alternatives(&self, a: usize, b: usize) -> bool {
        if self.holds(a, b) || self.holds(b, a) {
            return false;
        }
        // Up from each to the one that is directly in the innermost module that holds both.
        let top = |mut m: usize, other: usize| {
            while let Some(parent) = self.modules[m].parent.filter(|&p| !self.holds(p, other)) {
                m = parent;
            }
            self.modules[m].name
        };
        let name = top(a, b);
        !name.is_empty() && name == top(b, a)
    }

    /// Whether the module `inner` is `outer` or in it.
    pub(crate) fn holds(&self, outer: usize, inner: usize) -> bool {
        outer <= inner && inner < self.modules[outer].end
    }
}

/// Where a module is: its file, its name and what it is in.
struct Place<'a> {
    file: &'a Path,
    name: &'a str,
    parent: Option<usize>,
    outside: usize,
    block: bool,
}

struct Walk<'a, 'f> {
    outlines: &'a HashMap<PathBuf, Outline>,
    files: &'f dyn Files,
    out: Crate<'a>,
    /// The files being loaded: rustc refuses one that loads itself.
    active: Vec<&'a Path>,
}

impl<'a> Walk<'a, '_> {
    fn module(&mut self, place: Place<'a>, items: &'a [Item], attrs: Attrs, dir: &Dir) -> usize {
        let Place { file, name, parent, outside, block } = place;
        let me = self.out.modules.len();
        self.out.modules.push(Module { file, name, items, attrs: attrs.clone(), parent, outside, end: 0, block, children: HashMap::new() });
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Block { attrs: own, items } => {
                    self.module(Place { file, name: "", parent: Some(me), outside, block: true }, items, attrs.then(own), dir);
                }
                Item::Mod(m) => {
                    let children = self.child(file, m, &attrs.then(&m.attrs), me, dir);
                    self.out.modules[me].children.insert(i, children);
                }
                _ => {}
            }
        }
        self.out.modules[me].end = self.out.modules.len();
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
                children.push(self.module(
                    Place { file, name: &m.name, parent: Some(parent), outside: self.out.modules[parent].outside, block: false },
                    items,
                    attrs,
                    &dir,
                ));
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

    fn load(&mut self, from: &'a Path, m: &'a Mod, file: &Path, attrs: Attrs, parent: usize, dir: &Dir) -> Option<usize> {
        let Some((file, outline)) = self.outlines.get_key_value(file) else {
            self.out.missing.insert(file.to_path_buf());
            return None;
        };
        if self.active.contains(&file.as_path()) {
            return None;
        }
        if self.active.len() > DEEPEST {
            self.out.cut.insert(file.clone());
            return None;
        }
        let outside = attrs.cfg.len();
        let attrs = attrs.then(&outline.attrs);
        let module = self.out.modules.len();
        self.out.loads.push(Load { file: file.clone(), module, from: from.to_path_buf(), at: m.start, attrs: attrs.clone() });
        self.active.push(file);
        let child = self.module(Place { file, name: &m.name, parent: Some(parent), outside, block: false }, &outline.items, attrs, dir);
        self.active.pop();
        Some(child)
    }
}
