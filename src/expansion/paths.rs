//! Which macro a call names by a path, or by a name that a `use` around it brings in ([`ByPath`] has those that the crate's modules have).

use super::{Call, Known};
use crate::modtree::{Import, imports};
use crate::shared_macros::paths::{above, along, below, start};
use crate::source::own_attrs;
use crate::trail::Trail;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Where a macro is had by a path, and the file that asks: each a module by its path from the crate's root, which is empty.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ByPath {
    pub(crate) here: String,
    pub(crate) module: String,
}

/// How many `use`s may name each other's modules.
const DEEPEST: usize = 8;

/// The `use`s among the items of one scope, each with whether every build has it.
type Uses = Rc<Vec<(Import, bool)>>;

/// The scopes of a file, as far as calls asked for them.
#[derive(Default)]
pub(super) struct Scopes {
    uses: RefCell<HashMap<SyntaxNode, Uses>>,
    modules: RefCell<HashMap<SyntaxNode, Rc<HashSet<String>>>>,
}

/// Whether names are looked up in `node` by itself: a block, a module with its items or a file.
fn is_scope(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::STMT_LIST | SyntaxKind::SOURCE_FILE => true,
        SyntaxKind::ITEM_LIST => node.parent().is_some_and(|p| p.kind() == SyntaxKind::MODULE),
        _ => false,
    }
}

/// The module that `node` is in, in the file that is the module `here`.
fn module_of(node: &SyntaxNode, here: &str) -> String {
    let names = node.ancestors().skip(1).filter_map(ast::Module::cast).filter_map(|m| Some(m.name()?.text().to_string()));
    let names: Vec<String> = names.collect();
    names.iter().rev().fold(here.to_string(), |at, name| below(&at, name.trim_start_matches("r#")))
}

/// What a `use` in a scope says of a name.
enum Said {
    Nothing,
    /// It has it, and what that is isn't known.
    Unknown,
    /// The path, and the module that it is written in.
    Path(Trail, String),
}

impl Scopes {
    fn uses(&self, scope: &SyntaxNode) -> Uses {
        if let Some(known) = self.uses.borrow().get(scope) {
            return Rc::clone(known);
        }
        let of_scope = scope.children().filter_map(ast::Use::cast).flat_map(|of| {
            let sure = !own_attrs(of.syntax()).any(|a| a.starts_with("cfg"));
            of.use_tree().map_or_default(|tree| imports(&tree)).into_iter().map(move |import| (import, sure))
        });
        let uses: Uses = Rc::new(of_scope.collect());
        self.uses.borrow_mut().insert(scope.clone(), Rc::clone(&uses));
        uses
    }

    /// The names of the modules among the items of `scope`.
    fn modules(&self, scope: &SyntaxNode) -> Rc<HashSet<String>> {
        if let Some(known) = self.modules.borrow().get(scope) {
            return Rc::clone(known);
        }
        let names = scope.children().filter_map(ast::Module::cast).filter_map(|m| m.name());
        let modules: Rc<HashSet<String>> = Rc::new(names.map(|name| name.text().trim_start_matches("r#").to_string()).collect());
        self.modules.borrow_mut().insert(scope.clone(), Rc::clone(&modules));
        modules
    }

    /// What the `use`s by name in `scope`, in `module`, say of `name`.
    fn said(&self, scope: &SyntaxNode, module: &str, name: &str) -> Said {
        let uses = self.uses(scope);
        let mut all = uses.iter().filter(|(import, _)| import.name.as_deref() == Some(name));
        let Some((first, sure)) = all.next() else { return Said::Nothing };
        // Two are of a type and a macro, or of two builds.
        if !sure || all.next().is_some() { Said::Unknown } else { Said::Path(first.path.clone(), module.to_string()) }
    }

    /// The module that `path`, written at `node` in the module `module`, names. `depth` is how many `use`s led here.
    fn module<S: AsRef<str>>(&self, node: &SyntaxNode, module: &str, path: &[S], depth: usize) -> Option<String> {
        let path = path.split_last().filter(|(last, p)| last.as_ref() == "self" && !p.is_empty()).map_or(path, |(_, p)| p);
        if let Some((from, rest)) = start(module, path) {
            return Some(along(from, rest));
        }
        let (first, rest) = path.split_first()?;
        if depth >= DEEPEST {
            return None;
        }
        for scope in node.ancestors().filter(is_scope) {
            match self.said(&scope, module, first.as_ref()) {
                Said::Nothing => {}
                Said::Unknown => return None,
                // `use log::log;` isn't what its own path starts with.
                Said::Path(of, _) if of.first().is_some_and(|of| of == first.as_ref()) => break,
                Said::Path(of, module) => {
                    let of = self.module(&scope, &module, &of.names(), depth + 1)?;
                    return Some(along(of, rest));
                }
            }
            if scope.kind() != SyntaxKind::STMT_LIST {
                break;
            }
        }
        // A module beside it, or a crate, which has no macro here.
        Some(along(module.to_string(), path))
    }
}

/// Whether `path` is `super` alone.
fn is_super(path: &Trail) -> bool {
    path.len() == 1 && path.first().is_some_and(|first| first == "super")
}

/// Whether a `*` after `path` may bring in a macro that isn't known: std's modules and an enum have none.
fn may_have_macros(path: &Trail) -> bool {
    let of_std = path.first().is_some_and(|first| matches!(first.as_str(), "std" | "core" | "alloc"));
    !of_std && !path.last().is_some_and(|last| last.starts_with(char::is_uppercase))
}

/// The one of `known` that `call` names, when no `macro_rules!` before it has the name.
pub(super) fn named<'k, 'a>(known: &'k [Known<'a>], scopes: &Scopes, call: &Call<'_>, path: &[String]) -> Option<&'k Known<'a>> {
    let here = known.iter().find_map(|k| k.by.as_ref())?.here.as_str();
    let (name, of) = path.split_last()?;
    let at = |module: &str| known.iter().find(|k| k.name == *name && k.by.as_ref().is_some_and(|by| by.module == module));
    if of.first().is_some_and(|first| first == "crate") {
        return at(&start("", of).map(|(from, rest)| along(from, rest))?);
    }
    // Of what a macro writes, the scopes in it would come first.
    let is_plain = |scope: SyntaxNode| scope.kind() != SyntaxKind::ITEM_LIST && scopes.uses(&scope).is_empty();
    if call.depth > 0 && !call.node.ancestors().filter(is_scope).all(is_plain) {
        return None;
    }
    let mut module = module_of(call.root, here);
    if !of.is_empty() {
        return at(&scopes.module(call.root, &module, of, 0)?);
    }
    for scope in call.root.ancestors().filter(is_scope) {
        match scopes.said(&scope, &module, name) {
            Said::Unknown => return None,
            Said::Path(path, module) => {
                let path = path.names();
                let (name, of) = path.split_last().filter(|(_, of)| !of.is_empty())?;
                let of = scopes.module(&scope, &module, of, 0)?;
                return known.iter().find(|k| k.name == *name && k.by.as_ref().is_some_and(|by| by.module == of));
            }
            Said::Nothing => {}
        }
        let of_module = scope.kind() != SyntaxKind::STMT_LIST;
        if let Some(own) = at(&module).filter(|_| of_module) {
            return Some(own);
        }
        let mut goes_on = !of_module;
        for (import, sure) in scopes.uses(&scope).iter().filter(|(import, _)| import.name.is_none()) {
            if let Some(found) = scopes.module(&scope, &module, &import.path.names(), 0).and_then(|of| at(&of)).filter(|_| *sure) {
                return Some(found);
            }
            if of_module && *sure && is_super(&import.path) {
                goes_on = true;
            } else if may_have_macros(&import.path) {
                return None;
            }
        }
        if !goes_on {
            return None;
        }
        if of_module {
            module = above(&module)?.to_string();
        }
    }
    None
}

/// Whether `library` is that library at `node`, in the file: no module or `use` in the scopes around it has the name.
fn is_library(scopes: &Scopes, node: &SyntaxNode, library: &str) -> bool {
    for scope in node.ancestors().filter(is_scope) {
        if scopes.modules(&scope).contains(library) {
            return false;
        }
        match scopes.said(&scope, "", library) {
            Said::Nothing => {}
            Said::Unknown => return false,
            // `use log::log;` is a macro beside the library.
            Said::Path(of, _) => return of.iter().find(|name| !name.is_empty()).is_some_and(|first| first == library),
        }
        if scope.kind() != SyntaxKind::STMT_LIST {
            break;
        }
    }
    true
}

/// The macro of a library among `known` that `call` names by the library, or by what a `use` in the file brings in. Nothing where another
/// macro may have the name.
pub(super) fn of_library<'k, 'a>(known: &'k [Known<'a>], scopes: &Scopes, call: &Call<'_>, path: &[String]) -> Option<&'k Known<'a>> {
    let has = |library: &str, name: &str| known.iter().find(|k| k.name == name && k.library.is_some_and(|l| l.name == library));
    let at = |node: &SyntaxNode, path: &[&str]| match path {
        ["", library, name] => has(library, name),
        [library, name] => has(library, name).filter(|_| is_library(scopes, node, library)),
        _ => None,
    };
    if !known.iter().any(|k| k.library.is_some()) {
        return None;
    }
    // Of what a macro writes, the scopes in it would come first.
    let is_plain = |scope: SyntaxNode| scope.kind() != SyntaxKind::ITEM_LIST && scopes.uses(&scope).is_empty();
    if call.depth > 0 && !call.node.ancestors().filter(is_scope).all(is_plain) {
        return None;
    }
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    let [name] = path[..] else { return at(call.root, &path) };
    for scope in call.root.ancestors().filter(is_scope) {
        match scopes.said(&scope, "", name) {
            Said::Unknown => return None,
            Said::Path(path, _) => return at(&scope, &path.names()),
            Said::Nothing => {}
        }
        let is_block = scope.kind() == SyntaxKind::STMT_LIST;
        let mut goes_on = is_block;
        for (import, sure) in scopes.uses(&scope).iter().filter(|(import, _)| import.name.is_none()) {
            let mut brought = import.path.names();
            brought.push(name);
            if let Some(found) = at(&scope, &brought).filter(|_| *sure) {
                return Some(found);
            }
            if !is_block && *sure && is_super(&import.path) {
                goes_on = true;
            } else if may_have_macros(&import.path) {
                return None;
            }
        }
        if !goes_on {
            return None;
        }
    }
    None
}
