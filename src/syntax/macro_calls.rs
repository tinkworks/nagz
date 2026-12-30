//! `crate_in_macro_def` and `nonstandard_macro_braces`.

use super::{Sink, bare};
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// The delimiter std's macros are called with; `clippy.toml` can say more (`standard-macro-braces`).
pub(crate) fn usual(name: &str, config: &Config) -> Option<char> {
    let own = config.macro_braces.iter().rev().find(|(n, _)| n == name);
    own.map(|(_, open)| *open).or(match name {
        "assert_matches"
        | "debug_assert_matches"
        | "eprint"
        | "eprintln"
        | "format"
        | "format_args"
        | "matches"
        | "print"
        | "println"
        | "write"
        | "writeln" => Some('('),
        "cfg_select" => Some('{'),
        "vec" => Some('['),
        _ => None,
    })
}

fn opens_with(tree: &SyntaxNode) -> Option<char> {
    tree.first_token().and_then(|t| t.text().chars().next())
}

/// A macro's call that stands in the code. One in another's arguments is tokens when clippy looks, and so is it here.
pub(super) fn braces(node: &SyntaxNode, name: &SyntaxToken, tree: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(usual) = usual(bare(name.text()), config) else { return };
    if opens_with(tree).is_none_or(|open| open == usual) {
        return;
    }
    let Some(call) = ast::MacroCall::cast(node.clone()) else { return };
    let (Some(path), Some(bang)) = (call.path(), call.excl_token()) else { return };
    // clippy reads the text from the name on: the `!` is right after it, and no comment before the delimiter.
    if name.text_range().end() == bang.text_range().start() && bang.next_token().is_some_and(|t| t.kind() != SyntaxKind::COMMENT) {
        irregular(&path.syntax().text().to_string(), node, head_start(path.syntax()), sink);
    }
}

fn irregular(name: &str, node: &SyntaxNode, at: TextSize, sink: &mut Sink<'_>) {
    sink(Lint::NonstandardMacroBraces, node, at, format!("use of irregular braces for `{name}!` macro").into());
}

/// `macro_rules! name { .. }` and `macro name { .. }`.
pub(super) fn definition(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let trees = || node.children().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE);
    if own_attrs(node).any(|a| a == "macro_export" || a.starts_with("macro_export("))
        && let Some(at) = trees().find_map(|t| caller_s_crate(&t))
    {
        sink(Lint::CrateInMacroDef, node, at, "`crate` references the macro call's crate".into());
    }
    if node.kind() == SyntaxKind::MACRO_RULES {
        for tree in trees() {
            calls(&tree, node, config, sink);
        }
    }
}

/// The first `crate::` in `tree` that has no `$` before it.
fn caller_s_crate(tree: &SyntaxNode) -> Option<TextSize> {
    let mut before = None;
    for element in tree.children_with_tokens() {
        match element {
            NodeOrToken::Node(inner) => {
                if let Some(found) = caller_s_crate(&inner) {
                    return Some(found);
                }
                before = None;
            }
            NodeOrToken::Token(token) if token.kind().is_trivia() => {}
            NodeOrToken::Token(token) => {
                if token.kind() == SyntaxKind::CRATE_KW && before != Some(SyntaxKind::DOLLAR) && starts_a_path(&token) {
                    return Some(token.text_range().start());
                }
                before = Some(token.kind());
            }
        }
    }
    None
}

/// Is the next token a `::`?
fn starts_a_path(token: &SyntaxToken) -> bool {
    let next = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
    match next(token) {
        Some(t) if t.kind() == SyntaxKind::COLON2 => true,
        Some(t) if t.kind() == SyntaxKind::COLON => t.next_token().is_some_and(|t| t.kind() == SyntaxKind::COLON),
        _ => false,
    }
}

/// `name!(..)` in the tokens of `tree`, at any depth.
fn calls(tree: &SyntaxNode, of: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let significant = |e: &NodeOrToken<SyntaxNode, SyntaxToken>| !e.kind().is_trivia();
    let elements: Vec<_> = tree.children_with_tokens().filter(significant).collect();
    for (i, element) in elements.iter().enumerate() {
        if let NodeOrToken::Node(inner) = element {
            calls(inner, of, config, sink);
        }
        if let [NodeOrToken::Token(name), bang, NodeOrToken::Node(arguments), ..] = &elements[i..]
            && name.kind() == SyntaxKind::IDENT
            && bang.kind() == SyntaxKind::BANG
            && let Some(usual) = usual(bare(name.text()), config)
            && opens_with(arguments).is_some_and(|open| open != usual)
        {
            irregular(name.text(), of, name.text_range().start(), sink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn a_call_is_reported_at_its_path() {
        let got = found(Lint::NonstandardMacroBraces, "fn f() { let a = std::vec!(1); }");
        assert_eq!(got, [(1, 18, "use of irregular braces for `std::vec!` macro".to_string())]);
        let got = found(Lint::NonstandardMacroBraces, "macro_rules! m { () => { g(std::vec!(1)) } }");
        assert_eq!(got, [(1, 33, "use of irregular braces for `vec!` macro".to_string())]);
    }

    /// The levels of the lint's findings: `unused_attributes` has one of its own on a call.
    fn levels(text: &str) -> Vec<Level> {
        let found = lint_source(text, &Config::default());
        found.iter().filter(|f| f.lint == Lint::NonstandardMacroBraces).map(|f| f.level).collect()
    }

    #[test]
    fn an_attribute_on_the_call_sets_the_level() {
        for text in
            ["#[allow(clippy::style)] vec!(1);", "#[expect(clippy::nonstandard_macro_braces)] vec!(1)", "g(#[allow(clippy::all)] vec!(1));"]
        {
            assert_eq!(places(Lint::NonstandardMacroBraces, &format!("fn f() {{ {text} }}")), [], "{text}");
        }
        assert_eq!(places(Lint::NonstandardMacroBraces, "#[allow(clippy::style)]\nformat!{a}\n"), []);
        let text = "#[allow(clippy::all)] fn f() { #[deny(clippy::style)] vec!(1); }";
        assert_eq!(levels(text), [Level::Deny]);
    }

    #[test]
    fn a_cfg_attr_sets_the_level_only_at_the_crate_s_root() {
        assert_eq!(levels("#![cfg_attr(not(docsrs), deny(clippy::style))]\nfn f() { vec!(1); }\n"), [Level::Deny]);
        for item in [
            "#[cfg_attr(not(docsrs), deny(clippy::style))]\nfn f() { vec!(1); }",
            "fn f() { #[cfg_attr(not(docsrs), allow(clippy::style))] vec!(1); }",
        ] {
            assert_eq!(levels(item), [Level::Warn], "{item}");
        }
    }

    /// What is in the call is linted after it is expanded, and its attributes are gone.
    #[test]
    fn an_attribute_on_the_call_is_no_one_else_s() {
        let text =
            "fn f() { #[allow(clippy::todo)] todo!(); #[allow(clippy::all)] assert!(01 == a); }\n#[allow(clippy::todo)]\nm! { todo!() }\n";
        assert_eq!(places(Lint::Todo, text), [(1, 33), (3, 6)]);
        assert_eq!(places(Lint::ZeroPrefixedLiteral, text), [(1, 72)]);
    }

    #[test]
    fn clippy_toml_names_more_macros_and_other_braces() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::NonstandardMacroBraces, Level::Warn);
        let toml = "standard-macro-braces = [{ name = \"quote\", brace = \"{\" }, { name = \"vec\", brace = \"(\" }]";
        config.apply_clippy_toml(toml).expect("valid");
        let count = |text: &str| lint_source(text, &config).len();
        assert_eq!(count("fn f() { quote!(a); }"), 1);
        assert_eq!(count("fn f() { vec![a]; }"), 1);
        assert_eq!(count("fn f() { quote! { a }; vec!(a); println!(\"a\"); }"), 0);
    }

    #[test]
    fn only_the_first_crate_of_an_exported_macro_is_found() {
        let text = "#[macro_export]\nmacro_rules! m { () => { $crate::a; (crate :: b); crate::c } }\n";
        assert_eq!(places(Lint::CrateInMacroDef, text), [(2, 38)]);
        assert_eq!(places(Lint::CrateInMacroDef, &text.replace("#[macro_export]", "")), []);
        assert_eq!(places(Lint::CrateInMacroDef, "#[macro_export]\nmacro_rules! m { (crate) => { pub(crate) } }\n"), []);
    }
}
