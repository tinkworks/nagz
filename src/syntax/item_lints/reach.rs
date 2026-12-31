//! Whether an item is reachable from outside of its crate, as far as its file says: `pub` in modules that are `pub`, or named by a `pub use` of the file
//! whose own name is reachable. Whether the file is, is for the crate to say, and so is what a `pub use` of another file names.

use crate::Config;
use crate::outline::segments;
use crate::source::{keeps, own_attrs};
use crate::syntax::bare;
use crate::syntax::walk::nodes;
use crate::work::counted;
use ra_ap_syntax::ast::{self, HasName, HasVisibility};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// How many names are followed from one item, each once. Past them it isn't taken to be reachable: the work has a bound where modules have globs of each other.
const MOST: usize = 64;

/// Is `item`, a struct, reachable?
pub(super) fn is_open(item: &SyntaxNode, config: &Config) -> bool {
    if !is_pub(item) {
        return false;
    }
    let (Some(around), Some(name)) = (module_of(item), name_of(item)) else { return false };
    if is_plainly_open(&around) {
        return true;
    }
    // The names that lead to it, each with the module that has it.
    let uses = uses_of(item, config.edition);
    let mut todo = vec![(name, around)];
    let mut asked: HashSet<(String, SyntaxNode)> = todo.iter().cloned().collect();
    while let Some((name, around)) = todo.pop() {
        crate::work::step(1);
        if is_plainly_open(&around) {
            return true;
        }
        // A `pub` module that something names gives all that is `pub` in it.
        let module = module_of(&around).filter(|_| is_pub(&around)).and_then(|of| Some((name_of(&around)?, of)));
        let named = counted(uses.of.get(&around).into_iter().flatten()).filter_map(|given| {
            let to = match &given.names {
                None => Some(&name).filter(|name| !uses.hides(name, &given.by, &around))?,
                Some((of, to)) if *of == name => to,
                Some(_) => return None,
            };
            is_built(&given.cfgs, config).then(|| (to.clone(), given.by.clone()))
        });
        for next in module.into_iter().chain(named) {
            if next.0 == "_" {
                // Nothing else can say this name.
                if is_plainly_open(&next.1) {
                    return true;
                }
            } else if asked.len() < MOST && asked.insert(next.clone()) {
                todo.push(next);
            }
        }
    }
    false
}

/// Is the module `at` the file, or `pub` in modules that all are?
fn is_plainly_open(at: &SyntaxNode) -> bool {
    std::iter::successors(Some(at.clone()), module_of).all(|n| n.kind() == SyntaxKind::SOURCE_FILE || is_pub(&n) && module_of(&n).is_some())
}

/// A name, or all of them, that a `pub use` gives.
struct Given {
    /// The module that has the `use`.
    by: SyntaxNode,
    /// The `cfg`s that it is under in the file.
    cfgs: Rc<Vec<String>>,
    /// The name that is taken and the one it gets, or none for a glob.
    names: Option<(String, String)>,
}

/// What the `use`s of a file say of its own modules.
#[derive(Default)]
struct Uses {
    /// By the module that a `pub use` takes a name from.
    of: HashMap<SyntaxNode, Vec<Given>>,
    /// The names of types and modules that each module has by itself, those of its items first and then those of its `use`s.
    names: HashMap<SyntaxNode, [HashSet<String>; 2]>,
    /// The modules that each has a glob of.
    globs: HashMap<SyntaxNode, HashSet<SyntaxNode>>,
    /// The modules with a call that may write an item, and what the macros of the file and their calls say.
    calls: HashSet<SyntaxNode>,
    macros: String,
}

/// The modules in each module of a file, by name: none where there are two.
type Modules = HashMap<SyntaxNode, HashMap<String, Option<SyntaxNode>>>;

impl Uses {
    fn new(file: &SyntaxNode, edition: u16) -> Uses {
        let mut all = Uses::default();
        let mut modules = Modules::new();
        let mut uses = Vec::new();
        for at in std::iter::once(file.clone()).chain(nodes(file, |kind| kind == SyntaxKind::MODULE)) {
            for item in items(&at) {
                match item.kind() {
                    SyntaxKind::USE => uses.push((at.clone(), item)),
                    SyntaxKind::MACRO_CALL => _ = all.calls.insert(at.clone()),
                    SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC | SyntaxKind::MACRO_RULES => {}
                    kind => {
                        let Some(name) = name_of(&item) else { continue };
                        all.names.entry(at.clone()).or_default()[0].insert(name.clone());
                        if kind == SyntaxKind::MODULE {
                            let there = modules.entry(at.clone()).or_default();
                            there.entry(name).and_modify(|one| *one = None).or_insert(Some(item));
                        }
                    }
                }
            }
        }
        if !all.calls.is_empty() {
            for node in nodes(file, |kind| matches!(kind, SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_RULES)) {
                all.macros.push_str(&node.text().to_string());
            }
        }
        for (by, node) in uses {
            let Some(tree) = ast::Use::cast(node.clone()).and_then(|u| u.use_tree()) else { continue };
            let cfgs = Rc::new(node.ancestors().flat_map(|n| own_attrs(&n)).filter(|a| a.starts_with("cfg")).collect::<Vec<_>>());
            leaves(&tree, &mut Vec::new(), &mut |path, to| {
                let (from, names) = match (to, path.split_last()) {
                    (None, _) => (path, None),
                    (Some(to), Some((last, from))) => {
                        all.names.entry(by.clone()).or_default()[1].insert(to.clone());
                        (from, Some((last.clone(), to)))
                    }
                    (Some(_), None) => return,
                };
                let Some(from) = named(&modules, from, &by, edition) else { return };
                if names.is_none() {
                    all.globs.entry(by.clone()).or_default().insert(from.clone());
                }
                if is_pub(&node) {
                    all.of.entry(from).or_default().push(Given { by: by.clone(), cfgs: Rc::clone(&cfgs), names });
                }
            });
        }
        all
    }

    /// May the module `by` have something else by the `name` that its glob of the module `of` would give it? Of two globs that give the name the first counts,
    /// which isn't worked out.
    fn hides(&self, name: &str, by: &SyntaxNode, of: &SyntaxNode) -> bool {
        let has = |at: &SyntaxNode, which: usize| self.names.get(at).is_some_and(|names| names[which].contains(name));
        let mut others = counted(self.globs.get(by).into_iter().flatten()).filter(|other| *other != of);
        has(by, 0) || has(by, 1) || self.calls.contains(by) && self.macros.contains(name) || others.any(|other| has(other, 0))
    }
}

thread_local! {
    /// Those of the last file asked about, by its edition: its structs don't each read all of it.
    static USES: RefCell<Option<(SyntaxNode, u16, Rc<Uses>)>> = const { RefCell::new(None) };
}

fn uses_of(node: &SyntaxNode, edition: u16) -> Rc<Uses> {
    let file = node.ancestors().last().unwrap_or_else(|| node.clone());
    USES.with_borrow_mut(|cache| match cache {
        Some((of, year, uses)) if *of == file && *year == edition => Rc::clone(uses),
        _ => {
            let uses = Rc::new(Uses::new(&file, edition));
            *cache = Some((file, edition, Rc::clone(&uses)));
            uses
        }
    })
}

/// The paths that `tree` names after `path`, and the name that each gets there: none for a glob.
fn leaves(tree: &ast::UseTree, path: &mut Vec<String>, found: &mut dyn FnMut(&[String], Option<String>)) {
    let from = path.len();
    if let Some(of) = tree.path() {
        let Some(names) = segments(&of) else { return };
        path.extend(names);
    }
    if let Some(list) = tree.use_tree_list() {
        counted(list.use_trees()).for_each(|inner| leaves(&inner, path, found));
    } else if tree.star_token().is_some() {
        found(path, None);
    } else {
        // `a::{self}` is `a`.
        if path.len() > 1 && path.last().is_some_and(|last| last == "self") {
            path.pop();
        }
        let to = match tree.rename() {
            Some(rename) => Some(rename.name().map_or_else(|| "_".to_string(), |n| bare(n.text()).to_string())),
            None => path.last().cloned(),
        };
        if to.is_some() {
            found(path, to);
        }
    }
    path.truncate(from);
}

/// The module in the file that `path` is of in the module `by`. `None` for one that this can't tell of: from `crate`, or of another crate.
fn named(modules: &Modules, path: &[String], by: &SyntaxNode, edition: u16) -> Option<SyntaxNode> {
    let mut at = by.clone();
    let mut is_first = true;
    for (i, name) in path.iter().enumerate() {
        at = match name.as_str() {
            "self" if i == 0 => at,
            "super" if is_first => module_of(&at)?,
            // A path without `self` is from the root of the crate in edition 2015.
            _ if i == 0 && edition < 2018 => return None,
            _ => {
                is_first = false;
                modules.get(&at)?.get(name)?.clone()?
            }
        };
    }
    Some(at)
}

/// The module that `node` is in, or the file. `None` in a body, and at the top.
fn module_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    let around = node.parent()?;
    match around.kind() {
        SyntaxKind::SOURCE_FILE => Some(around),
        SyntaxKind::ITEM_LIST => around.parent().filter(|module| module.kind() == SyntaxKind::MODULE),
        _ => None,
    }
}

/// What is right in the module `at`, or in the file.
fn items(at: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    let is_file = at.kind() == SyntaxKind::SOURCE_FILE;
    let list = if is_file { Some(at.clone()) } else { at.children().find(|n| n.kind() == SyntaxKind::ITEM_LIST) };
    list.into_iter().flat_map(|list| counted(list.children()))
}

fn name_of(item: &SyntaxNode) -> Option<String> {
    ast::AnyHasName::cast(item.clone())?.name().map(|n| bare(n.text()).to_string())
}

fn is_pub(node: &SyntaxNode) -> bool {
    ast::AnyHasVisibility::cast(node.clone()).and_then(|n| n.visibility()).is_some_and(|v| v.visibility_inner().is_none())
}

/// Does each build here have what is under `cfgs`?
fn is_built(cfgs: &[String], config: &Config) -> bool {
    [false, true].iter().all(|&test| cfgs.iter().all(|a| keeps(a, &|when| config.surely_here(when, test)) == Some(true)))
}
