//! The suggestions on blocks and what ends them: `if`, `else`, `return` and `()`.

use super::sugg::{peel_parens, with_parens};
use super::{At, Suggestion, edit, insert, sure};
use crate::source::head_start;
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasAttrs};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange, TextSize};

/// An empty `else`.
pub(super) fn needless_else(at: &At<'_>) -> Option<Suggestion> {
    let this = ast::IfExpr::cast(at.node.clone())?;
    sure("you can remove it", vec![edit(TextRange::new(at.start, this.syntax().text_range().end()), "")])
}

/// `if a {}`: its condition stays when it may do something.
pub(super) fn needless_ifs(at: &At<'_>) -> Option<Suggestion> {
    let this = ast::IfExpr::cast(at.node.clone())?;
    // Clippy's span has the attributes of the statement, which are not the condition's.
    if this.attrs().next().is_some() {
        return None;
    }
    let cond = this.condition()?;
    let new = if may_do_something(&cond)? {
        let text = at.source(cond.syntax().text_range());
        // At the start of a statement a block is one.
        if text.starts_with('{') { format!("({text});") } else { format!("{text};") }
    } else {
        String::new()
    };
    sure("you can remove it", vec![edit(this.syntax().text_range(), new)])
}

/// rustc's `can_have_side_effects`; `None` where that turns on what a macro or a name is.
fn may_do_something(e: &ast::Expr) -> Option<bool> {
    let one = |e: Option<ast::Expr>| may_do_something(&e?);
    let any = |all: &mut dyn Iterator<Item = ast::Expr>| {
        let found: Vec<Option<bool>> = all.map(|e| may_do_something(&e)).collect();
        if found.contains(&Some(true)) { Some(true) } else { found.into_iter().collect::<Option<Vec<_>>>().map(|_| false) }
    };
    match e {
        ast::Expr::PathExpr(_) | ast::Expr::Literal(_) => Some(false),
        ast::Expr::ParenExpr(e) => one(e.expr()),
        ast::Expr::PrefixExpr(e) => one(e.expr()),
        ast::Expr::FieldExpr(e) => one(e.expr()),
        ast::Expr::IndexExpr(e) => one(e.base()),
        ast::Expr::RefExpr(e) => one(e.expr()),
        ast::Expr::CastExpr(e) => one(e.expr()),
        ast::Expr::BinExpr(e) if matches!(e.op_kind(), Some(ast::BinaryOp::Assignment { .. })) => Some(true),
        ast::Expr::BinExpr(e) => any(&mut [e.lhs()?, e.rhs()?].into_iter()),
        ast::Expr::TupleExpr(e) => any(&mut e.fields()),
        ast::Expr::ArrayExpr(e) => match e.kind() {
            ast::ArrayExprKind::ElementList(all) => any(&mut { all }),
            ast::ArrayExprKind::Repeat { initializer, .. } => one(initializer),
        },
        // A tuple struct's constructor does nothing, and only its name tells here.
        ast::Expr::CallExpr(e) => {
            let ast::Expr::PathExpr(callee) = e.expr()? else { return Some(true) };
            let name = callee.path()?.segment()?.name_ref()?.text().to_string();
            if !name.starts_with(char::is_uppercase) || name == "Self" {
                return Some(true);
            }
            any(&mut e.arg_list()?.args()).filter(|&found| found)
        }
        ast::Expr::RecordExpr(_) | ast::Expr::MacroExpr(_) | ast::Expr::RangeExpr(_) => None,
        _ => Some(true),
    }
}

/// `if a { if b { .. } }` as `if a && b { .. }`.
pub(super) fn collapsible_if(at: &At<'_>) -> Option<Suggestion> {
    let inner = ast::IfExpr::cast(at.node.clone())?;
    let outer = inner.syntax().ancestors().skip(1).find_map(ast::IfExpr::cast)?;
    let list = outer.then_branch()?.stmt_list()?;
    let word = inner.if_token()?.text_range();
    let whole = with_parens(inner.syntax()).text_range();
    let mut edits = vec![
        edit(at.with_leading_space(list.l_curly_token()?.text_range()), ""),
        edit(at.with_leading_space(list.r_curly_token()?.text_range()), ""),
        edit(word, "&&"),
    ];
    let (before, after) = (TextRange::new(whole.start(), word.start()), TextRange::new(inner.syntax().text_range().end(), whole.end()));
    edits.extend([before, after].into_iter().filter(|r| !r.is_empty()).map(|r| edit(r, "")));
    for cond in [outer.condition()?, inner.condition()?] {
        let range = cond.syntax().text_range();
        let or = |b: &ast::BinExpr| b.op_kind() == Some(ast::BinaryOp::LogicOp(ast::LogicOp::Or));
        if matches!(peel_parens(cond)?, ast::Expr::BinExpr(b) if or(&b)) {
            edits.extend([insert(range.start(), "("), insert(range.end(), ")")]);
        }
    }
    sure("collapse nested if block", edits)
}

/// `else { if a { .. } }` as `else if a { .. }`.
pub(super) fn collapsible_else_if(at: &At<'_>) -> Option<Suggestion> {
    let help = "collapse nested if block";
    let inner = ast::IfExpr::cast(at.node.clone())?;
    let mut blocks = inner.syntax().ancestors().skip(1).filter_map(ast::BlockExpr::cast);
    let block = blocks.next().filter(|b| b.syntax().text_range().start() == at.start)?;
    let outer = block.syntax().parent().and_then(ast::IfExpr::cast)?;
    let word = outer.else_token()?.text_range();
    if at.config.flow.commented_code {
        let list = block.stmt_list()?;
        let removed = [word, list.l_curly_token()?.text_range(), list.r_curly_token()?.text_range()];
        let mut edits: Vec<_> = removed.into_iter().map(|r| edit(at.with_leading_space(r), "")).collect();
        edits.push(edit(inner.if_token()?.text_range(), "else if"));
        return sure(help, edits);
    }
    // An `expect` of the lint on the `if` isn't part of what clippy copies.
    let copied = TextRange::new(head_start(inner.syntax()), inner.syntax().text_range().end());
    let space = if at.text[..usize::from(at.start)].ends_with(char::is_whitespace) { "" } else { " " };
    let new = format!("{space}{}", reindented(at.source(copied), at.indent(at.start))?);
    sure(help, vec![edit(block.syntax().text_range(), new)])
}

/// Clippy's `reindent_multiline`: `text` with its lines after the first moved so that the least indented has `indent`. `None` where that changes the
/// value of a string of several lines: clippy moves those lines too.
pub(super) fn reindented(text: &str, indent: usize) -> Option<String> {
    let new = reindented_after(text, 1, indent);
    (long_strings(text) == long_strings(&new)).then_some(new)
}

/// The string literals of `text` that have several lines, without what a `\\` at the end of a line takes away.
fn long_strings(text: &str) -> Vec<String> {
    use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind as L, TokenKind, tokenize};
    if !text.contains('"') || !text.contains('\n') {
        return Vec::new();
    }
    let mut at = 0;
    let mut found = Vec::new();
    for token in tokenize(text, FrontmatterAllowed::No) {
        let start = at;
        at += token.len as usize;
        let TokenKind::Literal { kind, .. } = token.kind else { continue };
        let literal = &text[start..at];
        if !literal.contains('\n') {
            continue;
        }
        // Rust reads the two characters as one.
        let literal = literal.replace("\r\n", "\n");
        let is_raw = matches!(kind, L::RawStr { .. } | L::RawByteStr { .. } | L::RawCStr { .. });
        found.push(if is_raw { literal } else { without_continuations(&literal) });
    }
    found
}

fn without_continuations(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len());
    let mut chars = literal.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
        } else if chars.peek() == Some(&'\n') {
            while chars.next_if(|c| matches!(c, ' ' | '\t' | '\n' | '\r')).is_some() {}
        } else {
            out.push(c);
            out.extend(chars.next());
        }
    }
    out
}

/// The same as [`reindented`], with the first `skip` lines left as they are, and whatever it does to a string.
pub(super) fn reindented_after(text: &str, skip: usize, indent: usize) -> String {
    [' ', '\t', ' '].into_iter().fold(text.to_string(), |text, with| {
        let after = |line: &str| line.find(|c| c != with).unwrap_or(line.len());
        let least = text.lines().skip(skip).filter(|l| !l.is_empty()).map(after).min().unwrap_or(0);
        let lines = text.lines().enumerate().map(|(i, line)| {
            if i < skip || line.is_empty() {
                line.to_string()
            } else if least > indent {
                line[least - indent..].to_string()
            } else {
                " ".repeat(indent - least) + line
            }
        });
        lines.collect::<Vec<_>>().join("\n")
    })
}

/// `return a;` at the end of a function as `a`.
pub(super) fn needless_return(at: &At<'_>) -> Option<Suggestion> {
    let this = ast::ReturnExpr::cast(at.node.clone())?;
    // The attribute that expects the lint would be left on an expression, where Rust takes none.
    if this.attrs().next().is_some() {
        return None;
    }
    let range = this.syntax().text_range();
    let parent = this.syntax().parent()?;
    let (range, new, help) = if let Some(value) = this.expr() {
        let text = at.source(value.syntax().text_range());
        if starts_with_block(value, false)? {
            (range, format!("({text})"), "remove `return` and wrap the sequence with parentheses")
        } else {
            (range, text.to_string(), "remove `return`")
        }
    } else if parent.kind() == SyntaxKind::MATCH_ARM {
        if !gives_a_unit(&parent.ancestors().find_map(ast::MatchExpr::cast)?) {
            return None;
        }
        (range, "()".to_string(), "replace `return` with a unit value")
    } else if parent.kind() == SyntaxKind::CLOSURE_EXPR {
        (range, "{}".to_string(), "replace `return` with an empty block")
    } else {
        let before = at.text[..usize::from(range.start())].trim_end_matches([' ', '\t', '\r', '\n']);
        (TextRange::new(TextSize::of(before), range.end()), String::new(), "remove `return`")
    };
    let mut edits = vec![edit(range, new)];
    // The semicolon after it, and after each statement that it is the end of.
    let body = |n: &SyntaxNode| matches!(n.kind(), SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR);
    for stmt in this.syntax().ancestors().take_while(|n| !body(n)).filter_map(ast::ExprStmt::cast) {
        if stmt.semicolon_token().is_some() {
            let end = stmt.expr()?.syntax().text_range().end();
            let rest = &at.text[usize::from(end)..];
            let rest = &rest[..rest.len() - rest.trim_start_matches([' ', ';']).len()];
            edits.push(edit(TextRange::at(end, TextSize::of(rest)), ""));
        }
    }
    sure(help, edits)
}

/// Whether `()` can stand in an arm of `this`. Clippy asks its type: here it is the end of a function that returns nothing, or no arm
/// of it has another value.
fn gives_a_unit(this: &ast::MatchExpr) -> bool {
    let is_statement = |s: ast::ExprStmt| s.semicolon_token().is_some();
    if !this.syntax().parent().and_then(ast::ExprStmt::cast).is_some_and(is_statement) {
        return true;
    }
    let is_unit = |arm: ast::MatchArm| match arm.expr() {
        Some(ast::Expr::ReturnExpr(_)) => true,
        Some(ast::Expr::TupleExpr(t)) => t.fields().next().is_none(),
        Some(ast::Expr::BlockExpr(b)) => b.tail_expr().is_none(),
        _ => false,
    };
    this.match_arm_list().is_some_and(|list| list.arms().all(is_unit))
}

/// Clippy's `binary_expr_needs_parentheses`: would `e` as a statement start with a block, and end there? `None` where a macro says.
fn starts_with_block(e: ast::Expr, operand: bool) -> Option<bool> {
    match peel_parens(e)? {
        ast::Expr::BinExpr(b) => starts_with_block(b.lhs()?, true),
        ast::Expr::CastExpr(c) => starts_with_block(c.expr()?, true),
        ast::Expr::MacroExpr(_) if operand => None,
        // An `async` block and a `gen` one are closures to rustc, and `?` and `.await` are a `match`.
        ast::Expr::BlockExpr(b) => Some(operand && b.async_token().is_none() && b.gen_token().is_none()),
        ast::Expr::IfExpr(_)
        | ast::Expr::MatchExpr(_)
        | ast::Expr::LoopExpr(_)
        | ast::Expr::WhileExpr(_)
        | ast::Expr::ForExpr(_)
        | ast::Expr::TryExpr(_)
        | ast::Expr::AwaitExpr(_) => Some(operand),
        _ => Some(false),
    }
}

/// `-> ()`, and `()` where nothing does as well.
pub(super) fn unused_unit(at: &At<'_>) -> Option<Suggestion> {
    let written = match at.node.kind() {
        SyntaxKind::FN => ast::Fn::cast(at.node.clone())?.ret_type(),
        SyntaxKind::PATH_SEGMENT => ast::PathSegment::cast(at.node.clone())?.ret_type(),
        _ => None,
    };
    if let Some(ret) = written {
        let range = TextRange::new(at.start, ret.ty()?.syntax().text_range().end());
        return sure("remove the `-> ()`", vec![edit(range, "")]);
    }
    let ends_a_block = at.node.kind() == SyntaxKind::TUPLE_EXPR;
    let value = match at.node.kind() {
        SyntaxKind::TUPLE_EXPR => at.node.clone(),
        SyntaxKind::RETURN_EXPR | SyntaxKind::BREAK_EXPR => at.node.children().find(|n| head_start(n) == at.start)?,
        _ => return None,
    };
    let help = if ends_a_block { "remove the final `()`" } else { "remove the `()`" };
    sure(help, vec![edit(value.text_range(), "")])
}
