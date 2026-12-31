//! The suggestions on literals, comments, attributes and a whole `use`.

use super::sugg::{peel_parens, with_parens};
use super::{Applicability, At, Suggestion, edit, span, sure, unsure};
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList, HasAttrs};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use unicode_normalization::UnicodeNormalization as _;

/// The literal that the finding is at, but a raw one, in which nothing can be escaped. One on a whole `dbg!` has none.
fn literal(at: &At<'_>) -> Option<SyntaxToken> {
    at.token().filter(|t| matches!(t.kind(), SyntaxKind::STRING | SyntaxKind::CHAR) && !t.text().starts_with('r'))
}

const REPLACE: &str = "consider replacing the string with";

/// The characters that nothing shows, as escapes.
pub(super) fn invisible(at: &At<'_>) -> Option<Suggestion> {
    let token = literal(at)?;
    let new = token.text().replace('\u{200B}', "\\u{200B}").replace('\u{ad}', "\\u{AD}").replace('\u{2060}', "\\u{2060}");
    sure(REPLACE, vec![edit(token.text_range(), new)])
}

/// Every character that isn't ASCII, as an escape.
pub(super) fn non_ascii(at: &At<'_>) -> Option<Suggestion> {
    let token = literal(at)?;
    // Whether clippy composes them first is up to the level of `unicode_not_nfc` there.
    if token.text().nfc().ne(token.text().chars()) {
        return None;
    }
    let escaped = |c: char| if c.is_ascii() { c.to_string() } else { c.escape_unicode().to_string() };
    sure(REPLACE, vec![edit(token.text_range(), token.text().chars().map(escaped).collect::<String>())])
}

/// The composed characters.
pub(super) fn composed(at: &At<'_>) -> Option<Suggestion> {
    let token = at.token().filter(|t| matches!(t.kind(), SyntaxKind::STRING | SyntaxKind::CHAR))?;
    sure(REPLACE, vec![edit(token.text_range(), token.text().nfc().collect::<String>())])
}

/// `concat!("a")` as `"a"`.
pub(super) fn concat(at: &At<'_>) -> Option<Suggestion> {
    let next = |t: &SyntaxToken| std::iter::successors(t.next_token(), SyntaxToken::next_token).find(|t| !t.kind().is_trivia());
    let name = at.token()?;
    // `println!` puts a line's end in the text that it is given, and clippy has it with that.
    if name.parent().is_some_and(|p| p.kind() == SyntaxKind::TOKEN_TREE) {
        return None;
    }
    let bang = next(&name).filter(|t| t.kind() == SyntaxKind::BANG)?;
    let tree = next(&bang)?.parent().and_then(ast::TokenTree::cast)?;
    let is_part =
        |t: &SyntaxToken| !t.kind().is_trivia() && !matches!(t.kind(), SyntaxKind::L_PAREN | SyntaxKind::R_PAREN | SyntaxKind::COMMA);
    let mut parts = tree.syntax().children_with_tokens().filter(|e| e.as_token().is_none_or(is_part));
    let (Some(NodeOrToken::Token(one)), None) = (parts.next(), parts.next()) else { return None };
    let value = match one.kind() {
        SyntaxKind::TRUE_KW | SyntaxKind::FALSE_KW => one.text().to_string(),
        SyntaxKind::STRING => ast::String::cast(one)?.value().ok()?.to_string(),
        SyntaxKind::CHAR => ast::Char::cast(one)?.value().ok()?.to_string(),
        SyntaxKind::INT_NUMBER => ast::IntNumber::cast(one)?.value().ok()?.to_string(),
        _ => return None,
    };
    sure("replace with", vec![edit(span(at.start, tree.syntax().text_range().end())?, format!("{value:?}"))])
}

fn has_docs(item: &SyntaxNode) -> bool {
    item.children().any(|n| n.kind() == SyntaxKind::DOC_COMMENT)
}

/// `#[must_use]`, when it is all that the function has.
pub(super) fn must_use(at: &At<'_>) -> Option<Suggestion> {
    let function = ast::Fn::cast(at.node.clone())?;
    let mut attrs = function.attrs();
    let (attr, None) = (attrs.next()?, attrs.next()) else { return None };
    if has_docs(function.syntax()) {
        return None;
    }
    let range = attr.syntax().text_range();
    sure("remove the attribute", vec![edit(range, "")])
}

/// `use a;`, where the whole item is that.
pub(super) fn import(at: &At<'_>) -> Option<Suggestion> {
    let item = ast::Use::cast(at.node.clone())?;
    // An attribute or a comment of docs would go to the next item.
    if at.start != head_start(item.syntax()) || item.attrs().next().is_some() || has_docs(item.syntax()) {
        return None;
    }
    sure("remove it entirely", vec![edit(span(at.start, item.syntax().text_range().end())?, "")])
}

/// `#[cfg_attr(clippy, allow(clippy::a))]` as `#[allow(clippy::a)]`.
pub(super) fn clippy_cfg(at: &At<'_>) -> Option<Suggestion> {
    let attr = at.outermost::<ast::Attr>()?;
    let is_inner = attr.excl_token().is_some();
    let range = attr.syntax().text_range();
    // One that isn't about clippy's lints alone has a note in the place of the edit.
    if range.start() != at.start {
        return None;
    }
    let ast::Meta::CfgAttrMeta(of) = attr.meta()? else { return None };
    let mut behind = of.metas();
    let (Some(behind), None) = (behind.next(), behind.next()) else { return None };
    let behind = at.source(behind.syntax().text_range());
    sure("replace with", vec![edit(range, format!("#{}[{behind}]", if is_inner { "!" } else { "" }))])
}

/// `-> &str` as `-> &'static str`.
pub(super) fn static_str(at: &At<'_>) -> Option<Suggestion> {
    let ty = at.outermost::<ast::RefType>()?;
    sure("try", vec![edit(ty.syntax().text_range(), "&'static str")])
}

/// `//// a` above an item as `/// a`.
pub(super) fn doc_comments(at: &At<'_>) -> Option<Suggestion> {
    if has_a_bare_return(at) {
        return None;
    }
    let edits = slashes(at)?;
    sure(removing_slashes(edits.len()), edits)
}

/// What clippy says without an edit: a carriage return by itself can't be in a doc comment.
pub(super) fn slashes_with_a_bare_return(at: &At<'_>) -> Option<&'static str> {
    has_a_bare_return(at).then(|| slashes(at).map(|edits| removing_slashes(edits.len())))?
}

fn removing_slashes(lines: usize) -> &'static str {
    if lines == 1 { "make this a doc comment by removing one `/`" } else { "turn these into doc comments by removing one `/`" }
}

fn has_a_bare_return(at: &At<'_>) -> bool {
    let above = at.text.get(usize::from(at.start)..usize::from(head_start(at.node)));
    above.is_some_and(|above| above.replace("\r\n", "").contains('\r'))
}

/// Each of the lines with one `/` less.
fn slashes(at: &At<'_>) -> Option<Vec<super::Edit>> {
    let mut end = at.text[..usize::from(head_start(at.node))].rfind('\n').map_or(0, |n| n + 1);
    let mut edits = Vec::new();
    // The lines above it, up to one that is no comment, attribute or empty.
    while end > 0 {
        let start = at.text[..end - 1].rfind('\n').map_or(0, |n| n + 1);
        let whole = &at.text[start..end];
        let line = whole.trim();
        if !line.is_empty() && !line.starts_with("//") && !line.starts_with("#[") {
            break;
        }
        if let Some(rest) = line.strip_prefix("////").filter(|rest| !rest.starts_with(['/', '!'])) {
            let range = span(TextSize::of(&at.text[..start]), TextSize::of(&at.text[..end]))?;
            edits.push(edit(range, format!("///{rest}{}", if whole.ends_with("\r\n") { "\r\n" } else { "\n" })));
        }
        end = start;
    }
    Some(edits)
}

/// `CStr::from_bytes_with_nul(b"a\0").unwrap()` as `c"a"`.
pub(super) fn c_string(at: &At<'_>) -> Option<Suggestion> {
    let help = "use a `c\"\"` literal";
    let rewritten = |of: &SyntaxNode| {
        let new = format!("c{}", at.source(of.text_range()).trim_start_matches('b'));
        let quote = new.rfind('"')?;
        let text = ["\0", "\\x00", "\\0"].into_iter().find_map(|nul| new[..quote].strip_suffix(nul))?;
        Some(format!("{text}{}", &new[quote..]))
    };
    if ast::Literal::can_cast(at.node.kind()) {
        return unsure(Applicability::HasPlaceholders, help, vec![edit(with_parens(at.node).text_range(), rewritten(at.node)?)]);
    }
    let call = ast::CallExpr::cast(at.node.clone())?;
    let ast::Expr::PathExpr(function) = peel_parens(call.expr()?)? else { return None };
    let function = function.path()?.segment()?.name_ref()?.text().to_string();
    let argument = call.arg_list()?.args().next()?;
    let unwrap = with_parens(call.syntax()).parent().and_then(ast::MethodCallExpr::cast).filter(|m| {
        // Not where the call is an argument, whose parent is a list.
        m.name_ref().is_some_and(|n| matches!(n.text(), "unwrap" | "expect"))
    });
    let (literal, range) = match (function.as_str(), &unwrap) {
        ("from_ptr", _) => {
            let mut e = peel_parens(argument)?;
            let literal = loop {
                e = peel_parens(match e {
                    ast::Expr::CastExpr(c) => c.expr()?,
                    ast::Expr::MethodCallExpr(m) => m.receiver()?,
                    ast::Expr::Literal(l) => break l,
                    _ => return None,
                })?;
            };
            (literal.syntax().clone(), at.node.text_range())
        }
        (_, Some(unwrap)) => (argument.syntax().clone(), unwrap.syntax().text_range()),
        ("from_bytes_with_nul_unchecked", _) => (argument.syntax().clone(), at.node.text_range()),
        _ => return unsure(Applicability::HasPlaceholders, help, vec![edit(at.node.text_range(), rewritten(argument.syntax())?)]),
    };
    // Clippy writes `(b"a\0")` as `c(b"a")`, and a nul in the middle isn't one of a C string's.
    let token = ast::Literal::cast(literal.clone())?.token();
    let value = match token.kind() {
        SyntaxKind::BYTE_STRING => ast::ByteString::cast(token)?.value().ok()?.into_owned(),
        SyntaxKind::STRING => ast::String::cast(token)?.value().ok()?.as_bytes().to_vec(),
        _ => return None,
    };
    (value.iter().position(|&b| b == 0) == value.len().checked_sub(1) && range.start() == at.start)
        .then(|| sure(help, vec![edit(range, rewritten(&literal)?)]))?
}
