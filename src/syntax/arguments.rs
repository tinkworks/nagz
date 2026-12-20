//! The arguments of std's macros, as the lints of this module see them.
//!
//! clippy's early passes see a macro's arguments where the macro puts them, with the places they are written at. What
//! another macro does with its tokens isn't known here, so only those of std whose arguments stay expressions are
//! read. They are parsed as a call's arguments, an array or a `match`, in a text whose every token is as far from the
//! next as in the file. Arguments that don't parse as that are left alone.

use super::{Place, bare};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{Edition, NodeOrToken, SourceFile, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::borrow::Cow;

/// What takes a finding in arguments: the lint, where, the message and the attributes above it in the arguments.
type Inner<'a> = dyn FnMut(Lint, TextSize, Cow<'static, str>, Vec<String>) + 'a;

/// What a macro makes of its arguments.
#[derive(Clone, Copy)]
enum Takes {
    /// Expressions, with the index of the format string among them.
    Values(Option<usize>),
    Array,
    /// A value and a pattern, perhaps with a guard.
    Pattern,
}

fn takes(name: &str) -> Option<Takes> {
    Some(match name {
        "dbg" => Takes::Values(None),
        "eprint" | "eprintln" | "format" | "format_args" | "panic" | "print" | "println" | "todo" | "unimplemented" | "unreachable" => {
            Takes::Values(Some(0))
        }
        "assert" | "debug_assert" | "write" | "writeln" => Takes::Values(Some(1)),
        "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne" => Takes::Values(Some(2)),
        "vec" => Takes::Array,
        "assert_matches" | "debug_assert_matches" | "matches" => Takes::Pattern,
        _ => return None,
    })
}

/// How deep one call's arguments may be in another's: each level is parsed again.
const DEEPEST: usize = 8;

/// Where the call around the arguments starts in their text. What is in them starts after it.
const CALL_AT: u32 = 7;

/// Is `node` the call that this put around the arguments of `outside`?
pub(super) fn is_wrapper(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    outside.is_some() && node.text_range().start() == TextSize::from(CALL_AT) && node.kind() == SyntaxKind::CALL_EXPR
}

/// Which of the macro's arguments `node` is, when it is a whole one.
fn index(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<usize> {
    let list = node.parent().filter(|l| l.kind() == SyntaxKind::ARG_LIST)?;
    is_wrapper(&list.parent()?, outside).then(|| list.children().take_while(|n| n != node).count())
}

/// Is `node` a macro's format string, which is no expression when clippy looks?
pub(super) fn is_format_string(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(format) = outside.and_then(|p| p.format) else { return false };
    index(node, outside) == Some(format)
}

/// Is the assignment `node` a named argument, `name = value`?
pub(super) fn is_named(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(format) = outside.and_then(|p| p.format) else { return false };
    index(node, outside).is_some_and(|i| i > format)
}

/// The last name in the path of a macro's `call` and its arguments, with as few nodes as that takes: most calls are
/// of other macros, or have nothing to find.
pub(super) fn name_and_tree(call: &SyntaxNode) -> Option<(SyntaxToken, SyntaxNode)> {
    let tree = call.last_child().filter(|n| n.kind() == SyntaxKind::TOKEN_TREE)?;
    let mut before = std::iter::successors(tree.first_token()?.prev_token(), SyntaxToken::prev_token).filter(|t| !t.kind().is_trivia());
    before.next().filter(|t| t.kind() == SyntaxKind::BANG)?;
    Some((before.next().filter(|t| t.kind() == SyntaxKind::IDENT)?, tree))
}

/// Run the lints on what is in the arguments of `call`.
pub(super) fn check(
    call: &SyntaxNode,
    name: &SyntaxToken,
    tree: &SyntaxNode,
    config: &Config,
    outside: Option<&Place<'_>>,
    sink: &mut Inner<'_>,
) {
    let depth = outside.map_or(0, |p| p.depth + 1);
    let Some(takes) = takes(bare(name.text())) else { return };
    let Some(path) = ast::MacroCall::cast(call.clone()).and_then(|m| m.path()) else { return };
    let of_std = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "alloc" | "::std" | "::core"));
    if !of_std || depth >= DEEPEST || !may_find(tree) {
        return;
    }
    let Some((root, shift)) = parse(tree, takes) else { return };
    let format = if let Takes::Values(format) = takes { format } else { None };
    let place = Place { call, outside, format, depth };
    let opens = tree.text_range().start();
    let in_file = |at: TextSize| Some(opens + at.checked_sub(shift)?);
    for node in root.descendants() {
        super::check(&node, config, Some(&place), &mut |lint, at, start, message| {
            if let Some(start) = in_file(start) {
                sink(lint, start, message, attrs(at));
            }
        });
        if node.kind() == SyntaxKind::MACRO_CALL
            && let Some((name, tree)) = name_and_tree(&node)
        {
            check(&node, &name, &tree, config, Some(&place), &mut |lint, start, message, inner| {
                if let Some(start) = in_file(start) {
                    let mut above = attrs(&node);
                    above.extend(inner);
                    sink(lint, start, message, above);
                }
            });
        }
    }
}

/// The attributes on `node` and what is around it, outermost first.
fn attrs(node: &SyntaxNode) -> Vec<String> {
    let mut chain: Vec<SyntaxNode> = node.ancestors().collect();
    chain.reverse();
    chain.iter().flat_map(own_attrs).collect()
}

/// The arguments' tree, and how far a token's place in it is from its place after `tree`'s start.
fn parse(tree: &SyntaxNode, takes: Takes) -> Option<(SyntaxNode, TextSize)> {
    let text = tree.text().to_string();
    let inside = text.get(1..text.len().checked_sub(1)?)?;
    // The same column as in the file, which a lint compares.
    let column = " ".repeat(column(&tree.first_token()?));
    let (before, inside, after) = match takes {
        Takes::Values(_) => (format!("fn f(){{f\n{column}("), Cow::Borrowed(inside), ")}"),
        Takes::Array => (format!("fn f(){{\n{column}["), Cow::Borrowed(inside), "]}"),
        Takes::Pattern => {
            let comma = only_comma(tree)?;
            let at = usize::from(comma.text_range().start() - tree.text_range().start()).checked_sub(1)?;
            let mut inside = inside.to_string();
            inside.replace_range(at..=at, "{");
            // A comma at the end, perhaps.
            let end = inside.trim_end().len();
            if inside[..end].ends_with(',') {
                inside.replace_range(end - 1..end, " ");
            }
            (format!("fn f(){{match\n{column} "), Cow::Owned(inside), "=>{}}}")
        }
    };
    let shift = TextSize::of(before.as_str()) - TextSize::from(1);
    let parse = SourceFile::parse(&format!("{before}{inside}{after}"), Edition::Edition2024);
    parse.errors().is_empty().then(|| (parse.syntax_node(), shift))
}

/// How many characters are before `token` on its line.
pub(super) fn column(token: &SyntaxToken) -> usize {
    let mut count = 0;
    for t in std::iter::successors(token.prev_token(), SyntaxToken::prev_token) {
        match t.text().rsplit_once('\n') {
            Some((_, line)) => return count + line.chars().count(),
            None => count += t.text().chars().count(),
        }
    }
    count
}

/// The first comma directly in `tree`, when nothing but space follows any other.
fn only_comma(tree: &SyntaxNode) -> Option<SyntaxToken> {
    let mut commas = tree.children_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| t.kind() == SyntaxKind::COMMA);
    let first = commas.next()?;
    let at_the_end = |t: SyntaxToken| {
        let next = std::iter::successors(t.next_sibling_or_token(), SyntaxElement::next_sibling_or_token);
        next.skip_while(|e| e.kind() == SyntaxKind::WHITESPACE).eq(tree.last_child_or_token())
    };
    commas.all(at_the_end).then_some(first)
}

/// Can there be a finding in `tree`? Most arguments have none, and those aren't parsed. It may say yes for nothing.
fn may_find(tree: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let (mut shift, mut arithmetic, mut at_least, mut one, mut rest, mut wild) = (false, false, false, false, false, false);
    // `=`s that assign, and `&`s and `|`s between two values: tokens here are one character, so `==` is two of them.
    let (mut binds, mut equals, mut bits, mut counted) = (false, 0, 0, false);
    // The token before, and the one before that is no space.
    let (mut last, mut solid) = (K::EOF, K::EOF);
    let mut new_line = false;
    for token in tree.descendants_with_tokens().filter_map(NodeOrToken::into_token).skip(1) {
        let (kind, text) = (token.kind(), token.text());
        // A `&`, `*` or `-` after a value is an operator of two sides.
        let infix = is_value_s_end(solid);
        let found = match kind {
            K::INT_NUMBER | K::FLOAT_NUMBER => {
                one |= text.trim_start_matches(['0', 'x', '_', 'b', 'o']).starts_with('1');
                super::literals::is_odd(text)
            }
            K::STRING | K::BYTE_STRING | K::C_STRING => text.match_indices("\\0").any(|(at, _)| super::literals::is_octal(text, at + 2)),
            K::CHAR | K::BYTE => matches!(solid, K::DOT2 | K::DOT),
            K::L_PAREN if solid == K::L_PAREN => token.parent().is_some_and(|t| closes(&t) == Some(K::R_PAREN)),
            // An `else` that is empty or ends its line, and an `if` or a block on the line where another ended.
            K::L_CURLY if solid == K::ELSE_KW => next_solid(&token) == Some(K::R_CURLY),
            K::L_CURLY | K::IF_KW if solid == K::R_CURLY => !new_line,
            K::WHITESPACE if last == K::ELSE_KW => text.contains('\n'),
            K::AT | K::CONST_KW | K::FN_KW | K::STATIC_KW | K::THIN_ARROW | K::USE_KW => true,
            K::IDENT => text == "option_env" || text.bytes().all(|b| b == b'_' || b.is_ascii_digit()),
            // `&&` at the start of a line, and a closure's `->`.
            K::AMP | K::AMP2 if infix && new_line => true,
            K::R_ANGLE if last == K::MINUS => true,
            // `a =- b` and `a &&- b`, and a `-` or a `*` that starts a line.
            K::MINUS | K::STAR | K::BANG if is_operator(last) || (infix && new_line) => true,
            _ => {
                binds |= kind == K::LET_KW;
                wild |= kind == K::UNDERSCORE;
                rest |= kind == K::DOT2 || (kind == K::DOT && last == K::DOT);
                at_least |= matches!(kind, K::LTEQ | K::GTEQ) || (kind == K::EQ && matches!(last, K::L_ANGLE | K::R_ANGLE));
                match kind {
                    K::EQ | K::R_ANGLE if last == K::EQ => equals -= 1,
                    K::EQ if last != K::BANG && !is_operator(last) => equals += 1,
                    K::AMP | K::PIPE if last == kind => bits -= i32::from(counted),
                    K::AMP | K::PIPE => bits += i32::from(infix),
                    _ => {}
                }
                shift |= matches!(kind, K::SHL | K::SHR | K::CARET) || (matches!(kind, K::L_ANGLE | K::R_ANGLE) && last == kind);
                arithmetic |= infix && matches!(kind, K::PLUS | K::SLASH | K::PERCENT | K::MINUS | K::STAR);
                false
            }
        };
        if found || ((shift || bits > 0) && arithmetic) || (at_least && one) || ((rest || binds) && wild) || equals > 1 {
            return true;
        }
        counted = infix && last != kind;
        last = kind;
        if kind == K::WHITESPACE {
            new_line |= text.contains('\n');
        } else if kind != K::COMMENT {
            solid = kind;
            new_line = false;
        }
    }
    false
}

/// The first token after `token` that is no space.
fn next_solid(token: &SyntaxToken) -> Option<SyntaxKind> {
    std::iter::successors(token.next_token(), SyntaxToken::next_token).map(|t| t.kind()).find(|k| *k != SyntaxKind::WHITESPACE)
}

/// The first token after the node that is no space.
fn closes(node: &SyntaxNode) -> Option<SyntaxKind> {
    next_solid(&node.last_token()?)
}

/// Can a value end with the token?
fn is_value_s_end(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    kind.is_literal() || matches!(kind, K::IDENT | K::QUESTION | K::R_BRACK | K::R_CURLY | K::R_PAREN | K::SELF_KW)
}

/// Can the token end an operator of two sides?
fn is_operator(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::EQ
            | K::EQ2
            | K::NEQ
            | K::LTEQ
            | K::GTEQ
            | K::L_ANGLE
            | K::R_ANGLE
            | K::SHL
            | K::SHR
            | K::AMP
            | K::AMP2
            | K::PIPE
            | K::PIPE2
            | K::CARET
            | K::PLUS
            | K::MINUS
            | K::STAR
            | K::SLASH
            | K::PERCENT
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::{Config, Level, Lint, lint_source};

    #[test]
    fn a_place_in_arguments_is_the_file_s() {
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() {\n  assert_eq!(a,\n   01, \"é\", 02); }"), [(3, 4), (3, 13)]);
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() { println!(\"é {}\", format!(\"{}\", vec![1, 01])); }"), [(1, 49)]);
        assert_eq!(places(Lint::RedundantPattern, "fn f() { assert!(matches!(v, Some(a @ _),)); }"), [(1, 35)]);
        assert_eq!(places(Lint::ZeroPrefixedLiteral, "fn f() { vec![01; 02]; std::assert!(03 == 1); }"), [(1, 15), (1, 19), (1, 37)]);
    }

    #[test]
    fn a_macro_that_isn_t_std_s_is_left_alone() {
        for text in ["m!(01)", "my::vec![01]", "stringify!(01)", "quote!(01)", "concat!(01)", "matches!(a, 01, 02)", "assert!(01 =>)"] {
            assert_eq!(places(Lint::ZeroPrefixedLiteral, &format!("fn f() {{ {text}; }}")), [], "{text}");
        }
    }

    #[test]
    fn a_format_string_and_a_named_argument_are_the_macro_s() {
        let octal = |text: &str| places(Lint::OctalEscapes, &format!("fn f() {{ {text}; }}")).len();
        assert_eq!(octal(r#"println!("\033[0m")"#), 0);
        assert_eq!(octal(r#"assert_eq!(a, "\033", "\033{}", "\033")"#), 2);
        assert_eq!(octal(r#"write!("\033", "\033")"#), 1);
        let assigned = |text: &str| places(Lint::SuspiciousAssignmentFormatting, &format!("fn f() {{ {text}; }}")).len();
        assert_eq!(assigned(r#"println!("{a}", a =-1)"#), 0);
        assert_eq!(assigned(r#"println!("{a}", a = { b =-1 })"#), 1);
        assert_eq!(assigned("dbg!(a =-1)"), 1);
    }

    #[test]
    fn an_attribute_in_arguments_sets_a_level() {
        let mut config = Config::default();
        config.set(Lint::ZeroPrefixedLiteral, Level::Warn);
        let text = "fn f() { assert!({ #[allow(clippy::complexity)] let a = vec![01]; let b = vec![01]; a == b }); }";
        assert_eq!(lint_source(text, &config).into_iter().filter(|f| f.lint == Lint::ZeroPrefixedLiteral).count(), 1);
    }

    #[test]
    fn no_arguments_make_it_panic() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        let tokens = [
            "(", ")", "[", "]", "{", "}", ",", ";", "=>", "((a))", "_", "..", "@", "if", "else", "é", "// é\n", "\"", "'z'", "=-", "01",
            "fn",
        ];
        for name in ["assert", "dbg", "matches", "println", "vec"] {
            for a in tokens {
                for b in tokens {
                    let _ = lint_source(&format!("fn f() {{ {name}!({a} {b} 01, {a}); }}"), &config);
                    let _ = lint_source(&format!("{name}!{a}{b}"), &config);
                }
            }
        }
    }
}
