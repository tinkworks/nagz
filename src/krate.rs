//! A crate as its [`Outline`]s give it: the files its `mod`s load and its modules. [`crate::names`] is what the names
//! in them mean.
//!
//! [`crate::modtree`] keeps what a file inherits, once per file; here a file is a module each time one loads it.

use crate::files::{Files, normalize};
use crate::outline::{At, Attrs, Item, Mod, Outline};
use crate::targets::Builds;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A module, or a block with items in it.
pub(crate) struct Module<'a> {
    pub(crate) file: &'a Path,
    /// Empty for the root and for a block.
    pub(crate) name: &'a str,
    pub(crate) items: &'a [Item],
    /// Its own attributes and those of everything around it, outermost first.
    pub(crate) attrs: Attrs,
    /// How many of the first of its `cfg`s are above its file.
    pub(crate) above: usize,
    pub(crate) parent: Option<usize>,
    /// The modules in it, at any depth, are those from the next one up to this.
    pub(crate) end: usize,
    /// A block: a name that isn't in it is looked for in what is around it.
    pub(crate) block: bool,
    /// The innermost module, of it and those that it is in, that is there only once a macro is expanded ([`Item::is_late`]).
    pub(crate) late: Option<usize>,
    /// The module each `mod` item is, by the item's index; several when a `cfg_attr` picks the file.
    pub(crate) children: HashMap<usize, Vec<usize>>,
    /// Where its `mod name;`s without a `#[path]` are looked for.
    pub(crate) dir: PathBuf,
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
    /// By a `#[path]`.
    pub(crate) by_path: bool,
    /// Where the docs in the file start, if they are too long ([`Outline::long_docs`]) and the `mod` has none.
    pub(crate) long_docs: Option<At>,
    /// How many of the last of its levels are the file's own.
    pub(crate) own_levels: usize,
}

#[derive(Default)]
pub(crate) struct Crate<'a> {
    /// The root first; a module before those in it, in source order.
    pub(crate) modules: Vec<Module<'a>>,
    /// In the order clippy visits them.
    pub(crate) loads: Vec<Load>,
    /// Files it loads that weren't in the outlines: it is whole when there are none.
    pub(crate) missing: BTreeSet<PathBuf>,
    /// Files it loads that are in more files than a walk follows, which it lacks, and files whose modules are in more
    /// modules, which it lacks.
    pub(crate) cut: BTreeSet<PathBuf>,
    /// Whether a macro that one of its files defines writes a glob.
    pub(crate) writes_globs: bool,
    /// Those of its files that have a `#[deprecated]`.
    pub(crate) deprecating: HashSet<&'a Path>,
    /// The names of std's macros that a macro of its files has, and in a run on packages one of any crate of its package.
    pub(crate) own_macros: BTreeSet<&'a str>,
    /// Edition 2015, where the path of a `use` starts at the root.
    pub(crate) edition_2015: bool,
    /// Those of its target.
    pub(crate) builds: Builds,
    /// Its files that something else may load too ([`crate::modtree::View::elsewhere`]).
    pub(crate) elsewhere: HashSet<&'a Path>,
    /// A program, which starts at the `main` of its root.
    pub(crate) entry: bool,
    /// Its test build starts at the harness's `main` and not at that one ([`crate::targets::Target`]).
    pub(crate) harness: bool,
    /// A proc macro, whose functions no crate calls. To clippy that isn't so in its test build, which is a program.
    pub(crate) proc_macro: bool,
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

/// How many modules and blocks a module may be in, over all the files around it: the walk recurses for each.
const DEEPEST_MODULE: usize = 128;

impl<'a> Crate<'a> {
    /// The crate of `root`, whose modules inherit `above`, from the outlines of its files.
    pub(crate) fn walk(root: &'a Path, above: &Attrs, outlines: &'a HashMap<PathBuf, Outline>, files: &dyn Files) -> Crate<'a> {
        let mut out = Crate::default();
        let Some(outline) = outlines.get(root) else {
            out.missing.insert(root.to_path_buf());
            return out;
        };
        out.deprecating.extend(outline.deprecates.then_some(root));
        out.writes_globs = outline.writes_globs;
        out.own_macros.extend(outline.own_macros.iter().map(String::as_str));
        let dir = Dir { dir: root.parent().unwrap_or(Path::new("")).to_path_buf(), stem: None };
        let mut walk = Walk { outlines, files, out, active: vec![root], around: 0, above: above.cfg.len() };
        walk.module(
            Place { file: root, name: "", parent: None, block: false, late: false },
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

    /// Whether it lacks a file that one of its `mod name;`s loads: what that says isn't known. `tests` says whether code that only
    /// tests have counts.
    pub(crate) fn lacks_a_file(&self, tests: bool) -> bool {
        let unloaded = |m: &Module<'_>| {
            let mods = m.items.iter().enumerate().filter_map(|(i, item)| if let Item::Mod(found) = item { Some((i, found)) } else { None });
            let mut out_of_line = mods.filter(|(_, found)| found.items.is_none() && (tests || !found.attrs.test));
            out_of_line.any(|(i, _)| m.children.get(&i).is_none_or(Vec::is_empty))
        };
        !self.missing.is_empty() || !self.cut.is_empty() || self.modules.iter().filter(|m| tests || !m.attrs.test).any(unloaded)
    }

    /// The builds that may have the file of `module`, and how many of the first of its `cfg`s don't say that a build lacks it: those
    /// above a file that something else may load.
    pub(crate) fn may_have(&self, module: &Module<'_>) -> (Builds, usize) {
        if self.elsewhere.contains(module.file) { (Builds::Both, module.above) } else { (self.builds, 0) }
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
    block: bool,
    /// Whether its `mod` is ([`Item::is_late`]).
    late: bool,
}

struct Walk<'a, 'f> {
    outlines: &'a HashMap<PathBuf, Outline>,
    files: &'f dyn Files,
    out: Crate<'a>,
    /// The files being loaded: rustc refuses one that loads itself.
    active: Vec<&'a Path>,
    /// How many modules and blocks the one being walked is in.
    around: usize,
    /// How many `cfg`s are above the file being walked.
    above: usize,
}

impl<'a> Walk<'a, '_> {
    fn module(&mut self, place: Place<'a>, items: &'a [Item], attrs: Attrs, dir: &Dir) -> usize {
        let Place { file, name, parent, block, late } = place;
        let me = self.out.modules.len();
        let module = Module {
            file,
            name,
            items,
            attrs: attrs.clone(),
            above: self.above,
            parent,
            end: 0,
            block,
            late: if late { Some(me) } else { parent.and_then(|parent| self.out.modules[parent].late) },
            children: HashMap::new(),
            dir: dir.children(),
        };
        self.out.modules.push(module);
        let deeper = items.iter().any(|item| matches!(item, Item::Block { .. } | Item::Mod(_)));
        if deeper && self.around >= DEEPEST_MODULE {
            self.out.cut.insert(file.to_path_buf());
            self.out.modules[me].end = self.out.modules.len();
            return me;
        }
        self.around += 1;
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Block { attrs: own, items } => {
                    self.module(Place { file, name: "", parent: Some(me), block: true, late: false }, items, attrs.then(own), dir);
                }
                Item::Mod(m) => {
                    let children = self.child(file, m, &attrs.then(&m.attrs), me, dir);
                    self.out.modules[me].children.insert(i, children);
                }
                _ => {}
            }
        }
        self.around -= 1;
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
                    Some(path) => Dir { dir: normalize(&dir.dir.join(path), self.files), stem: None },
                    None => Dir { dir: dir.children().join(&m.name), stem: None },
                };
                children.push(self.module(
                    Place { file, name: &m.name, parent: Some(parent), block: false, late: m.late },
                    items,
                    attrs,
                    &dir,
                ));
            } else if let Some((found, inside)) = self.find(&m.name, path, dir) {
                children.extend(self.load(file, m, (&found, path.is_some()), attrs, parent, &inside));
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
            let file = normalize(&dir.dir.join(path), self.files);
            let inside = beside(&file, None);
            return self.files.has(&file).then_some((file, inside));
        }
        let base = dir.children();
        let at = |file: PathBuf| normalize(&file, self.files);
        let (flat, nested) = (at(base.join(format!("{name}.rs"))), at(base.join(name).join("mod.rs")));
        if self.files.has(&flat) {
            let inside = beside(&flat, Some(name.to_string()));
            return Some((flat, inside));
        }
        let inside = beside(&nested, None);
        self.files.has(&nested).then_some((nested, inside))
    }

    fn load(
        &mut self,
        from: &'a Path,
        m: &'a Mod,
        (file, by_path): (&Path, bool),
        attrs: Attrs,
        parent: usize,
        dir: &Dir,
    ) -> Option<usize> {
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
        self.out.deprecating.extend(outline.deprecates.then_some(file.as_path()));
        self.out.writes_globs |= outline.writes_globs;
        self.out.own_macros.extend(outline.own_macros.iter().map(String::as_str));
        let above = std::mem::replace(&mut self.above, attrs.cfg.len());
        let attrs = attrs.then(&outline.attrs);
        let module = self.out.modules.len();
        self.out.loads.push(Load {
            file: file.clone(),
            module,
            from: from.to_path_buf(),
            at: m.start,
            attrs: attrs.clone(),
            by_path,
            long_docs: outline.long_docs.filter(|_| !m.docs && !m.attrs.hidden),
            own_levels: outline.attrs.levels.len(),
        });
        self.active.push(file);
        let child =
            self.module(Place { file, name: &m.name, parent: Some(parent), block: false, late: m.late }, &outline.items, attrs, dir);
        self.active.pop();
        self.above = above;
        Some(child)
    }
}
