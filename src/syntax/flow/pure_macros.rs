//! The macros that a file defines and that write nothing of where they are called: two calls of one with the same tokens
//! are the same code, as clippy compares what they expand to.

use super::bare;
use crate::syntax::walk::nodes;
use ra_ap_syntax::ast::{self, HasName};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The macros of std that write nothing of where they are called: what `file!` and `module_path!` write is the same at
/// every call of a function. `line!` and `column!` are not here.
pub(super) const OF_STD: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "concat",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "env",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "matches",
    "module_path",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "try",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Rc<HashSet<String>>)>> = const { RefCell::new(None) };
}

/// The names of the macros of the file around `node` that call only macros of std that are such, or of the file that are.
pub(super) fn of(node: &SyntaxNode) -> Rc<HashSet<String>> {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|last| {
        if let Some((r, names)) = last.borrow().as_ref()
            && *r == root
        {
            return Rc::clone(names);
        }
        let names = Rc::new(read(&root));
        *last.borrow_mut() = Some((root, Rc::clone(&names)));
        names
    })
}

fn read(root: &SyntaxNode) -> HashSet<String> {
    // The macros that each defined macro calls, and whether it writes where it is. A name that two macros have is one
    // that is not known.
    let mut calls: HashMap<String, Option<Vec<String>>> = HashMap::new();
    for definition in nodes(root, ast::MacroRules::can_cast).filter_map(ast::MacroRules::cast) {
        let Some(name) = definition.name().map(|n| n.text().to_string()) else { continue };
        let mut called = Some(Vec::new());
        let tokens: Vec<_> = definition
            .syntax()
            .descendants_with_tokens()
            .filter_map(ra_ap_syntax::NodeOrToken::into_token)
            .filter(|t| !t.kind().is_trivia())
            .collect();
        for (i, t) in tokens.iter().enumerate() {
            if t.kind() != SyntaxKind::IDENT {
                continue;
            }
            // Where it is called is what these write.
            if matches!(t.text(), "line" | "column" | "dbg" | "todo" | "unimplemented") {
                called = None;
                break;
            }
            if tokens.get(i + 1).is_some_and(|n| n.kind() == SyntaxKind::BANG)
                && let Some(c) = called.as_mut()
            {
                c.push(bare(t.text()).to_string());
            }
        }
        if calls.insert(name.clone(), called).is_some() {
            calls.insert(name, None);
        }
    }
    let mut pure: HashSet<String> = calls.iter().filter(|(_, c)| c.is_some()).map(|(n, _)| n.clone()).collect();
    // Out go those that call one that is not known to be such, until no more do.
    loop {
        let known = pure.clone();
        pure.retain(|name| {
            calls
                .get(name)
                .and_then(Option::as_ref)
                .is_some_and(|called| called.iter().all(|c| OF_STD.contains(&c.as_str()) || known.contains(c)))
        });
        if pure.len() == known.len() {
            return pure;
        }
    }
}
