//! A crate as its [`Outline`]s give it: the files its `mod`s load and its modules. [`crate::names`] is what the names
//! in them mean.
//!
//! [`crate::modtree`] keeps what a file inherits, once per file; here a file is a module each time one loads it.

use crate::cfg::MaybeSet;
use crate::files::{Files, normalize};
use crate::outline::{At, Attrs, Item, Mod, Outline};
use crate::targets::Builds;
use crate::work::step;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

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
    pub(crate) dir: Dir,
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

/// What the walks of a run left out: the files that a crate has in more files or ways than a walk follows, or whose modules are in more modules
/// or ways. A walk is given the one of its run, which the report is made from ([`crate::needed::Whole::cut`]), so that none of them leaves
/// something out unsaid.
#[derive(Debug, Default)]
pub(crate) struct Cut(Mutex<BTreeSet<PathBuf>>);

impl Cut {
    pub(crate) fn add(&self, file: &Path) {
        let mut files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !files.contains(file) {
            files.insert(file.to_path_buf());
        }
    }

    /// The files so far.
    pub(crate) fn files(&self) -> BTreeSet<PathBuf> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[derive(Default)]
pub(crate) struct Crate<'a> {
    /// The root first; a module before those in it, in source order.
    pub(crate) modules: Vec<Module<'a>>,
    /// In the order clippy visits them.
    pub(crate) loads: Vec<Load>,
    /// Files it loads that weren't in the outlines: it is whole when there are none.
    pub(crate) missing: BTreeSet<PathBuf>,
    /// Whether it lacks something that [`Cut`] has.
    is_cut: bool,
    /// Whether a macro that one of its files defines writes a glob.
    pub(crate) writes_globs: bool,
    /// Those of its files that have a `#[deprecated]`.
    pub(crate) deprecating: HashSet<&'a Path>,
    /// The names of std's macros that a macro of its files has, and in a run on packages one of any crate of its package.
    pub(crate) own_macros: BTreeSet<&'a str>,
    /// Edition 2015, where the path of a `use` starts at the root.
    pub(crate) edition_2015: bool,
    /// The names of other tools that something in its package may set, as its outlines were made with.
    pub(crate) may_be_set: MaybeSet,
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

/// Where a module's `mod x;`s are looked for: a directory, or the one called `stem` in it without a `#[path]`. Each module in braces has
/// one, and the names of those around it are in the path of each: it is put together where it is asked for.
#[derive(Clone)]
pub(crate) struct Dir {
    at: Arc<Step>,
    stem: Option<Arc<str>>,
}

/// How a [`Dir`] is reached.
enum Step {
    /// The directory of a file.
    File(PathBuf),
    /// The one of this name in another.
    Name(Arc<Step>, Arc<str>),
    /// What a `#[path]` names from another.
    Path(Arc<Step>, String),
}

impl Step {
    fn path(&self, files: &dyn Files) -> PathBuf {
        match self {
            Step::File(dir) => dir.clone(),
            Step::Name(above, name) => {
                let mut dir = above.path(files);
                dir.push(&**name);
                dir
            }
            Step::Path(above, path) => normalize(&above.path(files).join(path), files),
        }
    }
}

impl Dir {
    /// Beside `file`, or in the directory called `stem` there.
    fn beside(file: &Path, stem: Option<&str>) -> Dir {
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        Dir { at: Arc::new(Step::File(dir)), stem: stem.map(Arc::from) }
    }

    /// That of a module in braces in this one.
    fn of_inline(&self, name: &str, path: Option<&String>) -> Dir {
        let step = match (path, &self.stem) {
            (Some(path), _) => Step::Path(Arc::clone(&self.at), path.clone()),
            (None, None) => Step::Name(Arc::clone(&self.at), Arc::from(name)),
            (None, Some(stem)) => Step::Name(Arc::new(Step::Name(Arc::clone(&self.at), Arc::clone(stem))), Arc::from(name)),
        };
        Dir { at: Arc::new(step), stem: None }
    }

    /// Where a `#[path]` starts.
    fn path(&self, files: &dyn Files) -> PathBuf {
        self.at.path(files)
    }

    /// Where the modules without a `#[path]` are.
    pub(crate) fn children(&self, files: &dyn Files) -> PathBuf {
        let mut dir = self.at.path(files);
        dir.extend(self.stem.as_deref());
        dir
    }
}

/// How many files a file may be in, as in [`crate::modtree`].
const DEEPEST: usize = 64;

/// How many modules and blocks a module may be in, over all the files around it: the walk recurses for each.
const DEEPEST_MODULE: usize = 128;

/// In how many ways a crate's file, or a module in braces, is walked. Each is a module of its own to rustc, and what has more is said to be
/// cut.
const MOST_WAYS: usize = 256;

/// How many modules and items the ways after the first may add in all.
const MOST_AGAIN: usize = 1 << 18;

impl<'a> Crate<'a> {
    /// The crate of `root`, whose modules inherit `above`, from the outlines of its files. What it lacks is in `cut`.
    pub(crate) fn walk(root: &'a Path, above: &Attrs, outlines: &'a HashMap<PathBuf, Outline>, files: &dyn Files, cut: &Cut) -> Crate<'a> {
        let mut out = Crate::default();
        let Some(outline) = outlines.get(root) else {
            out.missing.insert(root.to_path_buf());
            return out;
        };
        out.deprecating.extend(outline.deprecates.then_some(root));
        out.writes_globs = outline.writes_globs;
        out.own_macros.extend(outline.own_macros.iter().map(String::as_str));
        let dir = Dir::beside(root, None);
        let mut walk =
            Walk { outlines, files, cut, out, active: vec![root], around: 0, above: above.cfg.len(), ways: HashMap::new(), again: 0 };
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
        !self.missing.is_empty() || self.is_cut || self.modules.iter().filter(|m| tests || !m.attrs.test).any(unloaded)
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
    cut: &'f Cut,
    out: Crate<'a>,
    /// The files being loaded: rustc refuses one that loads itself.
    active: Vec<&'a Path>,
    /// How many modules and blocks the one being walked is in.
    around: usize,
    /// How many `cfg`s are above the file being walked.
    above: usize,
    /// How often the items of each file and module were walked, by where they are, and how many that is beyond the first time.
    ways: HashMap<usize, usize>,
    again: usize,
}

/// Whether one of `items` is a `mod name;`, or a macro that may write one.
fn may_load(items: &[Item]) -> bool {
    items.iter().any(|item| match item {
        Item::Mod(Mod { items: None, .. }) | Item::Macro { .. } | Item::MacroDef { .. } => true,
        Item::Mod(Mod { items: Some(items), .. }) | Item::Block { items, .. } => may_load(items),
        _ => false,
    })
}

impl<'a> Walk<'a, '_> {
    /// Something of `file` is left out.
    fn leave_out(&mut self, file: &Path) {
        self.out.is_cut = true;
        self.cut.add(file);
    }

    /// Whether the items `items` of `file`, the whole file's or those of a module in braces, are walked once more. The first time they always
    /// are. Else that is noted, whatever they have: what is above them, and who may name them, can differ from way to way.
    fn may_walk(&mut self, file: &Path, items: &[Item]) -> bool {
        // What has no items is only itself: as many as there are `mod`s of it, each in something that is counted.
        let Some(first) = items.first() else { return true };
        let ways = self.ways.entry(std::ptr::from_ref(first).addr()).or_default();
        *ways += 1;
        if *ways > 1 {
            self.again += 1 + items.len();
        }
        let may = *ways == 1 || (*ways <= MOST_WAYS && self.again <= MOST_AGAIN);
        if !may {
            self.leave_out(file);
        }
        may
    }

    fn module(&mut self, place: Place<'a>, items: &'a [Item], attrs: Attrs, dir: &Dir) -> usize {
        step(1);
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
            dir: dir.clone(),
        };
        self.out.modules.push(module);
        let deeper = items.iter().any(|item| matches!(item, Item::Block { .. } | Item::Mod(_)));
        if deeper && self.around >= DEEPEST_MODULE {
            self.leave_out(file);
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
        // A path is where the files below a module in braces are: without any, the module is one whatever its path.
        let paths = if m.items.as_ref().is_some_and(|items| !m.paths.is_empty() && !may_load(items)) { &[][..] } else { &m.paths[..] };
        let mut children = Vec::new();
        // With the predicates of the paths before: the first one that is on wins.
        let mut cfg = attrs.cfg.clone();
        let paths = paths.iter().map(|(when, path)| (when.as_ref(), Some(path))).chain([(None, None)]);
        for (when, path) in paths {
            step(1);
            let attrs = || Attrs { cfg: cfg.then(when.cloned().into_iter().collect()), ..attrs.clone() };
            if let Some(items) = &m.items {
                if !self.may_walk(file, items) {
                    break;
                }
                let (dir, attrs) = (dir.of_inline(&m.name, path), attrs());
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
                Some(when) => cfg.push(format!("not({when})")),
                None => break,
            }
        }
        children
    }

    /// The file of `mod name;`, and where its own `mod`s are.
    fn find(&self, name: &str, path: Option<&String>, dir: &Dir) -> Option<(PathBuf, Dir)> {
        if let Some(path) = path {
            let file = normalize(&dir.path(self.files).join(path), self.files);
            let inside = Dir::beside(&file, None);
            return self.files.has(&file).then_some((file, inside));
        }
        let base = dir.children(self.files);
        let at = |file: PathBuf| normalize(&file, self.files);
        let (flat, nested) = (at(base.join(format!("{name}.rs"))), at(base.join(name).join("mod.rs")));
        if self.files.has(&flat) {
            let inside = Dir::beside(&flat, Some(name));
            return Some((flat, inside));
        }
        let inside = Dir::beside(&nested, None);
        self.files.has(&nested).then_some((nested, inside))
    }

    fn load(
        &mut self,
        from: &'a Path,
        m: &'a Mod,
        (file, by_path): (&Path, bool),
        attrs: impl FnOnce() -> Attrs,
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
            self.leave_out(file);
            return None;
        }
        if !self.may_walk(file, &outline.items) {
            return None;
        }
        let attrs = attrs();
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
