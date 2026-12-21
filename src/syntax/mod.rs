//! The lints of clippy's early passes: they need a node and what is written around it, no names and no types.
//!
//! [`lint`] is called on each node of a file, so the tree is walked once for all of them. Each family is in its own
//! file and is ported from the file of the same lint in clippy's source (1.100.1). clippy's early passes see code after
//! macros are expanded. This sees what is written, and of macros the arguments of std's ([`arguments`]).

pub(crate) mod arguments;
pub(crate) mod branches;
pub(crate) mod docs;
mod empty_lines;
mod expressions;
pub(crate) mod flow;
mod formatting;
mod idioms;
pub(crate) mod imports;
pub(crate) mod item_lints;
mod items;
pub(crate) mod lifetimes;
mod literals;
mod macro_calls;
pub(crate) mod non_expressive_names;
pub(crate) mod numbers;
mod patterns;
pub(crate) mod single_imports;
mod underscores;

use crate::tokens::Scope;
use crate::work::metered;
use crate::{Config, Lint, source};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;
use std::rc::Rc;

/// What the lints of [`idioms`] get wrong, which [`Lint::gap`] says.
pub(crate) use idioms::gap;

/// What takes a finding: the lint, the node whose attributes set its level, where clippy points, and what it says.
type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, TextSize, Cow<'static, str>) + 'a;

/// The macro call that a tree of arguments is from, and where that call is.
#[derive(Clone, Copy)]
struct Place<'a> {
    call: &'a SyntaxNode,
    /// The call around that one, when it is in arguments too.
    outside: Option<&'a Place<'a>>,
    /// Which argument of the call is a format string.
    format: Option<usize>,
    /// How many calls are around that one.
    depth: usize,
}

/// Run every lint of this module on `node` itself, and on what is in it when it is a call of one of std's macros.
pub(crate) fn lint(
    node: &SyntaxNode,
    config: &Config,
    own: &arguments::OwnMacros<'_>,
    report: &mut dyn FnMut(Lint, &SyntaxNode, TextSize, String, &Scope),
) {
    let mut sink =
        |lint, at: &SyntaxNode, start, message: Cow<'static, str>| report(lint, at, start, message.into_owned(), &Scope::default());
    if node.kind() != SyntaxKind::MACRO_CALL {
        check(node, config, None, &mut sink);
    } else if let Some((name, tree)) = arguments::name_and_tree(node) {
        metered("nonstandard_macro_braces", || macro_calls::braces(node, &name, &tree, config, &mut sink));
        arguments::check(node, &name, &tree, config, own, None, &mut |lint, start, message, attrs| {
            let test = attrs.iter().any(|a| source::is_test_attr(a));
            let mut scope = Scope::default();
            scope.attrs = Rc::new(attrs);
            scope.test = test;
            report(lint, node, start, message.into_owned(), &scope);
        });
    }
}

/// Run the lints on `node` itself. `outside` is the macro call whose arguments `node` is in.
fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    metered("flow", || flow::check(node, config, outside, sink));
    idioms::check(node, config, outside, sink);
    crate::work::metered("branches", || branches::check(node, config, outside, sink));
    crate::work::metered("docs", || docs::check(node, config, outside, sink));
    crate::work::metered("imports", || imports::check(node, config, outside, sink));
    crate::work::metered("item_lints", || item_lints::check(node, config, outside, sink));
    crate::work::metered("lifetimes", || lifetimes::check(node, config, outside, sink));
    crate::work::metered("non_expressive_names", || non_expressive_names::check(node, config, outside, sink));
    crate::work::metered("numbers", || numbers::check(node, config, outside, sink));
    match node.kind() {
        K::SOURCE_FILE if outside.is_none() => metered("single_imports", || single_imports::check(node, sink)),
        K::LITERAL => metered("literals", || literals::check(node, config, outside, sink)),
        K::DOC_COMMENT => metered("tabs_in_doc_comments", || items::tabs(node, sink)),
        K::CALL_EXPR | K::METHOD_CALL_EXPR | K::PAREN_EXPR => metered("expressions", || expressions::check(node, outside, sink)),
        K::ARRAY_EXPR => metered("formatting", || formatting::check(node, outside, sink)),
        K::BIN_EXPR | K::IF_EXPR => {
            metered("expressions", || expressions::check(node, outside, sink));
            metered("formatting", || formatting::check(node, outside, sink));
        }
        K::RANGE_EXPR | K::RANGE_PAT => metered("almost_complete_range", || patterns::almost_complete_range(node, sink)),
        K::IDENT_PAT | K::SLICE_PAT | K::TUPLE_PAT | K::TUPLE_STRUCT_PAT | K::RECORD_PAT => {
            metered("patterns", || patterns::check(node, sink));
        }
        K::LET_STMT => {
            metered("let_with_type_underscore", || items::underscore_type(node, sink));
            metered("underscores", || underscores::check(node, outside, sink));
        }
        K::MATCH_ARM | K::PARAM => metered("underscores", || underscores::check(node, outside, sink)),
        K::TYPE_PARAM => metered("builtin_type_shadow", || items::builtin_type_shadow(node, sink)),
        K::SELF_PARAM => metered("needless_arbitrary_self_type", || items::arbitrary_self_type(node, sink)),
        K::MACRO_RULES | K::MACRO_DEF => {
            metered("macro_definitions", || macro_calls::definition(node, config, sink));
            item(node, sink);
        }
        K::FN => {
            metered("multiple_bound_locations", || items::bound_locations(node, sink));
            item(node, sink);
        }
        K::CONST | K::STATIC => {
            metered("redundant_static_lifetimes", || items::static_lifetimes(node, config, sink));
            item(node, sink);
        }
        K::USE => {
            metered("unsafe_removed_from_name", || items::unsafe_removed(node, sink));
            item(node, sink);
        }
        K::ENUM | K::EXTERN_BLOCK | K::EXTERN_CRATE | K::IMPL | K::MODULE | K::STRUCT | K::TRAIT | K::TYPE_ALIAS | K::UNION => {
            item(node, sink);
        }
        _ => {}
    }
}

/// The lints on any item.
fn item(node: &SyntaxNode, sink: &mut Sink<'_>) {
    metered("needless_pub_self", || items::pub_self(node, sink));
    metered("empty_lines", || empty_lines::check(node, sink));
}

/// Is `lint` one of the doc lints, which read the docs of a node and its attributes together?
pub(crate) fn is_doc_lint(lint: Lint) -> bool {
    matches!(
        lint,
        Lint::DocMarkdown
            | Lint::DocLazyContinuation
            | Lint::DocOverindentedListItems
            | Lint::DocNestedRefdefs
            | Lint::DocLinkWithQuotes
            | Lint::DocBrokenLink
            | Lint::EmptyDocs
    )
}

/// Does a token of `node` satisfy `wanted`, given its kind as a number (`SyntaxKind::X as u16`) and its text? It looks in the
/// green tree, which allocates nothing: a lint that has something to say only where a word or a sign is written asks here
/// first, and the walk that would make a tree of nodes is for the few places that have it.
pub(super) fn any_token(node: &SyntaxNode, wanted: impl Fn(u16, &str) -> bool) -> bool {
    let green = node.green();
    let mut stack = vec![green.children()];
    while let Some(children) = stack.last_mut() {
        match children.next() {
            Some(NodeOrToken::Node(child)) => stack.push(child.children()),
            Some(NodeOrToken::Token(token)) => {
                if wanted(token.kind().0, token.text()) {
                    return true;
                }
            }
            None => {
                stack.pop();
            }
        }
    }
    false
}

/// The first token before `node` that is no whitespace.
fn before(node: &SyntaxNode) -> Option<SyntaxToken> {
    std::iter::successors(node.first_token()?.prev_token(), SyntaxToken::prev_token).find(|t| t.kind() != SyntaxKind::WHITESPACE)
}

/// The first token after `node` that is no whitespace.
fn after(node: &SyntaxNode) -> Option<SyntaxToken> {
    std::iter::successors(node.last_token()?.next_token(), SyntaxToken::next_token).find(|t| t.kind() != SyntaxKind::WHITESPACE)
}

/// What is written between two children of one node.
fn between(first: &SyntaxNode, second: &SyntaxNode) -> String {
    let next = std::iter::successors(first.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
    let mut out = String::new();
    for element in next.take_while(|e| e.as_node() != Some(second)) {
        match element {
            NodeOrToken::Node(node) => out.push_str(&node.text().to_string()),
            NodeOrToken::Token(token) => out.push_str(token.text()),
        }
    }
    out
}

/// `r#type` is the name `type`.
fn bare(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// The lints of this module in the tests of its files.
#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    /// Where (line and column, from 1) and what `lint` finds in `text`.
    pub(super) fn found(lint: Lint, text: &str) -> Vec<(u32, u32, String)> {
        let mut config = Config::default();
        for &other in Lint::ALL {
            config.set(other, Level::Allow);
        }
        config.set(lint, Level::Warn);
        lint_source(text, &config).into_iter().map(|f| (f.line, f.column, f.message)).collect()
    }

    /// The places alone.
    pub(super) fn places(lint: Lint, text: &str) -> Vec<(u32, u32)> {
        found(lint, text).into_iter().map(|(line, column, _)| (line, column)).collect()
    }

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "/// a\tb\n\n#[inline]\npub(self) fn f<u8: A>(self: &Self, _1: &'static u8) where u8: B { if ((a)) {} else {} if b {} g((1_23_456, 0xaB)); a =- 1 &- 2; [1\n- 2]; let (a @ _, _, ..): _ = \"\\033\"; 'a'..'z'; vec!((a), b << 1 + 1); m!(); use a::unsafe_b as c; macro_rules! m { () => { crate::a; vec!() } } }\n";
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        assert!(lint_source(src, &config).len() > 15);
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &config);
            let _ = lint_source(&src[end..], &config);
        }
    }
}
