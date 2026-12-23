//! Questions of a whole file that most nodes need not ask: read off its green tokens, without making a node of the tree, and
//! kept for the file's other questions.

use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::cell::Cell;

/// Names that a file may have, which a lint needs to know of before it looks at the many nodes that could be its.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    /// An identifier `exit` is somewhere: a call of `std::process::exit` has one, however it is imported.
    pub(crate) exit: bool,
    /// An identifier `cognitive_complexity` is somewhere, as in an attribute that sets a threshold.
    pub(crate) cognitive_complexity: bool,
    /// `Option as ..` is somewhere: an import that gives `Option` another name.
    pub(crate) option_renamed: bool,
    /// Four slashes are in a token: every comment that starts with them, which nearly no file has, and some strings.
    pub(crate) four_slashes: bool,
}

thread_local! {
    /// The names of the file that is being linted on this thread; all of them, where none is.
    static CURRENT: Cell<Names> = const { Cell::new(Names { exit: true, cognitive_complexity: true, option_renamed: true, four_slashes: true }) };
    /// How many times a file was entered on this thread.
    static ENTERED: Cell<u64> = const { Cell::new(0) };
}

/// Which file of this thread's walk is being linted: it changes when [`enter`] is called, so a lint can drop what it kept of
/// the file before.
pub(crate) fn file_number() -> u64 {
    ENTERED.with(Cell::get)
}

/// Read the names of the file `root` once, for the nodes in it that ask [`names`]: a lint that needs them looks at many nodes,
/// and walking up the tree to the file for each would cost more than the lint does.
pub(crate) fn enter(root: &SyntaxNode) {
    CURRENT.with(|c| c.set(read(root)));
    ENTERED.with(|n| n.set(n.get() + 1));
}

/// The names of the file that is being linted.
pub(crate) fn names() -> Names {
    CURRENT.with(Cell::get)
}

fn read(root: &SyntaxNode) -> Names {
    let mut names = Names { exit: false, cognitive_complexity: false, option_renamed: false, four_slashes: false };
    // The last word that is not trivia is `Option`, so that an `as` after it renames it.
    let mut after_option = false;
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
                let kind = SyntaxKind::from(t.kind().0);
                if kind == SyntaxKind::AS_KW && after_option {
                    names.option_renamed = true;
                }
                names.four_slashes |= t.text().contains("////");
                if !kind.is_trivia() {
                    after_option = kind == SyntaxKind::IDENT && t.text() == "Option";
                }
                if kind == SyntaxKind::IDENT {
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
