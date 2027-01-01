//! `single_component_path_imports`: `use a;` in edition 2018 and later.
//!
//! [`check`] finds them in one file, as if no module above it were `pub`. clippy doesn't look in a `pub` module, so
//! [`crate::crate_lints::not_in_pub_modules`] then says which files' findings stay.

use super::{Sink, bare};
use crate::Lint;
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, HasModuleItem, HasName, HasVisibility};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::collections::HashSet;

struct Single {
    name: String,
    item: SyntaxNode,
    at: TextSize,
}

pub(super) fn check(file: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some(file) = ast::SourceFile::cast(file.clone()) else { return };
    module(file.syntax(), file.items(), sink);
}

fn is_pub(item: &impl HasVisibility) -> bool {
    item.visibility().is_some_and(|v| v.visibility_inner().is_none())
}

/// The names of the path of `tree`, up to two. None for one that starts with `::`.
fn start(tree: &ast::UseTree) -> Option<(String, Option<String>)> {
    let path = tree.path()?;
    let mut names = path.segments().map(|s| s.syntax().text().to_string());
    let first = names.next().filter(|n| !n.starts_with(':'))?;
    Some((bare(&first).to_string(), names.next().map(|n| bare(n.trim_start_matches(':').trim()).to_string())))
}

/// `a`, and neither `a as b`, `a::*` nor `a::{..}`.
fn single(tree: &ast::UseTree) -> Option<String> {
    let plain = tree.rename().is_none() && tree.star_token().is_none() && tree.use_tree_list().is_none();
    start(tree).filter(|(_, second)| plain && second.is_none()).map(|(name, _)| name)
}

/// The module `node` with `items`, and those in it.
fn module(node: &SyntaxNode, items: impl Iterator<Item = ast::Item>, sink: &mut Sink<'_>) {
    let mut found: Vec<Single> = Vec::new();
    let mut macros = HashSet::new();
    let mut by_self = HashSet::new();
    for item in items {
        match item {
            ast::Item::Module(m) if !is_pub(&m) => {
                if let Some(list) = m.item_list() {
                    module(list.syntax(), list.items(), sink);
                }
            }
            ast::Item::MacroRules(m) => macros.extend(m.name().map(|n| bare(n.text()).to_string())),
            ast::Item::Use(item) if !is_pub(&item) => {
                let Some(tree) = item.use_tree() else { continue };
                let mut add = |name: String, at: TextSize| {
                    if !macros.contains(&name) {
                        found.push(Single { name, item: item.syntax().clone(), at });
                    }
                };
                if let Some(name) = single(&tree) {
                    add(name, head_start(item.syntax()));
                } else if tree.path().is_none() && tree.coloncolon_token().is_none() {
                    for inner in tree.use_tree_list().into_iter().flat_map(|l| l.use_trees()) {
                        if let Some(name) = single(&inner) {
                            add(name, inner.syntax().text_range().start());
                        }
                    }
                } else if let Some((first, Some(second))) = start(&tree)
                    && first == "self"
                {
                    by_self.insert(second);
                }
            }
            _ => {}
        }
    }
    found.retain(|s| !by_self.contains(&s.name));
    if found.is_empty() {
        return;
    }
    // `self::a` needs the import.
    let used = used_by_self(node);
    for single in found.into_iter().filter(|s| !used.contains(&s.name)) {
        sink(Lint::SingleComponentPathImports, &single.item, single.at, "this import is redundant".into());
    }
}

/// May what is around one of `calls`, each in what the one before it writes, need the import `item` of the name at `start`, or is that in a `pub` module,
/// where clippy doesn't look?
pub(super) fn may_be_needed(item: &SyntaxNode, start: TextSize, calls: &[SyntaxNode]) -> bool {
    let words = |node: &SyntaxNode, at| node.token_at_offset(at).right_biased();
    let first = item.ancestors().last().and_then(|root| words(&root, start));
    // That of the whole item is its `use`, or its visibility.
    let name = match first.filter(|t| t.kind() == SyntaxKind::IDENT) {
        Some(name) => Some(bare(name.text()).to_string()),
        None => ast::Use::cast(item.clone()).and_then(|u| single(&u.use_tree()?)),
    };
    let Some(name) = name else { return true };
    let is_in_a_pub_module = |call: &SyntaxNode| call.ancestors().filter_map(ast::Module::cast).any(|m| is_pub(&m));
    // A `macro_rules!` of the name, or a `self::name`, beside the call in its module. What the call is given is in what it writes.
    let asks_for_it = |call: &SyntaxNode| {
        let is_module = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE);
        let Some(module) = call.ancestors().skip(1).find(is_module) else { return true };
        let mut beside = crate::work::counted(module.children()).filter(|n| !n.text_range().contains_range(call.text_range()));
        beside.any(|item| {
            if let Some(definition) = ast::MacroRules::cast(item.clone()) {
                return definition.name().is_some_and(|n| bare(n.text()) == name);
            }
            // In a macro's arguments the two colons are apart.
            let (mut is_self, mut colons) = (false, 0);
            super::any_token(&item, |kind, text| match SyntaxKind::from(kind) {
                kind if kind.is_trivia() => false,
                SyntaxKind::SELF_KW => {
                    (is_self, colons) = (true, 0);
                    false
                }
                SyntaxKind::COLON | SyntaxKind::COLON2 => {
                    colons += text.len();
                    false
                }
                _ => {
                    let asks = is_self && colons == 2 && bare(text) == name;
                    is_self = false;
                    asks
                }
            })
        })
    };
    calls.iter().any(|call| is_in_a_pub_module(call) || asks_for_it(call))
}

/// Each `a` that `self::a` names in an expression or is a whole type of, and any in a macro's tokens, which may be one.
fn used_by_self(module: &SyntaxNode) -> HashSet<String> {
    let mut out = HashSet::new();
    let words = module.descendants_with_tokens().filter(|e| e.kind() == SyntaxKind::SELF_KW);
    for word in words.filter_map(ra_ap_syntax::NodeOrToken::into_token) {
        let solid = |t: &SyntaxToken| !t.kind().is_trivia();
        // What a macro writes has spaces between its tokens.
        let mut next = std::iter::successors(word.next_token(), SyntaxToken::next_token).filter(solid).peekable();
        let is_colon = |t: &SyntaxToken| matches!(t.kind(), SyntaxKind::COLON | SyntaxKind::COLON2);
        if !next.peek().is_some_and(is_colon) {
            continue;
        }
        let Some(name) = next.find(|t| !is_colon(t)).filter(|t| t.kind() == SyntaxKind::IDENT) else { continue };
        // Up to what the path is of.
        let of = word.parent_ancestors().find(|n| !matches!(n.kind(), SyntaxKind::NAME_REF | SyntaxKind::PATH_SEGMENT | SyntaxKind::PATH));
        let counts = of.is_some_and(|n| match n.kind() {
            SyntaxKind::TOKEN_TREE | SyntaxKind::PATH_EXPR => true,
            // clippy doesn't look in a type that isn't a path itself, or in its arguments.
            SyntaxKind::PATH_TYPE => !n.ancestors().skip(1).any(|a| ast::Type::can_cast(a.kind())),
            _ => false,
        });
        if counts {
            out.insert(bare(name.text()).to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::Lint;
    use crate::crate_lints::tests::found;

    #[test]
    fn a_pub_module_s_file_is_left_alone() {
        let files = [
            ("src/lib.rs", "mod a;\npub mod b;\npub(crate) mod c;\nuse serde;\nmod i { pub mod d; }\n"),
            ("src/a.rs", "use serde;\nmod deeper;\n"),
            ("src/a/deeper.rs", "\nuse serde;\n"),
            ("src/b.rs", "use serde;\nmod deeper;\n"),
            ("src/b/deeper.rs", "use serde;\n"),
            ("src/c.rs", "use serde;\n"),
            ("src/i/d.rs", "use serde;\n"),
            ("src/orphan.rs", "use serde;\n"),
            ("tests/it.rs", "use serde;\n"),
        ];
        let want = ["src/a/deeper.rs:2", "src/a.rs:1", "src/c.rs:1", "src/lib.rs:4", "tests/it.rs:1"];
        assert_eq!(found(&files, Lint::SingleComponentPathImports), want);
    }

    #[test]
    fn edition_2015_needs_the_import() {
        for (edition, count) in [("", 0), ("edition = \"2015\"\n", 0), ("edition = \"2018\"\n", 1), ("edition.workspace = true\n", 1)] {
            let manifest = format!("[package]\nname = \"a\"\n{edition}");
            let files = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "use serde;\n")];
            assert_eq!(found(&files, Lint::SingleComponentPathImports).len(), count, "{edition}");
        }
    }
}
