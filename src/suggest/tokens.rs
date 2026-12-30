//! The suggestions that a token or an attribute is enough for.

use super::{At, Suggestion, edit, sure};
use crate::syntax::raw_strings::hashes_needed;
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{SyntaxKind, SyntaxToken, TextRange, TextSize};

/// `#[allow(..)]`: the finding is at the name.
pub(super) fn allow_attribute(at: &At<'_>) -> Option<Suggestion> {
    let name = at.token().filter(|t| t.text() == "allow")?;
    sure("replace it with", vec![edit(name.text_range(), "expect")])
}

/// `crate` in an exported macro.
pub(super) fn crate_in_macro(at: &At<'_>) -> Option<Suggestion> {
    let word = at.token().filter(|t| t.text() == "crate")?;
    sure("to reference the macro definition's crate, use", vec![edit(word.text_range(), "$crate")])
}

/// `#[cfg_attr(rustfmt, rustfmt_skip)]`.
pub(super) fn rustfmt_skip(at: &At<'_>) -> Option<Suggestion> {
    let attr = at.outermost::<ast::Attr>()?;
    sure("use", vec![edit(attr.syntax().text_range(), "#[rustfmt::skip]")])
}

/// `feature = "cargo-clippy"`.
pub(super) fn cargo_clippy_feature(at: &At<'_>) -> Option<Suggestion> {
    let feature = at.token().filter(|t| t.text() == "feature")?;
    let mut after = std::iter::successors(feature.next_token(), SyntaxToken::next_token).filter(|t| !t.kind().is_trivia());
    after.next().filter(|t| t.kind() == SyntaxKind::EQ)?;
    let value = after.next().filter(|t| t.kind() == SyntaxKind::STRING)?;
    sure("replace with", vec![edit(TextRange::new(at.start, value.text_range().end()), "clippy")])
}

/// `#[inline]` on a method with no body, and the space after it.
pub(super) fn inline_attribute(at: &At<'_>) -> Option<Suggestion> {
    // One that a `cfg_attr` gives is reported inside of it.
    let attr = at.outermost::<ast::Attr>()?.syntax().text_range();
    let rest = &at.text[usize::from(attr.end())..];
    let space = rest.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n')).unwrap_or(0);
    sure("remove", vec![edit(TextRange::new(attr.start(), attr.end() + TextSize::of(&rest[..space])), "")])
}

/// `pub(..)`, written as `to` makes it of the last name in it.
pub(super) fn visibility(at: &At<'_>, help: &'static str, to: impl Fn(&str) -> String) -> Option<Suggestion> {
    let token = at.token()?;
    let vis = token.parent_ancestors().find_map(ast::Visibility::cast).or_else(|| {
        // The finding is where the item starts, which its visibility does.
        let item = at.node.children().find_map(ast::Visibility::cast)?;
        (item.syntax().text_range().start() == at.start).then_some(item)
    })?;
    let last = vis.visibility_inner()?.path()?.segment()?.syntax().text().to_string();
    sure(help, vec![edit(vis.syntax().text_range(), to(&last))])
}

const SUFFIXES: &[&str] =
    &["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f16", "f32", "f64", "f128"];

/// `1_u8` as `1u8`, and `1u8` as `1_u8`.
pub(super) fn literal_suffix(at: &At<'_>) -> Option<Suggestion> {
    let token = at.token().filter(|t| matches!(t.kind(), SyntaxKind::INT_NUMBER | SyntaxKind::FLOAT_NUMBER))?;
    let text = token.text();
    // In a hexadecimal one `f32` is digits.
    let is_hex = text.starts_with("0x");
    let suffix = SUFFIXES.iter().find(|s| text.ends_with(**s) && !(is_hex && s.starts_with('f')))?;
    let digits = &text[..text.len() - suffix.len()];
    let (help, new) = match digits.strip_suffix('_') {
        Some(digits) => ("remove the underscore", format!("{digits}{suffix}")),
        None => ("add an underscore", format!("{digits}_{suffix}")),
    };
    sure(help, vec![edit(token.text_range(), new)])
}

/// A raw string's token: how long its prefix is, how many `#` it has on a side, what clippy calls it, and its content.
struct Raw {
    range: TextRange,
    prefix: usize,
    hashes: usize,
    called: &'static str,
    content: String,
}

impl Raw {
    fn at(at: &At<'_>) -> Option<Raw> {
        let token = at.token()?;
        let (prefix, called) = match token.kind() {
            SyntaxKind::STRING => ("r", "string"),
            SyntaxKind::BYTE_STRING => ("br", "byte string"),
            SyntaxKind::C_STRING => ("cr", "C string"),
            _ => return None,
        };
        let rest = token.text().strip_prefix(prefix)?;
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        let content = rest.get(hashes + 1..rest.len().checked_sub(hashes + 1)?)?.to_string();
        Some(Raw { range: token.text_range(), prefix: prefix.len(), hashes, called, content })
    }

    /// Without the `#`s after the first `keep` on each side.
    fn without_hashes(&self, keep: usize) -> Option<[TextRange; 2]> {
        let size = |n: usize| TextSize::try_from(n).ok();
        let (first, end) = (self.range.start() + size(self.prefix)?, self.range.end());
        let (keep, all) = (size(keep)?, size(self.hashes)?);
        Some([TextRange::new(first + keep, first + all), TextRange::new(end - all, end - keep)])
    }
}

/// `r"a"` as `"a"`.
pub(super) fn raw_string(at: &At<'_>) -> Option<Suggestion> {
    let raw = Raw::at(at)?;
    let [before, after] = raw.without_hashes(0)?;
    let mut edits = vec![edit(TextRange::new(before.start() - TextSize::of('r'), before.end()), "")];
    if !after.is_empty() {
        edits.push(edit(after, ""));
    }
    sure(format!("use a plain {} literal instead", raw.called), edits)
}

/// `r##"a"##` as `r"a"`, or with as many as it needs.
pub(super) fn raw_string_hashes(at: &At<'_>) -> Option<Suggestion> {
    let raw = Raw::at(at)?;
    let needed = hashes_needed(&raw.content, raw.hashes).max(usize::from(at.config.allow_one_hash_in_raw_strings));
    let (extra, called) = (raw.hashes.checked_sub(needed).filter(|n| *n > 0)?, raw.called);
    let help = match extra {
        _ if needed == 0 => format!("remove all the hashes around the {called} literal"),
        1 => format!("remove one hash from both sides of the {called} literal"),
        n => format!("remove {n} hashes from both sides of the {called} literal"),
    };
    sure(help, raw.without_hashes(needed)?.map(|range| edit(range, "")).to_vec())
}

/// The last name of the macro that a finding of `nonstandard_macro_braces` says.
fn name_of(said: &str) -> Option<&str> {
    let (path, _) = said.strip_prefix("use of irregular braces for `")?.split_once('!')?;
    let name = path.rsplit("::").next()?.trim();
    Some(name.strip_prefix("r#").unwrap_or(name))
}

/// `vec!(a)` as `vec![a]`.
pub(super) fn macro_braces(at: &At<'_>) -> Option<Suggestion> {
    let name = at.token()?;
    let call = ast::MacroCall::cast(at.node.clone());
    let trees = if let Some(call) = &call {
        call.token_tree()
    } else {
        // One in the tokens of a `macro_rules!`.
        let mut after = std::iter::successors(name.next_sibling_or_token(), ra_ap_syntax::SyntaxElement::next_sibling_or_token);
        after.find_map(|e| ast::TokenTree::cast(e.into_node()?))
    };
    let tree = trees?;
    let after = std::iter::successors(tree.syntax().next_sibling_or_token(), ra_ap_syntax::SyntaxElement::next_sibling_or_token)
        .find(|e| !e.kind().is_trivia())
        .map(|e| e.kind());
    let tree = tree.syntax().text_range();
    // A call that is a statement by its braces needs a semicolon without them; and what a block or a file ends in would be another thing with one.
    let mut end = "";
    let is_braced = at.source(tree).starts_with('{');
    // Whether one in a `macro_rules!` is a statement or a value is up to where that is called.
    if call.is_none() && is_braced && after != Some(SyntaxKind::SEMICOLON) {
        return None;
    }
    if call.is_some() && is_braced {
        let around = at.node.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR)?.parent()?;
        let is_unit = matches!(name_of(at.said)?, "print" | "println" | "eprint" | "eprintln");
        let is_last = around.kind() == SyntaxKind::STMT_LIST;
        if is_last && !is_unit {
            return None;
        }
        if is_last || ast::ExprStmt::cast(around).is_some_and(|s| s.semicolon_token().is_none()) {
            end = ";";
        }
    }
    let (open, close) = match crate::syntax::usual_brace(name_of(at.said)?, at.config)? {
        '(' => ('(', ')'),
        '[' => ('[', ']'),
        _ => ('{', '}'),
    };
    let range = TextRange::new(at.start, tree.end());
    let (path, _) = at.source(range).split_once('!')?;
    let inside = at.source(tree);
    let inside = inside.get(1..inside.len().checked_sub(1)?)?;
    sure("consider writing", vec![edit(range, format!("{path}!{open}{inside}{close}{end}"))])
}
