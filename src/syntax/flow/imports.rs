//! What a name means in a file, for the few names that clippy resolves and that the lints here take from std's
//! prelude or its modules: `Vec`, `Some`, `Wake`. A name that its module gives to something else is not std's. What
//! other files give by a glob, or a macro writes, isn't known.

use crate::syntax::walk::nodes;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The names one module gives, each with the full paths of what it brings in (an item of its own is `""`).
#[derive(Default)]
struct Module {
    name: String,
    parent: Option<usize>,
    bound: HashMap<String, Vec<String>>,
    /// The paths of the modules it takes everything from.
    globs: HashSet<String>,
    /// The modules around it that are among those, each once, in the order of its globs.
    supers: Vec<usize>,
    /// One of them is no module around it.
    others: bool,
    /// The names that it gives to a struct, and how many things it gives each.
    structs: HashMap<String, usize>,
}

#[derive(Default)]
pub(super) struct Imports {
    /// The file's modules; the first is the file itself.
    modules: Vec<Module>,
    /// The inline `mod`s, by where they are.
    ids: HashMap<SyntaxNode, usize>,
}

/// What the file gives, read when the first name needs it.
pub(super) struct Lazy<'n>(&'n SyntaxNode, std::cell::OnceCell<Rc<Imports>>);

impl<'n> Lazy<'n> {
    pub(super) fn new(node: &'n SyntaxNode) -> Lazy<'n> {
        Lazy(node, std::cell::OnceCell::new())
    }

    pub(super) fn get(&self) -> &Imports {
        self.1.get_or_init(|| Imports::of(self.0))
    }
}

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Rc<Imports>)>> = const { RefCell::new(None) };
}

/// How much of a path is kept: one that is longer is none of std's.
const LONGEST: usize = 1024;

/// The names of `path` with `::` between them, up to [`LONGEST`].
fn joined(path: &[String]) -> String {
    let mut out = String::new();
    for name in path {
        if out.len() > LONGEST {
            break;
        }
        if !out.is_empty() {
            out.push_str("::");
        }
        out.push_str(&name[..name.floor_char_boundary(LONGEST)]);
    }
    out
}

/// What a name can be.
enum Way<'a> {
    /// Nothing the module gives: the prelude's, or another crate's.
    Unbound,
    /// Items, or imports of these paths.
    Bound(&'a [String]),
    /// A glob that isn't of a module of this file may bring it in.
    Maybe,
}

impl Imports {
    /// What the file around `node` gives, read once for each file.
    pub(super) fn of(node: &SyntaxNode) -> Rc<Imports> {
        let root = node.ancestors().last().unwrap_or_else(|| node.clone());
        LAST.with(|last| {
            if let Some((r, imports)) = last.borrow().as_ref()
                && *r == root
            {
                return Rc::clone(imports);
            }
            let imports = Rc::new(Imports::read(&root));
            *last.borrow_mut() = Some((root, Rc::clone(&imports)));
            imports
        })
    }

    fn module_node(node: &SyntaxNode) -> Option<SyntaxNode> {
        node.ancestors().skip(1).find(|n| n.kind() == SyntaxKind::MODULE)
    }

    fn read(root: &SyntaxNode) -> Imports {
        let mut out = Imports { modules: vec![Module::default()], ids: HashMap::new() };
        for node in nodes(root, |kind| kind == SyntaxKind::MODULE) {
            let parent = out.id_around(&node);
            let name =
                ast::Module::cast(node.clone()).and_then(|m| m.name()).map_or_else(String::new, |n| super::bare(n.text()).to_string());
            out.modules.push(Module { name, parent: Some(parent), ..Module::default() });
            out.ids.insert(node.clone(), out.modules.len() - 1);
        }
        let names = |kind| ast::Item::can_cast(kind) || matches!(kind, SyntaxKind::TYPE_PARAM | SyntaxKind::CONST_PARAM);
        for node in nodes(root, names) {
            let here = out.id_around(&node);
            if let Some(u) = ast::Use::cast(node.clone()) {
                if let Some(tree) = u.use_tree() {
                    out.tree(here, &tree, &mut Vec::new());
                }
                continue;
            }
            let own = ast::Item::cast(node.clone()).and_then(|item| match item {
                ast::Item::Struct(i) => i.name(),
                ast::Item::Enum(i) => i.name(),
                ast::Item::Union(i) => i.name(),
                ast::Item::Trait(i) => i.name(),
                ast::Item::TypeAlias(i) => i.name(),
                ast::Item::Fn(i) => i.name(),
                ast::Item::Const(i) => i.name(),
                ast::Item::Static(i) => i.name(),
                ast::Item::Module(i) => i.name(),
                ast::Item::MacroRules(i) => i.name(),
                ast::Item::MacroDef(i) => i.name(),
                _ => None,
            });
            // A generic parameter hides the name too, in what it is a parameter of: all that is in the module here.
            let param = matches!(node.kind(), SyntaxKind::TYPE_PARAM | SyntaxKind::CONST_PARAM)
                .then(|| node.children().find_map(ast::Name::cast))
                .flatten();
            if let Some(name) = own.or(param) {
                out.modules[here].bound.entry(super::bare(name.text()).to_string()).or_default().push(String::new());
                if node.kind() == SyntaxKind::STRUCT {
                    *out.modules[here].structs.entry(super::bare(name.text()).to_string()).or_default() += 1;
                }
            }
        }
        out
    }

    /// The module that `node` is in: the nearest inline `mod`, or the file.
    fn id_around(&self, node: &SyntaxNode) -> usize {
        // A `mod` is in the module around it, not in itself.
        Imports::module_node(node).and_then(|m| self.ids.get(&m).copied()).unwrap_or(0)
    }

    fn tree(&mut self, here: usize, tree: &ast::UseTree, prefix: &mut Vec<String>) {
        let mut own: Vec<String> = tree
            .path()
            .into_iter()
            .flat_map(|p| {
                std::iter::successors(Some(p), ast::Path::qualifier)
                    .filter_map(|q| q.segment())
                    .map(|s| s.syntax().text().to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
        own.reverse();
        let start = prefix.len();
        prefix.extend(own.iter().map(|s| s.trim_start_matches("r#").to_string()));
        if let Some(list) = tree.use_tree_list() {
            for t in list.use_trees() {
                self.tree(here, &t, prefix);
            }
        } else if tree.star_token().is_some() {
            if !prefix.is_empty() && prefix.iter().all(|s| s == "super") {
                let up = prefix.iter().try_fold(here, |at, _| self.modules[at].parent).unwrap_or(0);
                if !self.modules[here].supers.contains(&up) {
                    self.modules[here].supers.push(up);
                }
            } else {
                self.modules[here].others = true;
            }
            self.modules[here].globs.insert(joined(prefix));
        } else {
            let last = prefix.last().cloned().unwrap_or_default();
            // `use a::b::{self}` brings in `b`, and a rename brings in another name.
            let (full, name) = if last == "self" && prefix.len() > 1 {
                let mut p = prefix.clone();
                p.pop();
                let n = p.last().cloned().unwrap_or_default();
                (joined(&p), n)
            } else {
                (joined(prefix), last)
            };
            let name = match tree.rename() {
                Some(r) => r.name().map_or_else(|| "_".to_string(), |n| n.text().to_string()),
                None => name,
            };
            self.modules[here].bound.entry(name).or_default().push(full);
        }
        prefix.truncate(start);
    }

    /// What `name` is in the module `at`, through the globs of `super` that it has.
    fn way(&self, at: usize, name: &str) -> Way<'_> {
        self.way_from(at, name, 0, &mut HashSet::new())
    }

    /// [`Imports::way`], `depth` globs on. `seen` has the modules that were asked, each with its `depth`: they don't give the name,
    /// since the first that does, or may, ends the search.
    fn way_from(&self, at: usize, name: &str, depth: usize, seen: &mut HashSet<(usize, usize)>) -> Way<'_> {
        crate::work::step(1);
        let m = &self.modules[at];
        if let Some(ways) = m.bound.get(name) {
            return Way::Bound(ways);
        }
        let mut maybe = m.others;
        for &up in &m.supers {
            if depth >= 8 {
                maybe = true;
            } else if seen.insert((up, depth + 1)) {
                match self.way_from(up, name, depth + 1, seen) {
                    Way::Unbound => {}
                    found => return found,
                }
            }
        }
        if maybe { Way::Maybe } else { Way::Unbound }
    }

    /// Does the name `name`, written alone, in the module around `node`, mean one of `std_paths`? A name that the module
    /// doesn't give is std's when `prelude` says it is in std's prelude; one that it does give is, if every way it gives
    /// it is one of those. A glob of std's module counts as giving the name.
    pub(super) fn is_std(&self, node: &SyntaxNode, name: &str, std_paths: &[&str], prelude: bool) -> bool {
        let at = self.id_around(node);
        match self.way(at, name) {
            Way::Bound(ways) => ways.iter().all(|w| std_paths.contains(&w.as_str())),
            Way::Maybe => prelude,
            Way::Unbound => {
                prelude || std_paths.iter().any(|p| p.rsplit_once("::").is_some_and(|(m, _)| self.modules[at].globs.contains(m)))
            }
        }
    }

    /// Does the name `name`, as the first of a path, stand for the crate `std` or `alloc`, which nothing the module has is
    /// called? A glob of a module that isn't the file's is taken not to bring in a crate's name, as it is taken not to
    /// bring in a name of the prelude.
    pub(super) fn is_free(&self, node: &SyntaxNode, name: &str) -> bool {
        matches!(self.way(self.id_around(node), name), Way::Unbound | Way::Maybe)
    }

    /// Does the path with these segments mean one of the items `full`, spelled in full (`std::task::Wake`)? The path may
    /// start at a module that the file brings in (`task::Wake`), or at the crate, or be the item's name by itself, which
    /// the prelude gives when `prelude` says it does.
    pub(super) fn path_is(&self, node: &SyntaxNode, segments: &[String], full: &[&str], prelude: bool) -> bool {
        let Some(last) = segments.last() else { return false };
        if let [one] = segments {
            return self.is_std(node, one, full, prelude);
        }
        full.iter().any(|item| {
            let parts: Vec<&str> = item.split("::").collect();
            let n = segments.len();
            if n > parts.len() || parts[parts.len() - n..].iter().zip(segments).any(|(a, b)| a != b) || parts.last() != Some(&last.as_str())
            {
                return false;
            }
            let first = &segments[0];
            if n == parts.len() {
                self.is_free(node, first)
            } else {
                self.is_std(node, first, &[parts[..=parts.len() - n].join("::").as_str()], false)
            }
        })
    }

    /// Is the path `segments`, written around `node`, a struct that the file has and that nothing else is called? It
    /// goes by `self`, `super` and the names of inline modules; a name that is imported isn't followed.
    pub(super) fn is_struct_path(&self, node: &SyntaxNode, segments: &[String]) -> bool {
        let [modules @ .., last] = segments else { return false };
        let mut at = self.id_around(node);
        for (i, name) in modules.iter().enumerate() {
            let next = match name.as_str() {
                "self" if i == 0 => Some(at),
                "super" => self.modules[at].parent,
                _ => {
                    let mut children = self.modules.iter().enumerate().filter(|(_, m)| m.parent == Some(at) && m.name == *name);
                    match (children.next(), children.next()) {
                        (Some((id, _)), None) if self.modules[at].bound.get(name).is_some_and(|w| w.len() == 1) => Some(id),
                        _ => None,
                    }
                }
            };
            let Some(next) = next else { return false };
            at = next;
        }
        let m = &self.modules[at];
        m.structs.get(last.as_str()) == Some(&1) && m.bound.get(last.as_str()).is_some_and(|w| w.len() == 1)
    }
}
