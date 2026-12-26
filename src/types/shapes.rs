//! What in a file's syntax looks like a finding of the lints that only types answer, for the places that have no answer: code
//! that no build rust-analyzer looks at has, and the arguments of a macro that it can't expand.
//!
//! A shape is no finding. Whatever clippy reports has one, but in a macro's arguments, where a pattern `S {}` that nothing after
//! it tells from an expression has none.

use super::bounds;
use super::comparisons::{self, Compared, Order, judge, paired};
use super::constants::{self, Neutral, ordering, sides, token_of};
use super::consts::Int;
use super::made::calls_a_macro;
use super::{operators, results};
use crate::Lint;
use ra_ap_hir_def::hir::{ArithOp as Op, CmpOp as Compares, Ordering as Direction};
use ra_ap_syntax::ast::{self, ArithOp, HasArgList, HasAttrs, RangeItem};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken, TextSize};

/// Whether `text` may have a finding of `lint`, one of those that only types answer. It says yes for more than has one: what a
/// macro made may have no space between its words (`matcho{`), so a word is looked for in any other.
pub(super) fn may_have(text: &str, lint: Lint) -> bool {
    match lint {
        // A macro may have the `.await`.
        Lint::AwaitHoldingLock | Lint::AwaitHoldingRefcellRef => text.contains("await") || (text.contains("async") && calls_a_macro(text)),
        Lint::ManualMap => text.contains("match") || ["if", "let", "else"].iter().all(|word| text.contains(word)),
        Lint::ErasingOp | Lint::IdentityOp => {
            text.contains(|c: char| c.is_ascii_digit()) && text.contains(['+', '-', '*', '/', '%', '|', '^', '&', '<', '>'])
                || ["MIN", "MAX"].iter().any(|name| text.contains(name))
        }
        Lint::IteratorStepByZero => text.contains("step_by"),
        Lint::IsDigitAsciiRadix => text.contains("is_digit"),
        Lint::RepeatOnce => text.contains("repeat"),
        Lint::SuspiciousSplitn => text.contains("splitn"),
        // A macro may have the other. One that has another name is `Wanted`'s to find.
        Lint::MinMax => text.contains("min") || text.contains("max"),
        Lint::ZeroDividedByZero => text.contains('0') && divides(text),
        // A macro may divide, add or shift.
        Lint::DurationSubsec => text.contains("subsec_"),
        Lint::ManualRemEuclid => text.contains('%') && (text.contains('+') || calls_a_macro(text)),
        Lint::ManualRotate => {
            let (left, right) = (text.contains("<<"), text.contains(">>"));
            (left && right) || ((left || right) && calls_a_macro(text))
        }
        // What is cast may be a constant of any name.
        Lint::CastNanToInt => text.contains("as"),
        Lint::IterNthZero => text.contains("nth"),
        Lint::IterSkipZero => text.contains("skip"),
        // A macro may put the brackets after something else.
        Lint::OutOfBoundsIndexing => {
            text.match_indices('[').any(|(at, _)| indexes(&text[..at])) || (text.contains('[') && calls_a_macro(text))
        }
        Lint::ReversedEmptyRanges => text.contains(".."),
        Lint::AbsurdExtremeComparisons => orders(text),
        Lint::BadBitMask | Lint::IneffectiveBitMask => {
            text.contains(['&', '|', '^']) && (orders(text) || text.contains("==") || text.contains("!="))
        }
        // A macro may make the two comparisons.
        Lint::ManualRangeContains => text.contains(['&', '|']) && (orders(text) || calls_a_macro(text)),
        Lint::ImpossibleComparisons | Lint::RedundantComparisons => text.contains("&&") && (orders(text) || calls_a_macro(text)),
        Lint::UnneededStructPattern => text.match_indices('{').any(|(at, _)| is_empty_brace(&text[at + 1..]) && !after_a_head(&text[..at])),
        _ => false,
    }
}

/// Whether `text` has a `<` or a `>` that may compare: not that of an arrow.
fn orders(text: &str) -> bool {
    text.contains('<') || text.match_indices('>').any(|(at, _)| !text[..at].ends_with(['=', '-']))
}

/// Whether the `macro_rules!` with the text `definition` may write a finding of [`comparisons::LINTS`] among `lints`.
pub(super) fn may_write_a_comparison(definition: &str, lints: &[Lint]) -> bool {
    lints.iter().any(|lint| match lint {
        Lint::BadBitMask | Lint::IneffectiveBitMask => may_have(definition, *lint),
        // The comparisons may be in the arguments.
        Lint::ManualRangeContains => definition.contains(['&', '|']),
        Lint::ImpossibleComparisons | Lint::RedundantComparisons => definition.contains("&&"),
        _ => false,
    })
}

/// Whether the `macro_rules!` with the text `definition` may write a finding of [`results::LINTS`] among `lints`: the values may be in the
/// arguments.
pub(super) fn may_write_a_result(definition: &str, lints: &[Lint]) -> bool {
    lints.iter().any(|lint| match lint {
        Lint::MinMax => may_have(definition, *lint),
        Lint::ZeroDividedByZero => divides(definition),
        _ => false,
    })
}

/// Whether the `macro_rules!` with the text `definition` may write a finding of [`operators::LINTS`] among `lints`: the operands may be in the
/// arguments.
pub(super) fn may_write_an_operation(definition: &str, lints: &[Lint]) -> bool {
    lints.iter().any(|lint| match lint {
        Lint::DurationSubsec => definition.contains("subsec_"),
        Lint::ManualRemEuclid => definition.contains('%'),
        Lint::ManualRotate => definition.contains("<<") || definition.contains(">>"),
        Lint::CastNanToInt => may_have(definition, *lint),
        _ => false,
    })
}

/// Whether `text` has a `/` that isn't a comment's.
fn divides(text: &str) -> bool {
    text.match_indices('/').any(|(at, _)| !text[..at].ends_with(['/', '*']) && !text[at + 1..].starts_with(['/', '*']))
}

/// Whether the `{` before `rest` closes with nothing in it but `..`.
fn is_empty_brace(rest: &str) -> bool {
    let rest = skip_blank(rest);
    skip_blank(rest.strip_prefix("..").unwrap_or(rest)).starts_with('}')
}

/// Whether a `[` after `before` may be an index's: one after a word may be a type's or an array too.
fn indexes(before: &str) -> bool {
    let before = before.trim_end();
    before.ends_with(|c: char| c == '_' || c.is_alphanumeric() || ")]}?\"'".contains(c)) || before.ends_with("*/")
}

/// Whether what ends in `before` is the head of a function without a result.
fn after_a_head(before: &str) -> bool {
    before.trim_end().ends_with(')')
}

/// `text` without the spaces and comments that it starts with.
fn skip_blank(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let after = match text.get(..2) {
            Some("//") => text.split_once('\n').map(|(_, rest)| rest),
            // One in another ends early here, and what is left is then taken for code.
            Some("/*") => text.split_once("*/").map(|(_, rest)| rest),
            _ => return text,
        };
        let Some(rest) = after else { return "" };
        text = rest;
    }
}

/// The shapes in `root`, each with a token to say where it is, and where it ends.
pub(crate) fn shapes(root: &SyntaxNode, lints: &[Lint]) -> Vec<(Lint, SyntaxToken, TextSize)> {
    let mut out = Vec::new();
    let mut add = |lint: Lint, token: Option<SyntaxToken>, end: TextSize| {
        if lints.contains(&lint) {
            out.extend(token.map(|token| (lint, token, end)));
        }
    };
    if !lints.iter().any(|lint| lint.needs_types()) {
        return out;
    }
    for node in root.descendants() {
        match node.kind() {
            K::RECORD_PAT => {
                let pat = ast::RecordPat::cast(node.clone());
                if pat.as_ref().and_then(ast::RecordPat::record_pat_field_list).is_some_and(|list| list.fields().next().is_none()) {
                    add(Lint::UnneededStructPattern, node.first_token(), node.text_range().end());
                }
            }
            K::MATCH_EXPR | K::IF_EXPR => {
                let keyword = node.children_with_tokens().filter_map(NodeOrToken::into_token);
                let keyword = keyword.into_iter().find(|t| matches!(t.kind(), K::MATCH_KW | K::IF_KW));
                if ast::Expr::cast(node.clone()).is_some_and(|e| maps_by_hand(&e)) && !in_const_fn(&node) {
                    add(Lint::ManualMap, keyword, node.text_range().end());
                }
            }
            K::BIN_EXPR | K::CALL_EXPR | K::CAST_EXPR | K::INDEX_EXPR | K::METHOD_CALL_EXPR | K::RANGE_EXPR => {
                for lint in of_values(&node) {
                    add(lint, token_of(&node), token_of(&node).map_or_else(TextSize::default, |t| t.text_range().start()));
                }
            }
            // What is held may be anywhere before it.
            K::AWAIT_EXPR => {
                let keyword = node.children_with_tokens().filter_map(NodeOrToken::into_token).find(|t| t.kind() == K::AWAIT_KW);
                for lint in super::awaits::LINTS {
                    add(lint, keyword.clone(), start_of(keyword.as_ref()));
                }
            }
            K::TOKEN_TREE if is_argument(&node) => {
                for keyword in node.children_with_tokens().filter_map(NodeOrToken::into_token).filter(is_wait) {
                    for lint in super::awaits::LINTS {
                        add(lint, Some(keyword.clone()), start_of(Some(&keyword)));
                    }
                }
                if node.parent().is_some_and(|n| n.kind() == K::MACRO_CALL) {
                    for (lint, at) in values_in_tokens(&node, lints) {
                        add(lint, node.token_at_offset(at).right_biased(), at);
                    }
                }
                for element in node.children_with_tokens() {
                    match element {
                        NodeOrToken::Node(tree) => {
                            if is_bare_pattern(&tree) {
                                add(Lint::UnneededStructPattern, tree.first_token(), tree.text_range().end());
                            }
                        }
                        NodeOrToken::Token(token) => {
                            if let Some(end) = maps_in_tokens(&token) {
                                add(Lint::ManualMap, Some(token), end);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn start_of(token: Option<&SyntaxToken>) -> TextSize {
    token.map_or_else(TextSize::default, |t| t.text_range().start())
}

/// Whether `token`, in a macro's arguments, is the `await` of an `.await`.
fn is_wait(token: &SyntaxToken) -> bool {
    matches!(token.kind(), K::AWAIT_KW | K::IDENT) && token.text() == "await" && token.prev_token().is_some_and(|t| t.kind() == K::DOT)
}

/// What the syntax says of an operand.
#[derive(Clone, Copy)]
enum Value {
    Is(Int),
    /// It may have one: a constant's name, or something that is made of numbers.
    Any,
    No,
}

/// The lints of [`constants::LINTS`], [`comparisons::LINTS`], [`results::LINTS`] and [`operators::LINTS`], and [`bounds::LINT`], that `node` looks
/// like a finding of.
fn of_values(node: &SyntaxNode) -> Vec<Lint> {
    match ast::Expr::cast(node.clone()) {
        Some(ast::Expr::BinExpr(e)) => {
            let mut out = of_comparisons(&e);
            if e.op_kind() == Some(ast::BinaryOp::ArithOp(ArithOp::Div)) && [e.lhs(), e.rhs()].into_iter().all(may_be_zero_float) {
                out.push(Lint::ZeroDividedByZero);
            }
            out.extend(of_operators(&e));
            let (Some(left), Some(right), Some(ast::BinaryOp::ArithOp(op))) = (e.lhs(), e.rhs(), e.op_kind()) else { return out };
            let (left, right) = (value(left, false), value(right, false));
            let may_be = |value: Value, neutral: Neutral| match value {
                Value::Is(n) => neutral.may_be(n),
                Value::Any => true,
                Value::No => false,
            };
            let erases = match op {
                ArithOp::Mul | ArithOp::BitAnd => may_be(left, Neutral::Zero) || may_be(right, Neutral::Zero),
                ArithOp::Div => may_be(left, Neutral::Zero),
                _ => false,
            };
            let is_identity = match (sides(lowered(op)), left, right) {
                (Some((neutral, both)), ..) => may_be(right, neutral) || (both && may_be(left, neutral)),
                (None, Value::Is(l), Value::Is(r)) => ordering(l, r).is_lt() || matches!((l, r), (_, Int::Signed(_)) | (Int::Signed(_), _)),
                (None, Value::No, _) | (None, _, Value::No) => false,
                (None, ..) => true,
            };
            let found = [(erases, Lint::ErasingOp), (is_identity, Lint::IdentityOp)];
            out.extend(found.into_iter().filter_map(|(found, lint)| found.then_some(lint)));
            out
        }
        Some(ast::Expr::CastExpr(e)) => {
            // Any other name may be a type's that is an integer.
            let is_a_float = matches!(e.ty().map(|ty| ty.syntax().text().to_string()).as_deref(), Some("f16" | "f32" | "f64" | "f128"));
            let may_be = !is_a_float && e.expr().is_some_and(may_be_nan);
            if may_be { vec![Lint::CastNanToInt] } else { Vec::new() }
        }
        Some(ast::Expr::MethodCallExpr(e)) => {
            if may_be_undone(&ast::Expr::from(e.clone())) {
                return vec![Lint::MinMax];
            }
            let mut args = e.arg_list().into_iter().flat_map(|list| list.args());
            let (Some(by), more) = (args.next(), args.count()) else { return Vec::new() };
            let Some(lint) = e.name_ref().and_then(|name| constants::by_number(name.text(), more + 1)) else { return Vec::new() };
            let may_be_it = match value(by, matches!(lint, Lint::IteratorStepByZero | Lint::SuspiciousSplitn)) {
                Value::Is(n) => constants::is_looked_for(lint, n),
                Value::Any => true,
                Value::No => false,
            };
            if may_be_it { vec![lint] } else { Vec::new() }
        }
        Some(e @ ast::Expr::CallExpr(_)) if may_be_undone(&e) => vec![Lint::MinMax],
        Some(ast::Expr::IndexExpr(e)) => {
            let may_be = |e: Option<ast::Expr>, least: u128| match e.map(|e| value(e, true)) {
                Some(Value::Is(Int::Unsigned(n))) => n >= least,
                Some(Value::Any) => true,
                Some(Value::Is(Int::Signed(_)) | Value::No) | None => false,
            };
            let mut index = e.index();
            while let Some(ast::Expr::ParenExpr(parens)) = index {
                index = parens.expr();
            }
            let may_be_outside = match index {
                Some(ast::Expr::RangeExpr(range)) => {
                    let is_closed = range.op_kind() == Some(ast::RangeOp::Inclusive);
                    may_be(range.start(), 1) || may_be(range.end(), u128::from(!is_closed))
                }
                Some(ast::Expr::BlockExpr(block)) if block.const_token().is_some() => false,
                index => may_be(index, 0),
            };
            if may_be_outside { vec![bounds::LINT] } else { Vec::new() }
        }
        Some(ast::Expr::RangeExpr(e)) => {
            let (Some(start), Some(end)) = (e.start(), e.end()) else { return Vec::new() };
            let may_be_empty = match (value(start, true), value(end, true)) {
                (Value::Is(start), Value::Is(end)) => {
                    let around = node.ancestors().skip(1).find(|n| n.kind() != K::PAREN_EXPR).map(|n| n.kind());
                    ordering(start, end).is_gt()
                        || (start == end && e.op_kind() == Some(ast::RangeOp::Exclusive) && around == Some(K::FOR_EXPR))
                }
                (Value::No, _) | (_, Value::No) => false,
                _ => true,
            };
            if may_be_empty { vec![Lint::ReversedEmptyRanges] } else { Vec::new() }
        }
        _ => Vec::new(),
    }
}

/// `e` as a `min` or a `max` of two: whether it is a `max`, and the two. A function that a `use` gave another name counts only when that has one
/// of the two in it.
fn end(e: &ast::Expr) -> Option<(bool, [ast::Expr; 2])> {
    match without_parens(e.clone())? {
        ast::Expr::MethodCallExpr(e) => {
            let mut args = e.arg_list()?.args();
            let (one, None) = (args.next()?, args.next()) else { return None };
            Some((results::is_max(e.name_ref()?.text())?, [e.receiver()?, one]))
        }
        ast::Expr::CallExpr(e) => {
            let mut args = e.arg_list()?.args();
            let (one, other, None) = (args.next()?, args.next()?, args.next()) else { return None };
            let Some(ast::Expr::PathExpr(callee)) = e.expr() else { return None };
            let name = callee.path()?.segment()?.name_ref()?.text().to_ascii_lowercase();
            (name.contains("max") != name.contains("min")).then_some((name.contains("max"), [one, other]))
        }
        _ => None,
    }
}

/// Whether `e` looks like a finding of `min_max`.
fn may_be_undone(e: &ast::Expr) -> bool {
    let Some((outer_is_max, [left, right])) = end(e) else { return false };
    [(&left, &right), (&right, &left)].into_iter().any(|(bound, other)| {
        let Some((_, inner)) = end(other).filter(|(is_max, _)| *is_max != outer_is_max) else { return false };
        inner.into_iter().any(|inner| match (local(bound.clone()), local(inner)) {
            (Value::No, _) | (_, Value::No) => false,
            (Value::Is(outer), Value::Is(inner)) => results::is_always_outer(outer_is_max, ordering(outer, inner)),
            _ => true,
        })
    })
}

/// [`ordered`] for a value that no name but one of std's counts in.
fn local(e: ast::Expr) -> Value {
    let is_named = |name: ast::NameRef| !matches!(name.text(), "MIN" | "MAX") && !name.text().contains(char::is_lowercase);
    if e.syntax().descendants().filter_map(ast::NameRef::cast).any(is_named) { Value::No } else { ordered(e) }
}

/// Whether `e` may be a `0.0`.
fn may_be_zero_float(e: Option<ast::Expr>) -> bool {
    let float = |e: &ast::Literal| {
        let digits = match e.kind() {
            ast::LiteralKind::FloatNumber(n) => n.value_string(),
            ast::LiteralKind::IntNumber(n) if matches!(n.suffix(), Some("f32" | "f64")) => n.value_string(),
            _ => return None,
        };
        digits.parse::<f64>().ok()
    };
    match e.and_then(without_parens) {
        Some(ast::Expr::Literal(e)) => float(&e) == Some(0.0),
        Some(e) => {
            let has_a_float = e.syntax().descendants().filter_map(ast::Literal::cast).any(|e| float(&e).is_some());
            has_a_float && !matches!(local(e), Value::No)
        }
        None => false,
    }
}

/// Whether `e` may be a NaN: a constant with that in its name, or what is made of a float or of an infinity. A constant with another name
/// isn't taken for one: most casts of a name are of an integer.
fn may_be_nan(e: ast::Expr) -> bool {
    let e = without_parens(e);
    let Some(e) = e.filter(|e| !matches!(e, ast::Expr::Literal(_)) && !matches!(ordered(e.clone()), Value::No)) else { return false };
    let names: Vec<String> = e.syntax().descendants().filter_map(ast::NameRef::cast).map(|name| name.text().to_uppercase()).collect();
    let is_named = |of: &str| names.iter().any(|name| name.contains(of));
    let is_a_float = |e: ast::Literal| match e.kind() {
        ast::LiteralKind::FloatNumber(_) => true,
        ast::LiteralKind::IntNumber(n) => matches!(n.suffix(), Some("f32" | "f64")),
        _ => false,
    };
    let computes = e.syntax().descendants().any(|n| n.kind() == K::BIN_EXPR);
    is_named("NAN") || (computes && (is_named("INF") || e.syntax().descendants().filter_map(ast::Literal::cast).any(is_a_float)))
}

/// The lints of [`operators::LINTS`] on two operands that `e` looks like a finding of.
fn of_operators(e: &ast::BinExpr) -> Option<Lint> {
    let (left, right, ast::BinaryOp::ArithOp(op)) = (e.lhs()?, e.rhs()?, e.op_kind()?) else { return None };
    match op {
        ArithOp::Div => {
            let Some(ast::Expr::MethodCallExpr(call)) = without_parens(left) else { return None };
            let name = call.name_ref()?.text().to_string();
            let may_be = match local(right) {
                Value::Is(Int::Unsigned(by)) => operators::subsec(&name, by).is_some(),
                Value::Any => matches!(name.as_str(), "subsec_micros" | "subsec_nanos"),
                Value::Is(Int::Signed(_)) | Value::No => false,
            };
            (may_be && call.arg_list()?.args().next().is_none()).then_some(Lint::DurationSubsec)
        }
        ArithOp::Rem => is_euclids(left, &right).then_some(Lint::ManualRemEuclid),
        ArithOp::Add | ArithOp::BitOr => rotates(left, right).then_some(Lint::ManualRotate),
        _ => None,
    }
}

/// `e` as an operation: its operands and what it does with them.
fn operation(e: ast::Expr) -> Option<(ast::Expr, ArithOp, ast::Expr)> {
    let Some(ast::Expr::BinExpr(e)) = without_parens(e) else { return None };
    let ast::BinaryOp::ArithOp(op) = e.op_kind()? else { return None };
    Some((e.lhs()?, op, e.rhs()?))
}

/// Whether `left % by` looks like a `(x % c + c) % c`.
fn is_euclids(left: ast::Expr, by: &ast::Expr) -> bool {
    let Some((one, ArithOp::Add, other)) = operation(left) else { return false };
    let is_by = |e: &ast::Expr| match (local(e.clone()), local(by.clone())) {
        (Value::Is(one), Value::Is(by)) => one == by && matches!(by, Int::Unsigned(1..)),
        (Value::No, _) | (_, Value::No) => false,
        _ => true,
    };
    [(&one, &other), (&other, &one)].into_iter().any(|(added, rest)| {
        let Some((of, ArithOp::Rem, first)) = operation(rest.clone()) else { return false };
        let is_a_name =
            matches!(without_parens(of), Some(ast::Expr::PathExpr(e)) if e.path().is_some_and(|path| path.qualifier().is_none()));
        is_a_name && is_by(added) && is_by(&first)
    })
}

/// Whether `left | right` looks like the two shifts of a rotation.
fn rotates(left: ast::Expr, right: ast::Expr) -> bool {
    let (Some((shifted, one, left)), Some((with, other, right))) = (operation(left), operation(right)) else { return false };
    if !matches!((one, other), (ArithOp::Shl, ArithOp::Shr) | (ArithOp::Shr, ArithOp::Shl)) || names(&shifted) != names(&with) {
        return false;
    }
    let widths = || [8, 16, 32, 64, 128].into_iter();
    let by_numbers = match (local(left.clone()), local(right.clone())) {
        (Value::Is(Int::Unsigned(one)), Value::Is(Int::Unsigned(other))) => widths().any(|bits| operators::is_all_of(bits, one, other)),
        (Value::No, _) | (_, Value::No) => false,
        _ => true,
    };
    let leaves = |rest: &ast::Expr, amount: &ast::Expr| {
        let Some((from, op, less)) = operation(rest.clone()) else { return false };
        let may_be = match local(from) {
            Value::Is(Int::Unsigned(from)) => widths().any(|bits| operators::is_the_rest(bits, from, lowered(op))),
            Value::Is(Int::Signed(_)) | Value::No => false,
            Value::Any => matches!(op, ArithOp::Sub | ArithOp::BitXor),
        };
        may_be && names(&less) == names(amount)
    };
    by_numbers || leaves(&right, &left) || leaves(&left, &right)
}

/// The names in `e` but for those of constants: two expressions that are the same to clippy have the same.
fn names(e: &ast::Expr) -> Vec<String> {
    let names = e.syntax().descendants().filter_map(ast::NameRef::cast).map(|name| name.text().to_string());
    let mut names: Vec<String> = names.filter(|name| name.contains(|c: char| c.is_lowercase() || c.is_ascii_digit())).collect();
    names.sort_unstable();
    names
}

/// The lints of [`comparisons::LINTS`] that `e` looks like a finding of.
fn of_comparisons(e: &ast::BinExpr) -> Vec<Lint> {
    let (Some(left), Some(right), Some(op)) = (e.lhs(), e.rhs(), e.op_kind()) else { return Vec::new() };
    let mut out = Vec::new();
    match op {
        ast::BinaryOp::CmpOp(op) => {
            if let ast::CmpOp::Ord { ordering, strict } = op {
                let (less, more) = if ordering == ast::Ordering::Less { (&left, &right) } else { (&right, &left) };
                if may_be_an_end(less, !strict, true) || may_be_an_end(more, true, !strict) {
                    out.push(Lint::AbsurdExtremeComparisons);
                }
            }
            let compared = Compared::of(compares(op));
            out.extend(of_mask(&left, &right, compared));
            if out.iter().all(|lint| *lint == Lint::AbsurdExtremeComparisons) {
                out.extend(of_mask(&right, &left, compared.swapped()));
            }
        }
        ast::BinaryOp::LogicOp(_) | ast::BinaryOp::ArithOp(ArithOp::BitAnd | ArithOp::BitOr) => {
            if op == ast::BinaryOp::LogicOp(ast::LogicOp::And) {
                out.extend(of_pair(&left, &right));
            }
            if in_const_fn(e.syntax()) {
                return out;
            }
            let Some((name, last, is_below)) = bound(right) else { return out };
            let mut first = Some(left);
            while let Some(e) = first {
                let is_other = |(other, value, side): (String, Value, bool)| other == name && side != is_below && may_differ(value, last);
                if bound(e.clone()).is_some_and(is_other) {
                    out.push(Lint::ManualRangeContains);
                    return out;
                }
                first = match without_parens(e) {
                    Some(ast::Expr::BinExpr(e)) if e.op_kind() == Some(op) => e.rhs(),
                    _ => None,
                };
            }
        }
        _ => {}
    }
    out
}

/// The lints on two comparisons of one thing that `left && right` looks like a finding of.
fn of_pair(left: &ast::Expr, right: &ast::Expr) -> Vec<Lint> {
    let mut out: Vec<Lint> = Vec::new();
    for (name, one, value) in against(left) {
        for (other_name, other, other_value) in against(right) {
            let found = match (value, other_value) {
                _ if name != other_name => Vec::new(),
                (Value::Is(a), Value::Is(b)) => paired(one, other, ordering(a, b)).into_iter().map(|(lint, _)| lint).collect(),
                _ if one.is_less == other.is_less => vec![Lint::RedundantComparisons],
                _ => vec![Lint::ImpossibleComparisons],
            };
            out.extend(found);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// `e` as a comparison with what may be a constant, on either side: the names in what is compared with it, how, and the constant. Two that
/// are the same to clippy have the same names, but for those of constants.
fn against(e: &ast::Expr) -> Vec<(Vec<String>, Order, Value)> {
    let Some(ast::Expr::BinExpr(e)) = without_parens(e.clone()) else { return Vec::new() };
    let Some(ast::BinaryOp::CmpOp(ast::CmpOp::Ord { ordering, strict })) = e.op_kind() else { return Vec::new() };
    let (Some(left), Some(right)) = (e.lhs(), e.rhs()) else { return Vec::new() };
    let op = Order { is_less: ordering == ast::Ordering::Less, strict };
    let sides = [(&left, op, right.clone()), (&right, op.turned(), left.clone())];
    let sides = sides.into_iter().map(|(compared, op, value)| (names(compared), op, ordered(value)));
    sides.filter(|(.., value)| !matches!(value, Value::No)).collect()
}

/// Whether two bounds may make a range: a number and itself make none that clippy reports.
fn may_differ(one: Value, other: Value) -> bool {
    !matches!((one, other), (Value::Is(one), Value::Is(other)) if one == other)
}

fn compares(op: ast::CmpOp) -> Compares {
    match op {
        ast::CmpOp::Eq { negated } => Compares::Eq { negated },
        ast::CmpOp::Ord { ordering: ast::Ordering::Less, strict } => Compares::Ord { ordering: Direction::Less, strict },
        ast::CmpOp::Ord { ordering: ast::Ordering::Greater, strict } => Compares::Ord { ordering: Direction::Greater, strict },
    }
}

fn without_parens(mut e: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(inner) = e {
        e = inner.expr()?;
    }
    Some(e)
}

/// Whether `e` may be the least value of its type, if that counts, or the greatest.
fn may_be_an_end(e: &ast::Expr, is_least: bool, is_most: bool) -> bool {
    if let Some(ast::Expr::Literal(e)) = without_parens(e.clone())
        && let ast::LiteralKind::Bool(is_true) = e.kind()
    {
        return if is_true { is_most } else { is_least };
    }
    match value(e.clone(), true) {
        Value::Is(Int::Unsigned(n)) => (is_least && n == 0) || (is_most && n >= 0x7f && n.checked_add(1).is_none_or(u128::is_power_of_two)),
        Value::Is(Int::Signed(n)) => is_least && n == 0,
        Value::Any => true,
        Value::No => false,
    }
}

/// The lints on masks that `masked`, compared with `with`, looks like a finding of.
fn of_mask(masked: &ast::Expr, with: &ast::Expr, compared: Compared) -> Vec<Lint> {
    let Some(ast::Expr::BinExpr(masked)) = without_parens(masked.clone()) else { return Vec::new() };
    let (Some(left), Some(right), Some(ast::BinaryOp::ArithOp(op @ (ArithOp::BitAnd | ArithOp::BitOr | ArithOp::BitXor)))) =
        (masked.lhs(), masked.rhs(), masked.op_kind())
    else {
        return Vec::new();
    };
    let mask = match value(right, true) {
        Value::No => value(left, true),
        mask => mask,
    };
    match (mask, value(with.clone(), true)) {
        (Value::No, _) | (_, Value::No) => Vec::new(),
        (Value::Is(Int::Unsigned(mask)), Value::Is(Int::Unsigned(with))) => {
            judge(lowered(op), compared, mask, with, true).into_iter().map(|(lint, _)| lint).collect()
        }
        _ => vec![Lint::BadBitMask, Lint::IneffectiveBitMask],
    }
}

/// `e` as a variable's comparison with what may be a constant: its name, the value, and whether the variable is below that.
fn bound(e: ast::Expr) -> Option<(String, Value, bool)> {
    let Some(ast::Expr::BinExpr(e)) = without_parens(e) else { return None };
    let Some(ast::BinaryOp::CmpOp(ast::CmpOp::Ord { ordering, .. })) = e.op_kind() else { return None };
    let is_less = ordering == ast::Ordering::Less;
    let variable = |e: ast::Expr| match without_parens(e) {
        Some(ast::Expr::PathExpr(e)) => {
            let name = e.path().filter(|path| path.qualifier().is_none())?.segment()?.syntax().text().to_string();
            name.contains(char::is_lowercase).then_some(name)
        }
        _ => None,
    };
    let (left, right) = (e.lhs()?, e.rhs()?);
    let (name, value, is_below) = match variable(left.clone()) {
        Some(name) => (name, right, is_less),
        None => (variable(right)?, left, !is_less),
    };
    let value = ordered(value);
    (!matches!(value, Value::No)).then_some((name, value, is_below))
}

/// [`value`] for what is only compared, which may be no number.
fn ordered(e: ast::Expr) -> Value {
    let all = |mut parts: &mut dyn Iterator<Item = ast::Expr>| {
        if (&mut parts).any(|e| matches!(ordered(e), Value::No)) { Value::No } else { Value::Any }
    };
    match e {
        ast::Expr::ParenExpr(e) => e.expr().map_or(Value::No, ordered),
        ast::Expr::RefExpr(e) => all(&mut e.expr().into_iter()),
        ast::Expr::Literal(ref literal) if !matches!(literal.kind(), ast::LiteralKind::IntNumber(_)) => Value::Any,
        ast::Expr::PrefixExpr(ref prefix) if matches!(value(e.clone(), true), Value::No) => all(&mut prefix.expr().into_iter()),
        ast::Expr::BinExpr(e) => all(&mut e.lhs().into_iter().chain(e.rhs())),
        ast::Expr::TupleExpr(e) => all(&mut e.fields()),
        ast::Expr::ArrayExpr(e) => match e.kind() {
            ast::ArrayExprKind::ElementList(elements) => all(&mut elements.into_iter()),
            ast::ArrayExprKind::Repeat { initializer, .. } => all(&mut initializer.into_iter()),
        },
        e => value(e, true),
    }
}

fn lowered(op: ArithOp) -> Op {
    match op {
        ArithOp::Add => Op::Add,
        ArithOp::Mul => Op::Mul,
        ArithOp::Sub => Op::Sub,
        ArithOp::Div => Op::Div,
        ArithOp::Rem => Op::Rem,
        ArithOp::Shl => Op::Shl,
        ArithOp::Shr => Op::Shr,
        ArithOp::BitXor => Op::BitXor,
        ArithOp::BitOr => Op::BitOr,
        ArithOp::BitAnd => Op::BitAnd,
    }
}

/// What `e` may be the value of. A constant that is `named` by itself counts for some lints alone.
fn value(e: ast::Expr, named: bool) -> Value {
    let any = |parts: [Option<ast::Expr>; 2]| {
        let is_one = |e: Option<ast::Expr>| e.is_some_and(|e| !matches!(value(e, named), Value::No));
        if parts.into_iter().all(is_one) { Value::Any } else { Value::No }
    };
    match e {
        ast::Expr::ParenExpr(e) => e.expr().map_or(Value::No, |e| value(e, named)),
        // A range's bound is no reference, and there it is one that has no finding.
        ast::Expr::RefExpr(e) => e.expr().map_or(Value::No, |e| value(e, named)),
        ast::Expr::Literal(e) => match e.kind() {
            ast::LiteralKind::IntNumber(n) => n.value().map_or(Value::No, |n| Value::Is(Int::Unsigned(n))),
            ast::LiteralKind::Byte(_) => Value::Any,
            _ => Value::No,
        },
        ast::Expr::PrefixExpr(e) => match (e.op_kind(), e.expr().map_or(Value::No, |e| value(e, named))) {
            (_, Value::No) => Value::No,
            (Some(ast::UnaryOp::Neg), Value::Is(Int::Unsigned(n))) => Value::Is(Int::Signed(n.cast_signed().wrapping_neg())),
            _ => Value::Any,
        },
        ast::Expr::BinExpr(e) => any([e.lhs(), e.rhs()]),
        ast::Expr::IfExpr(e) => {
            let other = e.else_branch().map(|other| match other {
                ast::ElseBranch::Block(e) => ast::Expr::from(e),
                ast::ElseBranch::IfExpr(e) => ast::Expr::from(e),
            });
            any([e.then_branch().map(ast::Expr::from), other])
        }
        ast::Expr::BlockExpr(e) => match alone(ast::Expr::from(e)) {
            Some(ast::Expr::BlockExpr(_)) | None => Value::No,
            Some(e) => value(e, named),
        },
        ast::Expr::PathExpr(e) => {
            let Some(path) = e.path() else { return Value::No };
            let name = path.segment().and_then(|s| s.name_ref()).map_or_else(String::new, |n| n.text().to_string());
            let is_constant = !name.is_empty() && !name.contains(char::is_lowercase);
            let is_std = name == "MIN" || name == "MAX";
            if is_constant && (named || is_std) { Value::Any } else { Value::No }
        }
        ast::Expr::FieldExpr(e) if named => match e.expr().map(|e| value(e, named)) {
            Some(Value::Any) => Value::Any,
            _ => Value::No,
        },
        _ => Value::No,
    }
}

/// The shapes of [`of_values`] in the arguments `tree` of a macro's call, read as code, each with where its [`token_of`] starts.
fn values_in_tokens(tree: &SyntaxNode, lints: &[Lint]) -> Vec<(Lint, TextSize)> {
    const BEFORE: &str = "fn f() { let _ = ";
    let text = tree.text().to_string();
    let mut all = constants::LINTS.iter().chain(comparisons::LINTS).chain(results::LINTS).chain(operators::LINTS).chain([&bounds::LINT]);
    if !all.any(|lint| lints.contains(lint) && may_have(&text, *lint)) {
        return Vec::new();
    }
    let Some(file) = crate::nesting::tree(&format!("{BEFORE}{text}; }}")) else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |lint: Lint, at: TextSize| {
        let at = at.checked_sub(TextSize::of(BEFORE)).map(|at| at + tree.text_range().start());
        out.extend(at.filter(|at| tree.text_range().contains(*at)).map(|at| (lint, at)));
    };
    for node in file.syntax().descendants() {
        if node.kind() == K::TOKEN_TREE && node.parent().is_some_and(|n| n.kind() == K::MACRO_CALL) {
            for (lint, at) in values_in_tokens(&node, lints) {
                add(lint, at);
            }
        } else if let Some(token) = token_of(&node) {
            for lint in of_values(&node) {
                add(lint, token.text_range().start());
            }
        }
    }
    out
}

/// Whether the token tree `tree` is in a macro's call: what a macro's definition or an attribute has is no code yet.
fn is_argument(tree: &SyntaxNode) -> bool {
    let mut above = tree.ancestors().map(|n| n.kind()).skip_while(|k| *k == K::TOKEN_TREE);
    above.next() == Some(K::MACRO_CALL)
}

/// Whether `node` is in the body of a `const fn`, where clippy leaves `manual_map` alone.
fn in_const_fn(node: &SyntaxNode) -> bool {
    let body = node.ancestors().find(|n| matches!(n.kind(), K::FN | K::CLOSURE_EXPR));
    body.and_then(ast::Fn::cast).is_some_and(|f| f.const_token().is_some())
}

/// Whether `e` has two sides, of which one gives a call of something with one value and the other a name.
fn maps_by_hand(e: &ast::Expr) -> bool {
    let (one, other) = match e {
        ast::Expr::MatchExpr(m) => {
            let arms: Vec<ast::MatchArm> = m.match_arm_list().into_iter().flat_map(|l| l.arms()).collect();
            let [a, b] = &arms[..] else { return false };
            if arms.iter().any(|arm| arm.guard().is_some() || has_cfg(arm)) {
                return false;
            }
            let (Some(p), Some(q)) = (a.pat(), b.pat()) else { return false };
            if !(takes_one(p) || takes_one(q)) {
                return false;
            }
            (a.expr(), b.expr())
        }
        ast::Expr::IfExpr(i) => {
            let Some(ast::Expr::LetExpr(of)) = i.condition() else { return false };
            let Some(ast::ElseBranch::Block(or)) = i.else_branch() else { return false };
            if !of.pat().is_some_and(takes_one) {
                return false;
            }
            (i.then_branch().map(ast::Expr::from), Some(ast::Expr::from(or)))
        }
        _ => return false,
    };
    let (Some(one), Some(other)) = (one.and_then(alone), other.and_then(alone)) else { return false };
    let calls = |e: &ast::Expr| matches!(e, ast::Expr::CallExpr(c) if c.arg_list().is_some_and(|l| l.args().count() == 1));
    let names = |e: &ast::Expr| matches!(e, ast::Expr::PathExpr(_));
    (calls(&one) && names(&other)) || (names(&one) && calls(&other))
}

/// Whether `arm` has a `#[cfg]`, or something between it and the arm before it does: clippy then leaves the `match` alone.
pub(super) fn has_cfg(arm: &ast::MatchArm) -> bool {
    arm.attrs().any(|a| matches!(a.meta(), Some(ast::Meta::CfgMeta(_))))
}

/// `Some(x)` or the like, behind any `&`.
fn takes_one(mut pat: ast::Pat) -> bool {
    loop {
        pat = match pat {
            ast::Pat::RefPat(p) => match p.pat() {
                Some(p) => p,
                None => return false,
            },
            ast::Pat::ParenPat(p) => match p.pat() {
                Some(p) => p,
                None => return false,
            },
            ast::Pat::TupleStructPat(p) => {
                return p.fields().filter(|f| !matches!(f, ast::Pat::RestPat(_))).count() == 1;
            }
            _ => return false,
        }
    }
}

/// `e` without the parentheses and the blocks that have nothing else in them.
fn alone(mut e: ast::Expr) -> Option<ast::Expr> {
    loop {
        e = match e {
            ast::Expr::ParenExpr(p) => p.expr()?,
            ast::Expr::BlockExpr(b) => {
                let list = b.stmt_list()?;
                if list.statements().next().is_some() {
                    return None;
                }
                list.tail_expr()?
            }
            _ => return Some(e),
        }
    }
}

/// Where the `match` or `if let` that starts at `keyword`, in a macro's arguments, ends, if it is a shape.
fn maps_in_tokens(keyword: &SyntaxToken) -> Option<TextSize> {
    if !matches!(keyword.kind(), K::MATCH_KW | K::IF_KW) {
        return None;
    }
    let mut text = String::new();
    let mut or = keyword.kind() == K::MATCH_KW;
    let mut next: Option<SyntaxElement> = Some(NodeOrToken::Token(keyword.clone()));
    while let Some(element) = next {
        match &element {
            NodeOrToken::Node(tree) => {
                text.push_str(&tree.text().to_string());
                if or && is_brace(tree) {
                    let file = crate::nesting::tree(&format!("fn f() {{ {text} }}"))?;
                    let first = file.syntax().descendants().find(|n| matches!(n.kind(), K::MATCH_EXPR | K::IF_EXPR))?;
                    return maps_by_hand(&ast::Expr::cast(first)?).then(|| tree.text_range().end());
                }
            }
            NodeOrToken::Token(token) => {
                // A statement is over: what comes is another's.
                if token.kind() == K::SEMICOLON {
                    return None;
                }
                or |= token.kind() == K::ELSE_KW;
                text.push_str(token.text());
            }
        }
        next = element.next_sibling_or_token();
    }
    None
}

fn is_brace(tree: &SyntaxNode) -> bool {
    tree.first_token().is_some_and(|t| t.kind() == K::L_CURLY)
}

/// Whether `tree`, in a macro's arguments, is the braces of a pattern without fields: they have `..`, or what comes after them,
/// or after what they are in, is what a pattern has after it.
fn is_bare_pattern(tree: &SyntaxNode) -> bool {
    fn beside(of: &SyntaxNode, next: fn(&SyntaxElement) -> Option<SyntaxElement>) -> Option<SyntaxElement> {
        let mut at = next(&NodeOrToken::Node(of.clone()));
        while at.as_ref().is_some_and(|e| e.kind().is_trivia()) {
            at = at.as_ref().and_then(next);
        }
        at
    }
    let mut inside = tree.children_with_tokens().filter(|e| !e.kind().is_trivia()).map(|e| e.kind());
    let first = (inside.next(), inside.next());
    let rest = match first {
        (Some(K::L_CURLY), Some(K::R_CURLY)) => false,
        // `..` is two tokens in some trees.
        (Some(K::L_CURLY), Some(K::DOT | K::DOT2)) if inside.all(|k| matches!(k, K::DOT | K::R_CURLY)) => true,
        _ => return false,
    };
    let named = beside(tree, SyntaxElement::prev_sibling_or_token).is_some_and(|e| matches!(e.kind(), K::IDENT | K::R_ANGLE));
    if !named || rest {
        return named;
    }
    let mut around = Some(tree.clone());
    while let Some(of) = around.filter(|n| n.kind() == K::TOKEN_TREE) {
        let after = beside(&of, SyntaxElement::next_sibling_or_token).filter(|e| !matches!(e.kind(), K::R_PAREN | K::R_BRACK | K::COMMA));
        match after.map(|e| (e.kind(), e)) {
            None => around = of.parent(),
            Some((K::FAT_ARROW | K::PIPE | K::IF_KW, _)) => return true,
            Some((K::EQ, e)) => return e.next_sibling_or_token().is_none_or(|e| e.kind() != K::EQ),
            Some(_) => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(Lint, String)> {
        let lints = [Lint::ManualMap, Lint::UnneededStructPattern];
        let tree = crate::nesting::tree(text).expect("a file");
        let shapes = shapes(tree.syntax(), &lints);
        for (lint, ..) in &shapes {
            assert!(may_have(text, *lint), "{text}");
        }
        shapes.into_iter().map(|(lint, at, end)| (lint, text[at.text_range().start().into()..end.into()].to_owned())).collect()
    }

    fn in_body(body: &str) -> Vec<(Lint, String)> {
        found(&format!("fn f() {{ {body} }}"))
    }

    #[test]
    fn a_map_by_hand_is_seen_in_code_and_in_a_macro_s_arguments() {
        for text in [
            "match a { Some(x) => Some(x + 1), None => None }",
            "match a { None => { None } &Some(x) => unsafe { Some(f(x)) } }",
            "match (a) { Some(ref x) => (Some({ let y = x; y })), _ => None, }",
            "if let Some(x) = a { Some(x) } else { None }",
        ] {
            let want = [(Lint::ManualMap, text.to_owned())];
            assert_eq!(in_body(text), want, "{text}");
            assert_eq!(in_body(&format!("m!(1, {text})")), want, "{text}");
            assert_eq!(found(&format!("m! {{ fn f() {{ g(); {text} }} }}")), want, "{text}");
        }
    }

    #[test]
    fn what_is_no_map_has_no_shape() {
        for text in [
            "match a { Some(x) if x => Some(x), None => None }",
            "match a { Some(x) => Some(x), #[cfg(a)] None => None, }",
            "match a { Some(x) => { g(); Some(x) } None => None }",
            "match a { Some(..) => Some(1), None => None }",
            "match a { Some(x) => Some(x), None => None, _ => None }",
            "if a { Some(1) } else { None }",
            "if let Some(x) = a { Some(x) }",
            "if let Some(x) = a { Some(x) } else if b { None } else { None }",
        ] {
            assert_eq!(in_body(text), [], "{text}");
            assert_eq!(in_body(&format!("m!({text})")), [], "{text}");
        }
        assert_eq!(found("const fn f() { match a { Some(x) => Some(x), None => None } }"), []);
        assert_eq!(found("macro_rules! m { () => { match a { Some(x) => Some(x), None => None } }; }"), []);
    }

    /// The lints on values that `text`, the statements of a function, has the shape of.
    fn on_values(text: &str) -> Vec<Lint> {
        let text = format!("fn f() {{ {text}; }}");
        let tree = crate::nesting::tree(&text).expect("a tree");
        let found: Vec<Lint> =
            shapes(tree.syntax(), &[constants::LINTS, &[bounds::LINT]].concat()).into_iter().map(|(lint, ..)| lint).collect();
        // A body without the text of a lint isn't read for it.
        assert!(found.iter().all(|lint| may_have(&text, *lint)), "{text}: {found:?}");
        found
    }

    #[test]
    fn a_value_that_may_matter_is_seen_and_no_other() {
        use Lint::{
            ErasingOp as Erases, IdentityOp as Is, IsDigitAsciiRadix as Digit, IterNthZero as Nth, IterSkipZero as Skip,
            IteratorStepByZero as Step, OutOfBoundsIndexing as Index, RepeatOnce as Once, ReversedEmptyRanges as Range,
            SuspiciousSplitn as Split,
        };
        for (text, lints) in [
            ("x + 0", &[Is][..]),
            ("0 - x", &[]),
            ("x * (2 - 1)", &[Erases, Is]),
            ("x * 0", &[Erases]),
            ("1 * &x", &[Is]),
            ("x & -1", &[Is]),
            ("x & 255", &[Is]),
            ("x & 254", &[]),
            ("x & u8::MAX", &[Erases, Is]),
            ("x + ZERO", &[]),
            ("x + 1", &[]),
            ("x + 0.0", &[]),
            ("2 % 3", &[Is]),
            ("3 % 2", &[]),
            ("v.step_by(0)", &[Step]),
            ("v.step_by(N)", &[Step]),
            ("v.step_by(2)", &[]),
            ("v.step_by(n)", &[]),
            ("v.skip(0)", &[Skip]),
            ("v.skip(1 - 1)", &[Skip]),
            ("v.skip(N)", &[]),
            ("v.nth((0))", &[Nth]),
            ("v.nth(1)", &[]),
            ("v.take(0)", &[]),
            ("s.repeat(1)", &[Once]),
            ("s.repeat(3 - 2)", &[Once]),
            ("s.repeat(2)", &[]),
            ("s.repeat(N)", &[]),
            ("repeat(1)", &[]),
            ("c.is_digit(10)", &[Digit]),
            ("c.is_digit((0x10))", &[Digit]),
            ("c.is_digit(8)", &[]),
            ("c.is_digit(TEN)", &[]),
            ("s.splitn(0, p)", &[Split]),
            ("s.rsplitn_mut(N, p)", &[Split]),
            ("s.splitn(2, p)", &[]),
            ("s.splitn(n, p)", &[]),
            ("s.splitn(0)", &[]),
            ("3..1", &[Range]),
            ("1..3", &[]),
            ("1..1", &[]),
            ("for _ in (1..1) {}", &[Range]),
            ("for _ in 1..=1 {}", &[]),
            ("N..3", &[Range]),
            ("n..3", &[]),
            ("3..", &[]),
            ("a[4]", &[Index]),
            ("(a) [(N)]", &[Index]),
            ("a[n]", &[]),
            ("a[const { 4 }]", &[]),
            ("a[1..]", &[Index]),
            ("a[0..]", &[]),
            ("a[..0]", &[]),
            ("a[(..=0)]", &[Index]),
            ("a[n..N]", &[Index]),
            ("a[..]", &[]),
            ("[4]", &[]),
        ] {
            assert_eq!(on_values(text), lints, "{text}");
            assert_eq!(on_values(&format!("m!(a, {text})")), lints, "{text}");
            assert_eq!(on_values(&format!("m!(a, n!({text}))")), lints, "{text}");
        }
        assert_eq!(on_values("macro_rules! m { () => { x + 0 }; }"), []);
    }

    #[test]
    fn an_operation_that_a_method_may_do_is_seen_and_no_other() {
        use Lint::{CastNanToInt as Nan, DurationSubsec as Part, ManualRemEuclid as Euclid, ManualRotate as Rotate};
        let found = |text: &str| {
            let tree = crate::nesting::tree(text).expect("a tree");
            let found: Vec<Lint> = shapes(tree.syntax(), operators::LINTS).into_iter().map(|(lint, ..)| lint).collect();
            assert!(found.iter().all(|lint| may_have(text, *lint)), "{text}: {found:?}");
            found
        };
        for (text, lints) in [
            ("d.subsec_nanos() / 1_000", &[Part][..]),
            ("(d.subsec_micros()) / (999 + 1)", &[Part]),
            ("d.subsec_micros() / 1_000_000", &[]),
            ("d.subsec_nanos() / N", &[]),
            ("d.subsec_nanos() / n", &[]),
            ("d.subsec_millis() / 1_000", &[]),
            ("((x % 4) + 4) % 4", &[Euclid]),
            ("(4 + x % 4) % (2 + 2)", &[Euclid]),
            ("((x % 4) + 4) % 5", &[]),
            ("((x % 4) + n) % 4", &[]),
            ("((a.b % 4) + 4) % 4", &[]),
            ("((x % -4) + -4) % -4", &[]),
            ("(x % 4) + 4", &[]),
            ("(x << 8) | (x >> 24)", &[Rotate]),
            ("(x >> 3) + (x << 5)", &[Rotate]),
            ("(x << s) | (x >> (32 - s))", &[Rotate]),
            ("(x >> (31 ^ s)) | (x << s)", &[Rotate]),
            ("(x << 8) | (x >> 23)", &[]),
            ("(x << 8) | (x << 24)", &[]),
            ("(x << 8) | (y >> 24)", &[]),
            ("(x << s) | (x >> (32 - t))", &[]),
            ("(x << s) | (x >> (30 - s))", &[]),
            ("(x << s) | (x >> t)", &[]),
            ("f64::NAN as u8", &[Nan]),
            ("(0.0 / 0.0) as Int", &[Nan]),
            ("(f64::INFINITY - f64::INFINITY) as u8", &[Nan]),
            ("f64::NAN as f32", &[]),
            ("f64::INFINITY as u8", &[]),
            ("N as u8", &[]),
            ("(A + 1) as u8", &[]),
            ("1.5 as u8", &[]),
            ("(x / 0.0) as u8", &[]),
        ] {
            assert_eq!(found(&format!("fn f() {{ let _ = {text}; }}")), lints, "{text}");
            assert_eq!(found(&format!("fn f() {{ m!({text}); }}")), lints, "m!({text})");
        }
    }

    #[test]
    fn a_result_that_may_be_constant_is_seen_and_no_other() {
        use Lint::{MinMax as Bounds, ZeroDividedByZero as Nan};
        for (text, lints) in [
            ("min(1, max(9, x))", &[Bounds][..]),
            ("std::cmp::max(my_min(x, 1), 9)", &[Bounds]),
            ("x.max(9).min(1)", &[Bounds]),
            ("1.min((x.max(9)))", &[Bounds]),
            ("min(-1, x.max(1))", &[Bounds]),
            ("x.max(1.5).min(0.5)", &[Bounds]),
            ("s.max(\"z\").min(\"a\")", &[Bounds]),
            ("x.max(9).min(u8::MIN)", &[Bounds]),
            ("min(9, max(1, x))", &[]),
            ("x.max(9).max(1)", &[]),
            ("x.max(y).min(1)", &[]),
            ("x.max(HIGH).min(1)", &[]),
            ("x.max(9).min(LOW)", &[]),
            ("f(1, g(9, x))", &[]),
            ("max(1, 2, min(x, 3))", &[]),
            ("0.0 / 0.0", &[Nan]),
            ("(0.) / 0f32", &[Nan]),
            ("0e3 / -(-0.0)", &[Nan]),
            ("0.0 / (1.0 - 1.0)", &[Nan]),
            ("0.0 / 1.0", &[]),
            ("0 / 0", &[]),
            ("0.0 * 0.0", &[]),
            ("0.0 / x", &[]),
            ("ZERO / 0.0", &[]),
            ("0.0 / (ZERO + 0.0)", &[]),
        ] {
            let found = |text: String| {
                let text = format!("fn f() {{ {text}; }}");
                let tree = crate::nesting::tree(&text).expect("a tree");
                let found: Vec<Lint> = shapes(tree.syntax(), results::LINTS).into_iter().map(|(lint, ..)| lint).collect();
                assert!(found.iter().all(|lint| may_have(&text, *lint)), "{text}: {found:?}");
                found
            };
            assert_eq!(found(text.to_owned()), lints, "{text}");
            assert_eq!(found(format!("m!(a, {text})")), lints, "{text}");
        }
    }

    #[test]
    fn a_comment_divides_nothing() {
        assert!(!divides("// 0.0 */ a /* b */") && divides("0.0/0.0") && divides("// a\n0.0 / 0.0"));
    }

    /// The lints on comparisons that `text`, an expression, has the shape of.
    fn on_comparisons(text: &str) -> Vec<Lint> {
        let text = format!("fn f() {{ {text}; }}");
        let tree = crate::nesting::tree(&text).expect("a tree");
        let found: Vec<Lint> = shapes(tree.syntax(), comparisons::LINTS).into_iter().map(|(lint, ..)| lint).collect();
        assert!(found.iter().all(|lint| may_have(&text, *lint)), "{text}: {found:?}");
        found
    }

    #[test]
    fn a_comparison_that_may_matter_is_seen_and_no_other() {
        use Lint::{
            AbsurdExtremeComparisons as Absurd, BadBitMask as Bad, ImpossibleComparisons as Never, IneffectiveBitMask as Vain,
            ManualRangeContains as Range, RedundantComparisons as Twice,
        };
        for (text, lints) in [
            ("x >= 0", &[Absurd][..]),
            ("x > 0", &[]),
            ("0 > x", &[Absurd]),
            ("x < 0", &[Absurd]),
            ("x < 255", &[]),
            ("x <= (255)", &[Absurd]),
            ("x <= 254", &[]),
            ("x > u8::MAX", &[Absurd]),
            ("b >= true", &[Absurd]),
            ("b > false", &[]),
            ("x == 0", &[]),
            ("x < y", &[]),
            ("x & 1 == 1", &[]),
            ("x & 1 == 2", &[Bad]),
            ("(2) == (x & 1)", &[Bad]),
            ("x & 1 == ONE", &[Bad, Vain]),
            ("x & ONE != 0", &[Bad, Vain]),
            ("x | 1 > 3", &[Vain]),
            ("x + 1 > 3", &[]),
            ("x & y == 0", &[]),
            ("x >= 1 && x < 9", &[Range]),
            ("(1 <= x) & (9 > x)", &[Range]),
            ("x < 1.5 || x > -2.5", &[Range]),
            ("x < 1 || x > LIMIT", &[Range, Absurd]),
            ("a && x >= 'a' && x <= 'z'", &[Range]),
            ("v >= (1, 2) && v < (1, 5)", &[Never, Range]),
            ("x >= 1 && y < 9", &[]),
            ("x >= 1 && x > 9", &[Twice]),
            ("x >= 9 && x <= 9", &[]),
            ("x < 1 && x > 9", &[Never, Range]),
            ("(1 > x) && (x > LIMIT)", &[Never, Range, Absurd]),
            ("v[i + 1] < 4 && v[1 + i] < 5", &[Twice]),
            ("t.0 < 4 && t.1 < 5", &[]),
            ("x < 4 & x < 5", &[]),
            ("x >= y && x < 9", &[]),
            ("x.a >= 1 && x.a < 9", &[]),
            ("x >= 1 || a && x < 9", &[]),
        ] {
            assert_eq!(on_comparisons(text), lints, "{text}");
            assert_eq!(on_comparisons(&format!("m!(a, {text})")), lints, "{text}");
        }
    }

    #[test]
    fn an_arrow_compares_nothing() {
        assert!(!may_have("fn f() -> u8 { match a { _ => 1 } }", Lint::AbsurdExtremeComparisons));
        assert!(may_have("a>b", Lint::AbsurdExtremeComparisons) && may_have("lo!(a)&&hi!(a)", Lint::ManualRangeContains));
    }

    #[test]
    fn what_a_macro_made_needs_no_space_between_words() {
        assert!(may_have("letx=matcho{Some(x)=>Some(x),None=>None}", Lint::ManualMap));
        assert!(may_have("ifletSome(x)=o{Some(x)}else{None}", Lint::ManualMap));
        assert!(may_have("matcho{None{}=>1,_=>2}", Lint::UnneededStructPattern));
        assert!(!may_have("fnf(){g({});}", Lint::ManualMap));
    }

    #[test]
    fn a_pattern_without_fields_is_seen() {
        for (text, n) in [
            ("match a { None {} => 1, None { .. } => 2, S { a } => 3, S { a, .. } => 4 }", 2),
            ("if let E::V { /* no fields */ } = a {}", 1),
            ("let Some(None {}) = a else { return };", 1),
            ("m!(a, None {} | None { .. } => 1)", 2),
            ("m!(if let Some(None {}) = a { })", 1),
            ("matches!(a, None { .. })", 1),
            ("m!(S {} == a, struct T {}, impl T {}, g(S {}))", 0),
            ("S {}; if a {} loop {}", 0),
        ] {
            let found = in_body(text);
            assert_eq!(found.len(), n, "{text}: {found:?}");
            assert!(found.iter().all(|(lint, _)| *lint == Lint::UnneededStructPattern));
        }
    }
}
