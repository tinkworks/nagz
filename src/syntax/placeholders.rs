//! `literal_string_with_formatting_args` of clippy's `nursery` group: a string that is written as one for `format!`, where nothing formats it.
//!
//! Ported from clippy's file of its name (rust-clippy at `rust-1.100.0`), with what it does by accident: where it looks for the end of a name before
//! a `:` it counts from another place than for its start, so that in the first characters of a string any name will do, or a shorter one is looked up.

use super::arguments::is_format_string;
use super::constructs::is_checked;
use super::idioms::around;
use super::idioms::format_string::holes;
use super::scan::wanted;
use super::shadowing::is_binding;
use super::{Place, Sink, any_token, bare};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::LiteralStringWithFormattingArgs];

const LINT: Lint = Lint::LiteralStringWithFormattingArgs;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::LITERAL
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !wanted(LINT) {
        return;
    }
    // Its green tree first: most strings have no brace.
    if !node.green().children().next().is_some_and(|c| c.as_token().is_some_and(|t| t.text().contains('{'))) {
        return;
    }
    let Some(token) = node.first_token().filter(|t| t.kind() == SyntaxKind::STRING && t.text().contains('{')) else { return };
    let Some(string) = ast::String::cast(token.clone()) else { return };
    let Ok(value) = string.value() else { return };
    let found = placeholders(&value);
    if found.is_empty() || is_no_expression(node) || is_format_string(node, outside) || !is_checked(node, config, outside) {
        return;
    }
    let mut names = None;
    let mut is_a_name = |name: &str| names.get_or_insert_with(|| Names::of(node, outside)).as_ref().is_some_and(|n| n.have(name));
    let mut said = found.iter().filter(|p| p.name.is_none_or(&mut is_a_name)).map(|p| p.start);
    let Some(first) = said.next() else { return };
    // Clippy has it in the function's MIR: a constant has none.
    if !Names::of(node, outside).is_some_and(|n| n.is_a_function) {
        return;
    }
    let message = if said.next().is_some() {
        "these look like formatting arguments but are not part of a formatting macro"
    } else {
        "this looks like a formatting argument but it is not part of a formatting macro"
    };
    // Where it is in the value, taken for where it is in the text, whatever is escaped before it.
    let text = token.text();
    let quote = text.find('"').unwrap_or(0) + 1;
    let at = (0..=(quote + first).min(text.len())).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    let start = token.text_range().start() + TextSize::try_from(at).unwrap_or_default();
    sink(LINT, node, start, message.into());
}

/// May the string `text` have something that looks like a placeholder, a name or a `:` after a brace? It only looks at the text: this is asked of each
/// string in the arguments of a macro of std's.
pub(super) fn may_matter(text: &str) -> bool {
    let may_be_one = |after: &str| after.trim_start().starts_with(|c: char| c == ':' || c == '_' || c.is_alphanumeric());
    text.match_indices('{').any(|(at, _)| may_be_one(&text[at + 1..]))
}

/// Has the string `token` something that looks like a placeholder? Code in a string has braces too, and is no format string.
pub(super) fn has_one(token: &SyntaxToken) -> bool {
    let value = ast::String::cast(token.clone());
    value.is_some_and(|s| s.value().is_ok_and(|v| !placeholders(&v).is_empty()))
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    wanted(LINT)
}

/// Is the literal `node` a pattern, or in an attribute?
fn is_no_expression(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| ast::Pat::can_cast(p.kind()) || ast::Meta::can_cast(p.kind()))
}

/// What looks like a placeholder.
struct Placeholder<'a> {
    /// Where its `{` is, in bytes.
    start: usize,
    /// The variable that must be there.
    name: Option<&'a str>,
}

/// What clippy takes for placeholders in `value`; nothing where that depends on how rustc goes on after an error.
fn placeholders(value: &str) -> Vec<Placeholder<'_>> {
    let (starts, refused) = holes(value);
    let bytes: Vec<usize> = value.char_indices().map(|(at, _)| at).collect();
    if refused.is_some_and(|at| bytes.get(at).is_some_and(|&at| value[at..].contains('{'))) {
        return Vec::new();
    }
    starts.into_iter().filter_map(|start| placeholder(value, *bytes.get(start)?)).collect()
}

fn placeholder(value: &str, start: usize) -> Option<Placeholder<'_>> {
    // `\u{0052}` in a raw string.
    if start > 1 && value[..start].ends_with("\\u") {
        return None;
    }
    let inside = start + 1;
    if value[inside..].trim_start().starts_with('}') {
        return None;
    }
    let end = inside + value[inside..].find('}')?;
    let colon = value[inside..end].find(':');
    // Clippy's own slip: the end is counted from the brace where there is a colon, and from the start of the string where there is none.
    let name = value.get(inside..colon.unwrap_or(end)).filter(|name| is_ident(name));
    if name.is_none() && colon.is_none() {
        return None;
    }
    Some(Placeholder { start, name })
}

fn is_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic()) && chars.all(|c| c == '_' || c.is_alphanumeric())
}

/// Where the variables are that the function or closure around a node has.
struct Names {
    /// The trees to look at: the function's, and that of a macro's arguments in it.
    trees: Vec<SyntaxNode>,
    /// It is a closure, which has those of the function around it that it uses.
    is_a_closure: bool,
    is_a_function: bool,
}

impl Names {
    fn of(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<Names> {
        let above = around(node, outside);
        let at = above.iter().position(is_a_body)?;
        let body = &above[at];
        let is_a_closure = matches!(body.kind(), SyntaxKind::CLOSURE_EXPR | SyntaxKind::BLOCK_EXPR);
        let is_a_function = body.kind() == SyntaxKind::FN || (is_a_closure && !is_const(body));
        let mut trees = vec![body.clone()];
        let own = node.ancestors().last()?;
        if outside.is_some() && !body.ancestors().any(|a| a == own) {
            trees.push(own);
        }
        Some(Names { trees, is_a_closure, is_a_function })
    }

    fn have(&self, name: &str) -> bool {
        self.trees.iter().any(|tree| self.are_in(tree, name))
    }

    /// Does `tree` bind `name`, outside of the functions and closures in it?
    fn are_in(&self, tree: &SyntaxNode, name: &str) -> bool {
        // Most say no by their words.
        if !any_token(tree, |_, text| bare(text) == name) {
            return false;
        }
        let mut stack = vec![tree.clone()];
        while let Some(node) = stack.pop() {
            crate::work::step(1);
            let binds = match node.kind() {
                SyntaxKind::IDENT_PAT => ast::IdentPat::cast(node.clone())
                    .is_some_and(|pat| pat.name().is_some_and(|n| bare(n.text()) == name) && is_binding(&pat, None)),
                SyntaxKind::SELF_PARAM => name == "self",
                _ => false,
            };
            if binds {
                return true;
            }
            stack.extend(counted(node.children()).filter(|n| !is_a_body(n)));
        }
        self.is_a_closure && is_captured(tree, name)
    }
}

/// Does the closure `tree` use all of the variable `name` of the function around it, in a closure in it too?
fn is_captured(tree: &SyntaxNode, name: &str) -> bool {
    let is_it = |p: &ast::PathExpr| p.path().and_then(|p| p.as_single_name_ref()).is_some_and(|n| bare(n.text()) == name);
    // One field of it alone has another name there.
    let is_whole = |p: &ast::PathExpr| p.syntax().parent().is_none_or(|p| p.kind() != SyntaxKind::FIELD_EXPR);
    if !counted(tree.descendants()).filter_map(ast::PathExpr::cast).any(|p| is_it(&p) && is_whole(&p)) {
        return false;
    }
    // Up to the function itself, whose other closures say nothing.
    let binds = |n: &SyntaxNode| ast::IdentPat::cast(n.clone()).is_some_and(|p| p.name().is_some_and(|n| bare(n.text()) == name));
    let function = tree.ancestors().skip(1).find(|n| matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CONST | SyntaxKind::STATIC));
    function.is_some_and(|f| {
        let has_self = || name == "self" && counted(f.descendants()).any(|n| n.kind() == SyntaxKind::SELF_PARAM);
        counted(f.descendants()).any(|n| binds(&n) && !n.ancestors().any(|a| a == *tree)) || has_self()
    })
}

/// Has `node` a body of its own: is it a function, a closure, an `async` block or a constant?
fn is_a_body(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    match node.kind() {
        K::FN | K::CLOSURE_EXPR | K::CONST | K::STATIC | K::CONST_ARG | K::VARIANT => true,
        K::BLOCK_EXPR => ast::BlockExpr::cast(node.clone())
            .is_some_and(|b| b.async_token().is_some() || b.gen_token().is_some() || b.const_token().is_some()),
        _ => false,
    }
}

fn is_const(node: &SyntaxNode) -> bool {
    ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.const_token().is_some())
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a string that rustc's reader of format strings refuses has a finding for what is before the error, and none if more braces follow; a variable that a closure uses in a macro's \
     arguments alone, or one field at a time, or that a macro writes, is missed, and so is a string that a macro's definition writes or that is in the arguments of one that isn't std's, but for a function that is all in them, and one in code under a `cfg` \
     that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    const LINT: Lint = Lint::LiteralStringWithFormattingArgs;

    /// The columns in `f(x: u8, long: u8)` with the text `value`, from the quote on.
    fn of(value: &str) -> Vec<u32> {
        places(LINT, &format!("fn f(y: u8, long: u8) {{\ng({value}); }}")).into_iter().map(|(_, column)| column - 2).collect()
    }

    #[test]
    fn a_string_with_the_name_of_a_variable_is_found() {
        for (value, at) in [
            ("\"{y}\"", 2),
            ("\"é{y}\"", 3),
            ("\"a {} {y}\"", 7),
            ("\"{:?}\"", 2),
            ("\"{z:?}\"", 2),
            ("\"{{{y}}}\"", 4),
            ("r#\"{y}\"#", 4),
            ("\"\\t\\t{y}\"", 4),
            ("\"ab {long:?}\"", 5),
            ("\"{y:?} {\"", 2),
            ("\"{0:?}\"", 2),
        ] {
            assert_eq!(of(value), [at], "{value}");
        }
        for value in [
            "\"{}\"",
            "\"{ }\"",
            "\"{z}\"",
            "\"{0}\"",
            "\"{{y}}\"",
            "\"{y \"",
            "\"{long:?}\"",
            "r\"\\u{y}\"",
            "\"} {y}\"",
            "\"\\u{41}\"",
            "b\"{y}\"",
            "c\"{y}\"",
            "\"{long.a}\"",
        ] {
            assert_eq!(of(value), [0; 0], "{value}");
        }
        let one = "this looks like a formatting argument but it is not part of a formatting macro".to_string();
        let more = "these look like formatting arguments but are not part of a formatting macro".to_string();
        assert_eq!(found(LINT, "fn f(y: u8) { \"{y}\"; \"{y}{y}\"; }"), [(1, 16, one), (1, 23, more)]);
    }

    #[test]
    fn the_variables_are_those_of_the_function() {
        for (text, count) in [
            ("fn f() { \"{a}\"; let a = 1; }", 1),
            ("fn f() { { let a = 1; } \"{a}\"; }", 1),
            ("fn f(S { a, .. }: S) { \"{a}\"; }", 1),
            ("fn f(self) { \"{self}\"; }", 1),
            ("async fn f(a: u8) { \"{a}\"; }", 1),
            ("fn f() { |a| \"{a}\"; }", 1),
            ("fn f(a: u8) { || { a; \"{a}\" }; }", 1),
            ("fn f(a: u8) { || { || a; \"{a}\" }; }", 1),
            ("fn f(a: u8) { || \"{a}\"; }", 0),
            ("fn f(a: u8) { || { a.b; \"{a}\" }; }", 0),
            ("fn f() { |a| 1; \"{a}\"; }", 0),
            ("fn f(a: u8) { fn g() { \"{a}\"; } }", 0),
            ("fn f(a: u8) { const B: &str = \"{a}\"; }", 0),
            ("const B: &str = \"{:?}\";", 0),
            ("fn f() { const { \"{:?}\" }; }", 0),
            ("static B: fn() = || { \"{:?}\"; };", 1),
            ("fn f(a: &str) { match a { \"{a}\" => {} _ => {} } }", 0),
            ("#[doc = \"{:?}\"] fn f() {}", 0),
        ] {
            assert_eq!(places(LINT, text).len(), count, "{text}");
        }
    }

    #[test]
    fn a_format_string_is_none() {
        for (text, count) in [
            ("println!(\"{y}\")", 0),
            ("panic!(\"{y}\")", 0),
            ("assert!(y > 1, \"{y}\")", 0),
            ("println!(\"{}\", \"{y}\")", 1),
            ("assert!(\"{y}\".is_ascii())", 1),
            ("vec![\"{y}\"]", 1),
            ("concat!(\"{y}\", \"a\")", 0),
            ("other!(\"{y}\")", 0),
        ] {
            assert_eq!(places(LINT, &format!("fn f(y: u8) {{ {text}; }}")).len(), count, "{text}");
        }
    }
}
