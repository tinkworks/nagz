//! Questions of a whole file that most nodes need not ask: read off its green tokens, without making a node of the tree, and
//! kept for the file's other questions.

use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::RefCell;

/// Names that a file may have, which a lint needs to know of before it looks at the many nodes that could be its.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    /// An identifier `exit` is somewhere: a call of `std::process::exit` has one, however it is imported.
    pub(crate) exit: bool,
    /// An identifier `cognitive_complexity` is somewhere, as in an attribute that sets a threshold.
    pub(crate) cognitive_complexity: bool,
}

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Names)>> = const { RefCell::new(None) };
}

/// The names of the file that `node` is in.
pub(crate) fn names(node: &SyntaxNode) -> Names {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    LAST.with(|cell| {
        let mut cell = cell.borrow_mut();
        match cell.as_ref() {
            Some((file, names)) if *file == root => *names,
            _ => {
                let names = read(&root);
                *cell = Some((root, names));
                names
            }
        }
    })
}

fn read(root: &SyntaxNode) -> Names {
    let mut names = Names { exit: false, cognitive_complexity: false };
    let green = root.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => stack.push(n.children()),
            NodeOrToken::Token(t) => {
                if SyntaxKind::from(t.kind().0) == SyntaxKind::IDENT {
                    match t.text() {
                        "exit" => names.exit = true,
                        "cognitive_complexity" => names.cognitive_complexity = true,
                        _ => {}
                    }
                }
            }
        }
    }
    names
}

/// Is there an identifier `name` in `node`?
pub(crate) fn has_ident(node: &SyntaxNode, name: &str) -> bool {
    let green = node.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => stack.push(n.children()),
            NodeOrToken::Token(t) => {
                if SyntaxKind::from(t.kind().0) == SyntaxKind::IDENT && t.text() == name {
                    return true;
                }
            }
        }
    }
    false
}
