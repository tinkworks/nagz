//! What clippy suggests for the findings that only `--types` has. What the file doesn't say of one, its types do: [`Told`].

use super::operators::is_macro;
use super::sugg::{Binding, Sugg, binding, peel_parens, with_parens};
use super::{At, Docs, Suggestion, edit, maybe, sure};
use crate::source::head_start;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, HasArgList, HasName, RangeItem, RangeOp};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextRange};

/// What the types say of a finding that its suggestion needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Told {
    #[default]
    Nothing,
    /// What clippy says to do, whole.
    Help(String),
    /// Of `x + 0`: which side is left, and whether that is a reference without the `&`s that are written before it.
    Kept { is_left: bool, is_reference: bool },
    /// Of a `match` that is a `map`: whether that is after an `as_ref()` or, if `true`, an `as_mut()`; and whether it can take the function
    /// that is called on the value.
    Mapped { by_ref: Option<bool>, is_a_function_s: bool },
    /// Of an empty range: it starts after its end.
    Reversed,
    /// Of two comparisons: the call that says the same.
    Contains(String),
}

/// The suggestion for the finding of `lint` that is on `range` of the file `text`, where the smallest node is `node`. It says `said`.
pub(crate) fn typed(
    lint: Lint,
    text: &str,
    (node, range): (&SyntaxNode, TextRange),
    said: &str,
    told: &Told,
    config: &Config,
) -> Option<Suggestion> {
    if let Told::Help(help) = told {
        return Suggestion::said(vec![help.clone().into()]);
    }
    // An edit is only for what is written as code: a macro's arguments are tokens.
    if node.ancestors().any(|n| n.kind() == SyntaxKind::TOKEN_TREE) {
        return super::always_of(lint);
    }
    let docs = Docs::default();
    // The parentheses around an expression are a part of it to clippy, and the lints are on what is in them.
    let inner = ast::Expr::cast(node.clone()).and_then(peel_parens).map_or_else(|| node.clone(), |e| e.syntax().clone());
    let at = At { text, node: &inner, start: range.start(), said, config, docs: &docs };
    // Those that the syntax tier has too.
    let nearest = |kinds: &[SyntaxKind]| node.ancestors().find(|n| kinds.contains(&n.kind()));
    match lint {
        Lint::CharsLastCmp | Lint::CharsNextCmp => return super::edits(lint, &at),
        Lint::DisallowedMethods => {
            return super::edits(lint, &At { node: &nearest(&[SyntaxKind::METHOD_CALL_EXPR, SyntaxKind::PATH_EXPR])?, ..at });
        }
        Lint::MapUnwrapOr => {
            let call = node.descendants().find(|n| n.kind() == SyntaxKind::METHOD_CALL_EXPR)?;
            return super::edits(lint, &At { node: &call, ..at });
        }
        _ => {}
    }
    match lint {
        Lint::IdentityOp => without_operation(&at, told),
        Lint::IsDigitAsciiRadix => called_instead(&at, "try", if said.ends_with("16") { "is_ascii_hexdigit" } else { "is_ascii_digit" }),
        Lint::IterNthZero => called_instead(&at, "try calling `.next()` instead of `.nth(0)`", "next"),
        Lint::IterSkipZero => maybe("if you meant to skip the first element, use", vec![edit(range, "1")]),
        Lint::ManualMap => mapped(&at, told),
        Lint::ManualRangeContains => contains(&at, range, told),
        Lint::RepeatOnce => match said.rsplit_once(" on ")?.1 {
            "str" => called_instead(&at, "consider using `.to_string()` instead", "to_string"),
            "slice" => called_instead(&at, "consider using `.to_vec()` instead", "to_vec"),
            _ => called_instead(&at, "consider using `.clone()` instead", "clone"),
        },
        Lint::ReversedEmptyRanges => reversed(&at, told),
        Lint::UnneededStructPattern => sure("remove the struct pattern", vec![edit(range, "")]),
        _ => super::always_of(lint),
    }
}

/// `x + 0` as `x`: clippy's `span_ineffective_operation`.
fn without_operation(at: &At<'_>, told: &Told) -> Option<Suggestion> {
    let &Told::Kept { is_left, is_reference } = told else { return None };
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let kept = if is_left { whole.lhs()? } else { whole.rhs()? };
    let outer = with_parens(whole.syntax());
    let is_remainder = whole.op_token()?.kind() == SyntaxKind::PERCENT;
    let needs_parens = !is_remainder && needs_parens(&outer, &kept)?;
    let shown = if is_remainder { kept } else { without_refs(kept)? };
    if is_macro(&shown) {
        return None;
    }
    // Clippy writes `(-x + 0).abs()` as `-x.abs()`, which is another number.
    let is_a_block_s = matches!(shown, ast::Expr::BlockExpr(_) | ast::Expr::LoopExpr(_) | ast::Expr::WhileExpr(_));
    let is_one_thing = !is_reference && !is_a_block_s && matches!(Sugg::with_parens(at, &shown)?, Sugg::Plain(_));
    if binding(&outer) == Binding::Postfix && !needs_parens && !is_one_thing {
        return None;
    }
    let new = format!("{}{}", if is_reference { "*" } else { "" }, at.source(shown.syntax().text_range()));
    let new = if needs_parens { format!("({new})") } else { new };
    certain(&shown, "consider reducing it to", vec![edit(whole_range(&outer), new)])
}

/// `e` without the `&`s before it. Any parentheses in them stay.
fn without_refs(mut e: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::RefExpr(r) = peel_parens(e.clone())? {
        if r.raw_token().is_some() {
            break;
        }
        e = r.expr()?;
    }
    Some(e)
}

/// Clippy's `needs_parenthesis`, for `child` in the place of `outer`.
fn needs_parens(outer: &SyntaxNode, child: &ast::Expr) -> Option<bool> {
    Some(match peel_parens(child.clone())? {
        ast::Expr::BinExpr(e) => is_in_an_expression(outer) || (is_in_a_block(outer) && needs_parens(outer, &e.lhs()?)?),
        ast::Expr::CastExpr(e) => is_in_an_expression(outer) || (is_in_a_block(outer) && needs_parens(outer, &e.expr()?)?),
        // rustc makes a `match` of the last two.
        ast::Expr::IfExpr(_)
        | ast::Expr::MatchExpr(_)
        | ast::Expr::LoopExpr(_)
        | ast::Expr::WhileExpr(_)
        | ast::Expr::ForExpr(_)
        | ast::Expr::TryExpr(_)
        | ast::Expr::AwaitExpr(_) => starts_a_statement(outer),
        ast::Expr::BlockExpr(b) => b.async_token().is_none() && b.const_token().is_none() && starts_a_statement(outer),
        _ => false,
    })
}

/// Whether what has `outer` directly is an expression to rustc.
fn is_in_an_expression(outer: &SyntaxNode) -> bool {
    let Some(parent) = outer.parent() else { return false };
    match parent.kind() {
        SyntaxKind::ARG_LIST | SyntaxKind::MATCH_EXPR => true,
        // `a..b` is a struct with two fields, and `a..=b` a call.
        SyntaxKind::RANGE_EXPR => ast::RangeExpr::cast(parent).and_then(|r| r.op_kind()) == Some(RangeOp::Inclusive),
        // The number of a `[0; n]` is a constant of its own.
        SyntaxKind::ARRAY_EXPR => {
            !matches!(ast::ArrayExpr::cast(parent).map(|a| a.kind()), Some(ast::ArrayExprKind::Repeat { repeat: Some(n), .. }) if n.syntax() == outer)
        }
        kind => ast::Expr::can_cast(kind),
    }
}

fn is_in_a_block(outer: &SyntaxNode) -> bool {
    outer.parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::EXPR_STMT | SyntaxKind::STMT_LIST))
}

/// Whether the text of `outer` starts a statement, by what clippy looks at.
fn starts_a_statement(outer: &SyntaxNode) -> bool {
    let mut at = outer.clone();
    while !is_in_a_block(&at) {
        let Some(parent) = at.parent() else { return false };
        let is_first = match parent.kind() {
            SyntaxKind::PAREN_EXPR | SyntaxKind::PREFIX_EXPR | SyntaxKind::CAST_EXPR => true,
            SyntaxKind::BIN_EXPR => ast::BinExpr::cast(parent.clone()).is_some_and(|b| {
                !matches!(b.op_kind(), Some(BinaryOp::Assignment { .. })) && b.lhs().is_some_and(|lhs| *lhs.syntax() == at)
            }),
            _ => false,
        };
        if !is_first {
            return false;
        }
        at = parent;
    }
    true
}

/// Clippy isn't sure of what has the text of a range in it: rustc makes a struct of that, as a macro would.
fn certain(copied: &ast::Expr, help: &'static str, edits: Vec<super::Edit>) -> Option<Suggestion> {
    if matches!(peel_parens(copied.clone())?, ast::Expr::RangeExpr(_)) { maybe(help, edits) } else { sure(help, edits) }
}

/// Where `node` is without the attributes on it.
fn whole_range(node: &SyntaxNode) -> TextRange {
    TextRange::new(head_start(node), node.text_range().end())
}

/// `x.method(1)` as `x.name()`.
fn called_instead(at: &At<'_>, help: &'static str, name: &str) -> Option<Suggestion> {
    let receiver = ast::MethodCallExpr::cast(at.node.clone())?.receiver().filter(|r| !is_macro(r))?;
    let new = format!("{}.{name}()", at.source(receiver.syntax().text_range()));
    let edits = vec![edit(whole_range(&with_parens(at.node)), new)];
    // It asks the receiver nothing for `repeat`.
    if at.said.starts_with("calling") { sure(help, edits) } else { certain(&receiver, help, edits) }
}

/// `9..1` as `(1..9).rev()`.
fn reversed(at: &At<'_>, told: &Told) -> Option<Suggestion> {
    let range = ast::RangeExpr::cast(at.node.clone()).filter(|_| *told == Told::Reversed)?;
    let (start, end) = (range.start().filter(|e| !is_macro(e))?, range.end().filter(|e| !is_macro(e))?);
    let [start, end] = [start, end].map(|e| at.source(e.syntax().text_range()));
    let help = "consider using the following if you are attempting to iterate over this range in reverse";
    maybe(help, vec![edit(range.syntax().text_range(), format!("({end}{}{start}).rev()", range.op_token()?.text()))])
}

/// `x >= 1 && x < 9` as `(1..9).contains(&x)`. The finding is on `range`: of `a && x >= 1 && x < 9`, that is the last two.
fn contains(at: &At<'_>, range: TextRange, told: &Told) -> Option<Suggestion> {
    let Told::Contains(new) = told else { return None };
    let outer = with_parens(at.node);
    // A method after `!(1..9).contains(&x)` would be called before the `!`.
    if new.starts_with('!') && outer.text_range() == range && binding(&outer) == Binding::Postfix {
        return None;
    }
    sure("use", vec![edit(range, new.as_str())])
}

/// `match x { Some(y) => Some(f(y)), None => None }` as `x.map(f)`.
fn mapped(at: &At<'_>, told: &Told) -> Option<Suggestion> {
    let &Told::Mapped { by_ref, is_a_function_s } = told else { return None };
    let (scrutinee, arms) = match ast::Expr::cast(at.node.clone())? {
        ast::Expr::MatchExpr(m) => {
            let arms: Vec<_> = m.match_arm_list()?.arms().map(|arm| Some((arm.pat()?, arm.expr()?))).collect::<Option<_>>()?;
            (m.expr()?, arms)
        }
        ast::Expr::IfExpr(i) => {
            let ast::Expr::LetExpr(l) = peel_parens(i.condition()?)? else { return None };
            (l.expr()?, vec![(l.pat()?, ast::Expr::BlockExpr(i.then_branch()?))])
        }
        _ => return None,
    };
    let (pat, value) = arms.into_iter().find_map(|(pat, value)| Some((inside_some(pat)?, value)))?;
    let (value, is_unsafe) = wrapped(value)?;
    let scrutinee = without_refs(scrutinee)?;
    // What rustc gives a lower precedence than a method's.
    let is_loose = matches!(
        peel_parens(scrutinee.clone())?,
        ast::Expr::BinExpr(_)
            | ast::Expr::BreakExpr(_)
            | ast::Expr::CastExpr(_)
            | ast::Expr::ClosureExpr(_)
            | ast::Expr::PrefixExpr(_)
            | ast::Expr::RangeExpr(_)
            | ast::Expr::RefExpr(_)
            | ast::Expr::ReturnExpr(_)
    );
    let source = |node: &SyntaxNode| at.source(node.text_range());
    let scrutinee = source(scrutinee.syntax());
    let scrutinee = if is_loose { format!("({scrutinee})") } else { scrutinee.to_owned() };
    let as_ref = by_ref.map_or("", |is_mut| if is_mut { ".as_mut()" } else { ".as_ref()" });
    let body = || {
        let is_range = matches!(peel_parens(value.clone())?, ast::Expr::RangeExpr(_));
        let value = if is_range { source(value.syntax()).to_owned() } else { Sugg::of(at, &value)?.to_string() };
        Some(if is_unsafe { format!("unsafe {{ {value} }}") } else { value })
    };
    let given = match pat {
        ast::Pat::IdentPat(name) if name.pat().is_none() => {
            match peel_parens(value.clone())? {
                ast::Expr::CallExpr(call) if is_a_function_s && !is_unsafe => {
                    source(call.expr().filter(|f| !is_macro(f))?.syntax()).to_owned()
                }
                _ => {
                    // A `ref mut x` is in the `as_mut()`.
                    let mutable = if name.mut_token().is_some() && name.ref_token().is_none() { "mut " } else { "" };
                    format!("|{mutable}{}| {}", source(name.name()?.syntax()), body()?)
                }
            }
        }
        pat => format!("|{}| {}", source(pat.syntax()), body()?),
    };
    let new = format!("{scrutinee}{as_ref}.map({given})");
    let is_else = at.node.kind() == SyntaxKind::IF_EXPR && at.node.parent().is_some_and(|p| p.kind() == SyntaxKind::IF_EXPR);
    certain(&value, "try", vec![edit(whole_range(&with_parens(at.node)), if is_else { format!("{{ {new} }}") } else { new })])
}

/// `x` of `Some(x)` and `&Some(x)`.
fn inside_some(mut pat: ast::Pat) -> Option<ast::Pat> {
    loop {
        pat = match pat {
            ast::Pat::ParenPat(p) => p.pat()?,
            ast::Pat::RefPat(p) => p.pat()?,
            ast::Pat::TupleStructPat(p) => {
                let mut fields = p.fields();
                let first = fields.next()?;
                return fields.next().is_none().then_some(first);
            }
            _ => return None,
        };
    }
}

/// `x` of `Some(x)`, through blocks, and whether one of them is `unsafe`.
fn wrapped(mut value: ast::Expr) -> Option<(ast::Expr, bool)> {
    let mut is_unsafe = false;
    loop {
        value = match peel_parens(value)? {
            ast::Expr::BlockExpr(b) => {
                is_unsafe |= b.unsafe_token().is_some();
                b.stmt_list()?.tail_expr()?
            }
            ast::Expr::CallExpr(call) => return Some((call.arg_list()?.args().next()?, is_unsafe)),
            _ => return None,
        };
    }
}
