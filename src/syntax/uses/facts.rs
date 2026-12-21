//! What the lints of this module ask of a whole file, read in one pass the first time one asks and kept for the file's
//! other questions, so that a question asked once per function or once per call costs nothing that grows with the file.

use super::super::bare;
use super::unused_async::is_value_use;
use ra_ap_syntax::ast::{self, AstNode, HasName, HasVisibility};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Facts {
    /// The names that something may use as a value (see `is_value_use`).
    pub(super) value_names: HashSet<String>,
    /// The ranges of the modules' items (and the file) that have a module of a file of their own inside.
    pub(super) out_of_line_scopes: HashSet<TextRange>,
    /// Is there a module of a file of its own anywhere?
    pub(super) any_out_of_line: bool,
    /// The `enum`s with no variants.
    pub(super) empty_enums: HashSet<String>,
    /// The `struct`s, `enum`s, `union`s and aliases, by name.
    pub(super) declared: HashMap<String, Vec<SyntaxNode>>,
    /// The words of the `pub use`s, and of those among them that have a `*`.
    pub(super) pub_use_words: HashSet<String>,
    pub(super) glob_use_words: HashSet<String>,
    /// The bindings (at most two of each) by the start of the outermost function that has them, and name.
    pub(super) bindings: HashMap<(TextSize, String), Vec<ast::IdentPat>>,
}

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Rc<Facts>)>> = const { RefCell::new(None) };
}

/// The facts of the file that `node` is in.
pub(super) fn of(node: &SyntaxNode) -> Rc<Facts> {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    if let Some(found) = LAST.with(|l| l.borrow().as_ref().filter(|(r, _)| *r == root).map(|(_, f)| f.clone())) {
        return found;
    }
    let facts = Rc::new(read(&root));
    LAST.with(|l| *l.borrow_mut() = Some((root, facts.clone())));
    facts
}

fn read(root: &SyntaxNode) -> Facts {
    let mut facts = Facts::default();
    // A `macro_rules!` that writes a `mod name;` puts it where a macro is called, after it.
    let mut rules_write_mods = false;
    let out_of_line = |facts: &mut Facts, n: &SyntaxNode| {
        facts.any_out_of_line = true;
        facts.out_of_line_scopes.extend(n.ancestors().skip(1).map(|a| a.text_range()));
    };
    for element in crate::work::counted(root.descendants_with_tokens()) {
        match element {
            NodeOrToken::Token(t) => {
                if t.kind() == SyntaxKind::IDENT && is_value_use(&t, bare(t.text())) {
                    facts.value_names.insert(bare(t.text()).to_string());
                }
            }
            NodeOrToken::Node(n) => match n.kind() {
                SyntaxKind::MODULE if ast::Module::cast(n.clone()).is_some_and(|m| m.item_list().is_none()) => out_of_line(&mut facts, &n),
                // `cfg_if! { mod unix; }` loads a file too.
                SyntaxKind::MACRO_CALL if rules_write_mods || !crate::outline::out_of_line_mods(&n).is_empty() => {
                    out_of_line(&mut facts, &n);
                }
                SyntaxKind::MACRO_RULES if !crate::outline::out_of_line_mods(&n).is_empty() => rules_write_mods = true,
                SyntaxKind::ENUM => {
                    if let Some(e) = ast::Enum::cast(n.clone()).filter(|e| e.variant_list().is_none_or(|l| l.variants().next().is_none())) {
                        facts.empty_enums.extend(e.name().map(|n| bare(n.text()).to_string()));
                    }
                    declare(&mut facts, &n);
                }
                SyntaxKind::STRUCT | SyntaxKind::UNION | SyntaxKind::TYPE_ALIAS => declare(&mut facts, &n),
                SyntaxKind::USE => {
                    if let Some(u) =
                        ast::Use::cast(n.clone()).filter(|u| u.visibility().is_some_and(|v| v.syntax().children().next().is_none()))
                    {
                        let words: Vec<_> = u
                            .syntax()
                            .descendants_with_tokens()
                            .filter_map(NodeOrToken::into_token)
                            .filter(|t| matches!(t.kind(), SyntaxKind::IDENT | SyntaxKind::STAR))
                            .collect();
                        let glob = words.iter().any(|t| t.kind() == SyntaxKind::STAR);
                        for w in words.iter().filter(|t| t.kind() == SyntaxKind::IDENT) {
                            facts.pub_use_words.insert(w.text().to_string());
                            if glob {
                                facts.glob_use_words.insert(w.text().to_string());
                            }
                        }
                    }
                }
                SyntaxKind::IDENT_PAT => {
                    let outer = n.ancestors().filter(|a| a.kind() == SyntaxKind::FN).last();
                    if let (Some(pat), Some(outer)) = (ast::IdentPat::cast(n.clone()), outer) {
                        let key = (outer.text_range().start(), pat.name().map_or_default(|n| bare(n.text()).to_string()));
                        let list = facts.bindings.entry(key).or_default();
                        if list.len() < 2 {
                            list.push(pat);
                        }
                    }
                }
                _ => {}
            },
        }
    }
    facts
}

fn declare(facts: &mut Facts, node: &SyntaxNode) {
    if let Some(name) = ast::AnyHasName::cast(node.clone()).and_then(|d| d.name()) {
        facts.declared.entry(bare(name.text()).to_string()).or_default().push(node.clone());
    }
}
