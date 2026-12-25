//! Which facts of an index a change leaves true. No types: the outlines of the changed files against the index's, then along
//! the recorded edges.
//!
//! An edge is a name or a read. A unit mentions names, and depends on every unit that one of them may mean: names aren't
//! resolved here, only bounded ([`Graph::can_mean`]). A name that stands alone is an item of its file, an import's or a
//! glob's; one further on in a path is in a package that what comes before it can lead to. An item that comes under a name
//! that a body uses counts, as it may be the one that the name now means. A body's fact also reads units: the types, traits and functions that its inference met, which its text need not
//! name. What a change can't be followed through makes every fact unknown ([`Red::all`]); it never makes one true.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::outline::{Kind, ModDecl, Outline, Unit, dir_of, join, module_dir};
use super::{Files, Index, Package, package_of};

/// The name of what a glob brings in: any.
const GLOB: &str = "*";

/// Stands for a file that every package sees.
const ANYWHERE: &str = "";

/// A unit: its file's number in the order of the paths, and its own.
type Id = (usize, usize);

#[derive(Debug, Default)]
pub struct Red {
    /// Why no fact is known, when none is.
    pub all: Option<String>,
    /// The units whose facts aren't known, by file.
    pub units: BTreeMap<String, BTreeSet<u32>>,
    /// Those of them whose own text changed.
    pub edited: usize,
}

impl Red {
    pub fn has(&self, file: &str, unit: u32) -> bool {
        self.all.is_some() || self.units.get(file).is_some_and(|u| u.contains(&unit))
    }

    pub fn count(&self) -> usize {
        self.units.values().map(BTreeSet::len).sum()
    }

    fn every(why: String) -> Red {
        Red { all: Some(why), ..Red::default() }
    }
}

/// How a changed unit reaches the units that depend on it.
///
/// What a type holds (`Shape`) matters to who holds one: other types, constants, and the bodies whose inference met it, which
/// their facts say ([`super::Fact::reads`]). It doesn't matter to a signature that only names it.
///
/// What is said of a type (`Said`: an `impl` of it, its derives, a default of its parameters) can change what a signature with
/// its name says, though no `::` shows it: `Out<S>` of an alias, `where S: T<Out = U>`. Who calls that function has read the
/// function, not the type.
///
/// Where a name means something else (`Meaning`: an alias, a trait, an item of that name that comes or goes) every signature
/// with the name says something else too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    Shape,
    Said,
    Meaning,
}

struct Graph<'a> {
    paths: Vec<&'a str>,
    files: Vec<&'a Outline>,
    /// The units that mention a name where others see it: in the signature, or in a body that leaks.
    mentions: HashMap<&'a str, Vec<Id>>,
    /// The units that a path can find by a name.
    defines: HashMap<&'a str, Vec<Id>>,
    /// The units that leak and whose facts read a unit.
    leaks: HashMap<Id, Vec<Id>>,
    /// Files whose place in the module tree their path doesn't show: loaded by `#[path]` or `include!`.
    odd: Vec<&'a str>,
    /// The packages that have each file: its directory's, and those of the files that load it. None: any may.
    package: Vec<BTreeSet<usize>>,
    packages: &'a [Package],
    /// By file, whether it or one of the modules around it is odd.
    anywhere: Vec<bool>,
    roots: HashSet<&'a str>,
    /// By package, the paths outside of it that its imports give a name, by the name, with the file. Globs are [`GLOB`].
    imports: Vec<HashMap<&'a str, BTreeSet<(usize, &'a str)>>>,
    /// By package, the names of its modules.
    modules: Vec<HashSet<&'a str>>,
    /// What [`Graph::within`] said, by file and path.
    within: RefCell<HashMap<(usize, String), Rc<BTreeSet<usize>>>>,
    /// What [`Graph::scope`] said.
    scopes: RefCell<HashMap<(Id, &'a str), Rc<Scope>>>,
    number: HashMap<&'a str, usize>,
    /// What [`Graph::below`] said.
    below: RefCell<HashMap<(&'a str, &'a str), Rc<[usize]>>>,
}

/// Methods that a trait gives where it is in scope, and where that is: what changes for who calls one there.
#[derive(Default)]
struct Brought<'a> {
    methods: BTreeSet<&'a str>,
    /// Of a trait outside of the workspace, whose methods aren't known: any call.
    any: bool,
    /// The modules that declare or import it: the file and the inline modules.
    places: Vec<(&'a str, &'a str)>,
    /// What it is called.
    names: BTreeSet<&'a str>,
    /// Who can have it by a glob of one of these packages.
    packages: BTreeSet<usize>,
}

/// Where an item can be that a name means: in the file of who mentions it, and in some packages.
struct Scope {
    file: bool,
    packages: BTreeSet<usize>,
}

impl<'a> Graph<'a> {
    fn new(files: &'a Files, packages: &'a [Package]) -> Graph<'a> {
        let mut graph = Graph {
            paths: files.keys().map(String::as_str).collect(),
            files: files.values().map(|o| &**o).collect(),
            mentions: HashMap::new(),
            defines: HashMap::new(),
            leaks: HashMap::new(),
            odd: Vec::new(),
            package: files.keys().map(|p| package_of(packages, p).into_iter().collect()).collect(),
            packages,
            anywhere: Vec::new(),
            roots: files.keys().map(String::as_str).collect(),
            imports: Vec::new(),
            modules: Vec::new(),
            within: RefCell::default(),
            scopes: RefCell::default(),
            number: files.keys().map(String::as_str).zip(0..).collect(),
            below: RefCell::default(),
        };
        for (f, outline) in files.values().enumerate() {
            for (u, unit) in outline.units.iter().enumerate() {
                if unit.kind != Kind::Assoc {
                    unit.defines.iter().for_each(|n| graph.defines.entry(n).or_default().push((f, u)));
                }
                let body = unit.leaks.then(|| unit.body_mentions.iter().chain(&unit.dotted));
                let names: BTreeSet<&String> = unit.mentions.iter().chain(body.into_iter().flatten()).collect();
                names.into_iter().for_each(|n| graph.mentions.entry(n).or_default().push((f, u)));
            }
            for decl in &outline.mods {
                for file in &decl.files {
                    graph.roots.remove(file.as_str());
                    if decl.by_path {
                        graph.odd.push(file);
                    }
                }
            }
            graph.odd.extend(outline.includes.iter().map(|(file, _)| file.as_str()).filter(|f| f.ends_with(".rs")));
        }
        graph.loaded_by_others();
        let dirs: BTreeSet<String> = graph.odd.iter().map(|odd| module_dir(odd) + "/").collect();
        let odd: HashSet<&str> = graph.odd.iter().copied().collect();
        let below = |path: &str| path.match_indices('/').any(|(i, _)| dirs.contains(&path[..=i]));
        graph.anywhere = graph.paths.iter().map(|path| odd.contains(path) || below(path)).collect();
        graph.follow_imports();
        graph
    }

    /// Another package can load a file as its own, and then the modules below it too.
    fn loaded_by_others(&mut self) {
        let number = &self.number;
        let loads = |outline: &'a Outline| {
            let mods = outline.mods.iter().flat_map(|m| &m.files);
            mods.chain(outline.includes.iter().map(|(file, _)| file))
                .filter_map(|file| number.get(file.as_str()).copied())
                .collect::<Vec<_>>()
        };
        let loads: Vec<Vec<usize>> = self.files.iter().map(|o| loads(o)).collect();
        let mut todo: Vec<usize> = (0..self.files.len()).collect();
        while let Some(from) = todo.pop() {
            for &to in &loads[from] {
                let more: Vec<usize> = self.package[from].difference(&self.package[to]).copied().collect();
                if !more.is_empty() && !self.package[to].is_empty() {
                    self.package[to].extend(more);
                    todo.push(to);
                }
            }
        }
    }

    /// What each package's imports say: the paths that a name stands for, and those of the globs.
    fn follow_imports(&mut self) {
        let mut imports: Vec<HashMap<&'a str, BTreeSet<(usize, &'a str)>>> = vec![HashMap::new(); self.packages.len()];
        let mut modules: Vec<HashSet<&'a str>> = vec![HashSet::new(); self.packages.len()];
        for (f, outline) in self.files.iter().enumerate() {
            for unit in &outline.units {
                for &of in &self.package[f] {
                    modules[of].extend(unit.inside.split("::").filter(|m| !m.is_empty()));
                    match unit.kind {
                        Kind::Mod => modules[of].extend(unit.defines.iter().map(String::as_str)),
                        // Kept only for what leads out of the package: the rest is in it anyway.
                        Kind::Use | Kind::Glob if !matches!(root(unit), "crate" | "self" | "super") => {
                            let name = unit.defines.first().map_or(GLOB, String::as_str);
                            imports[of].entry(name).or_default().insert((f, path_of(unit)));
                        }
                        _ => {}
                    }
                }
            }
        }
        (self.imports, self.modules) = (imports, modules);
    }

    /// The packages where the item can be that a path in this file ends with, by what comes before it (`a::b` for `a::b::N`).
    fn within(&self, file: usize, before: &str) -> Rc<BTreeSet<usize>> {
        let of = (file, before.to_owned());
        if let Some(had) = self.within.borrow().get(&of) {
            return Rc::clone(had);
        }
        // An import that leads back to itself adds nothing.
        self.within.borrow_mut().insert(of.clone(), Rc::default());
        let mut segments = before.split("::");
        let first = segments.next().unwrap_or_default();
        let mut out = BTreeSet::new();
        for &from in &self.package[file] {
            match self.packages[from].names.get(first) {
                _ if matches!(first, "crate" | "self" | "super" | "Self") => _ = out.insert(from),
                // A crate's name, and not that of a module or an import here as well.
                Some(to) if !self.modules[from].contains(first) && !self.imports[from].contains_key(first) => {
                    out.extend(to.iter().map(|&n| n as usize));
                }
                to => {
                    out.insert(from);
                    out.extend(to.into_iter().flatten().map(|&n| n as usize));
                    self.imported(from, first, &mut out);
                }
            }
        }
        // What a glob of a package brings in is the package's, and what a segment is an import of.
        for segment in segments.map(Some).chain([None]) {
            loop {
                let had = out.len();
                for of in out.clone() {
                    self.imported(of, GLOB, &mut out);
                    if let Some(segment) = segment {
                        self.imported(of, segment, &mut out);
                    }
                }
                if out.len() == had {
                    break;
                }
            }
        }
        let out = Rc::new(out);
        self.within.borrow_mut().insert(of, Rc::clone(&out));
        out
    }

    /// Adds the packages of what a package's imports call by this name.
    fn imported(&self, from: usize, name: &str, out: &mut BTreeSet<usize>) {
        for &(file, path) in self.imports[from].get(name).into_iter().flatten() {
            out.extend(self.within(file, path).iter());
        }
    }

    /// Where the item can be that a unit means by a name.
    fn scope(&self, by: Id, name: &'a str) -> Rc<Scope> {
        if let Some(had) = self.scopes.borrow().get(&(by, name)) {
            return Rc::clone(had);
        }
        let unit = self.unit(by);
        let own = &self.package[by.0];
        let mut scope =
            Scope { file: unit.loose || unit.bare.binary_search_by(|n| n.as_str().cmp(name)).is_ok(), packages: BTreeSet::new() };
        if unit.loose {
            scope.packages.extend(own.iter().flat_map(|&p| self.packages[p].sees.iter().map(|&to| to as usize).chain([p])));
        } else {
            // Alone, a name of another file comes by an import, which is a unit of its own, or by a glob.
            if scope.file {
                let glob = |u: &&Unit| u.kind == Kind::Glob && !(u.key.ends_with("Glob super") && !u.inside.is_empty());
                for glob in self.files[by.0].units.iter().filter(glob) {
                    scope.packages.extend(self.within(by.0, path_of(glob)).iter());
                }
            }
            for (before, _) in unit.rooted.iter().filter_map(|r| r.split_once(' ')).filter(|(_, n)| *n == name) {
                scope.packages.extend(self.within(by.0, before).iter());
            }
        }
        let scope = Rc::new(scope);
        self.scopes.borrow_mut().insert((by, name), Rc::clone(&scope));
        scope
    }

    /// Whether a name that a unit mentions can be an item in this file. `anywhere` is for what no path shows, a macro.
    fn can_mean(&self, by: Id, name: &'a str, path: &str, anywhere: bool) -> bool {
        if path == ANYWHERE || self.package[by.0].is_empty() {
            return true;
        }
        let file = self.number.get(path).copied();
        let gone;
        let to = match file {
            Some(file) => &self.package[file],
            None => {
                gone = package_of(self.packages, path).into_iter().collect();
                &gone
            }
        };
        if to.is_empty() || (anywhere && self.packages_see(&self.package[by.0], to)) {
            return true;
        }
        let scope = self.scope(by, name);
        // Which module an odd file is in isn't known, only which packages have it.
        let near =
            file == Some(by.0) || ((self.anywhere[by.0] || file.is_some_and(|f| self.anywhere[f])) && !self.package[by.0].is_disjoint(to));
        (scope.file && near) || !scope.packages.is_disjoint(to)
    }

    /// [`Graph::can_mean`] for a unit that there is.
    fn means(&self, by: Id, name: &'a str, id: Id) -> bool {
        let unit = self.unit(id);
        if unit.kind == Kind::Use && unit.private {
            return self.in_scope((self.paths[id.0], &unit.inside), by);
        }
        self.can_mean(by, name, self.paths[id.0], unit.kind == Kind::MacroRules)
    }

    fn unit(&self, (f, u): Id) -> &'a Unit {
        &self.files[f].units[u]
    }

    /// The names of the methods that traits of these names declare.
    fn methods_of(&self, traits: &BTreeSet<&str>) -> BTreeSet<&'a str> {
        let is = |u: &Unit| u.kind == Kind::Assoc && u.self_type.is_empty() && u.owners.iter().any(|o| traits.contains(o.as_str()));
        if traits.is_empty() { BTreeSet::new() } else { self.all().filter(|(_, u)| is(u)).map(|(_, u)| u.defines[0].as_str()).collect() }
    }

    /// The own names of what an import in `path` gives, whatever other imports call it: `Debug` for a `use` of `Shown`, where
    /// one gives `Debug as Shown`. `renames` has those by the names that they give.
    fn own_names(&self, path: &str, import: &'a Unit, renames: &HashMap<&'a str, Vec<(&'a str, &'a Unit)>>) -> BTreeSet<&'a str> {
        let from = self.packages_of(path);
        let last = last_of(import);
        let (mut todo, mut names) = (vec![last], BTreeSet::from([last]));
        while let Some(name) = todo.pop() {
            for &(at, rename) in renames.get(name).into_iter().flatten() {
                if self.packages_see(&from, &self.packages_of(at)) && names.insert(last_of(rename)) {
                    todo.push(last_of(rename));
                }
            }
        }
        names
    }

    /// Adds the imports of a trait by its names, and those of what they call it.
    fn import(&self, uses: &HashMap<&'a str, Vec<Id>>, brought: &mut Brought<'a>) {
        let home = brought.packages.clone();
        let (mut todo, mut had) = (brought.names.iter().copied().collect::<Vec<_>>(), HashSet::new());
        while let Some(name) = todo.pop() {
            for &id in uses.get(name).into_iter().flatten() {
                if had.insert(id) && self.packages_see(&self.package[id.0], &home) {
                    self.place(self.paths[id.0], self.unit(id), brought);
                    todo.extend(self.unit(id).defines.iter().map(String::as_str));
                }
            }
        }
    }

    /// Adds what one import brings in. A private one is seen where it is and in the modules below, not through a glob.
    fn place(&self, path: &'a str, import: &'a Unit, brought: &mut Brought<'a>) {
        brought.places.push((path, &import.inside));
        if !import.private {
            brought.names.extend(import.defines.iter().map(String::as_str));
            brought.packages.extend(self.packages_of(path));
        }
    }

    fn packages_of(&self, path: &str) -> BTreeSet<usize> {
        self.number.get(path).map_or_else(|| package_of(self.packages, path).into_iter().collect(), |&f| self.package[f].clone())
    }

    /// The units that call a method of one of these where its trait can be in scope. `written` has the calls that a unit's text
    /// doesn't.
    fn brought_to<'w>(&self, all: &[Brought<'a>], written: impl Fn(Id) -> &'w [String]) -> Vec<Id> {
        if all.is_empty() {
            return Vec::new();
        }
        let globs = self.all().filter_map(|((f, _), u)| {
            // One of the file's own modules has nothing that `places` doesn't.
            let inline = u.key.ends_with("Glob super") && !u.inside.is_empty();
            (u.kind == Kind::Glob && !inline).then(|| (f, u.inside.as_str(), self.within(f, path_of(u))))
        });
        let globs: Vec<_> = globs.collect();
        let mut by_method: HashMap<&str, Vec<usize>> = HashMap::new();
        for (n, brought) in all.iter().enumerate() {
            brought.methods.iter().for_each(|m| by_method.entry(m).or_default().push(n));
        }
        let any: Vec<usize> = (0..all.len()).filter(|&n| all[n].any).collect();
        // By file, the inline modules in which it is in scope, with those in them.
        let scopes: Vec<HashMap<usize, Vec<&str>>> = all
            .iter()
            .map(|brought| {
                let mut scopes: HashMap<usize, Vec<&str>> = HashMap::new();
                for &(path, at) in &brought.places {
                    self.number.get(path).into_iter().for_each(|&f| scopes.entry(f).or_default().push(at));
                    self.below((path, at)).iter().for_each(|&f| scopes.entry(f).or_default().push(""));
                }
                for (f, at, to) in &globs {
                    if !to.is_disjoint(&brought.packages) {
                        scopes.entry(*f).or_default().push(at);
                    }
                }
                scopes
            })
            .collect();
        let in_scope = |by: Id, unit: &Unit, n: usize| {
            let (brought, own) = (&all[n], &self.package[by.0]);
            let named = |names: &[String]| names.iter().any(|name| brought.names.contains(name.as_str()));
            own.is_empty()
                || scopes[n].get(&by.0).is_some_and(|at| at.iter().any(|at| unit.inside.starts_with(at)))
                || (unit.loose && self.packages_see(own, &brought.packages))
                || [&unit.owners, &unit.mentions, &unit.body_mentions].into_iter().any(|names| named(names))
        };
        let reached = |by: Id, unit: &Unit| {
            let said = written(by);
            let mut calls = unit.dotted.iter().chain(&unit.body_mentions).chain(said);
            (!(unit.dotted.is_empty() && said.is_empty()) && any.iter().any(|&n| in_scope(by, unit, n)))
                || calls.any(|name| by_method.get(name.as_str()).into_iter().flatten().any(|&n| in_scope(by, unit, n)))
        };
        self.all().filter(|(id, u)| reached(*id, u)).map(|(id, _)| id).collect()
    }

    /// Whether what a glob's path begins with can be a name that another glob gives. An item or an import beside it goes first.
    fn by_a_glob(&self, id: Id) -> bool {
        let (unit, first) = (self.unit(id), root(self.unit(id)));
        let module = format!("{}{first}::", unit.inside);
        let beside = |u: &Unit| {
            let names = matches!(u.kind, Kind::Mod | Kind::Adt | Kind::Use) && u.defines.first().is_some_and(|n| n == first);
            (names && u.inside == unit.inside) || u.inside.starts_with(&module)
        };
        !self.files[id.0].units.iter().any(beside)
    }

    /// Whether an item of the workspace has this name, not only an import.
    fn is_ours(&self, name: &str) -> bool {
        self.defines.get(name).into_iter().flatten().any(|&id| self.unit(id).kind != Kind::Use)
    }

    /// The files but its own, in order, in which a private `use` in `path` (in the inline modules `at`) can be what a name
    /// means: those of the modules below it.
    fn below(&self, (path, at): (&'a str, &'a str)) -> Rc<[usize]> {
        let below = || {
            let inline = at.trim_end_matches("::").replace("::", "/");
            let mut dirs = vec![join(&module_dir(path), &inline)];
            if self.roots.contains(path) {
                dirs.push(join(dir_of(path), &inline));
            }
            let is = |file: &str| {
                dirs.iter().any(|dir| dir.is_empty() || file.strip_prefix(dir.as_str()).is_some_and(|rest| rest.starts_with('/')))
            };
            let packages = self.number.get(path).map(|&f| &self.package[f]);
            let shares = |f: usize| packages.is_none_or(|p| p.is_empty() || self.package[f].is_empty() || !p.is_disjoint(&self.package[f]));
            (0..self.paths.len()).filter(|&f| self.paths[f] != path && shares(f) && (self.anywhere[f] || is(self.paths[f]))).collect()
        };
        Rc::clone(self.below.borrow_mut().entry((path, at)).or_insert_with(below))
    }

    /// Whether a private `use` there can be what a name in the unit means.
    fn in_scope(&self, (path, at): (&'a str, &'a str), by: Id) -> bool {
        if self.paths[by.0] == path { self.unit(by).inside.starts_with(at) } else { self.below((path, at)).binary_search(&by.0).is_ok() }
    }

    /// The units that mention a name, but for those where this unit can't be what it means.
    fn mentioned(&self, name: &'a str, id: Id) -> Vec<Id> {
        let all = self.mentions.get(name).map_or(&[][..], Vec::as_slice);
        let unit = self.unit(id);
        if unit.kind != Kind::Use || !unit.private {
            return all.iter().copied().filter(|&by| self.means(by, name, id)).collect();
        }
        let of = |f: usize| {
            let from = all.partition_point(|by| by.0 < f);
            all[from..].iter().copied().take_while(move |by| by.0 == f)
        };
        let own = of(id.0).filter(|&by| self.unit(by).inside.starts_with(&unit.inside));
        own.chain(self.below((self.paths[id.0], &unit.inside)).iter().flat_map(|&f| of(f))).collect()
    }

    /// Whether code of one of these packages can name what is in one of those.
    fn packages_see(&self, from: &BTreeSet<usize>, to: &BTreeSet<usize>) -> bool {
        let sees = |from: usize, to: usize| from == to || self.packages[from].sees.contains(&u32::try_from(to).expect("fewer packages"));
        from.is_empty() || to.is_empty() || from.iter().any(|&from| to.iter().any(|&to| sees(from, to)))
    }

    fn all(&self) -> impl Iterator<Item = (Id, &'a Unit)> + '_ {
        self.files.iter().enumerate().flat_map(|(f, o)| o.units.iter().enumerate().map(move |(u, unit)| ((f, u), unit)))
    }

    /// Every unit that depends on one of `seeds`, with how.
    fn reach(&self, seeds: &HashMap<Id, Reach>) -> HashMap<Id, Reach> {
        let mut reached: HashMap<Id, Reach> = HashMap::new();
        let go = |todo: &mut Vec<(Id, Reach)>, by: Id, name: &str, how: Reach| {
            let unit = self.unit(by);
            let inside = || unit.body_mentions.iter().any(|n| n == name);
            match (how, unit.kind) {
                // The value can be a size, or what a constant function makes of one.
                (_, Kind::Const) => todo.push((by, Reach::Meaning)),
                (Reach::Meaning, kind) => todo.push((by, natural(kind))),
                (_, kind) if self.projects(unit) => todo.push((by, natural(kind))),
                (Reach::Said, Kind::Fn | Kind::Assoc) => todo.push((by, natural(unit.kind))),
                (Reach::Said, Kind::Trait) if inside() => todo.push((by, Reach::Meaning)),
                (_, Kind::Trait) | (Reach::Shape, Kind::Fn | Kind::Assoc) => {}
                // Who has a type of its header has read that type.
                (_, Kind::Impl) if !inside() => {}
                (how, _) => todo.push((by, how)),
            }
        };
        let mut todo: Vec<(Id, Reach)> = seeds.iter().map(|(&id, &how)| (id, how)).collect();
        while let Some((id, how)) = todo.pop() {
            if reached.get(&id).is_some_and(|&had| had >= how) {
                continue;
            }
            reached.insert(id, how);
            let unit = self.unit(id);
            // An array's length can be a call of it.
            let how_on = if unit.leaks && matches!(unit.kind, Kind::Fn) { Reach::Meaning } else { how };
            let names = match unit.kind {
                // A method is found by its type's or its trait's name, never by its own: what called it reads it.
                Kind::Assoc | Kind::Impl => &[][..],
                // Its variants keep their meaning.
                Kind::Adt => &unit.defines[..1],
                _ => &unit.defines[..],
            };
            for name in names {
                for by in self.mentioned(name, id) {
                    go(&mut todo, by, name, how_on);
                }
            }
            if unit.kind == Kind::Impl {
                let of = if how == Reach::Meaning { self.owners(id) } else { self.holders(id) };
                todo.extend(of.into_iter().map(|of| (of, self.of_an_impl(self.paths[id.0], unit, of))));
            }
            // `S::len()` is a length where `S` is named.
            if unit.kind == Kind::Assoc && unit.constant {
                todo.extend(self.owners(id).into_iter().map(|of| (of, self.of_an_impl(self.paths[id.0], unit, of))));
            }
            todo.extend(self.leaks.get(&id).into_iter().flatten().map(|&by| (by, natural(self.unit(by).kind))));
        }
        reached
    }

    /// How a change of an `impl`, or of a function in it, is one of an item that its header names. Who has a value of a type of
    /// the workspace has read the type. Nobody reads `u8`: what an `impl` for it says is found through the trait alone, by
    /// every signature that has the trait, as a bound or in a projection.
    fn of_an_impl(&self, path: &str, unit: &Unit, of: Id) -> Reach {
        match self.unit(of).kind {
            Kind::Trait if self.is_for_ours(path, unit) => Reach::Shape,
            Kind::Trait => Reach::Meaning,
            _ => Reach::Said,
        }
    }

    /// Whether an `impl` is certainly for a type of the workspace: one of its own file, by a name that no import there gives. A
    /// parameter of the `impl` isn't one.
    fn is_for_ours(&self, path: &str, unit: &Unit) -> bool {
        let Some(&file) = self.number.get(path) else { return false };
        let units = &self.files[file].units;
        unit.plain
            && unit.self_type.iter().filter(|n| unit.bare.binary_search(n).is_ok()).any(|name| {
                let defines = |u: &Unit| u.defines.first() == Some(name);
                let here = |u: &&Unit| matches!(u.kind, Kind::Adt | Kind::Trait) && defines(u) && unit.inside.starts_with(&u.inside);
                units.iter().any(|u| here(&u)) && !units.iter().any(|u| u.kind == Kind::Use && defines(u))
            })
    }

    /// Whether a unit's signature says something through a type, an alias or a trait: a projection, or a constant of one.
    fn projects(&self, unit: &Unit) -> bool {
        let is_type = |name: &String| {
            let of = self.defines.get(name.as_str()).into_iter().flatten().map(|&id| self.unit(id).kind);
            // An import of a module says nothing; one of a type does, under whatever name.
            let upper = name.starts_with(|c: char| c.is_uppercase());
            of.into_iter().any(|kind| matches!(kind, Kind::Adt | Kind::Alias | Kind::Trait | Kind::Opaque) || (kind == Kind::Use && upper))
        };
        // A macro in a type can write any of these.
        let is_macro =
            |name: &String| self.defines.get(name.as_str()).into_iter().flatten().any(|&id| self.unit(id).kind == Kind::MacroRules);
        unit.through.iter().any(|name| name.is_empty() || name == "Self" || is_type(name)) || unit.mentions.iter().any(is_macro)
    }

    /// The workspace's types and traits that the header of an `impl` names: a change of the `impl` is one of theirs.
    fn owners(&self, id: Id) -> Vec<Id> {
        self.named(id, &self.unit(id).owners)
    }

    fn holders(&self, id: Id) -> Vec<Id> {
        let out: Vec<Id> = self.named(id, &self.unit(id).self_type);
        if out.is_empty() { self.owners(id) } else { out }
    }

    /// The items that the header of an `impl` in this place may name. The `impl` can be gone, and its imports with it.
    fn whose(&self, path: &str, inside: &str, names: &[String]) -> Vec<Id> {
        let packages: BTreeSet<usize> = match self.number.get(path).ok_or(()) {
            Ok(&file) => self.package[file].clone(),
            Err(_) => package_of(self.packages, path).into_iter().collect(),
        };
        let of = |n: &String| -> Vec<Id> {
            let all = self.defines.get(n.as_str()).into_iter().flatten().copied();
            let all: Vec<Id> = all.filter(|id| self.packages_see(&packages, &self.package[id.0])).collect();
            // An item of the same module is the one: nothing else can have the name there.
            let own = |id: &Id| {
                let unit = self.unit(*id);
                self.paths[id.0] == path && unit.inside == inside && !matches!(unit.kind, Kind::Use | Kind::Opaque) && unit.defines[0] == *n
            };
            let here: Vec<Id> = all.iter().copied().filter(own).collect();
            if here.is_empty() { all } else { here }
        };
        names.iter().filter(|n| self.is_ours(n)).flat_map(of).collect()
    }

    /// The items of the workspace that a unit may mean by these names, imports among them.
    fn named(&self, by: Id, names: &'a [String]) -> Vec<Id> {
        let of = |n: &'a String| {
            self.defines.get(n.as_str()).into_iter().flatten().copied().filter(|&id| self.means(by, n, id)).collect::<Vec<_>>()
        };
        names.iter().filter(|n| self.is_ours(n)).flat_map(of).collect()
    }
}

/// The last name of a `use`'s path: the item that it gives, by its own name.
fn last_of(import: &Unit) -> &str {
    let last = import.key.rsplit("Use ").next().unwrap_or_default();
    last.split(" #").next().unwrap_or_default().trim_end_matches("::self").rsplit("::").next().unwrap_or_default()
}

/// What the path of a `use` begins with.
fn root(import: &Unit) -> &str {
    path_of(import).split("::").next().unwrap_or_default()
}

/// The whole path of a `use`, or of the module that a glob looks in.
fn path_of(import: &Unit) -> &str {
    import.rooted.last().and_then(|r| r.strip_suffix(" *")).unwrap_or_default()
}

/// How another text of a unit reaches others.
fn natural(kind: Kind) -> Reach {
    match kind {
        // Its parameters or what it returns: who calls it read it.
        Kind::Fn | Kind::Assoc => Reach::Shape,
        // Its derives are of its text, and so is what stands for a parameter that isn't given.
        Kind::Adt => Reach::Said,
        _ => Reach::Meaning,
    }
}

/// What the edits do, before it is followed.
#[derive(Default)]
struct Edits<'a> {
    seeds: HashMap<Id, Reach>,
    own: HashSet<Id>,
    /// Names that mean something else, or nothing, or something new: the files in which, and whether no path shows it, as
    /// for a macro.
    names: BTreeMap<&'a str, BTreeSet<(&'a str, bool)>>,
    /// The same, for what a private `use` gives: only where it is in scope. With the last name of its path.
    scoped: Vec<(&'a str, &'a Unit)>,
    /// Imports that others may have through this one, or whose `cfg` or visibility changed.
    exported: Vec<(&'a str, &'a Unit)>,
    /// Methods that come or go, by the names of whose they are, the file and the inline modules.
    methods: BTreeMap<(&'a [String], &'a str, &'a str), BTreeSet<&'a str>>,
    /// Those among them that a trait declares. Who calls one needn't have read the trait: one with an `impl` for every type can
    /// take part in the choice.
    declared: Vec<(&'a str, &'a Unit)>,
    /// The headers of `impl`s that come, go or change, or that a `const fn` comes to or goes from.
    impls: Vec<(&'a str, &'a Unit)>,
    /// Macro calls among the items that change: what they write isn't known.
    calls: Vec<(&'a str, &'a Unit)>,
}

/// `new` are the outlines of the workspace's files now, and `includes` the fingerprints of the files that they include by name.
pub fn red(old: &Index, new: &Files, includes: &BTreeMap<String, u128>) -> Red {
    let changed: Vec<&str> = {
        let differs = |(path, now): &(&String, &Arc<Outline>)| old.files.get(*path).is_none_or(|o| o.text != now.text);
        let gone = old.files.keys().filter(|p| !new.contains_key(*p));
        new.iter().filter(differs).map(|(p, _)| p.as_str()).chain(gone.map(String::as_str)).collect()
    };
    let included: Vec<&str> = {
        let paths: BTreeSet<&String> = includes.keys().chain(old.includes.keys()).collect();
        paths.into_iter().filter(|p| includes.get(*p) != old.includes.get(*p)).map(String::as_str).collect()
    };
    if changed.is_empty() && included.is_empty() {
        return never_known(old, new);
    }
    if let Some(why) = untraceable(old, new, &changed) {
        return Red::every(why);
    }

    // The declaration may be in a file that didn't change. What isn't there can't be called clean.
    let gone: HashSet<&str> = changed.iter().copied().filter(|p| !new.contains_key(*p)).collect();
    let lost = |m: &&ModDecl| {
        !gone.is_empty() && m.files.iter().any(|f| gone.contains(f.as_str())) && !m.files.iter().any(|f| new.contains_key(f))
    };
    if let Some((path, decl)) = new.iter().find_map(|(path, o)| Some((path, o.mods.iter().find(lost)?))) {
        let file = decl.files.iter().find(|f| gone.contains(f.as_str())).expect("one of them");
        return Red::every(format!("{path} declares {file}, which is gone"));
    }

    let mut graph = Graph::new(new, &old.packages);
    let number: HashMap<&str, usize> = graph.paths.iter().enumerate().map(|(n, p)| (*p, n)).collect();
    let mut edits = Edits::default();
    // The units of an edited file by their keys, and the units that the index's numbers now are.
    let mut now_at: HashMap<&str, Vec<Option<usize>>> = HashMap::new();
    let none = Arc::new(Outline::default());
    for &path in &changed {
        let (was, now) = (old.files.get(path).unwrap_or(&none), new.get(path).unwrap_or(&none));
        let keys: HashMap<&str, usize> = now.units.iter().enumerate().map(|(n, u)| (u.key.as_str(), n)).collect();
        let found: Vec<Option<usize>> = was.units.iter().map(|u| keys.get(u.key.as_str()).copied()).collect();
        let kept: HashSet<usize> = found.iter().flatten().copied().collect();
        for (unit, at) in was.units.iter().zip(&found) {
            match at {
                Some(at) => {
                    // The one of two that is there can be the other now.
                    let twice = unit.key.contains(" #") || keys.contains_key(format!("{} #1", unit.key).as_str());
                    edits.modified(path, unit, &now.units[*at], (number[path], *at), twice);
                }
                None => edits.comes_or_goes(path, unit),
            }
        }
        for (n, unit) in now.units.iter().enumerate().filter(|(n, _)| !kept.contains(n)) {
            edits.comes_or_goes(path, unit);
            edits.own.insert((number[path], n));
        }
        now_at.insert(path, found);
    }
    for (path, outline) in new {
        for (file, unit) in outline.includes.iter().filter(|(file, _)| included.contains(&file.as_str())) {
            if file.ends_with(".rs") && new.contains_key(file) {
                continue;
            }
            let id = (number[path.as_str()], *unit as usize);
            edits.own.insert(id);
            edits.seeds.insert(id, natural(graph.unit(id).kind));
        }
    }

    // A fact's reads, as units of now. One that is gone leaves the fact unknown.
    let mut reads: HashMap<Id, Vec<Id>> = HashMap::new();
    let mut gone: HashSet<Id> = HashSet::new();
    let mut calls: HashMap<Id, &[String]> = HashMap::new();
    let old_paths: Vec<&str> = old.files.keys().map(String::as_str).collect();
    let now = |file: &str, unit: usize| -> Option<Id> {
        let unit = now_at.get(file).map_or(Some(unit), |found| found[unit])?;
        Some((*number.get(file)?, unit))
    };
    for (path, facts) in &old.facts {
        for (n, fact) in facts.iter().enumerate() {
            let Some(id) = now(path, n) else { continue };
            if !fact.known {
                gone.insert(id);
            }
            calls.insert(id, &fact.calls);
            for &(file, unit) in &fact.reads {
                match now(old_paths[file as usize], unit as usize) {
                    Some(read) => reads.entry(id).or_default().push(read),
                    None => _ = gone.insert(id),
                }
            }
        }
    }
    for (&id, read) in &reads {
        if graph.unit(id).leaks {
            read.iter().for_each(|&r| graph.leaks.entry(r).or_default().push(id));
        }
    }
    follow(&graph, &old.external_traits, edits, &reads, &calls, gone)
}

/// The facts that the index itself doesn't have.
fn never_known(old: &Index, new: &Files) -> Red {
    let mut red = Red::default();
    for (path, facts) in old.facts.iter().filter(|(p, _)| new.contains_key(*p)) {
        let units: BTreeSet<u32> = (0..).zip(facts).filter(|(_, f)| !f.known).map(|(n, _)| n).collect();
        if !units.is_empty() {
            red.units.insert(path.clone(), units);
        }
    }
    red
}

/// What no edge records: why nothing is known after such a change.
fn untraceable(old: &Index, new: &Files, changed: &[&str]) -> Option<String> {
    let none = Arc::new(Outline::default());
    let macros = |files: &Files, name: &str| {
        let is = |u: &Unit| u.kind == Kind::MacroRules && u.defines.iter().any(|n| n == name);
        files.values().flat_map(|o| &o.units).any(is)
    };
    for &path in changed {
        if path.ends_with("build.rs") || old.always.iter().any(|dir| path.starts_with(dir.as_str())) {
            return Some(format!("{path} is run at compile time (a build script, a procedural macro or what one uses)"));
        }
        let (was, now) = (old.files.get(path).unwrap_or(&none), new.get(path).unwrap_or(&none));
        if old.files.contains_key(path) && new.contains_key(path) && was.attributes != now.attributes {
            return Some(format!("{path} has other inner attributes"));
        }
        let of = |o: &Outline, pick: fn(&Unit) -> bool| -> BTreeMap<String, u128> {
            o.units.iter().filter(|u| pick(u)).map(|u| (u.key.clone(), u.sig)).collect()
        };
        let globs = |u: &Unit| u.kind == Kind::Glob && !u.private;
        if of(was, globs) != of(now, globs) {
            return Some(format!("{path} exports by another `pub use ..::*`"));
        }
        // A module that comes with its file, or goes with it, is the items of the file coming or going.
        let mods = |u: &Unit| u.kind == Kind::Mod;
        let (before, after) = (of(was, mods), of(now, mods));
        let decls = |o: &Outline, only: &BTreeMap<String, u128>, than: &BTreeMap<String, u128>| -> Vec<String> {
            let units = o.units.iter().filter(|u| u.kind == Kind::Mod).zip(&o.mods);
            units.filter(|(u, _)| only.get(&u.key) != than.get(&u.key)).flat_map(|(_, m)| m.files.clone()).collect()
        };
        if let Some(file) = decls(now, &after, &before).into_iter().find(|f| old.files.contains_key(f)) {
            return Some(format!("{path} declares {file}, which was there, another way"));
        }
        if let Some(file) = decls(was, &before, &after).into_iter().find(|f| new.contains_key(f)) {
            return Some(format!("{path} declares {file}, which is still there, another way"));
        }
        let paths = |o: &Outline| o.mods.iter().map(|m| m.files.clone()).collect::<BTreeSet<_>>();
        if before == after && paths(was) != paths(now) {
            return Some(format!("{path} loads a module from another file"));
        }
        let opaque = |u: &Unit| u.kind == Kind::Opaque;
        let (before, after) = (of(was, opaque), of(now, opaque));
        let differ = was.units.iter().chain(&now.units).filter(|u| opaque(u) && before.get(&u.key) != after.get(&u.key));
        for unit in differ {
            let name = unit.key.rsplit("Opaque ").next().unwrap_or_default().split(" #").next().unwrap_or_default();
            let name = name.rsplit("::").next().unwrap_or_default();
            if !macros(&old.files, name) || !macros(new, name) {
                return Some(format!("{path} has another `{name}` among its items, and what it writes isn't known"));
            }
        }
    }
    None
}

impl<'a> Edits<'a> {
    fn modified(&mut self, path: &'a str, was: &'a Unit, now: &'a Unit, id: Id, twice: bool) {
        if (was.sig, was.body) == (now.sig, now.body) {
            return;
        }
        self.own.insert(id);
        if was.sig == now.sig && !now.leaks {
            return;
        }
        self.seeds.insert(id, natural(now.kind));
        match now.kind {
            // Who has a glob of an enum needn't have read it: the names of its variants were something else there.
            Kind::Adt if twice => self.name(path, now.kind, was.defines.iter().chain(&now.defines)),
            Kind::Adt => {
                let (a, b): (BTreeSet<_>, BTreeSet<_>) = (was.defines.iter().collect(), now.defines.iter().collect());
                self.name(path, now.kind, a.symmetric_difference(&b).copied());
            }
            Kind::Impl => self.impls.extend([(path, was), (path, now)]),
            Kind::Opaque => self.calls.extend([(path, was), (path, now)]),
            // An import whose `cfg` or visibility changed: as if it came.
            Kind::Use => {
                self.name(path, now.kind, was.defines.iter().chain(&now.defines));
                self.exported.extend([(path, was), (path, now)]);
            }
            // A public one whose text changed leaves no fact known (`untraceable`).
            Kind::Glob if now.private => self.scoped.push((path, now)),
            // Another receiver or another `where`: a call can now find it, or not.
            Kind::Assoc if was.sig != now.sig => self.method(path, now),
            _ => {}
        }
    }

    fn name(&mut self, path: &'a str, kind: Kind, names: impl IntoIterator<Item = &'a String>) {
        names.into_iter().for_each(|n| _ = self.names.entry(n).or_default().insert((path, kind == Kind::MacroRules)));
    }

    fn method(&mut self, path: &'a str, unit: &'a Unit) {
        self.methods.entry((&unit.owners, path, &unit.inside)).or_default().insert(&unit.defines[0]);
        if unit.self_type.is_empty() {
            self.declared.push((path, unit));
        }
    }

    fn comes_or_goes(&mut self, path: &'a str, unit: &'a Unit) {
        match unit.kind {
            Kind::Assoc => {
                self.method(path, unit);
                // A length that calls it can have another value, and is no body that calls a method.
                if unit.constant {
                    self.impls.push((path, unit));
                }
            }
            Kind::Impl => self.impls.push((path, unit)),
            Kind::Opaque => self.calls.push((path, unit)),
            Kind::Use | Kind::Glob if unit.private => self.scoped.push((path, unit)),
            Kind::Use => {
                self.name(path, unit.kind, &unit.defines);
                self.exported.push((path, unit));
            }
            _ => self.name(path, unit.kind, &unit.defines),
        }
    }
}

fn follow<'a>(
    graph: &Graph<'a>,
    external: &BTreeSet<String>,
    mut edits: Edits<'a>,
    reads: &HashMap<Id, Vec<Id>>,
    said: &HashMap<Id, &[String]>,
    gone: HashSet<Id>,
) -> Red {
    let mut red: HashSet<Id> = gone;
    let seed = |seeds: &mut HashMap<Id, Reach>, id: Id, how: Reach| {
        let had = seeds.entry(id).or_insert(how);
        *had = (*had).max(how);
    };
    // What a macro call writes has only names that are in the call or in the macros it goes through.
    let mut calls: BTreeSet<&str> = edits.calls.iter().flat_map(|(_, u)| &u.mentions).map(String::as_str).collect();
    let mut todo: Vec<&str> = calls.iter().copied().collect();
    while let Some(name) = todo.pop() {
        for &id in graph.defines.get(name).into_iter().flatten().filter(|&&id| graph.unit(id).kind == Kind::MacroRules) {
            todo.extend(graph.unit(id).mentions.iter().map(String::as_str).filter(|n| calls.insert(n)));
        }
    }
    let from: BTreeSet<(&str, bool)> = edits.calls.iter().map(|(path, _)| (*path, false)).collect();
    calls.iter().for_each(|name| edits.names.entry(name).or_default().extend(&from));
    let mut methods: BTreeSet<&str> = calls.clone();
    for (path, unit) in &edits.impls {
        graph.whose(path, &unit.inside, &unit.owners).into_iter().for_each(|id| {
            let how = graph.of_an_impl(path, unit, id);
            seed(&mut edits.seeds, id, how);
        });
        if !unit.owners.iter().any(|n| graph.is_ours(n)) {
            // Of no type of the workspace: anywhere.
            unit.owners.iter().for_each(|n| _ = edits.names.entry(n).or_default().insert((ANYWHERE, true)));
        }
    }

    // A method that comes or goes can only be found on its type or trait, by a body that reaches that.
    let written = |id: Id| said.get(&id).copied().unwrap_or_default();
    let calls_any = |id: Id, unit: &Unit| !(unit.dotted.is_empty() && written(id).is_empty());
    let calls_it = |id: Id, unit: &Unit, names: &BTreeSet<&str>| {
        unit.dotted.iter().chain(&unit.body_mentions).chain(written(id)).any(|n| names.contains(n.as_str()))
    };
    let mut found: Vec<Id> = Vec::new();
    // A file that is gone is seen as those of its package are.
    let packages: HashMap<&str, &BTreeSet<usize>> = graph.paths.iter().copied().zip(&graph.package).collect();
    let sees = |by: Id, path: &str| {
        let to = packages.get(path).map_or_else(|| package_of(graph.packages, path).into_iter().collect(), |to| (*to).clone());
        path == ANYWHERE || graph.packages_see(&graph.package[by.0], &to)
    };
    for ((owners, path, inside), names) in &edits.methods {
        if !graph.all().any(|(id, u)| calls_it(id, u, names) || u.leaks) {
            continue;
        }
        let of = graph.whose(path, inside, owners).into_iter();
        let of: HashMap<Id, Reach> = of.filter(|&id| graph.unit(id).kind != Kind::Use).map(|id| (id, Reach::Shape)).collect();
        if of.is_empty() {
            methods.extend(names);
            continue;
        }
        let reached = graph.reach(&of);
        let mut known: HashMap<&str, Vec<Id>> = HashMap::new();
        for &id in reached.keys() {
            graph.unit(id).defines.iter().for_each(|n| known.entry(n).or_default().push(id));
        }
        let knows = |by: Id, n: &'a String| known.get(n.as_str()).into_iter().flatten().any(|&id| graph.means(by, n, id));
        for (id, unit) in
            graph.all().filter(|(id, u)| calls_it(*id, u, names) || (u.leaks && names.iter().any(|n| u.mentions.iter().any(|m| m == n))))
        {
            if !sees(id, path) {
                continue;
            }
            let read = reads.get(&id).into_iter().flatten().any(|r| reached.contains_key(r));
            if read || reached.contains_key(&id) || unit.body_mentions.iter().any(|n| knows(id, n)) {
                found.push(id);
            }
        }
    }
    found.extend(graph.all().filter(|(id, u)| !methods.is_empty() && calls_it(*id, u, &methods)).map(|(id, _)| id));

    for (name, paths) in &edits.names {
        for &id in graph.mentions.get(name).into_iter().flatten() {
            if paths.iter().any(|&(path, anywhere)| graph.can_mean(id, name, path, anywhere)) {
                seed(&mut edits.seeds, id, natural(graph.unit(id).kind));
            }
        }
    }
    // What a macro call writes can be an `impl` for what it names.
    let calls: Vec<String> = calls.iter().map(|n| (*n).to_owned()).collect();
    for (path, unit) in &edits.calls {
        graph.whose(path, &unit.inside, &calls).into_iter().for_each(|id| seed(&mut edits.seeds, id, natural(graph.unit(id).kind)));
    }
    let named = |id: Id, n: &'a String| {
        edits.names.get(n.as_str()).is_some_and(|paths| paths.iter().any(|&(path, anywhere)| graph.can_mean(id, n, path, anywhere)))
    };
    found.extend(graph.all().filter(|(id, u)| u.body_mentions.iter().any(|n| named(*id, n))).map(|(id, _)| id));

    // An import can call a trait by the name that another gave it, which can be gone too.
    let mut renames: HashMap<&str, Vec<(&str, &Unit)>> = HashMap::new();
    let imports = graph.all().filter(|(_, u)| u.kind == Kind::Use).map(|((f, _), u)| (graph.paths[f], u));
    for (path, import) in imports.chain(edits.scoped.iter().chain(&edits.exported).copied()) {
        let others = import.defines.iter().filter(|n| *n != last_of(import));
        others.for_each(|n| renames.entry(n).or_default().push((path, import)));
    }
    let mut of_trait: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (_, unit) in graph.all().filter(|(_, u)| u.kind == Kind::Assoc && u.self_type.is_empty()) {
        unit.owners.iter().for_each(|o| _ = of_trait.entry(o).or_default().insert(&unit.defines[0]));
    }
    // One that the change removed too: the import may have gone with it.
    for (_, unit) in &edits.declared {
        unit.owners.iter().for_each(|o| _ = of_trait.entry(o).or_default().insert(&unit.defines[0]));
    }
    // The methods that an import brings in if it is one of a trait, and whether that can be one of outside of the workspace.
    let gives = |path: &str, import: &'a Unit| {
        let names = graph.own_names(path, import, &renames);
        let methods: BTreeSet<&str> = names.iter().filter_map(|n| of_trait.get(n)).flatten().copied().collect();
        (methods, names.iter().any(|n| external.contains(*n)))
    };
    // Imports with a path that may lead elsewhere now, by a name that comes or goes. Globs too.
    let imports = |unit: &Unit| matches!(unit.kind, Kind::Use | Kind::Glob);
    let mut moved: Vec<Id> =
        graph.all().filter(|(id, u)| imports(u) && u.mentions.iter().any(|n| named(*id, n))).map(|(id, _)| id).collect();
    for (path, import) in &edits.scoped {
        let name = import.defines.first().map(String::as_str);
        // The trait an import brings in needs no other mention: a method call finds its methods.
        let (methods, any) = gives(path, import);
        for (id, unit) in graph.all() {
            if !graph.in_scope((*path, &import.inside), id) {
                continue;
            }
            let named = |names: &[String]| name.is_none_or(|name| names.iter().any(|n| n == name));
            if named(&unit.mentions) {
                if unit.kind == Kind::Use || (unit.kind == Kind::Glob && (name.is_some() || graph.by_a_glob(id))) {
                    moved.push(id);
                }
                seed(&mut edits.seeds, id, natural(unit.kind));
            }
            let method = calls_it(id, unit, &methods) || (any && calls_any(id, unit));
            if named(&unit.body_mentions) || method {
                found.push(id);
            }
        }
    }
    // A trait that has other methods, or that others can have through an import that comes or goes.
    let mut uses: HashMap<&str, Vec<Id>> = HashMap::new();
    graph.all().filter(|(_, u)| u.kind == Kind::Use).for_each(|(id, u)| uses.entry(last_of(u)).or_default().push(id));
    let declared = edits.declared.iter().map(|&(path, unit)| Brought {
        methods: BTreeSet::from([unit.defines[0].as_str()]),
        any: false,
        places: vec![(path, &unit.inside)],
        names: unit.owners.iter().map(String::as_str).collect(),
        packages: graph.packages_of(path),
    });
    let exported = edits.exported.iter().map(|&(path, import)| {
        let (methods, any) = gives(path, import);
        let mut brought = Brought { methods, any, ..Brought::default() };
        graph.place(path, import, &mut brought);
        brought
    });
    let mut all_moved: BTreeSet<Id> = BTreeSet::new();
    while let Some(id) = moved.pop() {
        if !all_moved.insert(id) {
            continue;
        }
        let (path, import) = (graph.paths[id.0], graph.unit(id));
        if import.kind == Kind::Use {
            let by = import.defines.iter().flat_map(|n| graph.mentioned(n, id)).filter(|&by| imports(graph.unit(by)));
            moved.extend(by);
            continue;
        }
        // Any name where the glob is can be another item now. As for one that is written another way, none is known of one that
        // others see through.
        if !import.private {
            return Red::every(format!("{path} exports by `pub use {}::*`, which can lead elsewhere now", path_of(import)));
        }
        for (by, unit) in graph.all().filter(|&(by, _)| graph.in_scope((path, &import.inside), by)) {
            if unit.kind == Kind::Use || (unit.kind == Kind::Glob && graph.by_a_glob(by)) {
                moved.push(by);
            }
            seed(&mut edits.seeds, by, natural(unit.kind));
            found.push(by);
        }
    }
    // By the trait's name and who can see it. What imports one of these is one of them too.
    let mut led: BTreeMap<(&str, &BTreeSet<usize>), Brought<'a>> = BTreeMap::new();
    for id in all_moved.into_iter().filter(|&id| graph.unit(id).kind == Kind::Use) {
        let (path, import) = (graph.paths[id.0], graph.unit(id));
        let brought = led.entry((last_of(import), &graph.package[id.0])).or_insert_with(|| {
            let (methods, any) = gives(path, import);
            Brought { methods, any, ..Brought::default() }
        });
        graph.place(path, import, brought);
    }
    let mut brought: Vec<Brought<'a>> = declared.chain(exported).filter(|b| b.any || !b.methods.is_empty()).collect();
    brought.iter_mut().for_each(|b| graph.import(&uses, b));
    brought.extend(led.into_values().filter(|b| b.any || !b.methods.is_empty()));
    found.extend(graph.brought_to(&brought, written));
    for id in found {
        red.insert(id);
        if graph.unit(id).leaks {
            seed(&mut edits.seeds, id, natural(graph.unit(id).kind));
        }
    }

    let reached = loop {
        let reached = graph.reach(&edits.seeds);
        // A call that found no method, or another's, can find a trait's once what the trait holds for changes.
        let ours = |unit: &Unit| {
            let owner = unit.self_type.is_empty().then(|| unit.owners.first()).flatten();
            let of = owner.into_iter().flat_map(|n| graph.defines.get(n.as_str()).into_iter().flatten());
            of.into_iter().any(|id| graph.unit(*id).kind == Kind::Trait && reached.contains_key(id))
        };
        let of_traits = graph.all().filter(|(_, u)| u.kind == Kind::Assoc && ours(u));
        let of_traits: BTreeSet<&str> = of_traits.map(|(_, u)| u.defines[0].as_str()).collect();
        red.extend(graph.all().filter(|(id, u)| calls_it(*id, u, &of_traits)).map(|(id, _)| id));
        let traits = graph.all().filter(|(id, u)| u.kind == Kind::Trait && reached.contains_key(id));
        let traits: Vec<Brought<'a>> = traits
            .map(|(id, u)| {
                let names = BTreeSet::from([u.defines[0].as_str()]);
                let (methods, path) = (graph.methods_of(&names), graph.paths[id.0]);
                let mut of = Brought { methods, any: false, places: vec![(path, &u.inside)], names, packages: graph.packages_of(path) };
                graph.import(&uses, &mut of);
                of
            })
            .collect();
        let mut callers = graph.brought_to(&traits, written);
        // What such a call says can be what others see of the function.
        callers.retain(|&id| graph.unit(id).leaks && !reached.contains_key(&id));
        if callers.is_empty() {
            break reached;
        }
        callers.into_iter().for_each(|id| seed(&mut edits.seeds, id, natural(graph.unit(id).kind)));
    };
    let mut names: BTreeMap<&str, Vec<Id>> = BTreeMap::new();
    for &id in reached.keys() {
        let unit = graph.unit(id);
        let defines = match unit.kind {
            Kind::Assoc | Kind::Impl => &[][..],
            Kind::Adt => &unit.defines[..1],
            _ => &unit.defines[..],
        };
        defines.iter().for_each(|n| names.entry(n).or_default().push(id));
    }
    let means = |by: Id, name: &'a str| names.get(name).into_iter().flatten().any(|&id| graph.means(by, name, id));
    for (id, unit) in graph.all() {
        if edits.own.contains(&id)
            || reached.contains_key(&id)
            || reads.get(&id).into_iter().flatten().any(|r| reached.contains_key(r))
            || unit.body_mentions.iter().any(|n| means(id, n))
        {
            red.insert(id);
        }
    }
    let mut out = Red { edited: edits.own.len(), ..Red::default() };
    for (f, u) in red {
        out.units.entry(graph.paths[f].to_owned()).or_default().insert(u32::try_from(u).expect("fewer items"));
    }
    out
}
