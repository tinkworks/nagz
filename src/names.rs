//! What the names in a [`Crate`] mean, and what it exports: the syntax's answer to rustc's
//! `EffectiveVisibilities::is_exported`.
//!
//! As in rustc, a name that a module has itself hides a glob's, and the modules that the globs name are found first,
//! in rounds, since one glob can bring in the name that another one's path starts with. A name no module of the crate
//! has (another crate's) is answered by one look in an index, and a module with many globs is asked through that index
//! and not glob by glob, so the work grows with the crate's items and globs.
//!
//! What can't be seen hides: an import that leads out of the crate, or nowhere, takes its name in both spaces.

use crate::cfg;
use crate::krate::Crate;
use crate::outline::{Item, Mod, Use, Vis};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Space {
    Type,
    Value,
}

const SPACES: [Space; 2] = [Space::Type, Space::Value];

/// An item, by its module and its place in it.
type Place = (usize, usize);

/// What a name is.
#[derive(Clone, Debug, Default)]
struct Found {
    places: Vec<Place>,
    /// It may be something else too, that another crate's glob brings in.
    open: bool,
}

/// What a `use` of one name brings in, by space.
#[derive(Debug, Default)]
struct Import {
    found: [Found; 2],
}

impl Import {
    /// Whether it takes its name in `space`: no only when it is seen to be just something in the other one.
    fn takes(&self, space: Space) -> bool {
        let (this, other) = (&self.found[space as usize], &self.found[1 - space as usize]);
        !this.places.is_empty() || this.open || other.places.is_empty()
    }
}

/// The globs of a module.
#[derive(Default)]
struct Globs {
    /// The modules they name, each with the widest of their visibilities.
    targets: BTreeMap<usize, Vis>,
    /// The `cfg`s of the glob that names each module, for those that one glob alone does.
    cfgs: HashMap<usize, Vec<String>>,
    /// Those of them with globs that this module can see through.
    deeper: Vec<(usize, Vis)>,
    /// How many name no module of the crate, and how many of those aren't private.
    foreign: usize,
    foreign_shared: usize,
}

/// What the globs of a module give for one name, as [`Names::given`] finds it.
#[derive(Default)]
struct Given {
    /// The items, each with the module that the glob it comes through names.
    places: Vec<(usize, Place)>,
    /// One of them gives something of another crate's.
    foreign: bool,
}

/// A name of a module.
type Name<'a> = (usize, &'a str, Space);

/// How long a chain of imports is followed: each takes some of the stack.
const LONGEST: usize = 64;

pub(crate) struct Names<'c, 'a> {
    krate: &'c Crate<'a>,
    /// The items that give each name of a module, by module.
    index: Vec<HashMap<&'a str, Vec<usize>>>,
    /// The modules with an item of each name.
    defined: HashMap<&'a str, Vec<usize>>,
    globs: Vec<Globs>,
    /// The imports looked at; `None` for one under way, which has no answer if it leads back to itself.
    imports: RefCell<HashMap<Place, Option<Rc<Import>>>>,
    depth: Cell<usize>,
    /// The names looked at that several globs may give.
    given: RefCell<HashMap<Name<'a>, Rc<Given>>>,
    exported: HashSet<Place>,
    /// The modules and items looked at, which the tests bound.
    work: Cell<usize>,
}

/// The name an item has in its module, and who can use it. None for a glob, an `impl` and a block.
fn named(item: &Item) -> Option<(&str, Vis)> {
    match item {
        Item::Use(Use { name, vis, .. }) => name.as_deref().map(|n| (n, *vis)),
        Item::Mod(Mod { name, vis, .. })
        | Item::Fn { name, vis, .. }
        | Item::Trait { name, vis, .. }
        | Item::Type { name, vis, .. }
        | Item::Value { name, vis, .. } => Some((name, *vis)),
        Item::Impl { .. } | Item::Block { .. } => None,
    }
}

/// The space of an item that isn't an import.
fn space_of(item: &Item) -> Space {
    if matches!(item, Item::Fn { .. } | Item::Value { .. }) { Space::Value } else { Space::Type }
}

impl<'c, 'a> Names<'c, 'a> {
    pub(crate) fn new(krate: &'c Crate<'a>) -> Names<'c, 'a> {
        let mut names = Names {
            krate,
            index: Vec::new(),
            defined: HashMap::new(),
            globs: krate.modules.iter().map(|_| Globs::default()).collect(),
            imports: RefCell::default(),
            depth: Cell::new(0),
            given: RefCell::default(),
            exported: HashSet::new(),
            work: Cell::new(0),
        };
        for (m, module) in krate.modules.iter().enumerate() {
            let mut index: HashMap<&'a str, Vec<usize>> = HashMap::new();
            for (i, item) in module.items.iter().enumerate() {
                if let Some((name, _)) = named(item) {
                    index.entry(name).or_default().push(i);
                }
            }
            for name in index.keys() {
                names.defined.entry(name).or_default().push(m);
            }
            names.index.push(index);
        }
        names.find_globs();
        names.exported = names.exports();
        names
    }

    fn count(&self) {
        self.work.set(self.work.get() + 1);
    }

    /// Whether other crates can name the item `i` of the module `m`.
    pub(crate) fn exported(&self, m: usize, i: usize) -> bool {
        self.exported.contains(&(m, i))
    }

    /// Find the modules that the globs name: in rounds, until one finds nothing new.
    fn find_globs(&mut self) {
        let mut globs: Vec<(usize, &'a Use, bool)> = Vec::new();
        for (m, module) in self.krate.modules.iter().enumerate() {
            for item in module.items {
                if let Item::Use(u) = item
                    && u.name.is_none()
                {
                    globs.push((m, u, false));
                    self.globs[m].foreign += 1;
                    self.globs[m].foreign_shared += usize::from(u.vis > Vis::Private);
                }
            }
        }
        // By module, the widest visibility of its globs.
        let mut widest: Vec<Option<Vis>> = vec![None; self.krate.modules.len()];
        for (m, u, _) in &globs {
            widest[*m] = widest[*m].max(Some(u.vis));
        }
        loop {
            let mut more = false;
            self.imports.get_mut().clear();
            for (m, u, found) in &mut globs {
                for target in self.modules_at(*m, &u.path) {
                    let globs = &mut self.globs[*m];
                    if !*found {
                        *found = true;
                        globs.foreign -= 1;
                        globs.foreign_shared -= usize::from(u.vis > Vis::Private);
                    }
                    let known = globs.targets.contains_key(&target);
                    if known || !u.cfg.is_empty() {
                        let cfg = globs.cfgs.entry(target).or_insert_with(|| if known { Vec::new() } else { u.cfg.clone() });
                        if *cfg != u.cfg {
                            cfg.clear();
                        }
                    }
                    if globs.targets.get(&target).is_some_and(|vis| *vis >= u.vis) {
                        continue;
                    }
                    more = true;
                    globs.targets.insert(target, u.vis);
                    if widest[target].is_some_and(|vis| vis > Vis::Private || self.krate.holds(target, *m)) {
                        globs.deeper.push((target, u.vis));
                    }
                }
            }
            if !more {
                break;
            }
            // When each glob is found through the next one, every round in the same order finds one.
            globs.reverse();
        }
        self.imports.get_mut().clear();
    }

    /// The nearest module at or around `m` that isn't a block.
    fn module_of(&self, mut m: usize) -> usize {
        while self.krate.modules[m].block {
            let Some(parent) = self.krate.modules[m].parent else { break };
            m = parent;
        }
        m
    }

    /// Whether an item or an import of `m` itself takes `name`, so that its globs don't give it.
    fn takes(&self, m: usize, name: &str, space: Space) -> bool {
        self.gives(m, name, space, |_| true)
    }

    /// [`Names::takes`] by one whose visibility is `usable`.
    fn gives(&self, m: usize, name: &str, space: Space, usable: impl Fn(Vis) -> bool) -> bool {
        // Each `_` is a name of its own.
        !name.is_empty()
            && self.index[m].get(name).into_iter().flatten().any(|&i| {
                self.count();
                let item = &self.krate.modules[m].items[i];
                named(item).is_some_and(|(_, vis)| usable(vis))
                    && match item {
                        Item::Use(u) => self.import(m, i, u).takes(space),
                        item => space_of(item) == space,
                    }
            })
    }

    /// The items called `name` in the module `m` that the module `from` can use, through imports and globs.
    fn lookup(&self, m: usize, name: &str, space: Space, from: usize) -> Found {
        let mut out = Found::default();
        let Some(defined) = self.defined.get(name) else { return out };
        let mut todo = vec![(m, self.krate.holds(m, from))];
        let mut seen = HashSet::new();
        while let Some((m, inside)) = todo.pop() {
            if !seen.insert((m, inside)) {
                continue;
            }
            self.count();
            let usable = |vis: Vis| inside || vis > Vis::Private;
            for &i in self.index[m].get(name).into_iter().flatten() {
                let item = &self.krate.modules[m].items[i];
                if !named(item).is_some_and(|(_, vis)| usable(vis)) {
                    continue;
                }
                if let Item::Use(u) = item {
                    let import = self.import(m, i, u);
                    let found = &import.found[space as usize];
                    out.places.extend(&found.places);
                    out.open |= found.open || import.found.iter().all(|f| f.places.is_empty());
                } else if space_of(item) == space {
                    out.places.push((m, i));
                }
            }
            if self.takes(m, name, space) {
                continue;
            }
            let globs = &self.globs[m];
            out.open |= if inside { globs.foreign } else { globs.foreign_shared } > 0;
            let mut go = |target: usize, vis: Vis| {
                self.count();
                if usable(vis) {
                    todo.push((target, self.krate.holds(target, m)));
                }
            };
            globs.deeper.iter().for_each(|&(target, vis)| go(target, vis));
            // Of the others, only those that have the name themselves: by the shorter of the two lists.
            if defined.len() < globs.targets.len() {
                defined.iter().filter_map(|d| globs.targets.get_key_value(d)).for_each(|(&target, &vis)| go(target, vis));
            } else {
                globs.targets.iter().for_each(|(&target, &vis)| go(target, vis));
            }
        }
        out
    }

    /// What the globs of `m` give for `name`, when more than one may.
    fn given(&self, m: usize, name: &'a str, space: Space) -> Rc<Given> {
        if let Some(known) = self.given.borrow().get(&(m, name, space)) {
            return known.clone();
        }
        let defined = self.defined.get(name).map_or(&[][..], Vec::as_slice);
        let globs = &self.globs[m];
        if defined.len() < 2 || globs.targets.len() < 2 {
            return Rc::default();
        }
        let own = defined.iter().copied().filter(|d| globs.targets.contains_key(d));
        let from: BTreeSet<usize> = own.chain(globs.deeper.iter().map(|&(target, _)| target)).collect();
        let mut given = Given::default();
        for target in from {
            self.count();
            let found = self.lookup(target, name, space, m);
            let inside = self.krate.holds(target, m);
            // A private name in the module isn't one that its glob gives.
            given.foreign |= found.places.is_empty() && self.gives(target, name, space, |vis| inside || vis > Vis::Private);
            given.places.extend(found.places.into_iter().map(|place| (target, place)));
        }
        let given = Rc::new(given);
        self.given.borrow_mut().insert((m, name, space), given.clone());
        given
    }

    /// Whether a glob of `m` gives `name` as something else than `place` too, in one build. Rustc refuses a use of such a
    /// name, and takes only one of them for exported: which, its order of resolution says.
    fn contested(&self, m: usize, name: &'a str, space: Space, place: Place) -> bool {
        let given = self.given(m, name, space);
        if given.foreign {
            return true;
        }
        let globs = &self.globs[m];
        let cfgs = |target: usize, (at, i): Place| {
            let item = match &self.krate.modules[at].items[i] {
                Item::Mod(m) => &m.attrs.cfg[..],
                Item::Trait { attrs, .. } => &attrs.cfg[..],
                Item::Fn { cfg, .. } | Item::Type { cfg, .. } | Item::Value { cfg, .. } => cfg,
                Item::Use(_) | Item::Impl { .. } | Item::Block { .. } => &[],
            };
            globs.cfgs.get(&target).into_iter().flatten().chain(&self.krate.modules[at].attrs.cfg).chain(item).map(String::as_str)
        };
        let ours: Vec<usize> = given.places.iter().filter(|(_, p)| *p == place).map(|(target, _)| *target).collect();
        given.places.iter().any(|&(to, other)| {
            let together = |&target: &usize| cfg::together(cfgs(target, place).chain(cfgs(to, other)));
            // Two of one name in one module are for two builds, or rustc refuses them.
            other.0 != place.0 && !self.krate.alternatives(other.0, place.0) && ours.iter().any(together)
        })
    }

    /// What `u`, the item `i` of the module `m`, brings in.
    fn import(&self, m: usize, i: usize, u: &Use) -> Rc<Import> {
        if let Some(known) = self.imports.borrow().get(&(m, i)) {
            return known.clone().unwrap_or_default();
        }
        if self.depth.get() > LONGEST {
            return Rc::default();
        }
        self.imports.borrow_mut().insert((m, i), None);
        self.depth.set(self.depth.get() + 1);
        let found = SPACES.map(|space| {
            let mut found = self.resolve(m, &u.path, space, true);
            if u.vis == Vis::Public {
                // What isn't `pub` itself isn't exported, and still takes the name.
                let all = found.places.len();
                found.places.retain(|&(m, i)| named(&self.krate.modules[m].items[i]).is_some_and(|(_, vis)| vis == Vis::Public));
                found.open |= found.places.len() < all;
            }
            found
        });
        self.depth.set(self.depth.get() - 1);
        let import = Rc::new(Import { found });
        self.imports.borrow_mut().insert((m, i), Some(import.clone()));
        import
    }

    /// The modules `path`, a glob's in `m`, names.
    fn modules_at(&self, m: usize, path: &[String]) -> Vec<usize> {
        match path {
            // `use crate::*`, `use super::*`: no item, so not one `resolve` finds.
            [.., last] if matches!(last.as_str(), "crate" | "self" | "super") => {
                self.start(m, path).map(|(at, _)| at).into_iter().collect()
            }
            _ => self.children(&self.resolve(m, path, Space::Type, true).places),
        }
    }

    fn children(&self, places: &[Place]) -> Vec<usize> {
        places.iter().flat_map(|&(m, i)| self.krate.modules[m].children.get(&i).into_iter().flatten().copied()).collect()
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
            at = self.module_of(self.krate.modules[at].parent?);
            used += 1;
        }
        Some((at, used))
    }

    /// The items `path` names from `m`; none for another crate's. `import` says it is a `use`'s.
    fn resolve(&self, m: usize, path: &[String], space: Space, import: bool) -> Found {
        let space_at = |i: usize| if i + 1 == path.len() { space } else { Space::Type };
        let rooted = import && self.krate.edition_2015;
        let (mut found, mut next) = if let Some((at, used)) = self.start(m, path) {
            let Some(name) = path.get(used) else { return Found::default() };
            (self.lookup(at, name, space_at(used), m), used + 1)
        } else if rooted {
            let skip = usize::from(path.first().is_some_and(String::is_empty));
            let Some(name) = path.get(skip) else { return Found::default() };
            (self.lookup(0, name, space_at(skip), m), skip + 1)
        } else {
            let Some(name) = path.first().filter(|n| !n.is_empty()) else { return Found::default() };
            let mut at = m;
            loop {
                let found = self.lookup(at, name, space_at(0), m);
                match self.krate.modules[at].parent {
                    Some(parent) if found.places.is_empty() && self.krate.modules[at].block => at = parent,
                    _ => break (found, 1),
                }
            }
        };
        while next < path.len() {
            let mut inner = Found::default();
            for at in self.children(&found.places) {
                let Found { places, open } = self.lookup(at, &path[next], space_at(next), m);
                inner.places.extend(places);
                inner.open |= open;
            }
            found = inner;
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
            for place in self.resolve(m, path, Space::Type, false).places {
                if !done.insert(place) {
                    continue;
                }
                match &self.krate.modules[place.0].items[place.1] {
                    Item::Type { alias, .. } if !alias.is_empty() => todo.push((place.0, alias)),
                    _ => out.push(place),
                }
            }
        }
        out
    }

    /// The items that other crates can name: `pub` ones in modules that they can name, and what those modules
    /// `pub use`.
    fn exports(&self) -> HashSet<Place> {
        enum Step<'n> {
            /// Other crates can name the module.
            Export(usize),
            /// What is `pub` in the module is wanted: by other crates, or by a glob of a module that is wanted.
            Want(usize),
            /// The module gives a name, `pub`.
            Gives(usize, (&'n str, Space, Place)),
        }
        let modules = &self.krate.modules;
        let hands_on =
            |m: usize, (name, space, place): (&'a str, Space, Place)| !self.takes(m, name, space) && !self.contested(m, name, space, place);
        let (mut exported, mut wanted) = (vec![false; modules.len()], vec![false; modules.len()]);
        // By module: the modules with a `pub` glob of it, and what it gives them.
        let (mut globs_of, mut gives) = (vec![Vec::new(); modules.len()], vec![HashSet::new(); modules.len()]);
        let mut out = HashSet::new();
        let mut todo = if modules.is_empty() { Vec::new() } else { vec![Step::Export(0)] };
        while let Some(step) = todo.pop() {
            self.count();
            match step {
                Step::Export(m) if !exported[m] => {
                    exported[m] = true;
                    todo.push(Step::Want(m));
                    todo.extend(std::mem::take(&mut gives[m]).into_iter().map(|give| Step::Gives(m, give)));
                }
                Step::Want(m) if !wanted[m] => {
                    wanted[m] = true;
                    for (&target, _) in self.globs[m].targets.iter().filter(|(_, vis)| **vis == Vis::Public) {
                        globs_of[target].push(m);
                        todo.push(Step::Want(target));
                        let known = gives[target].iter().filter(|give| hands_on(m, **give));
                        todo.extend(known.map(|give| Step::Gives(m, *give)));
                    }
                    // Last, so first: what is exported already isn't handed from module to module.
                    for (i, item) in modules[m].items.iter().enumerate() {
                        let Some((name, Vis::Public)) = named(item) else { continue };
                        if let Item::Use(u) = item {
                            let import = self.import(m, i, u);
                            for space in SPACES {
                                let places = &import.found[space as usize].places;
                                todo.extend(places.iter().map(|&place| Step::Gives(m, (name, space, place))));
                            }
                        } else {
                            todo.push(Step::Gives(m, (name, space_of(item), (m, i))));
                        }
                    }
                }
                Step::Gives(m, give) if !out.contains(&give.2) => {
                    let place = give.2;
                    if exported[m] {
                        out.insert(place);
                        todo.extend(self.children(&[place]).into_iter().map(Step::Export));
                    } else if gives[m].insert(give) {
                        let globs = globs_of[m].iter().filter(|&&g| hands_on(g, give));
                        todo.extend(globs.map(|&g| Step::Gives(g, give)));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::{Attrs, outline};
    use crate::{Config, Lint, Memory, lint_source};
    use std::fmt::Write as _;
    use std::path::PathBuf;

    /// How much is looked at to find what a crate of one file exports and what its `impl`s are of.
    fn work(text: &str) -> usize {
        let root = PathBuf::new();
        let outlines = HashMap::from([(root.clone(), outline(text))]);
        let krate = Crate::walk(&root, &Attrs::default(), &outlines, &Memory::default());
        let names = Names::new(&krate);
        for (m, module) in krate.modules.iter().enumerate() {
            for item in module.items {
                if let Item::Impl { of, .. } = item {
                    assert_eq!(names.types(m, of).len(), 1, "{of:?}");
                }
            }
        }
        names.work.get()
    }

    /// The work for ten times as much is about ten times as much.
    fn assert_linear(text: impl Fn(usize) -> String) {
        let (some, more) = (work(&text(200)), work(&text(2000)));
        assert!(more <= some * 11, "{some} for 200, {more} for 2000");
    }

    fn lines(text: &str) -> Vec<u32> {
        lint_source(text, &Config::default()).into_iter().filter(|f| f.lint == Lint::MissingSafetyDoc).map(|f| f.line).collect()
    }

    fn each(n: usize, line: impl Fn(usize) -> String) -> String {
        (0..n).fold(String::new(), |mut out, i| {
            let _ = writeln!(out, "{}", line(i));
            out
        })
    }

    #[test]
    fn globs_of_other_crates_take_work_by_their_number() {
        assert_linear(|n| {
            format!("pub mod prelude {{\n{}}}\npub unsafe fn f() {{}}\n", each(n, |i| format!("pub use dep{i}::prelude::*;")))
        });
        // Beside globs of the crate's own, and where a module has the first one's name.
        assert_linear(|n| {
            let globs = each(n, |i| format!("pub use dep{i}::*;\npub use m{i}::*;\nmod m{i} {{ use super::*; pub struct S{i}; }}"));
            format!("{globs}mod inner {{ mod dep0 {{}} }}\n")
        });
    }

    #[test]
    fn items_behind_a_glob_take_work_by_their_number() {
        assert_linear(|n| {
            format!("mod b {{\n{}pub unsafe fn f() {{}}\n}}\npub use b::*;\n", each(n, |i| format!("pub const C{i}: u32 = 0;")))
        });
    }

    #[test]
    fn a_module_for_each_type_takes_work_by_their_number() {
        // What a generator writes: each `impl` finds its type in another module, through two globs.
        assert_linear(|n| {
            let module = |i| {
                let other = (i + 1) % n;
                format!("mod m{i} {{ use super::*; pub struct S{i}; impl S{other} {{ pub unsafe fn f() {{}} }} }}\npub use m{i}::*;")
            };
            each(n, module)
        });
    }

    #[test]
    fn globs_that_name_each_other_take_work_by_their_number() {
        assert_linear(|n| {
            let module = |i| format!("pub mod m{i} {{ pub use super::m{}::*; pub use dep{i}::*; }}", (i + 1) % n);
            format!("{}pub unsafe fn f() {{}}\n", each(n, module))
        });
    }

    #[test]
    fn globs_found_through_each_other_take_work_by_their_number_squared() {
        let text = |n: usize| {
            let modules = each(n, |i| format!("pub mod c{i} {{ pub mod d{} {{ pub use super::super::c{}::*; }} }}", i + 1, i + 1));
            let globs = each(n, |i| format!("use d{}::*;", n - i));
            format!("mod q {{\n{modules}}}\n{globs}use q::c0::*;\npub unsafe fn f() {{}}\n")
        };
        // Each takes a look through all the globs. A round for each would make it ten times as much again.
        let (some, more) = (work(&text(10)), work(&text(100)));
        assert!(more <= some * 110, "{some} for 10, {more} for 100");
    }

    #[test]
    fn a_name_that_two_globs_give_is_neither_s() {
        let two = |one: &str, other: &str| {
            let f = "pub unsafe fn f() {}";
            lines(&format!("{one} mod a {{ {f} }}\n{other} mod b {{ {f} }}\n{one} pub use a::*;\n{other} pub use b::*;\n"))
        };
        // Clippy reports one of them, by rustc's order of resolution.
        assert_eq!(two("", ""), [0; 0]);
        assert_eq!(two("#[cfg(unix)]", "#[cfg(windows)]"), [1, 2]);
        assert_eq!(two("#[cfg(feature = \"a\")]", "#[cfg(not(feature = \"a\"))]"), [1, 2]);
        assert_eq!(two("#[cfg(unix)]", "#[cfg(feature = \"a\")]"), [0; 0]);
        let foreign = "unsafe extern \"C\" { #[cfg(ossl300)] pub fn f(); }";
        for other in [foreign, "#[cfg(ossl300)] pub fn f() {}", "#[cfg(ossl300)] pub static f: u8 = 0;"] {
            let on =
                format!("mod a {{ #[cfg(not(ossl300))] pub unsafe fn f() {{}} }}\nmod b {{ {other} }}\npub use a::*;\npub use b::*;\n");
            assert_eq!(lines(&on), [1], "{other}");
            assert_eq!(lines(&on.replace("not(ossl300)", "ossl111")), [0; 0], "{other}");
        }
        // One item by two ways is one, and so is a name in each space.
        assert_eq!(lines("mod a { pub unsafe fn f() {} }\nmod b { pub use super::a::f; }\npub use a::*;\npub use b::*;\n"), [1]);
        assert_eq!(lines("mod a { pub unsafe fn f() {} }\nmod b { pub struct f {} }\npub use a::*;\npub use b::*;\n"), [1]);
        // Another crate's is one too, when its module gives it.
        let foreign = |vis: &str| {
            lines(&format!("mod a {{ {vis} use dep::f; }}\nmod b {{ pub unsafe fn f() {{}} }}\npub use a::*;\npub use b::*;\n"))
        };
        assert_eq!(foreign("pub"), [0; 0]);
        assert_eq!(foreign("pub(crate)"), [0; 0]);
        // Only the name is lost, and a way past the globs still counts.
        assert_eq!(
            lines("mod a { pub unsafe fn f() {} pub unsafe fn g() {} }\nmod b { pub fn f() {} }\npub use a::*;\npub use b::*;\n"),
            [1]
        );
        assert_eq!(lines("pub mod a {\npub unsafe fn f() {} }\nmod b { pub fn f() {} }\npub use a::*;\npub use b::*;\n"), [2]);
    }

    /// Clippy 0.1.100 reports each (2026-12-20).
    #[test]
    fn a_private_name_is_not_one_that_a_glob_gives() {
        let globs = "pub use a::*;\npub use b::*;\n";
        let import = "mod a { use super::b::T; impl T for u8 { unsafe fn f() {} } }\nmod b {\npub trait T {\nunsafe fn f(); } }\n";
        assert_eq!(lines(&format!("{import}{globs}")), [4]);
        for private in ["fn f() {}", "use std::mem::swap as f;", "mod deep { pub fn f() {} } use deep::f;"] {
            assert_eq!(lines(&format!("mod a {{ {private} }}\nmod b {{ pub unsafe fn f() {{}} }}\n{globs}")), [2], "{private}");
            // It still hides what its own module's globs bring in.
            let hidden = format!("mod a {{ {private} pub use super::b::*; }}\nmod b {{ pub unsafe fn f() {{}} }}\npub use a::*;\n");
            assert_eq!(lines(&hidden), [0; 0], "{private}");
        }
    }

    #[test]
    fn a_name_that_many_globs_give_takes_work_by_their_number() {
        assert_linear(|n| each(n, |i| format!("mod m{i} {{ pub unsafe fn f() {{}} }}\npub use m{i}::*;")));
    }

    #[test]
    fn a_glob_s_path_can_start_at_another_glob() {
        let text = "mod a { pub mod b { pub mod c { pub unsafe fn f() {} } } }\npub use c::*;\nuse b::*;\nuse a::*;\n";
        assert_eq!(lines(text), [1]);
    }

    #[test]
    fn a_long_chain_of_imports_ends() {
        let uses = each(20_000, |i| format!("use x{i} as x{};", i + 1));
        assert_eq!(lines(&format!("{uses}pub use x20000::*;\npub unsafe fn f() {{}}\n")), [20_002]);
    }

    #[test]
    fn an_import_under_way_has_no_answer_and_hides() {
        let text = "mod a { pub use super::b::f; }\nmod b { pub use super::a::f; }\nmod c { pub unsafe fn f() {} }\npub use a::f;\npub use c::*;\n";
        assert_eq!(lines(text), [0; 0]);
    }

    #[test]
    fn a_name_is_hidden_in_the_spaces_of_what_has_it() {
        let hidden = |item: &str| lines(&format!("mod a {{ pub unsafe fn f() {{}} }} pub use a::*; {item}\n")).is_empty();
        for item in [
            "pub use std::ptr::read as f;",
            "use dep::f;",
            "extern crate f;",
            "unsafe extern \"C\" { fn f(); }",
            "unsafe extern \"C\" { static f: u8; }",
            "struct f;",
            "struct f(u8);",
            "mod b { pub mod f {} pub use dep::*; } use b::f;",
            "mod b { pub mod f {} pub use dep::f; } use b::f;",
        ] {
            assert!(hidden(item), "{item}");
        }
        for item in [
            "pub mod f {}",
            "struct f {}",
            "mod b { pub mod f {} } pub use b::f;",
            "mod b { pub struct f(u8); } pub use b::f;",
            "unsafe extern \"C\" { fn g(); }",
            "#[cfg(any())] fn f() {}",
        ] {
            assert!(!hidden(item), "{item}");
        }
    }

    #[test]
    fn a_glob_brings_in_what_its_module_can_use() {
        let of = |vis: &str| {
            lines(&format!(
                "mod a {{\n{vis} mod h {{ pub unsafe fn f() {{}} }}\n}}\nmod b {{ mod h {{ pub unsafe fn f() {{}} }} }}\nuse a::*;\nuse b::*;\npub use h::f;\n"
            ))
        };
        assert_eq!(of("pub"), [2]);
        assert_eq!(of("pub(crate)"), [2]);
        assert_eq!(of(""), [0; 0]);
        assert_eq!(of("pub(self)"), [0; 0]);
        // A module can use what is private around it.
        assert_eq!(lines("mod h { pub unsafe fn f() {} }\npub mod a { use super::*; pub use h::f; }\n"), [1]);
    }
}
