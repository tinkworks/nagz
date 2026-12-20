//! What a function can't exceed, read off its tokens without making a node of the tree: most functions are small, and the
//! walk that scores one or the text that counts its lines is for those that might be over a threshold.

use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// What the call of the macro `name` may add to the score: `debug_assert!` adds 2, `assert!`, `matches!` and `ready!` 1, and
/// no other macro of std's any (a macro that isn't std's adds none that this knows of).
fn adds(name: &str) -> u64 {
    if name.starts_with("debug_assert") {
        2
    } else if name.starts_with("assert") || name == "matches" || name == "ready" {
        1
    } else {
        0
    }
}

/// Counts that no way of scoring or counting a function's code can go over.
#[derive(Clone, Copy)]
pub(super) struct Bound {
    /// At least the score: 1, and for each token that scores or may be a macro's call.
    pub(super) score: u64,
    /// At least the lines of code: those of the text, which is one more than its line breaks.
    pub(super) lines: u64,
}

/// The bounds of the code in `node`, with its nested functions and closures, which only make them larger.
pub(super) fn of(node: &SyntaxNode) -> Bound {
    let mut bound = Bound { score: 1, lines: 1 };
    let green = node.green();
    let mut stack = vec![green.children()];
    // The name that the last token spelled, which a `!` after it makes a macro's call.
    let mut name = "";
    while let Some(children) = stack.last_mut() {
        let Some(child) = children.next() else {
            stack.pop();
            continue;
        };
        match child {
            NodeOrToken::Node(n) => stack.push(n.children()),
            NodeOrToken::Token(t) => {
                let kind = SyntaxKind::from(t.kind().0);
                if kind == SyntaxKind::BANG {
                    bound.score += adds(name);
                }
                name = if kind == SyntaxKind::IDENT { t.text() } else { "" };
                // A `match` scores once and its arms by their guards' `if`s; the rest score by themselves.
                match kind {
                    SyntaxKind::IF_KW
                    | SyntaxKind::WHILE_KW
                    | SyntaxKind::FOR_KW
                    | SyntaxKind::AWAIT_KW
                    | SyntaxKind::QUESTION
                    | SyntaxKind::MATCH_KW => bound.score += 1,
                    SyntaxKind::WHITESPACE | SyntaxKind::COMMENT | SyntaxKind::STRING | SyntaxKind::BYTE_STRING => {
                        bound.lines += t.text().bytes().filter(|&b| b == b'\n').count() as u64;
                    }
                    _ => {}
                }
            }
        }
    }
    bound
}

/// Does the file name `cognitive_complexity` anywhere: an attribute may then set a threshold below the configured one?
pub(super) fn mentions_the_attribute(root: &SyntaxNode) -> bool {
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
                if SyntaxKind::from(t.kind().0) == SyntaxKind::IDENT && t.text() == "cognitive_complexity" {
                    return true;
                }
            }
        }
    }
    false
}
