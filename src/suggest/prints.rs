//! The suggestions on the format strings of `print!`, `write!` and their kin.

use super::{At, Suggestion, edit, sure};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxToken, TextRange, TextSize};

/// A call whose format string is a token of its arguments.
struct Call {
    name: String,
    range: TextRange,
    /// Its format string, and for `write!` and `writeln!` the comma before it too.
    format: TextRange,
    string: SyntaxToken,
    closing: SyntaxToken,
    has_comment: bool,
}

impl Call {
    fn at(at: &At<'_>) -> Option<Call> {
        let call = ast::MacroCall::cast(at.node.clone()).filter(|c| c.syntax().text_range().start() == at.start)?;
        let name = call.path()?.segment()?.name_ref()?.text().to_string();
        let tree = call.token_tree()?;
        let mut tokens = tree.syntax().children_with_tokens().skip(1);
        let comma =
            if name.starts_with("write") { Some(tokens.find(|e| e.kind() == SyntaxKind::COMMA)?.text_range().start()) } else { None };
        let Some(NodeOrToken::Token(string)) = tokens.find(|e| !e.kind().is_trivia()) else { return None };
        if string.kind() != SyntaxKind::STRING {
            return None;
        }
        let format = TextRange::new(comma.unwrap_or(string.text_range().start()), string.text_range().end());
        let closing = tree.syntax().last_token()?;
        let inside = tree.syntax().descendants_with_tokens();
        let has_comment = inside.into_iter().any(|e| e.kind() == SyntaxKind::COMMENT);
        // `call` has the semicolon of an item: what clippy has ends at the arguments.
        let range = TextRange::new(at.start, tree.syntax().text_range().end());
        Some(Call { name, range, format, string, closing, has_comment })
    }
}

/// `println!("")` as `println!()`.
pub(super) fn empty_string(at: &At<'_>) -> Option<Suggestion> {
    let call = Call::at(at)?;
    if call.has_comment {
        return None;
    }
    let range = TextRange::new(call.format.start(), call.closing.text_range().start());
    sure("remove the empty string", vec![edit(range, "")])
}

/// `print!("a\n")` as `println!("a")`.
pub(super) fn with_newline(at: &At<'_>) -> Option<Suggestion> {
    let call = Call::at(at)?;
    let text = call.string.text();
    let removed = if ast_value(&call.string).as_deref() == Some("\n") {
        call.format
    } else if text.ends_with("\\n\"") {
        let end = call.format.end() - TextSize::of('"');
        TextRange::new(end - TextSize::of("\\n"), end)
    } else {
        return None;
    };
    // All that is before the `!`, a path too: so does clippy.
    let bang = at.source(call.range).find('!')?;
    let name = TextRange::at(at.start, TextSize::try_from(bang).ok()?);
    let new = format!("{}ln", call.name);
    sure(format!("use `{new}!` instead"), vec![edit(name, new), edit(removed, "")])
}

/// What a string literal stands for.
fn ast_value(string: &SyntaxToken) -> Option<String> {
    use ast::AstToken;
    Some(ast::String::cast(string.clone())?.value().ok()?.into_owned())
}
