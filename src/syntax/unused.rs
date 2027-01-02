//! What is written and not needed: `path_statements`, `unused_braces` and `unused_parens`, three of rustc's own lints ([`LINTS`]).
//!
//! Ported from rustc 1.100.1, `compiler/rustc_lint/src/unused.rs`, with what it asks of `rustc_ast`'s `util/classify.rs` and
//! `util/parser.rs`. rustc looks at the parentheses and braces after macros are expanded, so where one matters nagz knows what those of std
//! become ([`Shape`]), and says nothing for any other.

use super::arguments::{OwnMacros, count, is_named, is_std, is_wrapper};
use super::{Place, Sink, bare};
use crate::source::head_start;
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, RangeItem};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

pub(super) const LINTS: &[Lint] = &[Lint::PathStatements, Lint::UnusedBraces, Lint::UnusedParens];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BLOCK_EXPR | K::EXPR_STMT | K::PAREN_EXPR | K::PAREN_PAT | K::PAREN_TYPE | K::TYPE_BOUND)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let on = |lint| config.on.has(lint);
    match node.kind() {
        K::EXPR_STMT if on(Lint::PathStatements) => path_statement(node, sink),
        K::BLOCK_EXPR if on(Lint::UnusedBraces) => braces(node, config, own, outside, sink),
        K::PAREN_EXPR if on(Lint::UnusedParens) => parens(node, own, outside, sink),
        K::PAREN_PAT if on(Lint::UnusedParens) => pattern(node, outside, sink),
        K::PAREN_TYPE if on(Lint::UnusedParens) => paren_type(node, sink),
        K::TYPE_BOUND if on(Lint::UnusedParens) => bound(node, config, sink),
        _ => {}
    }
}

/// Can `token` have one of these lints find something in the arguments of a macro of std's? `solid` is the kind of the token before it that is
/// no space.
pub(super) fn may_matter(token: &SyntaxToken, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let tree = || token.parent().filter(|t| t.kind() == K::TOKEN_TREE);
    match token.kind() {
        // What a call, a macro or an operator of arithmetic has before it isn't looked at, and neither is a tuple.
        K::L_PAREN => {
            !matches!(
                solid,
                K::BANG | K::DOT | K::IDENT | K::MINUS | K::PERCENT | K::PLUS | K::QUESTION | K::R_BRACK | K::R_PAREN | K::SLASH | K::STAR
            ) && tree().is_some_and(|t| {
                let tokens = t.green().children().filter_map(NodeOrToken::into_token).map(|t| SyntaxKind::from(t.kind().0));
                let mut inside = tokens.filter(|k| !k.is_trivia());
                inside.nth(1) != Some(K::R_PAREN) && inside.all(|k| k != K::COMMA)
            })
        }
        K::L_CURLY => matches!(
            solid,
            K::BREAK_KW
                | K::COMMA
                | K::EQ
                | K::IF_KW
                | K::IN_KW
                | K::L_ANGLE
                | K::L_BRACK
                | K::L_CURLY
                | K::L_PAREN
                | K::R_CURLY
                | K::RETURN_KW
                | K::SEMICOLON
                | K::WHILE_KW
        ),
        K::SEMICOLON => {
            matches!(solid, K::IDENT | K::R_ANGLE | K::R_PAREN | K::SELF_KW)
                && tree().is_some_and(|t| t.first_token().is_some_and(|t| t.kind() == K::L_CURLY))
        }
        _ => false,
    }
}

/// `x;`, in parentheses or not.
fn path_statement(node: &SyntaxNode, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    // Most statements are calls: that is asked of the green tree.
    let first = node.green().children().find_map(|c| c.into_node().map(|n| SyntaxKind::from(n.kind().0)));
    if !matches!(first, Some(K::PATH_EXPR | K::PAREN_EXPR)) || !ends_with_semicolon(node) {
        return;
    }
    let Some(expr) = node.children().find_map(ast::Expr::cast) else { return };
    let mut inner = Some(expr.clone());
    while let Some(ast::Expr::ParenExpr(p)) = &inner {
        step(1);
        inner = p.expr();
    }
    if matches!(inner, Some(ast::Expr::PathExpr(_))) {
        sink(Lint::PathStatements, expr.syntax(), head_start(expr.syntax()), "path statement with no effect".into());
    }
}

fn ends_with_semicolon(statement: &SyntaxNode) -> bool {
    statement.last_child_or_token().is_some_and(|t| t.kind() == SyntaxKind::SEMICOLON)
}

/// Where an expression is that needs no delimiters there, or few.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    FunctionArgument,
    MethodArgument,
    Assigned,
    /// Before the `else` of a `let`.
    AssignedOrElse,
    If,
    While,
    For,
    Match,
    Returned,
    BlockValue,
    Break,
    Let,
    ArrayLength,
    /// An argument for a `const` parameter, the length in `[a; 1]` or a variant's number.
    Constant,
    Arm,
    Index,
    Closure,
}

impl Position {
    /// Its name in rustc's message.
    fn name(self) -> &'static str {
        match self {
            Position::FunctionArgument => "function argument",
            Position::MethodArgument => "method argument",
            Position::Assigned | Position::AssignedOrElse => "assigned value",
            Position::If => "`if` condition",
            Position::While => "`while` condition",
            Position::For => "`for` iterator expression",
            Position::Match => "`match` scrutinee expression",
            Position::Returned => "`return` value",
            Position::BlockValue => "block return value",
            Position::Break => "`break` value",
            Position::Let => "`let` scrutinee expression",
            Position::ArrayLength | Position::Constant => "const expression",
            Position::Arm => "match arm expression",
            Position::Index => "index expression",
            Position::Closure => "closure body",
        }
    }

    /// Does a block come after it, which a `{` in it would be taken for?
    fn is_before_a_block(self) -> bool {
        matches!(self, Position::If | Position::While | Position::For | Position::Match | Position::Let)
    }
}

/// Where the expression `node` is, and the node whose attributes set the level there. `None` where rustc doesn't look.
fn position(node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<(Position, SyntaxNode)> {
    use SyntaxKind as K;
    let parent = node.parent()?;
    let is = |expr: Option<ast::Expr>| expr.is_some_and(|e| e.syntax() == node);
    let at = match parent.kind() {
        K::EXPR_STMT if ends_with_semicolon(&parent) => return None,
        K::EXPR_STMT | K::STMT_LIST => return Some((Position::BlockValue, node.clone())),
        K::ARG_LIST => {
            let call = parent.parent()?;
            let position = match call.kind() {
                K::METHOD_CALL_EXPR => Position::MethodArgument,
                // `dbg!(a)` is a `match a`. The other macros put what they get where rustc doesn't look.
                K::CALL_EXPR if is_wrapper(&call, outside) => {
                    let name = outside.and_then(|p| super::arguments::name_and_tree(p.call));
                    name.filter(|(name, _)| bare(name.text()) == "dbg").map(|_| Position::Match)?
                }
                K::CALL_EXPR => Position::FunctionArgument,
                _ => return None,
            };
            return Some((position, call));
        }
        K::ARRAY_EXPR => {
            let mut before = std::iter::successors(node.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token);
            let is_length = before.any(|e| e.kind() == K::SEMICOLON);
            // `vec![a; b]` is a call with the two.
            if is_the_array_of_a_macro(&parent, outside) {
                let repeats = is_length || parent.children_with_tokens().any(|e| e.kind() == K::SEMICOLON);
                repeats.then_some(Position::FunctionArgument)
            } else {
                is_length.then_some(Position::Constant)
            }
        }
        K::LET_STMT => {
            let has_else = ast::LetStmt::cast(parent.clone())?.let_else().is_some();
            Some(if has_else { Position::AssignedOrElse } else { Position::Assigned })
        }
        K::BIN_EXPR => {
            let assignment = ast::BinExpr::cast(parent.clone())?;
            let assigns = matches!(assignment.op_kind(), Some(BinaryOp::Assignment { .. })) && is(assignment.rhs());
            (assigns && !is_named(&parent, outside)).then_some(Position::Assigned)
        }
        K::IF_EXPR => is(ast::IfExpr::cast(parent.clone())?.condition()).then_some(Position::If),
        K::WHILE_EXPR => is(ast::WhileExpr::cast(parent.clone())?.condition()).then_some(Position::While),
        K::FOR_EXPR => is(ast::ForExpr::cast(parent.clone())?.iterable()).then_some(Position::For),
        K::MATCH_EXPR => is(ast::MatchExpr::cast(parent.clone())?.expr()).then_some(Position::Match),
        // One among other conditions isn't looked at.
        K::LET_EXPR => {
            let around = parent.parent().filter(|n| matches!(n.kind(), K::IF_EXPR | K::WHILE_EXPR))?;
            return Some((Position::Let, around));
        }
        K::RETURN_EXPR => Some(Position::Returned),
        K::BREAK_EXPR => Some(Position::Break),
        K::INDEX_EXPR => is(ast::IndexExpr::cast(parent.clone())?.index()).then_some(Position::Index),
        K::CLOSURE_EXPR => ast::ClosureExpr::cast(parent.clone())?.ret_type().is_none().then_some(Position::Closure),
        K::MATCH_ARM => {
            let around = parent.parent()?.parent()?;
            return Some((Position::Arm, around));
        }
        // A constant of a trait or an `impl` isn't looked at.
        K::CONST | K::STATIC => (!in_assoc_items(&parent)).then_some(Position::Assigned),
        K::CONST_ARG => match parent.parent()?.kind() {
            K::ARRAY_TYPE => Some(Position::ArrayLength),
            K::GENERIC_ARG_LIST | K::VARIANT => Some(Position::Constant),
            _ => None,
        },
        _ => None,
    };
    Some((at?, parent))
}

fn in_assoc_items(item: &SyntaxNode) -> bool {
    item.parent().is_some_and(|p| p.kind() == SyntaxKind::ASSOC_ITEM_LIST)
}

/// Is `node` the array that the arguments of `outside`, a `vec!`, were put in?
fn is_the_array_of_a_macro(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    outside.is_some() && node.ancestors().nth(3).is_some_and(|f| f.text_range().start() == TextSize::from(0) && f.kind() == SyntaxKind::FN)
}

/// Does the first thing in `node` be an attribute?
fn has_attributes(node: &SyntaxNode) -> bool {
    node.green().children().next().is_some_and(|c| c.kind().0 == SyntaxKind::ATTR as u16)
}

/// `(a)`, where `a` alone means the same.
fn parens(node: &SyntaxNode, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if has_attributes(node) {
        return;
    }
    let Some((position, at)) = position(node, outside).filter(|(p, _)| *p != Position::Constant) else { return };
    let Some(inner) = ast::ParenExpr::cast(node.clone()).and_then(|p| p.expr()) else { return };
    let is_needed = match position {
        Position::Returned | Position::Break if is_assignment(&inner) => true,
        // `break 'a {}` doesn't parse.
        Position::Break if matches!(&inner, ast::Expr::BlockExpr(b) if is_block(b)) => {
            at.children().any(|c| c.kind() == SyntaxKind::LIFETIME)
        }
        Position::Let => matches!(&inner, ast::Expr::BinExpr(b) if is_lazy(b)),
        _ => false,
    };
    if !is_needed && !needs_delimiters(&inner, position, own) {
        let message = format!("unnecessary parentheses around {}", position.name());
        sink(Lint::UnusedParens, &at, node.text_range().start(), message.into());
    }
}

/// `{ a }`, where `a` alone means the same.
fn braces(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // Nothing before the brace: no `unsafe`, label or attribute.
    if node.green().children().len() != 1 {
        return;
    }
    let skipped = [
        Position::Arm,
        Position::AssignedOrElse,
        Position::Closure,
        Position::Let,
        // `dbg!({ a })` too.
        Position::Match,
    ];
    let Some((position, at)) = position(node, outside).filter(|(p, _)| !skipped.contains(p)) else { return };
    if at.kind() == SyntaxKind::LET_STMT || (position == Position::For && config.edition >= 2024) {
        return;
    }
    let Some(inner) = only_value(node) else { return };
    let is_argument = matches!(position, Position::FunctionArgument | Position::MethodArgument);
    let stays = (is_argument && config.edition >= 2024 && !keeps_temporaries(&inner, own))
        || (position == Position::Constant && !matches!(inner, ast::Expr::Literal(_)))
        // What `vec![{ m!() }; 2]` does may depend on the braces.
        || (at.kind() == SyntaxKind::ARRAY_EXPR && matches!(inner, ast::Expr::MacroExpr(_)));
    if !stays && !needs_delimiters(&inner, position, own) {
        let message = format!("unnecessary braces around {}", position.name());
        sink(Lint::UnusedBraces, &at, node.text_range().start(), message.into());
    }
}

/// The value of a block that has nothing else and is on one line.
fn only_value(block: &SyntaxNode) -> Option<ast::Expr> {
    let list = block.first_child()?;
    let mut value = None;
    for child in counted(list.children_with_tokens()) {
        match child.kind() {
            SyntaxKind::L_CURLY | SyntaxKind::R_CURLY | SyntaxKind::COMMENT | SyntaxKind::WHITESPACE => {}
            _ if value.is_some() => return None,
            SyntaxKind::EXPR_STMT if !ends_with_semicolon(child.as_node()?) => {
                value = child.as_node()?.children().find_map(ast::Expr::cast);
            }
            _ => value = Some(ast::Expr::cast(child.into_node()?)?),
        }
    }
    value.filter(|_| !block.text().contains_char('\n'))
}

/// What a macro's call becomes, as far as it matters here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A block, an `if` or a `match`: a statement that needs no `;`.
    Block,
    /// A call.
    Call,
    /// A literal, with the place of the call itself.
    Place,
    /// Another literal, or a tuple.
    Literal,
    /// It isn't one of std's that nagz knows.
    Unknown,
}

/// What std's macros become was read off real rustc 1.100.1, in the editions 2018, 2021 and 2024, with each form of arguments: none, a string,
/// a string with values, and more than one value.
fn shape(call: &ast::MacroExpr, own: &OwnMacros<'_>) -> Shape {
    let Some(call) = call.macro_call() else { return Shape::Unknown };
    let Some(name) = call.path().and_then(|p| p.segment()?.name_ref()) else { return Shape::Unknown };
    let arguments = || call.token_tree().and_then(|tree| count(tree.syntax(), own.year));
    let shape = match bare(name.text()) {
        // `panicking::panic("..")` with nothing to say, and a block that formats with something.
        "todo" | "unimplemented" | "unreachable" if arguments() == Some(0) => Shape::Call,
        "panic" if own.year >= 2021 && arguments() == Some(0) => Shape::Call,
        // `dbg!(a, b)` is `(dbg!(a), dbg!(b))`.
        "dbg" if arguments().is_none_or(|count| count > 1) => Shape::Literal,
        "assert" | "assert_eq" | "assert_ne" | "dbg" | "debug_assert" | "debug_assert_eq" | "debug_assert_ne" | "eprint" | "eprintln"
        | "matches" | "panic" | "print" | "println" | "todo" | "try" | "unimplemented" | "unreachable" => Shape::Block,
        "format" | "format_args" | "option_env" | "vec" | "write" | "writeln" => Shape::Call,
        "column" | "file" | "line" => Shape::Place,
        "cfg" | "concat" | "env" | "include_bytes" | "include_str" | "module_path" | "stringify" => Shape::Literal,
        _ => Shape::Unknown,
    };
    if shape == Shape::Unknown || is_std(&call, own) { shape } else { Shape::Unknown }
}

/// Is the expression a block to rustc, an `unsafe` or one with a label too?
fn is_block(block: &ast::BlockExpr) -> bool {
    matches!(block.modifier(), None | Some(ast::BlockModifier::Label(_) | ast::BlockModifier::Unsafe(_)))
}

fn is_lazy(expr: &ast::BinExpr) -> bool {
    matches!(expr.op_kind(), Some(BinaryOp::LogicOp(_)))
}

fn is_assignment(expr: &ast::Expr) -> bool {
    matches!(expr, ast::Expr::BinExpr(b) if matches!(b.op_kind(), Some(BinaryOp::Assignment { op: None })))
}

/// Would `inner` mean something else at `position` without what is around it? Yes, too, where that hangs on a macro that nagz doesn't know:
/// `is_expr_delims_necessary` in rustc.
fn needs_delimiters(inner: &ast::Expr, position: Position, own: &OwnMacros<'_>) -> bool {
    if position == Position::AssignedOrElse {
        let is_needed = match inner {
            ast::Expr::BinExpr(b) if is_lazy(b) => true,
            // What a macro writes there is left alone.
            ast::Expr::MacroExpr(m) => shape(m, own) != Shape::Place,
            _ => ends_with_a_brace(inner, own),
        };
        if is_needed {
            return true;
        }
    }
    match inner {
        ast::Expr::RangeExpr(_) if position == Position::Let => return true,
        // `&raw const a`, which a method needs them around.
        ast::Expr::RefExpr(r) if r.raw_token().is_some() => return true,
        ast::Expr::MacroExpr(m) if shape(m, own) == Shape::Unknown => return true,
        _ => {}
    }
    starts_with_a_statement(inner, own) || (position.is_before_a_block() && ends_the_condition(inner, own))
}

/// Does what `expr` starts with end a statement by itself, as `{ 1 } + 1` does?
fn starts_with_a_statement(expr: &ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut innermost = expr.clone();
    loop {
        step(1);
        let next = match &innermost {
            ast::Expr::BinExpr(b) if !matches!(b.op_kind(), Some(BinaryOp::Assignment { .. })) => b.lhs(),
            ast::Expr::CallExpr(c) => c.expr(),
            ast::Expr::CastExpr(c) => c.expr(),
            ast::Expr::IndexExpr(i) => i.base(),
            _ => return false,
        };
        let Some(next) = next else { return true };
        let is_statement = match &next {
            ast::Expr::BlockExpr(b) => {
                !matches!(b.modifier(), Some(ast::BlockModifier::Async(_) | ast::BlockModifier::Gen(_) | ast::BlockModifier::AsyncGen(_)))
            }
            ast::Expr::MacroExpr(m) => matches!(shape(m, own), Shape::Block | Shape::Unknown),
            ast::Expr::ForExpr(_) | ast::Expr::IfExpr(_) | ast::Expr::LoopExpr(_) | ast::Expr::MatchExpr(_) | ast::Expr::WhileExpr(_) => {
                true
            }
            _ => false,
        };
        if is_statement {
            return true;
        }
        innermost = next;
    }
}

/// Would the block after the condition `expr` be taken for a part of it?
fn ends_the_condition(expr: &ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut innermost = Some(expr.clone());
    while let Some(ast::Expr::RefExpr(r)) = &innermost {
        step(1);
        innermost = r.expr();
    }
    if innermost.is_none_or(|e| has_struct_literal(&e, own)) {
        return true;
    }
    let mut innermost = expr.clone();
    loop {
        step(1);
        let next = match &innermost {
            ast::Expr::PrefixExpr(p) => p.expr(),
            ast::Expr::BinExpr(b) => b.rhs(),
            ast::Expr::ReturnExpr(_) | ast::Expr::YeetExpr(_) | ast::Expr::YieldExpr(_) => return true,
            ast::Expr::BreakExpr(b) => {
                return match b.expr() {
                    Some(ast::Expr::BlockExpr(b)) => is_block(&b),
                    Some(ast::Expr::MacroExpr(_) | ast::Expr::PathExpr(_)) => true,
                    _ => false,
                };
            }
            ast::Expr::RangeExpr(r) if range_end(r).is_some() => {
                return matches!(range_end(r), Some(ast::Expr::BlockExpr(_) | ast::Expr::MacroExpr(_)));
            }
            ast::Expr::MacroExpr(m) if shape(m, own) == Shape::Unknown => return true,
            _ => return has_struct_literal(expr, own),
        };
        let Some(next) = next else { return true };
        innermost = next;
    }
}

fn range_end(range: &ast::RangeExpr) -> Option<ast::Expr> {
    range.end()
}

/// Does `S { a: 1 }` stand in `expr` with nothing around it, or a macro that nagz doesn't know?
fn has_struct_literal(expr: &ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut open = vec![expr.clone()];
    while let Some(expr) = open.pop() {
        step(1);
        match &expr {
            ast::Expr::RecordExpr(_) => return true,
            ast::Expr::MacroExpr(m) if shape(m, own) == Shape::Unknown => return true,
            ast::Expr::BinExpr(b) => open.extend([b.lhs(), b.rhs()].into_iter().flatten()),
            ast::Expr::AwaitExpr(e) => open.extend(e.expr()),
            ast::Expr::PrefixExpr(e) => open.extend(e.expr()),
            ast::Expr::CastExpr(e) => open.extend(e.expr()),
            ast::Expr::FieldExpr(e) => open.extend(e.expr()),
            ast::Expr::IndexExpr(e) => open.extend(e.base()),
            ast::Expr::MethodCallExpr(e) => open.extend(e.receiver()),
            _ => {}
        }
    }
    false
}

/// Is the last token of `expr` a `}` that no parentheses or brackets are around? It is, too, when a macro ends it that nagz doesn't know.
fn ends_with_a_brace(expr: &ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut innermost = expr.clone();
    loop {
        step(1);
        let next = match &innermost {
            ast::Expr::RefExpr(e) => e.expr(),
            ast::Expr::BinExpr(e) => e.rhs(),
            ast::Expr::BreakExpr(e) => e.expr(),
            ast::Expr::LetExpr(e) => e.expr(),
            ast::Expr::RangeExpr(e) => range_end(e),
            ast::Expr::ReturnExpr(e) => e.expr(),
            ast::Expr::PrefixExpr(e) => e.expr(),
            ast::Expr::BecomeExpr(e) => e.expr(),
            ast::Expr::YeetExpr(e) => e.expr(),
            ast::Expr::YieldExpr(e) => e.expr(),
            ast::Expr::ClosureExpr(e) => e.body(),
            ast::Expr::MacroExpr(m) => return matches!(shape(m, own), Shape::Block | Shape::Unknown),
            ast::Expr::BlockExpr(_)
            | ast::Expr::ForExpr(_)
            | ast::Expr::IfExpr(_)
            | ast::Expr::LoopExpr(_)
            | ast::Expr::MatchExpr(_)
            | ast::Expr::RecordExpr(_)
            | ast::Expr::WhileExpr(_) => return true,
            _ => return false,
        };
        let Some(next) = next else { return false };
        innermost = next;
    }
}

/// Would the temporaries of an argument `{ expr }` live as long without the braces, in edition 2024? `expr_allows_remove_arg_block` in rustc.
fn keeps_temporaries(expr: &ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut open = vec![expr.clone()];
    while let Some(mut expr) = open.pop() {
        step(1);
        while let ast::Expr::ParenExpr(p) = &expr {
            step(1);
            let Some(inner) = p.expr() else { return false };
            expr = inner;
        }
        match &expr {
            ast::Expr::CallExpr(_)
            | ast::Expr::FieldExpr(_)
            | ast::Expr::FormatArgsExpr(_)
            | ast::Expr::LetExpr(_)
            | ast::Expr::MethodCallExpr(_)
            | ast::Expr::UnderscoreExpr(_) => return false,
            ast::Expr::MacroExpr(m) if matches!(shape(m, own), Shape::Call | Shape::Unknown) => return false,
            ast::Expr::PrefixExpr(e) => open.extend(e.expr()),
            ast::Expr::CastExpr(e) => open.extend(e.expr()),
            ast::Expr::AwaitExpr(e) => open.extend(e.expr()),
            ast::Expr::TryExpr(e) => open.extend(e.expr()),
            ast::Expr::RefExpr(e) => open.extend(e.expr()),
            ast::Expr::BinExpr(e) => open.extend([e.lhs(), e.rhs()].into_iter().flatten()),
            ast::Expr::IndexExpr(e) => open.extend([e.base(), e.index()].into_iter().flatten()),
            ast::Expr::TupleExpr(e) => open.extend(counted(e.fields())),
            ast::Expr::RangeExpr(e) => open.extend(counted(e.syntax().children()).filter_map(ast::Expr::cast)),
            ast::Expr::ArrayExpr(e) => match e.kind() {
                ast::ArrayExprKind::ElementList(all) => open.extend(counted(all)),
                ast::ArrayExprKind::Repeat { initializer, .. } => open.extend(initializer),
            },
            ast::Expr::RecordExpr(e) => {
                let Some(fields) = e.record_expr_field_list() else { return false };
                open.extend(counted(fields.fields()).filter_map(|f| f.expr()));
                open.extend(fields.spread());
            }
            _ => {}
        }
    }
    true
}

/// `(p)`, a pattern.
fn pattern(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let Some(parent) = node.parent() else { return };
    // Whether an or-pattern needs them there, and whether a `mut a` does.
    let (or_needs, mut_needs, at) = match parent.kind() {
        K::FOR_EXPR | K::LET_EXPR | K::MATCH_ARM | K::OR_PAT | K::SLICE_PAT | K::TUPLE_PAT | K::TUPLE_STRUCT_PAT => (false, false, parent),
        // The attributes of a field don't count.
        K::RECORD_PAT_FIELD => match parent.parent().and_then(|list| list.parent()) {
            Some(record) => (false, false, record),
            None => return,
        },
        K::BOX_PAT | K::DEREF_PAT | K::IDENT_PAT | K::LET_STMT | K::PARAM => (true, false, parent),
        // `&(mut a)` isn't `&mut a`.
        K::REF_PAT => (true, !parent.children_with_tokens().any(|e| e.kind() == K::MUT_KW), parent),
        _ => return,
    };
    let Some(inner) = ast::ParenPat::cast(node.clone()).and_then(|p| p.pat()) else { return };
    let is_needed = match &inner {
        // A macro may write any of them.
        ast::Pat::MacroPat(_) | ast::Pat::RangePat(_) => true,
        // rustc says nothing of those around the whole pattern of a `matches!`.
        ast::Pat::OrPat(_) => or_needs || node.ancestors().nth(3).is_some_and(|m| super::arguments::is_the_match_of_a_macro(&m, outside)),
        ast::Pat::IdentPat(name) => mut_needs && is_mutable(name),
        _ => false,
    };
    if !is_needed {
        sink(Lint::UnusedParens, &at, node.text_range().start(), "unnecessary parentheses around pattern".into());
    }
}

/// `mut a`, but not `ref mut a`.
fn is_mutable(name: &ast::IdentPat) -> bool {
    let start = |t: SyntaxToken| t.text_range().start();
    name.mut_token().map(start).is_some_and(|m| name.ref_token().map(start).is_none_or(|r| m < r))
}

/// `(T)`, a type.
fn paren_type(node: &SyntaxNode, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    let Some(parent) = node.parent() else { return };
    // `a as (u8) < b`, where the `<` would be taken for that of generics.
    if parent.kind() == K::CAST_EXPR && is_before_less(&parent) {
        return;
    }
    let Some(inner) = ast::ParenType::cast(node.clone()).and_then(|p| p.ty()) else { return };
    let is_needed = match &inner {
        ast::Type::DynTraitType(_) | ast::Type::ImplTraitType(_) => match room_for_bounds(node) {
            Room::Any => false,
            Room::One => bounds_of(inner.syntax()) > 1,
            Room::None => true,
        },
        // `(for<'a> fn(&'a u8)): Copy`, where the `for` would be the bound's.
        ast::Type::ForType(_) => parent.kind() == K::WHERE_PRED && parent.children().all(|c| c.kind() != K::FOR_BINDER),
        ast::Type::MacroType(_) => true,
        _ => false,
    };
    if !is_needed {
        sink(Lint::UnusedParens, node, node.text_range().start(), "unnecessary parentheses around type".into());
    }
}

/// Is the cast the last operand before a `<` or a `<<`?
fn is_before_less(cast: &SyntaxNode) -> bool {
    let mut inner = cast.clone();
    loop {
        step(1);
        let Some(around) = inner.parent().and_then(ast::BinExpr::cast) else { return false };
        if around.rhs().is_some_and(|e| *e.syntax() == inner) {
            if matches!(around.op_kind(), Some(BinaryOp::Assignment { .. })) {
                return false;
            }
            inner = around.syntax().clone();
            continue;
        }
        return around.op_token().is_some_and(|t| matches!(t.kind(), SyntaxKind::L_ANGLE | SyntaxKind::SHL));
    }
}

/// How many bounds a type may have at a place without parentheses around it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    Any,
    One,
    None,
}

fn room_for_bounds(ty: &SyntaxNode) -> Room {
    use SyntaxKind as K;
    let mut inner = ty.clone();
    let mut room = Room::Any;
    loop {
        step(1);
        let Some(around) = inner.parent() else { return room };
        match around.kind() {
            // `&dyn A + B` isn't `&(dyn A + B)`.
            K::REF_TYPE | K::PTR_TYPE => room = Room::One,
            // `dyn Fn() -> dyn A + B` isn't `dyn Fn() -> (dyn A) + B`.
            K::RET_TYPE => {
                let bound = around.parent().filter(|s| s.kind() == K::PATH_SEGMENT).and_then(|s| bound_of_segment(&s));
                let Some(bound) = bound.filter(is_of_a_type) else { return room };
                return if is_last_bound(&bound) { Room::One } else { Room::None };
            }
            _ => return room,
        }
        inner = around;
    }
}

/// The bound that the path which ends with `segment` is.
fn bound_of_segment(segment: &SyntaxNode) -> Option<SyntaxNode> {
    let ty = segment.parent()?.parent().filter(|t| t.kind() == SyntaxKind::PATH_TYPE)?;
    ty.parent().filter(|b| b.kind() == SyntaxKind::TYPE_BOUND)
}

/// Is `bound` one of a `dyn` or an `impl`, and not of a parameter?
fn is_of_a_type(bound: &SyntaxNode) -> bool {
    let ty = bound.parent().and_then(|list| list.parent());
    ty.is_some_and(|t| matches!(t.kind(), SyntaxKind::DYN_TRAIT_TYPE | SyntaxKind::IMPL_TRAIT_TYPE))
}

fn is_last_bound(bound: &SyntaxNode) -> bool {
    bound.next_sibling().is_none()
}

fn bounds_of(ty: &SyntaxNode) -> usize {
    let list = ty.children().find(|c| c.kind() == SyntaxKind::TYPE_BOUND_LIST);
    list.map_or(0, |l| counted(l.children()).filter(|c| c.kind() == SyntaxKind::TYPE_BOUND).count())
}

/// `dyn (A)` or `impl (A)`.
fn bound(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if node.green().children().next().is_none_or(|c| c.kind().0 != K::L_PAREN as u16) || !is_of_a_type(node) {
        return;
    }
    let path = node.children().find_map(ast::PathType::cast).and_then(|t| t.path());
    let Some(path) = path else { return };
    let returns = path.segment().is_some_and(|s| s.syntax().children().any(|c| c.kind() == K::RET_TYPE));
    // In edition 2015 `dyn ::a::B` is a path.
    let is_global = || path.syntax().first_token().is_some_and(|t| t.kind() == K::COLON2);
    let is_a_path = || config.edition < 2018 && node.prev_sibling().is_none() && is_global();
    if (is_last_bound(node) || !returns) && !is_a_path() {
        sink(Lint::UnusedParens, node, node.text_range().start(), "unnecessary parentheses around type".into());
    }
}

/// What the lints of this file get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::PathStatements => {
            "a statement that a macro writes or that is in another macro's arguments; where the value is dropped, rustc says so and nagz says that the \
             statement has no effect, as only the type tells"
        }
        Lint::UnusedBraces => {
            "braces that a macro writes or that are in another macro's arguments, and those around a macro that isn't one of std's that nagz knows; those \
             around an `option_env!` of a name that isn't set, as an argument in edition 2024; a block that a `cfg` leaves one value"
        }
        _ => {
            "parentheses that a macro writes or that are in another macro's arguments, and those around a macro that isn't one of std's that nagz knows; \
             directly in the block of an `if let`, an `allow` on the statement, which rustc passes over"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places_with;
    use crate::{Config, Lint};

    const NONE: [u32; 0] = [];

    // The answers in these tests are rustc 1.100.1's (2026-12-26), but for those on macros that nagz doesn't know.

    /// Where `lint` is found in `text`, in the edition `year`.
    fn found(lint: Lint, text: &str, year: u16) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        config.edition = year;
        places_with(lint, text, config)
    }

    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        found(lint, &format!("fn f() {{\n{body}\n}}"), 2024).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_path_is_a_statement_that_does_nothing() {
        let of = |body| columns(Lint::PathStatements, body);
        assert_eq!(of("a; (b); #[c] d; self; a::<u8>::b;"), [1, 4, 14, 17, 23]);
        assert_eq!(of("a(); a.b; &a; a!(); { a }; a"), NONE);
    }

    #[test]
    fn parentheses_stay_where_the_text_means_something_else_without_them() {
        let of = |body| columns(Lint::UnusedParens, body);
        assert_eq!(of("let a = (1); if (a) {} g((a)); return (a);"), [9, 17, 26, 39]);
        assert_eq!(of("if (a == S {}) {} let a = ({ 1 } + 1); let true = (a || b) else {}; let a = (1, ); let a = #[b] (1);"), NONE);
        // A `move` or an `async` block isn't a statement by itself, and a method's receiver isn't looked at.
        assert_eq!(of("let a = ({ 1 }.b() + 1); let a = (async {} + 1);"), [9, 34]);
    }

    #[test]
    fn what_a_macro_of_ones_own_writes_is_not_guessed_at() {
        for lint in [Lint::UnusedParens, Lint::UnusedBraces] {
            assert_eq!(columns(lint, "a = (m!()); a = { m!() }; if (a == m!()) {} let a = (m!() + 1);"), NONE);
        }
        assert_eq!(columns(Lint::UnusedParens, "let a = (vec![1]); if (matches!(a, b) && c) {} if (c && matches!(a, b)) {}"), [9, 51]);
        // What some become hangs on their arguments, and on the edition.
        let of = |text: &str, year| found(Lint::UnusedParens, &format!("fn f() {{ if ({text} || b) {{}} }}"), year).len();
        for name in ["todo", "unimplemented", "unreachable"] {
            assert_eq!(
                [of(&format!("{name}!()"), 2024), of(&format!("{name}!(\"a\")"), 2024), of(&format!("{name}!(\"{{}}\", a)"), 2018)],
                [1, 0, 0]
            );
        }
        assert_eq!([of("panic!()", 2018), of("panic!()", 2021), of("panic!(\"a\")", 2021)], [0, 1, 0]);
        assert_eq!([of("dbg!()", 2024), of("dbg!(a,)", 2024), of("dbg!(a, b)", 2024)], [0, 0, 1]);
        // One that has the name of one of std's.
        assert_eq!(found(Lint::UnusedParens, "macro_rules! vec { () => { {} } }\nfn f() { let a = (vec![] + 1); }", 2024), []);
    }

    #[test]
    fn a_type_keeps_the_parentheses_that_its_bounds_need() {
        let of = |ty: &str| found(Lint::UnusedParens, &format!("type A = {ty};"), 2024).into_iter().map(|(_, c)| c).collect::<Vec<u32>>();
        assert_eq!(of("(u8)"), [10]);
        assert_eq!(of("&(dyn A)"), [11]);
        assert_eq!(of("&(dyn A + B)"), NONE);
        assert_eq!(of("B<dyn Fn() -> (dyn A) + B>"), NONE);
        assert_eq!(of("B<dyn B + Fn() -> (dyn A)>"), [28]);
        assert_eq!(of("B<dyn (Fn() -> A) + (B)>"), [30]);
    }

    #[test]
    fn a_global_path_after_dyn_needs_parentheses_in_edition_2015() {
        let text = "type A = Box<dyn (::a::B)>;";
        assert_eq!(found(Lint::UnusedParens, text, 2015), []);
        assert_eq!(found(Lint::UnusedParens, text, 2018), [(1, 18)]);
    }

    #[test]
    fn braces_around_an_argument_drop_its_temporaries_in_edition_2024() {
        let text = "fn f() { g({ a }); g({ a() }); for _ in { a } {} }";
        assert_eq!(found(Lint::UnusedBraces, text, 2021), [(1, 12), (1, 22), (1, 41)]);
        assert_eq!(found(Lint::UnusedBraces, text, 2024), [(1, 12)]);
    }
}
