//! What the names in a [`Crate`] mean, and what it exports: the syntax's answer to rustc's
//! `EffectiveVisibilities::is_exported`.
//!
//! As in rustc, a name that a module has itself hides a glob's, and the modules that the globs name are found first,
//! in rounds, since one glob can bring in the name that another one's path starts with. A name no module of the crate
//! has (another crate's) is answered by one look in an index, and a module with many globs is asked through that index
//! and not glob by glob, so the work grows with the crate's items and globs.
//!
//! What can't be seen hides: an import that leads out of the crate, or nowhere, takes its name in both spaces.
//!
//! # The rule
//!
//! An item is reported as a plain reading of the names reports it (a glob gives what its module has, and a name that a
//! module has itself hides what its globs give), unless this code PROVES that the item is hidden in every build that
//! has it. The one proof there is: in every build that has the item by a glob, that glob gives a name of another item
//! too, so rustc calls the name ambiguous; or no build has the glob's way to the item at all. The rival is another item
//! of the crate, in the same space, found by a way whose `cfg`s are all known ([`Names::conditions`]), and each build
//! that has the item's way has the rival's ([`cfg::implies`]), or that of one of several rivals.
//!
//! Anything unproven counts as not hidden: an import under way (it answers nothing, and is no rival), a name from a
//! `cfg` that nagz doesn't know, two `cfg`s that aren't known to occur together, a way that lost some of its `cfg`s,
//! another crate's name (its space isn't seen), and a limit of work reached ([`FUEL_BASE`]). A finding too many at a
//! name that rustc calls ambiguous is acceptable, and a silent miss is not.

use crate::cfg;
use crate::krate::Crate;
use crate::outline::{Item, Mod, Use, Vis};
use crate::trail::Trail;
use crate::unused_imports::is_std;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

#[cfg(test)]
mod main_rule;
#[cfg(test)]
mod property;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Space {
    Type,
    Value,
}

const SPACES: [Space; 2] = [Space::Type, Space::Value];

/// Whether other crates can name an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Exported,
    Private,
    /// What is seen doesn't say: a macro may write what exports it, or the item isn't found. A lint that reports an item
    /// for being exported, or for not being, reports neither.
    Unknown,
}

/// The words that a macro may export, in the macros called in the place of items: those after a `use` or a `mod` in a call's
/// tokens or in a `macro_rules!`'s body, and every word of a call of a `macro_rules!` that writes one.
fn macro_words<'a>(krate: &Crate<'a>) -> HashSet<&'a str> {
    let items = || krate.modules.iter().flat_map(|module| module.items);
    // The `macro_rules!` that write a `use` or a `mod`, and those that call one: until no more are found.
    let mut writers: HashSet<&str> =
        items().filter_map(|i| if let Item::MacroDef { name, writes: true, .. } = i { Some(name.as_str()) } else { None }).collect();
    loop {
        let before = writers.len();
        for item in items() {
            if let Item::MacroDef { name, calls, .. } = item
                && calls.iter().any(|c| writers.contains(c.as_str()))
            {
                writers.insert(name);
            }
        }
        if writers.len() == before {
            break;
        }
    }
    let mut words = HashSet::new();
    for item in items() {
        match item {
            Item::Macro { name, in_use, words: all, .. } => {
                words.extend(in_use.iter().map(String::as_str));
                if writers.contains(name.as_str()) {
                    words.extend(all.iter().map(String::as_str));
                }
            }
            Item::MacroDef { in_use, .. } => words.extend(in_use.iter().map(String::as_str)),
            _ => {}
        }
    }
    words
}

/// An item, by its module and its place in it.
pub(crate) type Place = (usize, usize);

/// The modules that a name is found through, each with the `cfg`s there of the import or the glob that goes on. Some may
/// be left out, and those without a `cfg` are.
type Through = Vec<(usize, Trail)>;

/// One thing that a name is: an item, or the import or glob that leads out of the crate to it.
#[derive(Clone, Debug)]
struct Way {
    place: Place,
    through: Through,
}

impl Way {
    fn modules(&self) -> Vec<usize> {
        self.through.iter().map(|(m, _)| *m).chain([self.place.0]).collect()
    }
}

/// The predicate of a step that stands for `cfg`s that a way lost: too many steps, or two ways to one module. A way with
/// it is one that has at least the `cfg`s it lists, and so no proof that another item is there in the same builds.
const LOST: &str = "?";

/// `through` with as many steps as are kept, and one that says if some were not.
fn capped(mut through: Through) -> Through {
    if through.len() > STEPS {
        through.truncate(STEPS - 1);
        through.push((0, vec![LOST.to_string()].into()));
    }
    through
}

/// More things than this that one name may be elsewhere are not kept apart: then it can't be seen what excludes what.
const MOST: usize = 32;

/// How many steps of a way are kept.
const STEPS: usize = 8;

/// What a name is.
#[derive(Clone, Debug, Default)]
struct Found {
    places: Vec<Way>,
    /// It may be something else too, that another crate's glob brings in.
    open: bool,
    /// It is, or is in some build, something that isn't in `places`: what an import that leads out of the crate names, or
    /// what a glob gives where a name that hides it has a `cfg` that is off.
    elsewhere: Vec<Way>,
    /// There are more of these than are kept.
    more: bool,
}

impl Found {
    fn add_elsewhere(&mut self, way: Way) {
        if self.elsewhere.len() < MOST { self.elsewhere.push(way) } else { self.more = true }
    }
}

/// `way`, found through `through` first.
fn after(through: &Through, way: &Way) -> Way {
    Way { place: way.place, through: capped(through.iter().chain(&way.through).cloned().collect()) }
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
        !this.places.is_empty() || this.open || !this.elsewhere.is_empty() || other.places.is_empty()
    }
}

/// The globs of a module.
#[derive(Default)]
struct Globs {
    /// The modules they name, each with the widest of their visibilities.
    targets: BTreeMap<usize, Vis>,
    /// What each module is found through, for those that are found in one way alone.
    through: HashMap<usize, Through>,
    /// Those of them with globs that this module can see through.
    deeper: Vec<(usize, Vis)>,
    /// When rustc defines what each module gives, by the globs that name it.
    order: HashMap<usize, Order>,
    /// More than one of them name the same module.
    again: bool,
    /// How many name no module of the crate, and how many of those aren't private.
    foreign: usize,
    foreign_shared: usize,
    /// The places of those.
    foreign_items: Vec<usize>,
}

/// What the globs of a module give for one name, as [`Names::given`] finds it.
#[derive(Default)]
struct Given {
    /// The items, each with the module that the glob it comes through names.
    places: Vec<(usize, Way)>,
    /// Where each item is in `places`.
    by_place: HashMap<Place, Vec<usize>>,
    /// The items that the modules have themselves, once for each glob that names the module, by the glob's place: the
    /// globs' order is the order that rustc defines them in.
    firsts: Vec<Rival>,
}

/// When rustc takes the names that a module's globs give: it resolves the imports in the order they are written, but one
/// whose path goes through another import waits until that is resolved. What a glob of modules alone gives is there in
/// the order of the globs, and what another gives is there some time after.
#[derive(Default)]
struct Order {
    /// The places of the globs of modules alone that name the module. The module's names are there from the first one that a
    /// build has: another that names it again changes nothing but who can use them.
    plain: Vec<usize>,
    /// The places of those that go through an import ([`Path::Late`]): the module's names are there after those of every plain
    /// glob, wherever it is written. Which of two such globs is first isn't known.
    late: Vec<usize>,
    /// Another glob names it, of which it isn't known when.
    others: bool,
}

/// What a glob's path goes through, which says when rustc has what it gives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    /// Modules alone.
    Plain,
    /// An import or another glob, in every build.
    Late,
    Unknown,
}

/// An item of a module that a glob names, and what every build that has it has.
struct Rival {
    target: usize,
    /// The place of a glob of the module that names `target`.
    at: usize,
    /// That glob goes through an import, so that it gives the item after every glob that doesn't.
    late: bool,
    /// The item is there only when a macro is expanded ([`Names::is_expanded`]): after what the other globs give, or before.
    expanded: bool,
    /// That glob gives it to other crates.
    public: bool,
    place: Place,
    cfgs: Vec<String>,
    /// Those are all of them: each build that has them has the item. Without that it is no proof against another.
    exact: bool,
}

impl Rival {
    /// Whether rustc has what this one's glob gives before what the glob of `other` does: false where that isn't known.
    fn before(&self, other: &Rival) -> bool {
        // The globs of one item give it in their order, whenever it is there.
        (!self.expanded || self.place == other.place) && !self.late && (other.late || self.at < other.at)
    }
}

/// What a proof of `cfg`s found, by the predicates it was asked of and those it was asked to find in them.
type Proofs = HashMap<(Vec<String>, Vec<String>), bool>;

/// What every build that has a name in a module has, as far as the ways it came by say.
type Cfgs = Rc<BTreeSet<String>>;

/// What a name's own module does to the globs' of the same name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hide {
    No,
    Yes,
    /// Only in the builds that have the name, and the way of the item may not say yet that none lacks it.
    Maybe,
}

/// The modules where a name may be hidden, which the `cfg`s of the whole way to where it is exported can prove.
type Maybe = Rc<BTreeSet<usize>>;

/// A step of [`Names::exports_with`].
enum Step<'n> {
    /// Other crates can name the module, in the builds that have these `cfg`s.
    Export(usize, Cfgs),
    /// What is `pub` in the module is wanted: by other crates, or by a glob of a module that is wanted.
    Want(usize),
    /// The module gives a name, `pub`, by a way with these `cfg`s, along which it may be hidden in these modules.
    Gives(usize, (&'n str, Space, Place), Cfgs, Maybe),
}

/// The steps to take: a module that is exported first, then what is given, then what is wanted. A name that reaches a
/// module that is exported is handed no further, so the sooner that is known the less is handed: modules that each
/// glob all the others (`pub mod`s) took a step for each name, module and glob, the cube of their number.
#[derive(Default)]
struct Todo<'n> {
    exports: Vec<Step<'n>>,
    gives: Vec<Step<'n>>,
    wants: Vec<Step<'n>>,
}

impl<'n> Todo<'n> {
    fn push(&mut self, step: Step<'n>) {
        match step {
            Step::Export(..) => self.exports.push(step),
            Step::Gives(..) => self.gives.push(step),
            Step::Want(_) => self.wants.push(step),
        }
    }
    fn pop(&mut self) -> Option<Step<'n>> {
        self.exports.pop().or_else(|| self.gives.pop()).or_else(|| self.wants.pop())
    }
}

impl<'n> Extend<Step<'n>> for Todo<'n> {
    fn extend<I: IntoIterator<Item = Step<'n>>>(&mut self, steps: I) {
        steps.into_iter().for_each(|step| self.push(step));
    }
}

/// What a module gives, by name, space and item: the `cfg`s of the way, and where it may be hidden along it.
type Gave<'n> = HashMap<(&'n str, Space, Place), (Cfgs, Maybe)>;

/// A name of a module.
type Name<'a> = (usize, &'a str, Space);

/// How long a chain of imports is followed: each takes some of the stack.
const LONGEST: usize = 64;

/// What a crate has to spend on proofs, and what each of its items adds to it: a pair of ways looked at costs one, and a
/// `cfg` that is tried costs one case of each of its names. When it is spent nothing is proven, so the work is bounded
/// by the crate's size, and what is not proven is reported.
const FUEL_BASE: usize = 1 << 16;
const FUEL_PER_ITEM: usize = 16;

/// What one build exports.
struct Here {
    /// What is exported although each item that may not be in it hides what it can, and exports nothing.
    surely: HashSet<Place>,
    /// What is exported where each of those exports what it can, and hides nothing.
    perhaps: HashSet<Place>,
    /// The items that it doesn't have.
    gone: HashSet<Place>,
}

/// Whether a predicate holds in a build, where that is known.
type Known<'k> = &'k dyn Fn(&str) -> Option<bool>;

pub(crate) struct Names<'c, 'a> {
    krate: &'c Crate<'a>,
    /// Whether a name under a `cfg` hides only in the builds that have it ([`Names::hides`]).
    by_cfg: bool,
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
    /// What a plain reading exports, where a name a module has hides what its globs give whatever its `cfg`: asked only of
    /// what `exported` has ([`Names::reach`]).
    plain: OnceCell<HashSet<Place>>,
    /// The items that aren't there in the build that this reads the names of, and those that may not be. Neither has any but in a
    /// reading for [`Names::reach_in`].
    gone: HashSet<Place>,
    unsure: HashSet<Place>,
    /// Whether those in `unsure` hide and give nothing, for what is surely exported; else they give and hide nothing.
    strict: bool,
    /// What the build here without `cfg(test)`, and the one with it, export ([`Names::reach_in`]).
    here: [OnceCell<Here>; 2],
    /// The words of the macros called in the place of items, in any module.
    macro_words: HashSet<&'a str>,
    /// What the proofs of `cfg`s found, by what they were asked ([`Names::never`], [`Names::beats`]).
    proofs: RefCell<Proofs>,
    /// The modules and items looked at, and the cases of `cfg`s tried, which the tests bound.
    work: Cell<usize>,
    /// What is left to spend on proofs ([`FUEL_BASE`]).
    fuel: Cell<usize>,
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
        Item::Impl { .. }
        | Item::Block { .. }
        | Item::Macro { .. }
        | Item::MacroDef { .. }
        | Item::Gated(_)
        | Item::Implements { .. }
        | Item::Unused(_) => None,
    }
}

/// Whether what is under all of `cfgs` is left out of the build that `known` is of, where that is known.
fn off(cfgs: &Trail, known: Known<'_>) -> Option<bool> {
    let mut all = cfgs.iter().map(|cfg| known(cfg));
    if all.clone().any(|holds| holds == Some(false)) { Some(true) } else { all.all(|holds| holds == Some(true)).then_some(false) }
}

/// The space of an item that isn't an import.
fn space_of(item: &Item) -> Space {
    if matches!(item, Item::Fn { .. } | Item::Value { .. }) { Space::Value } else { Space::Type }
}

/// The predicates of an item's own `#[cfg(..)]`s.
fn cfg_of(item: &Item) -> &Trail {
    const NONE: &Trail = &Trail::new();
    match item {
        Item::Mod(Mod { attrs, .. }) | Item::Trait { attrs, .. } | Item::Impl { attrs, .. } | Item::Block { attrs, .. } => &attrs.cfg,
        Item::Use(Use { cfg, .. }) | Item::Fn { cfg, .. } | Item::Type { cfg, .. } | Item::Value { cfg, .. } => cfg,
        // None has a name.
        Item::Macro { .. } | Item::MacroDef { .. } | Item::Gated(_) | Item::Implements { .. } | Item::Unused(_) => NONE,
    }
}

impl<'c, 'a> Names<'c, 'a> {
    pub(crate) fn new(krate: &'c Crate<'a>) -> Names<'c, 'a> {
        Names::reading(krate, true)
    }

    /// The names of `krate`. Without `by_cfg` a name that a module has hides what its globs give whatever its `cfg`, as it
    /// did on main: what the tests compare with.
    fn reading(krate: &'c Crate<'a>, by_cfg: bool) -> Names<'c, 'a> {
        Names::without(krate, by_cfg, HashSet::new(), HashSet::new(), false)
    }

    /// [`Names::reading`] of a build that lacks the items `gone`, and may lack those in `unsure`: with `strict` they hide and give
    /// nothing, else they give and hide nothing.
    fn without(krate: &'c Crate<'a>, by_cfg: bool, gone: HashSet<Place>, unsure: HashSet<Place>, strict: bool) -> Names<'c, 'a> {
        let mut names = Names {
            by_cfg,
            krate,
            index: Vec::new(),
            defined: HashMap::new(),
            globs: krate.modules.iter().map(|_| Globs::default()).collect(),
            imports: RefCell::default(),
            depth: Cell::new(0),
            given: RefCell::default(),
            exported: HashSet::new(),
            plain: OnceCell::new(),
            gone,
            unsure,
            strict,
            here: Default::default(),
            macro_words: macro_words(krate),
            proofs: RefCell::default(),
            work: Cell::new(0),
            fuel: Cell::new(FUEL_BASE + FUEL_PER_ITEM * krate.modules.iter().map(|m| m.items.len()).sum::<usize>()),
        };
        for (m, module) in krate.modules.iter().enumerate() {
            let mut index: HashMap<&'a str, Vec<usize>> = HashMap::new();
            for (i, item) in module.items.iter().enumerate() {
                if let Some((name, _)) = named(item).filter(|_| !names.gone.contains(&(m, i))) {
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

    /// Whether the item `i` of the module `m` gives its name to others, or, a glob, the names of its module.
    fn gives(&self, m: usize, i: usize) -> bool {
        let here = !self.gone.contains(&(m, i));
        here && (!self.strict || !self.unsure.contains(&(m, i)))
    }

    fn count(&self) {
        self.work.set(self.work.get() + 1);
    }

    /// `f`, given what is left to spend, which it takes from; its cost is work.
    fn spending<T>(&self, f: impl FnOnce(&Cell<usize>) -> T) -> T {
        let before = self.fuel.get();
        let out = f(&self.fuel);
        self.work.set(self.work.get() + before - self.fuel.get());
        out
    }

    /// Whether other crates can name the item `i` of the module `m`: yes unless it is proven hidden ([the rule](self)), for
    /// the lints that report what is exported and miss nothing.
    pub(crate) fn exported(&self, m: usize, i: usize) -> bool {
        self.exported.contains(&(m, i))
    }

    /// Whether other crates can name the item `i` of the module `m`, or whether it can't be told: a macro may write what
    /// exports it, or a name under a `cfg` hides it in some builds and the proof that it doesn't in those that have it
    /// failed. For the lints that report an item for being exported, or for not being, and report neither then.
    pub(crate) fn reach(&self, m: usize, i: usize) -> Reach {
        if self.exported.contains(&(m, i)) {
            let plain =
                self.plain.get_or_init(|| if self.by_cfg { Names::reading(self.krate, false).exported } else { self.exported.clone() });
            if plain.contains(&(m, i)) { Reach::Exported } else { Reach::Unknown }
        } else if self.macro_names(m, i) {
            Reach::Unknown
        } else {
            Reach::Private
        }
    }

    /// Whether [`Names::reach`] isn't [`Reach::Private`], without the plain reading that tells its other two answers apart: that one
    /// costs as much as all the names of the crate.
    fn may_be_exported(&self, m: usize, i: usize) -> bool {
        self.exported.contains(&(m, i)) || self.macro_names(m, i)
    }

    /// [`Names::reach`] in the build here with `cfg(test)`, or without, as `test` says, where `known` says which predicates hold: a name
    /// under a `cfg` that is off hides nothing, and one under a `cfg` that is on hides as any other. An item that this build
    /// lacks is [`Reach::Unknown`].
    pub(crate) fn reach_in(&self, m: usize, i: usize, test: bool, known: Known<'_>) -> Reach {
        let reach = self.reach(m, i);
        // Else a macro is what isn't known.
        if reach != Reach::Unknown || !self.exported.contains(&(m, i)) {
            return reach;
        }
        let here = self.here[usize::from(test)].get_or_init(|| self.in_build(known));
        if here.gone.contains(&(m, i)) || off(&self.krate.modules[m].attrs.cfg, known) == Some(true) {
            Reach::Unknown
        } else if here.surely.contains(&(m, i)) {
            Reach::Exported
        } else if here.perhaps.contains(&(m, i)) || self.macro_names(m, i) {
            Reach::Unknown
        } else {
            Reach::Private
        }
    }

    /// The modules whose `pub` names other crates may have: those that are exported, or may be, and what a `pub` glob of one of them is of.
    pub(crate) fn open_modules(&self) -> Vec<bool> {
        let mut open = vec![false; self.krate.modules.len()];
        let items = self.krate.modules.iter().enumerate().flat_map(|(m, module)| module.children.iter().map(move |(i, of)| (m, *i, of)));
        let mut todo: Vec<usize> = items.filter(|(m, i, _)| self.may_be_exported(*m, *i)).flat_map(|(.., of)| of).copied().collect();
        todo.extend((!open.is_empty()).then_some(0));
        while let Some(m) = todo.pop() {
            if !std::mem::replace(&mut open[m], true) {
                todo.extend(self.globs[m].targets.iter().filter(|(_, vis)| **vis == Vis::Public).map(|(target, _)| *target));
            }
        }
        open
    }

    /// The modules whose names the globs of `from`, some modules, may give, one through another too: `None` where one can't be told. What one
    /// of std's gives, or one of an enum's variants, is nothing of the crate's modules. `ends_in_std` says that a path which starts at std leads to nothing of the crate's.
    pub(crate) fn given_from(&self, from: &[usize], ends_in_std: bool) -> Option<BTreeSet<usize>> {
        let is_elsewhere = |m: usize, i: usize| {
            let Item::Use(u) = &self.krate.modules[m].items[i] else { return false };
            let is_an_enum = |(m, i): Place| matches!(&self.krate.modules[m].items[i], Item::Type { alias, .. } if alias.is_empty());
            (ends_in_std && is_std(&u.path)) || self.only(m, &u.path.names(), false, true).is_some_and(is_an_enum)
        };
        // One that names a module may name something else in another build, which `targets` lacks.
        let may_be_another = |m: usize, i: usize| {
            let Item::Use(u) = &self.krate.modules[m].items[i] else { return false };
            let is_a_glob = u.name.is_none() && self.gives(m, i) && !self.globs[m].foreign_items.contains(&i);
            is_a_glob && {
                let found = self.resolve(m, &u.path.names(), Space::Type, true);
                // Not in a build that lacks the glob itself.
                let is_there = |way: &Way| {
                    let (cfgs, _) = self.conditions(way);
                    let own = u.cfg.iter().chain(&self.krate.modules[m].attrs.cfg).cloned();
                    !self.never(&cfgs.into_iter().chain(own).collect::<Vec<String>>())
                };
                found.more || found.elsewhere.iter().any(is_there)
            }
        };
        let (mut given, mut todo, mut done) = (BTreeSet::new(), from.to_vec(), BTreeSet::new());
        while let Some(m) = todo.pop() {
            if !done.insert(m) {
                continue;
            }
            // A macro may write a glob.
            let has_a_macro = self.may_get_types(m);
            let is_told = || self.globs[m].foreign_items.iter().all(|&i| is_elsewhere(m, i));
            if has_a_macro || !is_told() || (0..self.krate.modules[m].items.len()).any(|i| may_be_another(m, i)) {
                return None;
            }
            given.extend(self.globs[m].targets.keys());
            todo.extend(self.globs[m].targets.keys());
        }
        Some(given)
    }

    /// What the build that `known` is of exports.
    fn in_build(&self, known: Known<'_>) -> Here {
        let (mut gone, mut unsure) = (HashSet::new(), HashSet::new());
        for (m, module) in self.krate.modules.iter().enumerate() {
            for (i, item) in module.items.iter().enumerate() {
                // The file of a `mod` may say that it is off too: `#![cfg(..)]`.
                let files: Vec<_> = self.children((m, i)).map(|child| off(&self.krate.modules[child].attrs.cfg, known)).collect();
                let by_file = !files.is_empty() && files.iter().all(|off| *off == Some(true));
                match off(cfg_of(item), known) {
                    Some(true) => _ = gone.insert((m, i)),
                    _ if by_file => _ = gone.insert((m, i)),
                    Some(false) if files.iter().all(|off| *off == Some(false)) => {}
                    _ => _ = unsure.insert((m, i)),
                }
            }
        }
        let surely = Names::without(self.krate, false, gone.clone(), unsure.clone(), true).exported;
        let perhaps =
            if unsure.is_empty() { surely.clone() } else { Names::without(self.krate, false, gone.clone(), unsure, false).exported };
        Here { surely, perhaps, gone }
    }

    /// Whether a macro called in the place of an item has the words of the item's name, or of a module around it: it may
    /// write the `pub use` that exports it, or a glob of the module.
    fn macro_names(&self, m: usize, i: usize) -> bool {
        if self.macro_words.is_empty() {
            return false;
        }
        let item = named(&self.krate.modules[m].items[i]).map(|(name, _)| name);
        let mut modules = std::iter::successors(Some(m), |&m| self.krate.modules[m].parent).map(|m| self.krate.modules[m].name);
        item.into_iter().chain(&mut modules).any(|name| self.macro_words.contains(name))
    }

    /// The least that `places`, the items a path names, is exported, as `reach` says of each: none of them being found is not
    /// telling.
    pub(crate) fn reach_of(places: &[Place], reach: impl Fn(usize, usize) -> Reach) -> Reach {
        let all: Vec<Reach> = places.iter().map(|&(m, i)| reach(m, i)).collect();
        if all.contains(&Reach::Exported) {
            Reach::Exported
        } else if all.is_empty() || all.contains(&Reach::Unknown) {
            Reach::Unknown
        } else {
            Reach::Private
        }
    }

    /// Find the modules that the globs name: in rounds, until one finds nothing new.
    fn find_globs(&mut self) {
        let mut globs: Vec<(usize, usize, &'a Use, bool, Path)> = Vec::new();
        for (m, module) in self.krate.modules.iter().enumerate() {
            for (i, item) in module.items.iter().enumerate() {
                if let Item::Use(u) = item
                    && u.name.is_none()
                    && self.gives(m, i)
                {
                    globs.push((m, i, u, false, self.path((m, i), &u.path.names())));
                    self.globs[m].foreign += 1;
                    self.globs[m].foreign_shared += usize::from(u.vis > Vis::Private);
                }
            }
        }
        // By module, the widest visibility of its globs.
        let mut widest: Vec<Option<Vis>> = vec![None; self.krate.modules.len()];
        for (m, _, u, ..) in &globs {
            widest[*m] = widest[*m].max(Some(u.vis));
        }
        loop {
            let mut more = false;
            self.imports.get_mut().clear();
            for (m, i, u, found, kind) in &mut globs {
                for (target, path) in self.modules_at(*m, &u.path.names()) {
                    let through = capped(self.step(*m, u.cfg.clone()).into_iter().chain(path).collect());
                    let globs = &mut self.globs[*m];
                    let order = globs.order.entry(target).or_default();
                    let known = match kind {
                        Path::Plain => Some(&mut order.plain),
                        Path::Late => Some(&mut order.late),
                        Path::Unknown => None,
                    };
                    // Each round finds it again.
                    match known {
                        Some(known) if !known.contains(i) => known.push(*i),
                        Some(_) => {}
                        None => order.others = true,
                    }
                    globs.again |= order.plain.len() + order.late.len() > 1;
                    if !*found {
                        *found = true;
                        globs.foreign -= 1;
                        globs.foreign_shared -= usize::from(u.vis > Vis::Private);
                    }
                    if globs.targets.contains_key(&target) {
                        // Found by one way that has no `cfg` it is there in every build; by two that differ, in the builds of one
                        // or of the other, which a way can't say.
                        if through.is_empty() {
                            globs.through.remove(&target);
                        } else if let Some(known) = globs.through.get(&target).filter(|known| **known != through) {
                            // What both have is what is known: not enough to say that the module is there, but enough to
                            // say what is there where it is.
                            let cfgs = |through: &Through| -> BTreeSet<String> {
                                through.iter().flat_map(|(_, cfg)| cfg.iter().filter(|c| *c != LOST).cloned()).collect()
                            };
                            let both: Vec<String> = cfgs(known).intersection(&cfgs(&through)).cloned().collect();
                            let lost = (*m, vec![LOST.to_string()].into());
                            let kept = (!both.is_empty()).then_some((*m, both.into()));
                            globs.through.insert(target, std::iter::once(lost).chain(kept).collect());
                        }
                    } else if !through.is_empty() {
                        globs.through.insert(target, through);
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
        for (m, i, ..) in globs.into_iter().filter(|(_, _, _, found, _)| !found) {
            self.globs[m].foreign_items.push(i);
        }
        self.imports.get_mut().clear();
    }

    /// What `path`, of the glob `i` in `m`, goes through on the way to its module.
    fn path(&self, (m, i): Place, path: &[&str]) -> Path {
        if self.krate.modules[m].block || self.krate.modules[m].items[i].is_late() {
            return Path::Unknown;
        }
        // In edition 2015 the path of a `use` starts at the root, with a `::` before it or none.
        let elsewhere = || {
            let is_global = path.first().is_some_and(|name| name.is_empty());
            if self.krate.edition_2015 { (0, usize::from(is_global)) } else { (m, 0) }
        };
        let (mut at, used) = self.start(m, path).unwrap_or_else(elsewhere);
        // Whether each name so far is one module's in every build: else another build may have a path of modules alone.
        let mut one = true;
        for name in &path[used..] {
            let items = self.index[at].get(name).map_or(&[][..], Vec::as_slice);
            let is = |of: fn(&Item) -> bool| items.iter().all(|&i| of(&self.krate.modules[at].items[i]));
            // A name that the module doesn't have is one of a glob's.
            if one && is(|item| matches!(item, Item::Use(_))) {
                // By the time that a macro has written `m` the import may be resolved, and then the glob waits for nothing.
                return if self.krate.modules[m].late.is_some() { Path::Unknown } else { Path::Late };
            }
            let modules = !items.is_empty() && is(|item| matches!(item, Item::Mod(_)));
            let next = items.first().filter(|_| modules).and_then(|i| self.krate.modules[at].children.get(i)?.first());
            let Some(&next) = next else { return Path::Unknown };
            one &= items.len() == 1 && self.krate.modules[at].children[&items[0]].len() == 1;
            at = next;
        }
        Path::Plain
    }

    /// Whether `place` may not be there yet when rustc first resolves the globs of `m`: a macro has to be expanded for the item, or for a
    /// module around it that isn't around `m` too.
    fn is_expanded(&self, (at, i): Place, m: usize) -> bool {
        let module = &self.krate.modules[at];
        module.items[i].is_late() || module.late.is_some_and(|late| !self.krate.holds(late, m))
    }

    /// A step of the way through the module `m`, unless it has no `cfg`.
    fn step(&self, m: usize, cfg: Trail) -> Option<(usize, Trail)> {
        (!cfg.is_empty() || !self.krate.modules[m].attrs.cfg.is_empty()).then_some((m, cfg))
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
        self.takers(m, name, space).next().is_some()
    }

    /// The items and imports of `m` itself that take `name`.
    fn takers(&self, m: usize, name: &str, space: Space) -> impl Iterator<Item = &'a Item> {
        // Each `_` is a name of its own.
        let called = if name.is_empty() { None } else { self.index[m].get(name) };
        called.into_iter().flatten().filter_map(move |&i| {
            self.count();
            let item = &self.krate.modules[m].items[i];
            let takes = match item {
                _ if !self.strict && self.unsure.contains(&(m, i)) => false,
                // It names itself only through what it is looking for, and that is no answer.
                Item::Use(_) if self.under_way(m, i) => false,
                Item::Use(u) => self.import(m, i, u).takes(space),
                item => space_of(item) == space,
            };
            takes.then_some(item)
        })
    }

    /// The predicate that `m` lacks every one of its own that takes `name`: none if no build that has `m` does. Where it
    /// does, its globs may give the name.
    fn lacks(&self, m: usize, name: &str, space: Space) -> Option<String> {
        self.lacking(m, name, space).filter(|(_, together)| *together != Some(false)).map(|(none, _)| none)
    }

    /// Whether the name that `m` has itself hides what its globs give, in every build that has `m`: [`Hide::Yes`], or no, as
    /// `m` has no such name, or [`Hide::Maybe`] where it is under a `cfg` and some build lacks it, and the globs give the
    /// name there. Past what is left to spend, as it is without looking at the `cfg`s: hidden.
    fn hide(&self, m: usize, name: &str, space: Space, way: &[String]) -> Hide {
        if !self.takes(m, name, space) {
            Hide::No
        } else if !self.by_cfg || self.hidden_by(m, name, space, way) {
            Hide::Yes
        } else {
            Hide::Maybe
        }
    }

    /// Whether the name that `m` has itself hides a name that comes to it by the `way`: in every build that has `m`, or in
    /// every build that has the item. The item isn't there in the builds that lack the name where the `cfg`s of the way and
    /// a lack of the name can't be on together.
    fn hidden_by(&self, m: usize, name: &str, space: Space, way: &[String]) -> bool {
        let Some((none, together)) = self.lacking(m, name, space) else { return true };
        if together != Some(true) {
            return true;
        }
        let own = self.krate.modules[m].attrs.cfg.iter().cloned();
        let cfgs: Vec<String> = way.iter().cloned().chain(own).chain([none]).collect();
        self.never(&cfgs)
    }

    /// The predicate that `m` lacks every one of its own that takes `name`, and whether a build has `m` and that: none if
    /// one of them has no `cfg`.
    fn lacking(&self, m: usize, name: &str, space: Space) -> Option<(String, Option<bool>)> {
        let mut cfgs = Vec::new();
        for item in self.takers(m, name, space) {
            match cfg_of(item) {
                cfg if cfg.is_empty() => return None,
                cfg => cfgs.push(format!("all({})", cfg.names().join(","))),
            }
        }
        let none = format!("not(any({}))", cfgs.join(","));
        let together = self.spending(|fuel| {
            cfg::together_within(
                self.krate.modules[m].attrs.cfg.iter().map(String::as_str).chain([none.as_str()]),
                &self.krate.may_be_set,
                fuel,
            )
        });
        Some((none, together))
    }

    /// The items called `name` in the module `m` that the module `from` can use, through imports and globs.
    fn lookup(&self, m: usize, name: &str, space: Space, from: usize) -> Found {
        let mut out = Found::default();
        let Some(defined) = self.defined.get(name) else { return out };
        // With each module, whether it is only looked at for a build that lacks the name that hides its own.
        let mut todo = vec![(m, self.krate.holds(m, from), false, Through::new())];
        // A module found again is looked at once more, as one that any build may have: `true` when that is done.
        let mut seen: HashMap<_, bool> = HashMap::new();
        while let Some((m, inside, behind, mut through)) = todo.pop() {
            if behind && out.more {
                continue;
            }
            match seen.entry((m, inside, behind)) {
                Entry::Occupied(mut any) => {
                    if any.insert(true) {
                        continue;
                    }
                    through = vec![(m, vec![LOST.to_string()].into())];
                }
                Entry::Vacant(new) => _ = new.insert(through.is_empty()),
            }
            self.count();
            let usable = |vis: Vis| inside || vis > Vis::Private;
            for &i in self.index[m].get(name).into_iter().flatten() {
                let item = &self.krate.modules[m].items[i];
                if !named(item).is_some_and(|(_, vis)| usable(vis)) || !self.gives(m, i) {
                    continue;
                }
                let this = || Way { place: (m, i), through: through.clone() };
                if self.under_way(m, i) {
                    // What an import is still looking for can't be what it finds, and rival to nothing.
                    continue;
                }
                if let Item::Use(u) = item {
                    let import = self.import(m, i, u);
                    let found = &import.found[space as usize];
                    let out_of_sight = import.found.iter().all(|f| f.places.is_empty());
                    if out_of_sight || (behind && found.open) {
                        out.add_elsewhere(this());
                    }
                    for way in &found.elsewhere {
                        out.add_elsewhere(after(&through, way));
                    }
                    out.more |= found.more;
                    out.open |= !behind && (found.open || out_of_sight);
                    for way in found.places.iter().map(|way| after(&through, way)) {
                        if behind { out.add_elsewhere(way) } else { out.places.push(way) }
                    }
                } else if space_of(item) == space {
                    if behind { out.add_elsewhere(this()) } else { out.places.push(this()) }
                }
            }
            let hidden = self.takes(m, name, space);
            if hidden {
                if out.more {
                    continue;
                }
                let Some(lacks) = self.lacks(m, name, space) else { continue };
                // Past what is left to spend a name that is hidden in some build hides what its globs give, as it does without
                // looking at the `cfg`s.
                if !self.spending(|fuel| cfg::spend(fuel, 1 + self.globs[m].deeper.len())) {
                    continue;
                }
                through.extend(self.step(m, vec![lacks].into()));
                through = capped(through);
            }
            let behind = behind || hidden;
            let globs = &self.globs[m];
            let foreign = if inside { globs.foreign } else { globs.foreign_shared } > 0;
            // Another crate's glob is likely to give a name that the module has itself only where it is missing.
            if behind && foreign {
                for &i in globs.foreign_items.iter().take(MOST) {
                    out.add_elsewhere(Way { place: (m, i), through: through.clone() });
                }
                out.more |= globs.foreign_items.is_empty() || globs.foreign_items.len() > MOST;
            }
            out.open |= !behind && foreign;
            let mut go = |target: usize, vis: Vis| {
                self.count();
                if usable(vis) {
                    let mut through = through.clone();
                    through.extend(globs.through.get(&target).into_iter().flatten().cloned());
                    todo.push((target, self.krate.holds(target, m), behind, capped(through)));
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

    /// What the globs of `m` give for `name`, when more than one glob may. Nothing when it takes more than what is left to
    /// spend to find out: no way to an item is then known, and none is a proof.
    fn given(&self, m: usize, name: &'a str, space: Space) -> Rc<Given> {
        if let Some(known) = self.given.borrow().get(&(m, name, space)) {
            return known.clone();
        }
        let defined = self.defined.get(name).map_or(&[][..], Vec::as_slice);
        let globs = &self.globs[m];
        // One module's name alone may still be given in no build that has it, where one glob is for others and one isn't.
        if (defined.len() < 2 || globs.targets.len() < 2) && !globs.again {
            return Rc::default();
        }
        let own = defined.iter().copied().filter(|d| globs.targets.contains_key(d));
        let from: BTreeSet<usize> = own.chain(globs.deeper.iter().map(|&(target, _)| target)).collect();
        let mut given = Given::default();
        for target in from {
            let before = self.work.get();
            // A private name in the module isn't one that its glob gives.
            let found = self.lookup(target, name, space, m);
            let order = &globs.order[&target];
            let globs_of: Vec<usize> = order.plain.iter().chain(&order.late).copied().collect();
            let alone = globs_of.first().filter(|_| globs_of.len() == 1 && !order.others);
            let each = if alone.is_some() { Vec::new() } else { self.each_way(m, target, &globs_of) };
            // What it took to look is spent too, and a look that takes more than is left isn't finished.
            if !self.spending(|fuel| cfg::spend(fuel, self.work.get() - before + 1)) {
                given = Given::default();
                break;
            }
            let through = globs.through.get(&target).cloned().unwrap_or_default();
            for own in &found.places {
                let way = after(&through, own);
                // An item that the module has itself is defined before the globs that name it, and in their order.
                if own.place.0 == target {
                    let mut rival = |at: usize, way: &Way| {
                        let (cfgs, exact) = self.conditions(way);
                        let public = matches!(&self.krate.modules[m].items[at], Item::Use(u) if u.vis == Vis::Public);
                        let late = order.late.contains(&at);
                        let expanded = self.is_expanded(way.place, m);
                        given.firsts.push(Rival {
                            target,
                            at,
                            late,
                            expanded,
                            public,
                            place: way.place,
                            cfgs: cfgs.into_iter().collect(),
                            exact,
                        });
                    };
                    if let Some(&at) = alone {
                        rival(at, &way);
                    }
                    for (at, through) in &each {
                        rival(*at, &after(through, own));
                    }
                }
                given.by_place.entry(way.place).or_default().push(given.places.len());
                given.places.push((target, way));
            }
        }
        given.firsts.sort_by_key(|rival| rival.at);
        let given = Rc::new(given);
        self.given.borrow_mut().insert((m, name, space), given.clone());
        given
    }

    /// What each of `at`, globs of `m`, finds the module `target` through: each has `cfg`s of its own, which [`Globs::through`] can't
    /// say for more than one.
    fn each_way(&self, m: usize, target: usize, at: &[usize]) -> Vec<(usize, Through)> {
        let mut out = Vec::new();
        for &i in at {
            let Item::Use(u) = &self.krate.modules[m].items[i] else { continue };
            for (_, path) in self.modules_at(m, &u.path.names()).into_iter().filter(|(at, _)| *at == target) {
                out.push((i, capped(self.step(m, u.cfg.clone()).into_iter().chain(path).collect())));
            }
        }
        out
    }

    /// Whether `place` is not what the globs of `m` give for `name`: in no build, or in each build that has it as the
    /// loser of a name that rustc calls ambiguous. Rustc refuses a use of such a name, and takes the binding that was
    /// there first for exported. Two items of the globs' own modules are in the order of the globs ([`Order`]), and after
    /// both is one of a glob that goes through an import; what is
    /// given through imports and more globs is there when rustc's order of resolution says, which isn't known, so
    /// neither loses to the other.
    fn contested(&self, m: usize, name: &'a str, space: Space, place: Place) -> bool {
        let given = self.given(m, name, space);
        let Some(ours) = given.by_place.get(&place) else { return false };
        ours.iter().all(|&i| {
            let (target, way) = &given.places[i];
            if !self.spending(|fuel| cfg::spend(fuel, 1)) {
                return false;
            }
            let (premise, _) = self.conditions(way);
            let premise: Vec<String> = premise.into_iter().collect();
            // Of a glob that isn't known to go through modules alone, or through an import, it isn't known when its items are there.
            let ordered = self.globs[m].order.get(target).filter(|order| !order.others);
            self.never(&premise) || (way.place.0 == *target && ordered.is_some_and(|order| self.loses(&given, order, *target, place)))
        })
    }

    /// Whether each build that has `place` through a `pub` glob of its module `target` has another module's item of the name
    /// from a glob before the first one that gives `place`. The globs of `target` are asked one by one: where one of them is on,
    /// what comes before it is the other module's, or `place` itself by an earlier glob, of which the same is asked. So each
    /// may lose to another module, or to several that are there in different builds.
    fn loses(&self, given: &Given, order: &Order, target: usize, place: Place) -> bool {
        let globs: BTreeSet<usize> = order.plain.iter().chain(&order.late).copied().collect();
        let mut ours: Vec<&Rival> = Vec::new();
        for at in globs {
            let known = ours.len();
            let from = given.firsts.partition_point(|one| one.at < at);
            let of_glob = given.firsts[from..].iter().take_while(|one| one.at == at);
            ours.extend(of_glob.filter(|one| one.target == target && one.place == place));
            if ours.len() == known {
                return false;
            }
        }
        ours.iter().filter(|shown| shown.public).all(|shown| {
            ours.iter().filter(|one| one.at == shown.at || !shown.before(one)).all(|one| {
                let premise: Vec<String> = one.cfgs.iter().chain(&shown.cfgs).cloned().collect::<BTreeSet<_>>().into_iter().collect();
                self.preceded(given, &premise, one)
            })
        })
    }

    /// Whether each build that has all of `premise` has the name of `one` from a glob that is known to be before that of `one`.
    fn preceded(&self, given: &Given, premise: &[String], one: &Rival) -> bool {
        // One module gives one thing in a build, so what else it gives is no rival of its own.
        let counts = |other: &&Rival| other.exact && (other.target != one.target || other.place == one.place);
        let mut before = Vec::new();
        for other in given.firsts.iter().filter(|other| other.before(one)).filter(counts) {
            if !self.spending(|fuel| cfg::spend(fuel, 1)) {
                return false;
            }
            if self.beats(premise, &other.cfgs) {
                return true;
            }
            before.push(format!("all({})", other.cfgs.join(",")));
        }
        match before.len() {
            // Nothing comes before it, which is no matter if no build has it and is one that `premise` is about.
            0 => self.never(premise),
            // The one was asked.
            1 => false,
            // None is there in all of the builds: they may be together.
            _ => self.beats(premise, &[format!("any({})", before.join(","))]),
        }
    }

    /// The predicates that every build that has `way` has, and whether those are all of them: the `cfg`s of the item,
    /// of the imports and globs it is found through, and of the modules.
    fn conditions(&self, way: &Way) -> (BTreeSet<String>, bool) {
        let (m, i) = way.place;
        let mut cfgs: BTreeSet<String> = cfg_of(&self.krate.modules[m].items[i]).iter().cloned().collect();
        cfgs.extend(way.through.iter().flat_map(|(_, cfg)| cfg.iter().cloned()));
        cfgs.extend(way.modules().into_iter().flat_map(|m| self.krate.modules[m].attrs.cfg.iter().cloned()));
        let exact = !cfgs.remove(LOST);
        (cfgs, exact)
    }

    /// Whether no build has all of `cfgs`: proven by their names, or by a predicate and its `not`, as far as there is
    /// anything left to spend.
    fn never(&self, cfgs: &[String]) -> bool {
        if cfgs.iter().any(|cfg| cfgs.contains(&format!("not({cfg})"))) {
            return true;
        }
        let key = (cfgs.to_vec(), Vec::new());
        if let Some(&known) = self.proofs.borrow().get(&key) {
            return known;
        }
        let never =
            self.spending(|fuel| cfg::together_within(cfgs.iter().map(String::as_str), &self.krate.may_be_set, fuel)) == Some(false);
        self.remember(key, never);
        never
    }

    /// Whether each build that has all of `premise` has all of `needs`.
    fn beats(&self, premise: &[String], needs: &[String]) -> bool {
        if needs.iter().all(|cfg| premise.contains(cfg)) {
            return true;
        }
        let key = (premise.to_vec(), needs.to_vec());
        if let Some(&known) = self.proofs.borrow().get(&key) {
            return known;
        }
        let (on, then): (Vec<&str>, Vec<&str>) = (premise.iter().map(String::as_str).collect(), needs.iter().map(String::as_str).collect());
        let beats = self.spending(|fuel| cfg::implies(&on, &then, &self.krate.may_be_set, fuel));
        self.remember(key, beats);
        beats
    }

    /// An answer is kept when there was enough to spend: with too little, `no` is only the want of proof.
    fn remember(&self, key: (Vec<String>, Vec<String>), answer: bool) {
        if answer || self.fuel.get() > 0 {
            self.proofs.borrow_mut().insert(key, answer);
        }
    }

    /// Whether the import `i` of the module `m` is being looked at, and has no answer yet.
    fn under_way(&self, m: usize, i: usize) -> bool {
        matches!(self.imports.borrow().get(&(m, i)), Some(None))
    }

    /// What `u`, the item `i` of the module `m`, brings in.
    fn import(&self, m: usize, i: usize, u: &'a Use) -> Rc<Import> {
        if let Some(known) = self.imports.borrow().get(&(m, i)) {
            return known.clone().unwrap_or_default();
        }
        if self.depth.get() > LONGEST {
            return Rc::default();
        }
        self.imports.borrow_mut().insert((m, i), None);
        self.depth.set(self.depth.get() + 1);
        let found = SPACES.map(|space| {
            let mut found = self.resolve(m, &u.path.names(), space, true);
            if u.vis == Vis::Public {
                // What isn't `pub` itself isn't exported, and still takes the name.
                let all = found.places.len();
                found
                    .places
                    .retain(|&Way { place: (m, i), .. }| named(&self.krate.modules[m].items[i]).is_some_and(|(_, vis)| vis == Vis::Public));
                found.open |= found.places.len() < all;
            }
            if let Some(step) = self.step(m, u.cfg.clone()) {
                for way in found.places.iter_mut().chain(&mut found.elsewhere) {
                    way.through.insert(0, step.clone());
                    way.through = capped(std::mem::take(&mut way.through));
                }
            }
            found
        });
        self.depth.set(self.depth.get() - 1);
        let import = Rc::new(Import { found });
        self.imports.borrow_mut().insert((m, i), Some(import.clone()));
        import
    }

    /// The modules `path`, a glob's in `m`, names, with what each is found through.
    fn modules_at<S: AsRef<str>>(&self, m: usize, path: &[S]) -> Vec<(usize, Through)> {
        match path {
            // `use crate::*`, `use super::*`: no item, so not one `resolve` finds.
            [.., last] if matches!(last.as_ref(), "crate" | "self" | "super") => {
                self.start(m, path).map(|(at, _)| (at, Through::new())).into_iter().collect()
            }
            _ => {
                let found = self.resolve(m, path, Space::Type, true);
                let through = |way: &Way| self.children(way.place).map(|at| (at, way.through.clone())).collect::<Vec<_>>();
                found.places.iter().flat_map(through).collect()
            }
        }
    }

    fn children(&self, (m, i): Place) -> impl Iterator<Item = usize> {
        self.krate.modules[m].children.get(&i).into_iter().flatten().copied()
    }

    /// Where a path that starts with `crate`, `self` or `super` goes on from, and how many names that took.
    fn start<S: AsRef<str>>(&self, m: usize, path: &[S]) -> Option<(usize, usize)> {
        let mut at = match path.first()?.as_ref() {
            "crate" => 0,
            "self" | "super" => self.module_of(m),
            _ => return None,
        };
        let mut used = usize::from(path[0].as_ref() != "super");
        while path.get(used).is_some_and(|s| s.as_ref() == "super") {
            at = self.module_of(self.krate.modules[at].parent?);
            used += 1;
        }
        Some((at, used))
    }

    /// The items `path` names from `m`; none for another crate's. `import` says it is a `use`'s.
    fn resolve<S: AsRef<str>>(&self, m: usize, path: &[S], space: Space, import: bool) -> Found {
        let space_at = |i: usize| if i + 1 == path.len() { space } else { Space::Type };
        let rooted = import && self.krate.edition_2015;
        let (mut found, mut next) = if let Some((at, used)) = self.start(m, path) {
            let Some(name) = path.get(used) else { return Found::default() };
            (self.lookup(at, name.as_ref(), space_at(used), m), used + 1)
        } else if rooted {
            let skip = usize::from(path.first().is_some_and(|first| first.as_ref().is_empty()));
            let Some(name) = path.get(skip) else { return Found::default() };
            (self.lookup(0, name.as_ref(), space_at(skip), m), skip + 1)
        } else {
            let Some(name) = path.first().map(AsRef::as_ref).filter(|n: &&str| !n.is_empty()) else { return Found::default() };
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
            if found.places.is_empty() {
                // None of the names that are left has anything to be in.
                found.open = false;
                break;
            }
            let mut inner = Found { elsewhere: found.elsewhere, more: found.more, ..Found::default() };
            for way in &found.places {
                for at in self.children(way.place) {
                    let Found { places, open, elsewhere, more } = self.lookup(at, path[next].as_ref(), space_at(next), m);
                    inner.places.extend(places.iter().map(|inner| after(&way.through, inner)));
                    inner.open |= open;
                    for other in &elsewhere {
                        inner.add_elsewhere(after(&way.through, other));
                    }
                    inner.more |= more;
                }
            }
            found = inner;
            next += 1;
        }
        found
    }

    /// The functions and values that `path` names from `m`, in the crate.
    pub(crate) fn values(&self, m: usize, path: &[String]) -> Vec<Place> {
        self.resolve(m, path, Space::Value, false).places.into_iter().map(|way| way.place).collect()
    }

    /// May `path`, whose last name is `Result`, name std's from `m`? What the crate has by it is to be aliases that end in a `Result`
    /// of another crate, which is taken for std's or an alias of it.
    pub(crate) fn may_be_a_result(&self, m: usize, path: &[String]) -> bool {
        let mut todo = vec![(m, path)];
        let mut done = HashSet::new();
        while let Some((m, path)) = todo.pop() {
            let places = self.resolve(m, path, Space::Type, false).places;
            if places.is_empty() && path.last().is_none_or(|name| name != "Result") {
                return false;
            }
            for Way { place, .. } in places {
                if !done.insert(place) {
                    continue;
                }
                match &self.krate.modules[place.0].items[place.1] {
                    Item::Type { alias, .. } if !alias.is_empty() => todo.push((place.0, alias)),
                    _ => return false,
                }
            }
        }
        true
    }

    /// Is the type `name` from `m` surely what the prelude has by it, in every build: gives no item, import, glob or macro there another? A glob
    /// of std's gives what the prelude has, if it gives one.
    pub(crate) fn leave_to_the_prelude(&self, m: usize, name: &str) -> bool {
        let found = self.resolve(m, &[name.to_string()], Space::Type, false);
        found.places.is_empty() && found.elsewhere.is_empty() && !found.more && self.given_from(&[m], true).is_some()
    }

    /// Is `path` from `m` one to types and traits of the crate, none of which has a lifetime among its parameters?
    pub(crate) fn lack_a_lifetime(&self, m: usize, path: &[String]) -> bool {
        let places = self.resolve(m, path, Space::Type, false).places;
        let lacks = |way: &Way| {
            !matches!(
                self.krate.modules[way.place.0].items[way.place.1],
                Item::Type { lifetimes: true, .. } | Item::Trait { lifetimes: true, .. }
            )
        };
        !places.is_empty() && places.iter().all(lacks)
    }

    /// The one item of the crate that `path` names from `m`, in the space of values or of types: none also when that
    /// can't be told, as a `cfg`, a name of another crate or a macro may give another. `import` says it is a `use`'s.
    pub(crate) fn only<S: AsRef<str>>(&self, m: usize, path: &[S], value: bool, import: bool) -> Option<Place> {
        let found = self.resolve(m, path, if value { Space::Value } else { Space::Type }, import);
        if found.more || !found.elsewhere.is_empty() {
            return None;
        }
        let places: BTreeSet<Place> = found.places.iter().map(|way| way.place).collect();
        if !places.is_empty() && self.may_be_written(m, path) {
            return None;
        }
        places.first().copied().filter(|_| places.len() == 1)
    }

    /// Is the `path` of a `use` in `m` seen to name a value of the crate, and no type and no module in any build?
    pub(crate) fn gives_no_type<S: AsRef<str>>(&self, m: usize, path: &[S]) -> bool {
        let found = self.resolve(m, path, Space::Type, true);
        let is_none = found.places.is_empty() && found.elsewhere.is_empty() && !found.open && !found.more;
        let Some((of, _)) = self.only(m, path, true, true).filter(|_| is_none) else { return false };
        // A macro beside it may write one, or in a module that a glob there leads to.
        let from = path.split_last().map_or(&[][..], |(_, from)| from);
        let mut modules = match self.start(m, from) {
            Some((at, used)) if used == from.len() => vec![at],
            _ => self.modules_at(m, from).into_iter().map(|(at, _)| at).collect(),
        };
        modules.push(of);
        self.given_from(&modules, true).is_some()
    }

    /// May a macro that the module `m` calls write a `use` or a type there?
    fn may_get_types(&self, m: usize) -> bool {
        self.krate.modules[m].items.iter().any(|item| matches!(item, Item::Macro { no_types: false, .. }))
    }

    /// Has the module `m` nothing by the name of the type or trait `name`, in any build, so that it is what each module has without an import?
    /// A glob of another crate's may give one, and a macro may write one, there or in a module that a glob leads to. Those are asked for
    /// apart: [`Names::lookup`] looks at no glob for a name that no module of the crate has.
    pub(crate) fn has_nothing_called(&self, m: usize, name: &String) -> bool {
        let found = self.resolve(m, std::slice::from_ref(name), Space::Type, false);
        found.places.is_empty() && found.elsewhere.is_empty() && !found.open && !found.more && self.given_from(&[m], false).is_some()
    }

    /// Does a `use` in `m` whose path starts as `start` says, `name` or `::name`, lead to the crate `name` if there is one? Nothing of this crate
    /// that it may find there is called so, but for what imports that crate. A glob that gives such a name too is an error to rustc.
    pub(crate) fn is_a_crate(&self, m: usize, start: &[String]) -> bool {
        let Some(name) = start.last() else { return false };
        let imports = |&(m, i): &Place, of: &str| {
            let Item::Use(u) = &self.krate.modules[m].items[i] else { return false };
            u.path.len() <= 2 && matches!(u.path.names().as_slice(), [one] | ["", one] if *one == of)
        };
        // `extern crate self as name;` is for every module.
        if self.index[0].get(name.as_str()).into_iter().flatten().any(|&i| imports(&(0, i), "self")) {
            return false;
        }
        let from = if self.krate.edition_2015 { 0 } else { m };
        let found = self.resolve(m, start, Space::Type, true);
        found.places.is_empty()
            && !found.more
            && found.elsewhere.iter().all(|way| imports(&way.place, name))
            && !self.may_be_written(from, std::slice::from_ref(name))
    }

    /// The one type of the crate that `path` names from `m` in the build that `known` is of, through type aliases: none also when that can't
    /// be told, as for [`Names::only`].
    pub(crate) fn only_type_in(&self, m: usize, path: &[String], known: Known<'_>) -> Option<Place> {
        let (mut m, mut path) = (m, path);
        let mut done = HashSet::new();
        loop {
            let found = self.resolve(m, path, Space::Type, false);
            let is_off = |way: &Way| self.is_off(way, known);
            if found.more || !found.elsewhere.iter().all(is_off) || self.may_be_written(m, path) {
                return None;
            }
            let places: BTreeSet<Place> = found.places.iter().filter(|way| !is_off(way)).map(|way| way.place).collect();
            let place = places.first().copied().filter(|_| places.len() == 1)?;
            match &self.krate.modules[place.0].items[place.1] {
                Item::Type { alias, .. } if !alias.is_empty() => {
                    if !done.insert(place) {
                        return None;
                    }
                    (m, path) = (place.0, alias);
                }
                _ => return Some(place),
            }
        }
    }

    /// May a macro of the module `m` write what `path` names there? That hides what a glob gives.
    fn may_be_written<S: AsRef<str>>(&self, m: usize, path: &[S]) -> bool {
        matches!(path, [name] if !self.index[m].contains_key(name.as_ref()))
            && self.krate.modules[m].items.iter().any(|item| matches!(item, Item::Macro { .. }))
    }

    /// The types and traits `path` names from `m`, through type aliases.
    pub(crate) fn types<S: AsRef<str>>(&self, m: usize, path: &[S]) -> Vec<Place> {
        self.types_in(m, path, None, &mut |_| ())
    }

    /// [`Names::types`], with `known` only those that the build that it is of may have. `elsewhere` is called with what else the names on
    /// the way are, or are in some build.
    fn types_in<S: AsRef<str>>(&self, m: usize, path: &[S], known: Option<Known<'_>>, elsewhere: &mut dyn FnMut(&Found)) -> Vec<Place> {
        let mut out = Vec::new();
        let mut todo: Vec<(usize, &[String])> = Vec::new();
        let mut done = HashSet::new();
        let mut found = self.resolve(m, path, Space::Type, false);
        loop {
            elsewhere(&found);
            for way in found.places {
                let place = way.place;
                if known.is_some_and(|known| self.is_off(&way, known)) || !done.insert(place) {
                    continue;
                }
                match &self.krate.modules[place.0].items[place.1] {
                    Item::Type { alias, .. } if !alias.is_empty() => todo.push((place.0, alias)),
                    _ => out.push(place),
                }
            }
            let Some((m, path)) = todo.pop() else { return out };
            found = self.resolve(m, path, Space::Type, false);
        }
    }

    /// Does the build that `known` is of surely lack what `way` finds, or a step of it?
    fn is_off(&self, way: &Way, known: Known<'_>) -> bool {
        let is_off = |cfgs: &Trail| cfgs.iter().any(|cfg| cfg != LOST && known(cfg) == Some(false));
        let (m, i) = way.place;
        is_off(cfg_of(&self.krate.modules[m].items[i]))
            || way.modules().into_iter().any(|m| is_off(&self.krate.modules[m].attrs.cfg))
            || way.through.iter().any(|(_, cfgs)| is_off(cfgs))
    }

    /// Whether other crates can name the type that `path` names from `m`, as `reach` says of each that it may be: [`Reach::Private`] only
    /// where each is, in every build, or with `known` in the one that it is of. In a build that lacks a name under a `cfg`, there or on
    /// the way, it may be what a glob gives. What another crate gives isn't asked for: no `impl` without a trait is of its types.
    pub(crate) fn reach_of_type(
        &self,
        m: usize,
        path: &[String],
        known: Option<Known<'_>>,
        reach: impl Fn(usize, usize) -> Reach,
    ) -> Reach {
        let mut another = false;
        let counts = |way: &Way| {
            let (m, i) = way.place;
            let item = &self.krate.modules[m].items[i];
            let is_private = || matches!(item, Item::Type { alias, .. } if alias.is_empty()) && reach(m, i) == Reach::Private;
            !matches!(item, Item::Use(_)) && !known.is_some_and(|known| self.is_off(way, known)) && !is_private()
        };
        let places = self.types_in(m, path, known, &mut |found| another |= found.more || found.elsewhere.iter().any(counts));
        let all: Vec<Reach> = places.iter().map(|&(m, i)| reach(m, i)).collect();
        match all.first() {
            Some(first) if !another && all.iter().all(|r| r == first) => *first,
            _ => Reach::Unknown,
        }
    }

    /// The items that other crates can name: `pub` ones in modules that they can name, and what those modules
    /// `pub use`.
    fn exports(&self) -> HashSet<Place> {
        // What every build that has a module exported has, as far as the ways to it say: first without any, then with
        // those that the first found, since a name that its module hides only where the module is exported can't be told
        // before that is known.
        let (_, first) = self.exports_with(None);
        self.exports_with(Some(&first)).0
    }

    /// What `pub` the module `m` has by its own items and imports, as a name that it gives, with the `cfg`s of the way.
    fn own_gives(&self, m: usize) -> Vec<((&'a str, Space, Place), Cfgs)> {
        let modules = &self.krate.modules;
        let mut out = Vec::new();
        // Most items of a module are under the same lists: one set is there for all of those, by where the lists are.
        let mut known: HashMap<Vec<usize>, Cfgs> = HashMap::new();
        for (i, item) in modules[m].items.iter().enumerate() {
            let Some((name, Vis::Public)) = named(item).filter(|_| self.gives(m, i)) else { continue };
            let mut here = |place: Place, through: &[(usize, Trail)]| -> Cfgs {
                let of_item = [cfg_of(&modules[place.0].items[place.1]), &modules[place.0].attrs.cfg, &modules[m].attrs.cfg, cfg_of(item)];
                let lists = || of_item.into_iter().chain(through.iter().map(|(_, cfg)| cfg)).filter(|cfg| !cfg.is_empty());
                let set = || Rc::new(lists().flatten().filter(|c| *c != LOST).cloned().collect());
                known.entry(lists().map(Trail::address).collect()).or_insert_with(set).clone()
            };
            if let Item::Use(u) = item {
                let import = self.import(m, i, u);
                for space in SPACES {
                    for way in &import.found[space as usize].places {
                        out.push(((name, space, way.place), here(way.place, &way.through)));
                    }
                }
            } else {
                out.push(((name, space_of(item), (m, i)), here((m, i), &[])));
            }
        }
        out
    }

    /// The items that other crates can name, and by module the `cfg`s that every build that has it exported has. With
    /// `known` those of a first run, a name that a module has itself hides what the globs of the module give in a build
    /// that it is exported in and lacks the name.
    fn exports_with(&self, known: Option<&[Cfgs]>) -> (HashSet<Place>, Vec<Cfgs>) {
        let modules = &self.krate.modules;
        // The way of a name that the glob of `m` gives from `from`, unless the name is hidden or contested there.
        let hand = |m: usize,
                    from: usize,
                    (name, space, place): (&'a str, Space, Place),
                    (cfgs, maybe): (&Cfgs, &Maybe)|
         -> Option<(Cfgs, Maybe)> {
            let through = self.globs[m].through.get(&from).into_iter().flatten();
            let mut next: BTreeSet<String> = (**cfgs).clone();
            next.extend(through.flat_map(|(_, cfg)| cfg.iter().filter(|c| *c != LOST).cloned()));
            let way: Vec<String> = next.iter().cloned().collect();
            let maybe = match self.hide(m, name, space, &way) {
                Hide::Yes => return None,
                Hide::No => maybe.clone(),
                Hide::Maybe => Rc::new(maybe.iter().copied().chain([m]).collect()),
            };
            (!self.contested(m, name, space, place)).then(|| (Rc::new(next), maybe))
        };
        let none: Cfgs = Rc::default();
        let (mut exported, mut wanted) = (vec![false; modules.len()], vec![false; modules.len()]);
        let mut exported_in = vec![none.clone(); modules.len()];
        // By module: the modules with a `pub` glob of it, and what it gives them.
        let mut globs_of = vec![Vec::new(); modules.len()];
        let mut gives: Vec<Gave<'_>> = vec![HashMap::new(); modules.len()];
        let mut out = HashSet::new();
        let mut todo = Todo::default();
        if !modules.is_empty() {
            todo.push(Step::Export(0, none.clone()));
        }
        while let Some(step) = todo.pop() {
            self.count();
            match step {
                Step::Export(m, cfgs) if !exported[m] => {
                    exported[m] = true;
                    exported_in[m] = cfgs;
                    todo.push(Step::Want(m));
                    todo.extend(std::mem::take(&mut gives[m]).into_iter().map(|(give, (cfgs, maybe))| Step::Gives(m, give, cfgs, maybe)));
                }
                Step::Export(m, cfgs) => {
                    // Another way to the module: what both have is what is known.
                    let both: BTreeSet<String> = exported_in[m].intersection(&cfgs).cloned().collect();
                    if both.len() < exported_in[m].len() {
                        exported_in[m] = Rc::new(both);
                    }
                }
                Step::Want(m) if !wanted[m] => {
                    wanted[m] = true;
                    for (&target, _) in self.globs[m].targets.iter().filter(|(_, vis)| **vis == Vis::Public) {
                        globs_of[target].push(m);
                        todo.push(Step::Want(target));
                        let known = gives[target].iter().filter_map(|(give, (cfgs, maybe))| {
                            let (cfgs, maybe) = hand(m, target, *give, (cfgs, maybe))?;
                            Some(Step::Gives(m, *give, cfgs, maybe))
                        });
                        todo.extend(known.collect::<Vec<_>>());
                    }
                    // Last, so first: what is exported already isn't handed from module to module.
                    let own = self.own_gives(m);
                    todo.extend(own.into_iter().map(|(give, cfgs)| Step::Gives(m, give, cfgs, Maybe::default())));
                }
                Step::Gives(m, give, cfgs, maybe) => {
                    let place = give.2;
                    if exported[m] {
                        // Now the `cfg`s of the whole way are known, and may show that a name hid it.
                        let whole = if exported_in[m].is_subset(&cfgs) {
                            cfgs
                        } else {
                            Rc::new(cfgs.iter().chain(exported_in[m].iter()).cloned().collect())
                        };
                        let hidden = known.is_some() && !maybe.is_empty() && {
                            let way: Vec<String> = whole.iter().cloned().collect();
                            maybe.iter().any(|&at| self.hidden_by(at, give.0, give.1, &way))
                        };
                        if !hidden {
                            out.insert(place);
                            todo.extend(self.children(place).map(|child| Step::Export(child, whole.clone())));
                        }
                        continue;
                    }
                    // Known by another way: what both ways have is what is known, and it is handed on again when it is less.
                    let (cfgs, maybe) = match gives[m].get(&give) {
                        None => (cfgs, maybe),
                        Some((old, was)) => {
                            let both: BTreeSet<String> = old.intersection(&cfgs).cloned().collect();
                            let any: BTreeSet<usize> = was.intersection(&maybe).copied().collect();
                            if both.len() == old.len() && any.len() == was.len() {
                                continue;
                            }
                            (Rc::new(both), Rc::new(any))
                        }
                    };
                    gives[m].insert(give, (cfgs.clone(), maybe.clone()));
                    // A module that has the name already by a way with no more `cfg`s, and no more modules where it may be
                    // hidden, would keep what it has: what is handed only adds to both.
                    let kept = |g: usize| {
                        !exported[g] && gives[g].get(&give).is_some_and(|(old, was)| old.is_subset(&cfgs) && was.is_subset(&maybe))
                    };
                    let handed = globs_of[m].iter().filter(|&&g| !kept(g)).filter_map(|&g| {
                        let (cfgs, maybe) = hand(g, m, give, (&cfgs, &maybe))?;
                        Some(Step::Gives(g, give, cfgs, maybe))
                    });
                    todo.extend(handed.collect::<Vec<_>>());
                }
                Step::Want(_) => {}
            }
        }
        (out, exported_in)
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
        let outlines = HashMap::from([(root.clone(), outline(text, 2024))]);
        let krate = Crate::walk(&root, &Attrs::default(), &outlines, &Memory::default(), &crate::krate::Cut::default());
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

    /// #42 (8): `pub mod`s that each glob every other one took work by the cube of their number, as each name was handed
    /// along each glob before the modules were known to be exported. Their globs are the square.
    #[test]
    fn modules_that_each_glob_every_other_take_work_by_their_globs() {
        let text = |n: usize| {
            let globs = |i: usize| (0..n).filter(|j| *j != i).map(|j| format!("pub use super::m{j}::*;")).collect::<String>();
            each(n, |i| format!("pub mod m{i} {{ pub unsafe fn f{i}() {{}} {} }}", globs(i)))
        };
        let (some, more) = (work(&text(40)), work(&text(160)));
        assert!(more <= some * 20, "{some} for 40, {more} for 160");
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

    /// Clippy 0.1.100 reports the one of the first glob when both are there, and the one that is there when only one is
    /// (2026-12-20).
    #[test]
    fn a_name_that_two_globs_give_is_the_first_s() {
        let two = |one: &str, other: &str| {
            let f = "pub unsafe fn f() {}";
            lines(&format!("{one} mod a {{ {f} }}\n{other} mod b {{ {f} }}\n{one} pub use a::*;\n{other} pub use b::*;\n"))
        };
        assert_eq!(two("", ""), [1]);
        let f = "pub unsafe fn f() {}";
        assert_eq!(lines(&format!("mod a {{ {f} }}\nmod b {{ {f} }}\npub use b::*;\npub use a::*;\n")), [2]);
        assert_eq!(two("#[cfg(unix)]", "#[cfg(windows)]"), [1, 2]);
        assert_eq!(two("#[cfg(feature = \"a\")]", "#[cfg(not(feature = \"a\"))]"), [1, 2]);
        // Not proven: each is the only one in some build.
        assert_eq!(two("#[cfg(unix)]", "#[cfg(feature = \"a\")]"), [1, 2]);
        let foreign = "unsafe extern \"C\" { #[cfg(ossl300)] pub fn f(); }";
        for other in [foreign, "#[cfg(ossl300)] pub fn f() {}", "#[cfg(ossl300)] pub static f: u8 = 0;"] {
            let on =
                format!("mod a {{ #[cfg(not(ossl300))] pub unsafe fn f() {{}} }}\nmod b {{ {other} }}\npub use a::*;\npub use b::*;\n");
            assert_eq!(lines(&on), [1], "{other}");
            // Two names of the build script aren't known to be on together.
            assert_eq!(lines(&on.replace("not(ossl300)", "ossl111")), [1], "{other}");
        }
        // One item by two ways is one, and so is a name in each space.
        assert_eq!(lines("mod a { pub unsafe fn f() {} }\nmod b { pub use super::a::f; }\npub use a::*;\npub use b::*;\n"), [1]);
        assert_eq!(lines("mod a { pub unsafe fn f() {} }\nmod b { pub struct f {} }\npub use a::*;\npub use b::*;\n"), [1]);
        // Another crate's is no proof of one.
        let foreign = |vis: &str| {
            lines(&format!("mod a {{ {vis} use dep::f; }}\nmod b {{ pub unsafe fn f() {{}} }}\npub use a::*;\npub use b::*;\n"))
        };
        // Not proven: it is another crate's, and its space isn't seen. Clippy has it ambiguous, for a name of `std`.
        assert_eq!(foreign("pub"), [2]);
        assert_eq!(foreign("pub(crate)"), [2]);
        // The first glob's name is the one that is exported, and a way past the globs counts too.
        assert_eq!(
            lines("mod a { pub unsafe fn f() {} pub unsafe fn g() {} }\nmod b { pub fn f() {} }\npub use a::*;\npub use b::*;\n"),
            [1, 1]
        );
        assert_eq!(lines("mod a { pub fn f() {} }\nmod b { pub unsafe fn f() {} }\npub use a::*;\npub use b::*;\n"), [0; 0]);
        assert_eq!(lines("pub mod a {\npub unsafe fn f() {} }\nmod b { pub fn f() {} }\npub use a::*;\npub use b::*;\n"), [2]);
    }

    /// Clippy 0.1.100 reports the function of `mod b` in none of them, where the other name is there, and in each where it
    /// is not (2026-12-20): it is in one of the builds, and these are findings too many, where rustc calls the name
    /// ambiguous. What is proven stays out ([`a_name_that_two_globs_give_is_neither_s_where_both_are_proven`]).
    #[test]
    fn a_name_that_another_glob_may_give_is_not_proven_to_be_neither_s() {
        let reported = |modules: &str| {
            let line = u32::try_from(modules.lines().take_while(|line| !line.contains("mod b")).count()).unwrap() + 1;
            for globs in ["pub use a::*;\npub use b::*;\n", "pub use b::*;\npub use a::*;\n"] {
                assert_eq!(lines(&format!("{modules}\n{globs}")), [line], "{modules}");
            }
        };
        // More names in the `cfg`s than are tried, on one item and on two.
        let any = |from: usize, to: usize| {
            let names: Vec<String> = (from..to).map(|i| format!("feature = \"{i}\"")).collect();
            format!("#[cfg(any({}))]", names.join(", "))
        };
        reported(&format!("mod a {{ {} pub fn f() {{}} }}\nmod b {{ pub unsafe fn f() {{}} }}", any(0, 13)));
        reported(&format!("{} mod a {{ pub fn f() {{}} }}\n{} mod b {{ pub unsafe fn f() {{}} }}", any(0, 7), any(6, 13)));
        // Something else than the item of its own that the module has in another build.
        let rival = "mod b { #[cfg(unix)] pub unsafe fn f() {} }";
        for a in [
            "mod a { #[cfg(unix)] pub use std::mem::swap as f; #[cfg(windows)] pub fn f() {} }",
            "mod c { pub fn f() {} }\nmod a { #[cfg(windows)] pub fn f() {} #[cfg(unix)] pub use super::c::*; }",
            "mod c { pub fn f() {} }\nmod a { #[cfg(windows)] fn f() {} pub use super::c::*; }",
            "mod a { #[cfg(windows)] pub fn f() {} #[cfg(unix)] pub use dep::*; }",
            // Through another glob, and through a module that is another crate's in one build.
            "mod a { mod c { pub use std::mem::swap as f; } pub use c::*; }",
            "mod c { #[cfg(unix)] pub use dep as d; #[cfg(windows)] pub mod d { pub fn f() {} } }\nmod a { pub use super::c::d::f; }",
        ] {
            reported(&format!("{a}\n{rival}"));
        }
    }

    /// Clippy 0.1.100 reports the function in each (2026-12-20): with a `cfg` that both can have, in a build that lacks one.
    #[test]
    fn a_name_for_another_platform_is_no_rival() {
        let f = "pub unsafe fn f() {}";
        let (unix, other) = ("#[cfg(unix)]", "#[cfg(not(unix))]");
        let (foreign, own) = ("pub use std::ptr::read as f;", "pub use super::c::f;");
        for rival in [foreign, own, "pub use super::c::*;"] {
            let c = "mod c { pub fn f() {} }";
            // Two files of one name, as in `sys`, and two names.
            assert_eq!(lines(&format!("{unix} mod sys {{ {f} }}\n{other} mod sys {{ {rival} }}\npub use sys::*;\n{c}\n")), [1], "{rival}");
            let two = format!("{unix} mod a {{ {f} }}\n{other} mod b {{ {rival} }}\n{unix} pub use a::*;\n{other} pub use b::*;\n{c}\n");
            assert_eq!(lines(&two), [1], "{rival}");
            // The `cfg`s on the names themselves. A name for tests is no rival of one that is there without them: clippy reports
            // it (its build without `cfg(test)`).
            let inside = format!("mod a {{ {unix} {f} }}\nmod b {{ {other} {rival} }}\npub use a::*;\npub use b::*;\n{c}\n");
            assert_eq!(lines(&inside), [1], "{rival}");
            assert_eq!(lines(&inside.replace(other, "#[cfg(test)]")), [1], "{rival}");
        }
        // allocator-api2's: the function is behind an import of its own.
        let (on, off) = ("#[cfg(feature = \"nightly\")]", "#[cfg(not(feature = \"nightly\"))]");
        let stable = format!("{off} mod stable {{ mod slice {{ {f} }} pub use self::slice::f; }}\n{on} mod nightly {{ {foreign} }}\n");
        assert_eq!(lines(&format!("{stable}{off} pub use self::stable::*;\n{on} pub use self::nightly::*;\n")), [1]);
        // More names than are tried: one `mod` of two, and a predicate and its `not`.
        let any: Vec<String> = (0..13).map(|i| format!("target_os = \"{i}\"")).collect();
        let (on, off) = (format!("#[cfg(any({}))]", any.join(", ")), format!("#[cfg(not(any({})))]", any.join(", ")));
        assert_eq!(lines(&format!("{on} mod sys {{ {f} }}\n{off} mod sys {{ {foreign} }}\npub use sys::*;\n")), [1]);
        assert_eq!(lines(&format!("mod a {{ {f} }}\nmod b {{ {foreign} }}\n{on} pub use a::*;\n{off} pub use b::*;\n")), [1]);
    }

    /// Clippy 0.1.100 reports each, but for the last three (2026-12-20).
    #[test]
    fn what_a_name_comes_through_decides_its_builds() {
        let (unix, windows) = ("#[cfg(unix)]", "#[cfg(windows)]");
        let f = "pub unsafe fn f() {}";
        let globs = "pub use a::*;\npub use b::*;\n";
        // A glob on the way, a module by another name, another crate's glob behind a name.
        assert_eq!(
            lines(&format!("mod b {{ {unix} {f} }}\nmod c {{ pub fn f() {{}} }}\nmod a {{ {windows} pub use super::c::*; }}\n{globs}")),
            [1]
        );
        assert_eq!(
            lines(&format!(
                "mod x {{ {f} }}\nmod y {{ pub fn f() {{}} }}\n{unix} use x as sys;\n{windows} use y as sys;\npub use sys::*;\n"
            )),
            [1]
        );
        assert_eq!(
            lines(&format!("mod b {{ {unix} {f} }}\nmod a {{ {windows} pub use dep::*; {windows} pub fn f() {{}} }}\n{globs}")),
            [1]
        );
        assert_eq!(lines(&format!("mod a {{ {unix} {f} pub use dep::*; }}\nmod b {{ pub use super::a::f; }}\n{globs}")), [1]);
        // One item, though a name hides it on one of the ways in some build.
        assert_eq!(
            lines(&format!("mod c {{ {f} }}\nmod a {{ {windows} fn f() {{}} pub use super::c::*; }}\npub use a::*;\npub use c::*;\n")),
            [1]
        );
        // A module found in two ways is there in the builds of both, which a way doesn't say: not proven.
        let two = format!(
            "mod b {{ {unix} {f} }}\nmod c {{ pub fn f() {{}} }}\nmod d {{ pub use super::c::*; }}\nmod a {{ {windows} pub use super::c::*; pub use super::d::*; }}\n{globs}"
        );
        assert_eq!(lines(&two), [1]);
        // Nor does any build have a glob for the one of a module for the other.
        let never = format!(
            "mod a {{ {unix} {f} }}\nmod b {{ pub fn g() {{}} }}\n{windows} pub use a::*;\npub use b::*;\nmod c {{ pub fn f() {{}} }}\n{windows} pub use c::*;\n"
        );
        assert_eq!(lines(&never), [0; 0]);
        // Two names of one module can be one name in two others. Clippy has the import's, where it is not the first glob's:
        // what rustc resolves first isn't known.
        assert_eq!(lines(&format!("mod a {{ {f} pub fn g() {{}} }}\nmod b {{ pub use super::a::g as f; }}\n{globs}")), [1]);
    }

    /// Clippy 0.1.100 reports each (2026-12-20).
    #[test]
    fn what_a_module_gives_in_another_build_is_no_rival_of_its_own() {
        let globs = "pub use a::*;\npub use b::*;\n";
        let own = "#[cfg(unix)] pub unsafe fn f() {}";
        assert_eq!(lines(&format!("mod a {{ #[cfg(windows)] pub use dep::f; {own} }}\nmod b {{ pub fn g() {{}} }}\n{globs}")), [1]);
        // Nor is what a name hides in every build that has the module.
        let a = "#[cfg(windows)] mod a { pub use super::c::*; #[cfg(windows)] pub fn f() {} }\n#[cfg(windows)] pub use a::*;";
        let text = format!("mod c {{ pub fn f() {{}} }}\n{a}\nmod b {{ {own} }}\npub use b::*;\n");
        assert_eq!(lines(&text), [4]);
        // Where it is not hidden in every build there is a finding that clippy lacks: its build has the other name from `c`.
        assert_eq!(lines(&text.replace("#[cfg(windows)] pub fn", "#[cfg(test)] pub fn").replace("#[cfg(windows)]", "")), [4]);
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

    /// Clippy 0.1.100 reports the function in each (2026-12-20): an import that leads back to the globs that bring it in
    /// has no answer, and is no rival of what they give. (asn1-rs, rustix.)
    #[test]
    fn an_import_that_leads_back_to_the_globs_that_bring_it_in_is_no_rival() {
        let ty =
            "mod types {\n pub use crate::Error;\n}\nmod error {\n pub enum Error { A }\n impl Error {\n pub unsafe fn f() {}\n }\n}\n";
        assert_eq!(lines(&format!("{ty}pub use types::*;\npub use error::*;\n")), [7]);
        assert_eq!(lines(&format!("{ty}pub use error::*;\npub use types::*;\n")), [7]);
        let function = "mod types { pub use crate::f; }\nmod functions {\npub unsafe fn f() {}\n}\n";
        assert_eq!(lines(&format!("{function}pub use types::*;\npub use functions::*;\n")), [3]);
        assert_eq!(lines(&format!("{function}pub use functions::*;\npub use types::*;\n")), [3]);
        let nested = "mod outer {\nmod types { pub use super::f; }\nmod functions {\npub unsafe fn f() {}\n}\n";
        assert_eq!(lines(&format!("{nested}pub use types::*;\npub use functions::*;\n}}\npub use outer::*;\n")), [4]);
        assert_eq!(lines(&format!("{nested}pub use functions::*;\npub use types::*;\n}}\npub use outer::*;\n")), [4]);
        let net = "pub mod net {\n pub mod socket {\n pub use crate::net::f;\n }\n mod imp {\n pub unsafe fn f() {}\n }\n";
        assert_eq!(lines(&format!("{net} pub use imp::*;\n pub use socket::*;\n}}\n")), [6]);
        assert_eq!(lines(&format!("{net} pub use socket::*;\n pub use imp::*;\n}}\n")), [6]);
        // Two items of the name stay two, of which the first glob's is exported.
        let two = "mod a {\npub unsafe fn f() {}\n}\nmod b {\npub unsafe fn f() {}\n}\nmod c { pub use crate::f; }\n";
        assert_eq!(lines(&format!("{two}pub use a::*;\npub use b::*;\n")), [2]);
    }

    /// Clippy reports the function when the build has one of two modules, and the `cfg`s name two things that nothing says
    /// are never in one build: each is the only one in some build, and is reported.
    #[test]
    fn cfgs_that_are_not_known_to_be_on_together_are_not_proven_to_hide_each_other() {
        let f = "pub unsafe fn f() {}";
        let pairs = [
            ("target_vendor = \"apple\"", "windows"),
            ("target_vendor = \"apple\"", "target_os = \"windows\""),
            ("target_vendor = \"apple\"", "target_env = \"msvc\""),
            ("target_vendor = \"apple\"", "target_os = \"linux\""),
            ("unix", "target_env = \"msvc\""),
            ("target_os = \"macos\"", "target_family = \"wasm\""),
            ("target_arch = \"x86_64\"", "target_feature = \"avx2\""),
            ("linux_kernel", "freebsdlike"),
            ("feature = \"a\"", "feature = \"b\""),
        ];
        for (one, other) in pairs {
            let text = |a: &str, b: &str| {
                format!(
                    "#[cfg({a})] mod one {{ {f} }}\n#[cfg({b})] mod two {{ {f} }}\n#[cfg({a})] pub use one::*;\n#[cfg({b})] pub use two::*;\n"
                )
            };
            assert_eq!(lines(&text(one, other)), [1, 2], "{one} {other}");
            assert_eq!(lines(&text(other, one)), [1, 2], "{other} {one}");
            // The same `cfg` on both, or one that the first has too, is a name that the first glob has: the second loses it.
            assert_eq!(lines(&text(one, one)), [1], "{one}");
            assert_eq!(lines(&text(&format!("any({one}, {other})"), one)), [1], "{one}");
            assert_eq!(lines(&text(one, &format!("any({one}, {other})"))), [1, 2], "{one}");
        }
    }

    /// Clippy 0.1.100 reports the function (2026-12-20): a module that an import names by another name, under a `cfg`
    /// (`lz4_flex`).
    #[test]
    fn a_glob_of_an_alias_under_a_cfg_gives_what_the_module_has() {
        let (imp, f) = ("mod imp {\npub unsafe fn run() {}\n}\n", "");
        let _ = f;
        for cfg in ["unix", "windows", "feature = \"a\"", "any(unix, windows)", "not(unix)"] {
            let text = format!("{imp}#[cfg({cfg})]\nuse imp as run;\n#[cfg({cfg})]\npub use run::*;\n");
            assert_eq!(lines(&text), [2], "{cfg}");
        }
        assert_eq!(lines(&format!("{imp}use imp as run;\npub use run::*;\n")), [2]);
        assert_eq!(lines(&format!("{imp}#[cfg(unix)]\nuse imp as run;\npub use run::*;\n")), [2]);
        // An alias of an alias.
        assert_eq!(lines(&format!("{imp}#[cfg(unix)]\nuse imp as one;\n#[cfg(unix)]\nuse one as run;\npub use run::*;\n")), [2]);
    }

    /// Clippy 0.1.100 reports the first of the two (2026-12-20), and has the other one hidden. A glob that goes through an
    /// import comes after all that don't (2026-12-31), and of two of those it isn't known which is first.
    #[test]
    fn the_item_of_the_second_glob_alone_is_hidden_and_only_when_the_order_is_known() {
        let (a, b) = ("mod a {\npub unsafe fn f() {}\n}\n", "mod b {\npub unsafe fn f() {}\n}\n");
        assert_eq!(lines(&format!("{a}{b}pub use a::*;\npub use b::*;\n")), [2]);
        assert_eq!(lines(&format!("{a}{b}pub use b::*;\npub use a::*;\n")), [5]);
        // A glob that goes through an import waits for it, whatever the order they are written in.
        assert_eq!(lines(&format!("{a}{b}use a as c;\npub use c::*;\npub use b::*;\n")), [5]);
        assert_eq!(lines(&format!("{a}{b}use a as c;\npub use c::*;\nuse b::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}mod s {{ pub(super) use super::a as c; }}\npub use s::c::*;\nuse b::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}mod s {{ pub(super) use super::a as c; }}\nuse s::*;\npub use c::*;\nuse b::*;\n")), [0; 0]);
        // Of two such globs neither is known to be first.
        assert_eq!(lines(&format!("{a}{b}use a as c;\nuse b as d;\npub use c::*;\npub use d::*;\n")), [2, 5]);
        // The alias is a module in another build, and there its glob is the first.
        assert_eq!(
            lines(&format!("{a}{b}#[cfg(unix)]\nuse a as c;\n#[cfg(not(unix))]\n#[path = \"c.rs\"]\nmod c;\npub use c::*;\nuse b::*;\n")),
            [2]
        );
        // In a build without the plain glob the other gives the name.
        assert_eq!(lines(&format!("{a}{b}use a as c;\npub use c::*;\n#[cfg(unix)]\nuse b::*;\n")), [2]);
        // Its own plain glob comes first, and the one through the import gives the name to others.
        assert_eq!(lines(&format!("{a}{b}use a as c;\npub use c::*;\nuse a::*;\nuse b::*;\n")), [2]);
        assert_eq!(lines(&format!("{a}{b}use a as c;\npub use c::*;\nuse b::*;\nuse a::*;\n")), [0; 0]);
        // What a macro has to be expanded for is there after what any glob gives before that, and may be the later one.
        let derived = "mod b {\n#[derive(Clone)]\npub struct S;\n}\n";
        let own = "mod a {\npub struct S;\nimpl S {\npub unsafe fn f() {}\n}\n}\n";
        for b in [derived, &derived.replace("derive(Clone)", "cfg_attr(unix, derive(Clone))"), &derived.replace("derive(Clone)", "dep::a")]
        {
            assert_eq!(lines(&format!("{own}{b}use a as c;\npub use c::*;\nuse b::*;\n")), [4], "{b}");
            assert_eq!(lines(&format!("{own}{b}use b::*;\npub use a::*;\n")), [4], "{b}");
        }
        for kept in ["repr(C)", "must_use", "doc = \"a\"", "cfg_attr(unix, allow(unused))"] {
            let b = derived.replace("derive(Clone)", kept);
            assert_eq!(lines(&format!("{own}{b}use a as c;\npub use c::*;\nuse b::*;\n")), [0; 0], "{kept}");
            assert_eq!(lines(&format!("{own}{b}use b::*;\npub use a::*;\n")), [0; 0], "{kept}");
        }
        // The same for all in a module that an attribute may rewrite, but not where both are in it.
        assert_eq!(lines(&format!("{a}#[dep::a]\n{b}use b::*;\npub use a::*;\n")), [2]);
        assert_eq!(lines(&format!("#[dep::a]\npub mod m {{\n{a}{b}use b::*;\npub use a::*;\n}}\n")), [0; 0]);
        // An import outside of it is resolved by then, and a glob through that is no later than another (rustc 1.100.1, 2026-12-31).
        let globs = "pub mod m {\npub use super::c::*;\nuse super::b::*;\n}\n";
        assert_eq!(lines(&format!("{a}{b}use a as c;\n{globs}")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}use a as c;\n#[dep::a]\n{globs}")), [2]);
        // A glob that names its module again says nothing of the order, in any build that has the first one.
        assert_eq!(lines(&format!("{a}{b}use b::*;\npub use a::*;\nuse b::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}use b::*;\npub use a::*;\npub use b::*;\n")), [5]);
        assert_eq!(lines(&format!("{a}{b}use b::*;\npub use a::*;\n#[cfg(unix)]\nuse b::*;\n")), [0; 0]);
        // A build that has the later one alone has the other module's name first.
        assert_eq!(lines(&format!("{a}{b}#[cfg(unix)]\nuse b::*;\npub use a::*;\nuse b::*;\n")), [2]);
        assert_eq!(lines(&format!("{a}{b}#[cfg(unix)]\npub use a::*;\npub use b::*;\npub use a::*;\n")), [2, 5]);
        assert_eq!(lines(&format!("{a}{b}#[cfg(unix)]\nuse b::*;\n#[cfg(unix)]\npub use a::*;\nuse b::*;\n")), [0; 0]);
    }

    /// #42: more globs may hide a name between them, each in builds of its own, and a module's own globs may each lose to another.
    #[test]
    fn globs_hide_a_name_between_them() {
        let (a, b) = ("mod a {\npub unsafe fn f() {}\n}\n", "mod b {\npub unsafe fn f() {}\n}\n");
        let c = "mod c {\npub unsafe fn f() {}\n}\n";
        let (on, off) = ("#[cfg(unix)]\n", "#[cfg(not(unix))]\n");
        assert_eq!(lines(&format!("{a}{b}{on}use b::*;\n{off}use b::*;\npub use a::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}{c}{on}use b::*;\n{off}use c::*;\npub use a::*;\n")), [0; 0]);
        // Nothing is before it in a build that has neither.
        assert_eq!(lines(&format!("{a}{b}{c}{on}use b::*;\n#[cfg(windows)]\nuse c::*;\npub use a::*;\n")), [2]);
        // Its own globs are in different builds, and each comes after the other module's there.
        assert_eq!(lines(&format!("{a}{b}{on}use b::*;\n{on}pub use a::*;\n{off}use b::*;\n{off}pub use a::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}{on}use b::*;\n{on}pub use a::*;\n{off}pub use a::*;\n{off}use b::*;\n")), [2]);
        // No other module has the name, and the glob for others is in none of the builds that have it.
        let some = "mod a {\n#[cfg(unix)]\npub unsafe fn f() {}\n}\n";
        assert_eq!(lines(&format!("{some}{off}pub use a::*;\nuse a::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{some}{on}pub use a::*;\nuse a::*;\n")), [3]);
        // Its own first glob, for the crate alone, is in the builds that don't have the one for others.
        assert_eq!(lines(&format!("{a}{b}{on}use a::*;\nuse b::*;\n{off}pub use a::*;\n")), [0; 0]);
        // In a build that has both it is there first, and the later one gives it to others.
        assert_eq!(lines(&format!("{a}{b}{on}use a::*;\nuse b::*;\npub use a::*;\n")), [2]);
        // A `cfg` that isn't known is one that a build has or lacks.
        assert_eq!(lines(&format!("{a}{b}#[cfg(x)]\nuse b::*;\n#[cfg(not(x))]\nuse b::*;\npub use a::*;\n")), [0; 0]);
        assert_eq!(lines(&format!("{a}{b}#[cfg(x)]\nuse b::*;\n#[cfg(not(y))]\nuse b::*;\npub use a::*;\n")), [2]);
    }

    /// The cases of `cfg`s tried and the modules looked at, for the crate that has a glob of a module under each of 64
    /// combinations of the same 12 features, and for one with a chain of globs under 8 names: bound by what the crate has, and
    /// not by what it can be asked.
    #[test]
    fn what_a_crate_of_many_cfgs_asks_is_bound_by_its_size() {
        let features = |i: usize| {
            let on = (0..12).map(|b| {
                let n = format!("feature = \"f{b}\"");
                if (i.wrapping_mul(2_654_435_761) >> (b + 3)) & 1 == 1 { n } else { format!("not({n})") }
            });
            format!("#[cfg(all({}))]", on.collect::<Vec<_>>().join(", "))
        };
        let combos = |n: usize| each(n, |i| format!("{0} mod m{i} {{ pub unsafe fn f() {{}} }}\n{0} pub use m{i}::*;", features(i)));
        let chain = |n: usize| {
            let modules = each(n, |i| {
                format!(
                    "#[cfg(feature = \"n{}\")] mod m{i} {{ #[cfg(feature = \"n{}\")] pub use super::m{}::*; pub unsafe fn f() {{}} }}",
                    i % 8,
                    (i + 1) % 8,
                    i + 1
                )
            });
            format!(
                "{modules}mod m{n} {{ pub unsafe fn f() {{}} }}\n{}",
                each(n, |i| format!("#[cfg(feature = \"n{}\")] pub use m{i}::*;", i % 8))
            )
        };
        // Steps are counted, not seconds: a crate has this to spend on proofs and no more, whatever its size.
        let bound = |items: usize| 4 * (FUEL_BASE + FUEL_PER_ITEM * items) + 400 * items;
        let (small, large) = ((64, work(&combos(64))), (128, work(&combos(128))));
        assert!(small.1 <= bound(4 * small.0), "{small:?}");
        assert!(large.1 <= bound(4 * large.0), "{large:?}");
        assert!(large.1 <= small.1 * 3, "{small:?} then {large:?}");
        let (some, more) = ((500, work(&chain(500))), (1000, work(&chain(1000))));
        assert!(some.1 <= bound(6 * some.0) && more.1 <= bound(6 * more.0), "{some:?} then {more:?}");
        assert!(more.1 <= some.1 * 3, "{some:?} then {more:?}");
    }

    /// Clippy 0.1.100 and main report none of them (2026-12-20): the name that the module has itself is under the `cfg` that
    /// the glob's item is under, so that no build that lacks the one has the other.
    #[test]
    fn a_name_under_the_cfg_of_the_item_it_hides_hides_it() {
        let unix = "#[cfg(unix)]";
        let feature = "#[cfg(feature = \"a\")]";
        for on in [unix, feature, "#[cfg(not(feature = \"a\"))]", "#[cfg(target_os = \"macos\")]"] {
            let own = if on.contains("macos") { unix } else { on };
            let text = format!("{on} mod sys {{ pub unsafe fn f() {{}} }}\n{on} pub use sys::*;\n{own} pub fn f() {{}}\n");
            assert_eq!(lines(&text), [0; 0], "{text}");
        }
        let hidden = [
            format!("mod sys {{ {unix} pub unsafe fn f() {{}} }}\npub use sys::*;\n{unix} pub fn f() {{}}\n"),
            format!(
                "{unix} mod sys {{ pub struct S; impl S {{ pub unsafe fn m() {{}} }} }}\n{unix} pub use sys::*;\n{unix} pub struct S;\n"
            ),
            format!(
                "{unix} mod sys {{ pub unsafe fn f() {{}} }}\n{unix} mod safe {{ pub fn f() {{}} }}\n{unix} pub use sys::*;\n{unix} pub use safe::f;\n"
            ),
            format!("pub mod p {{\n{unix} mod sys {{ pub unsafe fn f() {{}} }}\n{unix} pub use sys::*;\n{unix} pub fn f() {{}}\n}}\n"),
            format!(
                "{unix} mod sys {{ pub unsafe fn f() {{}} }}\nmod mid {{ {unix} pub use super::sys::*; }}\n{unix} pub use mid::*;\n{unix} pub fn f() {{}}\n"
            ),
        ];
        for text in hidden {
            assert_eq!(lines(&text), [0; 0], "{text}");
        }
        // A build that lacks the name and has the item is one where it is exported.
        let sys = format!("{unix} mod sys {{\npub unsafe fn f() {{}}\n}}\n{unix} pub use sys::*;\n");
        assert_eq!(lines(&format!("{sys}#[cfg(windows)] pub fn f() {{}}\n")), [2]);
        assert_eq!(lines(&format!("mod sys {{\npub unsafe fn f() {{}}\n}}\npub use sys::*;\n{unix} pub fn f() {{}}\n")), [2]);
    }
}
