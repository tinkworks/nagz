//! The suggestions that write a `match` or a `for` that binds once as a `let`.

use super::control::{reindented, reindented_after};
use super::sugg::{Binding, Sugg, binding, peel_parens, with_parens};
use super::{Applicability, At, Suggestion, edit, span, sure, unsure};
use crate::source::head_start;
use crate::syntax::peel_blocks;
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasAttrs, HasLoopBody, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::collections::BTreeSet;

/// `let a = match b { W(c) => c };` as `let W(a) = b;`.
pub(super) fn destructured(at: &At<'_>) -> Option<Suggestion> {
    let stmt = ast::LetStmt::cast(at.node.clone())?;
    let ast::Expr::MatchExpr(matched) = peel_parens(stmt.initializer()?)? else { return None };
    let ast::Pat::TupleStructPat(variant) = matched.match_arm_list()?.arms().next()?.pat()? else { return None };
    let mut fields = variant.fields();
    // Clippy drops a `..`, and a `&` around the name, without which the name is something else.
    let (Some(ast::Pat::IdentPat(inner)), None) = (fields.next(), fields.next()) else { return None };
    let local = stmt.pat()?;
    let prefix = match (inner.ref_token().is_some(), inner.mut_token().is_some()) {
        (true, true) => "ref mut ",
        (true, false) => "ref ",
        (false, true) => "mut ",
        (false, false) => "",
    };
    // `mut mut a` is nothing, and a type would go.
    let is_name = matches!(&local, ast::Pat::IdentPat(i) if i.ref_token().is_none() && i.mut_token().is_none() && i.pat().is_none());
    // Around the variant's name, what the `let` does to a value may be done to a reference: that is up to the type of `b`.
    let is_bound_otherwise = binds_with(local.syntax(), &[SyntaxKind::MUT_KW, SyntaxKind::REF_KW, SyntaxKind::AMP, SyntaxKind::MACRO_CALL]);
    if !(prefix.is_empty() || is_name) || is_bound_otherwise || stmt.ty().is_some() {
        return None;
    }
    let source = |node: &SyntaxNode| at.source(node.text_range());
    let (path, target) = (variant.path()?, matched.expr()?);
    let new = format!("let {}({prefix}{}) = {};", source(path.syntax()), source(local.syntax()), source(target.syntax()));
    sure("consider using `let`", vec![edit(span(at.start, stmt.syntax().text_range().end())?, new)])
}

/// Whether `pat` has one of `kinds` in it, tokens or nodes.
fn binds_with(pat: &SyntaxNode, kinds: &[SyntaxKind]) -> bool {
    pat.descendants_with_tokens().any(|e| kinds.contains(&e.kind()))
}

/// `for a in [b] { .. }` as `{ let a = b; .. }`.
pub(super) fn single_element(at: &At<'_>) -> Option<Suggestion> {
    let one = |e: ast::Expr| {
        let ast::Expr::ArrayExpr(array) = peel_parens(e)? else { return None };
        let ast::ArrayExprKind::ElementList(mut elements) = array.kind() else { return None };
        elements.next()
    };
    let element = |iterable: ast::Expr| match peel_parens(iterable)? {
        ast::Expr::RefExpr(r) => Some((one(r.expr()?)?, if r.mut_token().is_some() { "&mut " } else { "&" })),
        ast::Expr::MethodCallExpr(call) => {
            let prefix = match call.name_ref()?.text() {
                "iter" => "&",
                "iter_mut" => "&mut ",
                // It gives a reference there, and clippy's edit the value.
                _ if at.config.flow.edition < 2021 => return None,
                _ => "",
            };
            Some((one(call.receiver()?)?, prefix))
        }
        array => Some((one(array)?, "")),
    };
    let Some(this) = ast::ForExpr::cast(at.node.clone()) else {
        // `for a in [0..5]`: the finding is on the array.
        let iterable = ast::Expr::cast(at.node.clone())?;
        let range = iterable.syntax().text_range();
        let new = at.source(element(iterable)?.0.syntax().text_range());
        return unsure(Applicability::Unspecified, "did you mean to iterate over the range instead?", vec![edit(range, new)]);
    };
    let (value, prefix) = element(this.iterable()?)?;
    let bare = peel_parens(value.clone())?;
    if matches!(bare, ast::Expr::RangeExpr(_)) || may_borrow_a_temporary(value.syntax()) {
        return None;
    }
    let mut text = at.source(value.syntax().text_range()).to_string();
    if !prefix.is_empty() {
        // How a macro's expansion binds isn't known.
        if matches!(bare, ast::Expr::MacroExpr(_)) {
            return None;
        }
        // The array has a copy of a variable, and the edit would change the variable.
        let is_place = match &bare {
            ast::Expr::PathExpr(_) | ast::Expr::FieldExpr(_) | ast::Expr::IndexExpr(_) => true,
            ast::Expr::PrefixExpr(p) => p.op_kind() == Some(ast::UnaryOp::Deref),
            _ => false,
        };
        if is_place && prefix == "&mut " {
            return None;
        }
        if binds_as_loosely_as_a_reference(&bare) {
            text = format!("({text})");
        }
    }
    let pat = this.pat()?;
    let name = at.source(pat.syntax().text_range());
    let name = if matches!(pat, ast::Pat::OrPat(_)) { format!("({name})") } else { name.to_string() };
    let list = this.loop_body()?.stmt_list()?;
    // Before edition 2024, what a block's last expression borrows is dropped after the block's variables.
    if at.config.flow.edition < 2024 && list.tail_expr().is_some_and(|tail| may_keep_a_temporary(tail, false)) {
        return None;
    }
    let body = at.source(list.syntax().text_range()).strip_prefix('{')?.strip_suffix('}')?;
    let first = list.syntax().children().find(|n| n.kind() != SyntaxKind::ATTR)?;
    let indent = " ".repeat(at.indent(head_start(&first)));
    let new = format!("{{\n{indent}let {name} = {prefix}{text};{body}}}");
    sure("try", vec![edit(span(at.start, this.syntax().text_range().end())?, new)])
}

/// Whether `element` may need a temporary for longer than a `let` keeps it, as `String::new().as_str()` does: what is in the head of a `for`
/// lives until the loop ends, a lock's guard too.
fn may_borrow_a_temporary(element: &SyntaxNode) -> bool {
    // What isn't a new value, or is one that Rust makes a constant of. The parts of a place are looked at by themselves.
    let lasts = |e: Option<ast::Expr>| {
        e.and_then(peel_parens).is_some_and(|e| match &e {
            ast::Expr::PrefixExpr(p) => p.op_kind() == Some(ast::UnaryOp::Deref),
            _ => matches!(
                e,
                ast::Expr::PathExpr(_) | ast::Expr::Literal(_) | ast::Expr::FieldExpr(_) | ast::Expr::IndexExpr(_) | ast::Expr::RefExpr(_)
            ),
        })
    };
    let is_argument_fine = |argument: ast::Expr| {
        argument.syntax().descendants().all(|n| match n.kind() {
            SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::MACRO_EXPR => false,
            SyntaxKind::REF_EXPR => lasts(ast::RefExpr::cast(n).and_then(|r| r.expr())),
            _ => true,
        })
    };
    let is_fine = |n: SyntaxNode| match ast::Expr::cast(n) {
        Some(ast::Expr::MethodCallExpr(call)) => {
            let receiver = call.receiver();
            lasts(receiver.clone()) && receiver.into_iter().chain(call.arg_list().into_iter().flat_map(|l| l.args())).all(is_argument_fine)
        }
        Some(ast::Expr::CallExpr(call)) => call.arg_list().into_iter().flat_map(|l| l.args()).all(is_argument_fine),
        Some(ast::Expr::FieldExpr(field)) => lasts(field.expr()),
        Some(ast::Expr::IndexExpr(index)) => lasts(index.base()),
        Some(ast::Expr::PrefixExpr(p)) if p.op_kind() == Some(ast::UnaryOp::Deref) => lasts(p.expr()),
        // What a macro does with a call in its arguments isn't known.
        Some(ast::Expr::MacroExpr(m)) => {
            let tree = m.macro_call().and_then(|call| call.token_tree());
            tree.is_some_and(|t| t.syntax().children().next().is_none())
        }
        _ => true,
    };
    !element.descendants().all(is_fine)
}

/// Whether `e`, at the end of a block, may have a temporary that lives as long as the whole of `e`, as the guard in `a.lock().push(b)` does.
/// The value of `e` is one itself where it `is_borrowed`, and moves on elsewhere.
fn may_keep_a_temporary(e: ast::Expr, is_borrowed: bool) -> bool {
    let borrows = |e: Option<ast::Expr>| e.is_some_and(|e| may_keep_a_temporary(e, true));
    let moves = |e: Option<ast::Expr>| e.is_some_and(|e| may_keep_a_temporary(e, false));
    let Some(e) = peel_parens(e) else { return true };
    match &e {
        // Their conditions, bodies and arms drop their own.
        ast::Expr::ForExpr(_)
        | ast::Expr::WhileExpr(_)
        | ast::Expr::LoopExpr(_)
        | ast::Expr::ClosureExpr(_)
        | ast::Expr::Literal(_)
        | ast::Expr::PathExpr(_) => false,
        ast::Expr::IfExpr(i) => {
            let lets = i.condition().into_iter().flat_map(|c| c.syntax().descendants().filter_map(ast::LetExpr::cast));
            lets.into_iter().any(|l| borrows(l.expr()))
        }
        ast::Expr::MatchExpr(m) => borrows(m.expr()),
        ast::Expr::BlockExpr(b) if b.async_token().is_none() && b.gen_token().is_none() => {
            b.stmt_list().and_then(|l| l.tail_expr()).is_some_and(|tail| may_keep_a_temporary(tail, is_borrowed))
        }
        // What another macro writes isn't known.
        ast::Expr::MacroExpr(m) => {
            let name = m.macro_call().and_then(|call| call.path()?.segment()?.name_ref());
            !name.is_some_and(|n| matches!(n.text(), "print" | "println" | "eprint" | "eprintln" | "assert"))
        }
        ast::Expr::RefExpr(r) => borrows(r.expr()),
        ast::Expr::FieldExpr(f) => borrows(f.expr()),
        ast::Expr::IndexExpr(i) => borrows(i.base()) || moves(i.index()),
        ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Deref) => borrows(p.expr()),
        ast::Expr::BinExpr(b) => match b.op_kind() {
            // The right side drops its own.
            Some(ast::BinaryOp::LogicOp(_)) => moves(b.lhs()),
            Some(ast::BinaryOp::CmpOp(_)) => borrows(b.lhs()) || borrows(b.rhs()),
            Some(ast::BinaryOp::Assignment { .. }) => borrows(b.lhs()) || moves(b.rhs()),
            _ => is_borrowed || moves(b.lhs()) || moves(b.rhs()),
        },
        ast::Expr::MethodCallExpr(call) => {
            is_borrowed || borrows(call.receiver()) || call.arg_list().into_iter().flat_map(|l| l.args()).any(|a| moves(Some(a)))
        }
        ast::Expr::CallExpr(call) => {
            is_borrowed || borrows(call.expr()) || call.arg_list().into_iter().flat_map(|l| l.args()).any(|a| moves(Some(a)))
        }
        // A value made of others, or one of a kind that is rare here: any call in it counts.
        _ => {
            is_borrowed
                || e.syntax().descendants().any(|n| {
                    matches!(n.kind(), SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::MACRO_EXPR | SyntaxKind::REF_EXPR)
                })
        }
    }
}

fn binds_as_loosely_as_a_reference(e: &ast::Expr) -> bool {
    match e {
        ast::Expr::BlockExpr(b) => b.async_token().is_some() || b.gen_token().is_some(),
        _ => matches!(
            e,
            ast::Expr::BinExpr(_)
                | ast::Expr::BreakExpr(_)
                | ast::Expr::CastExpr(_)
                | ast::Expr::ClosureExpr(_)
                | ast::Expr::LetExpr(_)
                | ast::Expr::PrefixExpr(_)
                | ast::Expr::RangeExpr(_)
                | ast::Expr::RefExpr(_)
                | ast::Expr::ReturnExpr(_)
                | ast::Expr::YieldExpr(_)
        ),
    }
}

/// What a `match` of one arm is written with.
struct Single<'a> {
    at: &'a At<'a>,
    /// The `match` with its parentheses.
    outer: SyntaxNode,
    scrutinee: SyntaxNode,
    pat: SyntaxNode,
    /// The arm's value, and a semicolon where the `match` needed none.
    body: String,
}

/// `match a { b => c }` as `let b = a; c`.
pub(super) fn single_binding(at: &At<'_>) -> Option<Suggestion> {
    let this = ast::MatchExpr::cast(at.node.clone()).filter(|m| m.attrs().next().is_none())?;
    let arm = this.match_arm_list()?.arms().next()?;
    let value = peel_blocks(arm.expr()?)?;
    let outer = with_parens(this.syntax());
    let parent = outer.parent()?;
    let range = outer.text_range();
    let (source, indent) = (at.source(value.syntax().text_range()), at.indent(range.start()));
    let mut body = reindented_after(source, 1, indent);
    let is_block =
        matches!(&value, ast::Expr::BlockExpr(b) if b.async_token().is_none() && b.gen_token().is_none() && b.const_token().is_none());
    if ast::ExprStmt::cast(parent.clone()).is_some_and(|s| s.semicolon_token().is_none()) && !is_block {
        body.push(';');
    }
    if at.said.ends_with("by its body itself") {
        // `match a { mut a => .. }` has a copy, and the body alone would change `a` itself.
        if binds_with(arm.pat()?.syntax(), &[SyntaxKind::MUT_KW]) {
            return None;
        }
        // Without the `match` around it, what is beside it may take a part of the body.
        let is_whole = matches!(Sugg::of(at, &value)?, Sugg::Plain(_)) && !body.starts_with('{');
        // A `&&`, a `||`, a `let` or a `..` binds loosely, and a body such as `a || b` no tighter.
        let is_operand = match parent.kind() {
            SyntaxKind::BIN_EXPR => {
                ast::BinExpr::cast(parent.clone()).is_some_and(|b| matches!(b.op_kind(), Some(ast::BinaryOp::LogicOp(_))))
            }
            kind => matches!(kind, SyntaxKind::LET_EXPR | SyntaxKind::RANGE_EXPR),
        };
        if outer != *at.node || ((is_operand || binding(&outer) != Binding::Loose) && !is_whole) {
            return None;
        }
        // The other edits are only shown, and are what clippy shows.
        reindented(source, indent)?;
        return sure("consider using the match body instead", vec![edit(range, body)]);
    }
    let of = Single { at, outer, scrutinee: this.expr()?.syntax().clone(), pat: arm.pat()?.syntax().clone(), body };
    let (range, new, help) = if at.said.ends_with("by its scrutinee and body") {
        (range, of.with_curlies(None)?, "consider using the scrutinee and body instead")
    } else if let Some(stmt) = ast::LetStmt::cast(parent.clone()) {
        let source = |node: &SyntaxNode| at.source(node.text_range());
        let indent = " ".repeat(at.indent(range.start()));
        let name = source(stmt.pat()?.syntax()).to_string();
        let new = format!("let {} = {};\n{indent}let {name} = {};", source(&of.pat), source(&of.scrutinee), of.body);
        (span(at.start, parent.text_range().end())?, new, "consider using a `let` statement")
    } else if at.said.starts_with("this assignment") {
        let place = ast::BinExpr::cast(parent.clone())?.lhs()?;
        let new = of.with_curlies(Some(at.source(place.syntax().text_range())))?;
        (span(at.start, range.end())?, new, "consider removing the `match` expression")
    } else {
        (range, of.with_curlies(None)?, "consider using a `let` statement")
    };
    unsure(Applicability::MaybeIncorrect, help, vec![edit(range, new)])
}

impl Single<'_> {
    /// Clippy's `sugg_with_curlies`: `let b = a; c`, in a block where it has to be one. `place` is what the `match` is assigned to.
    fn with_curlies(&self, place: Option<&str>) -> Option<String> {
        let source = |node: &SyntaxNode| self.at.source(node.text_range());
        let line_of = |node: &SyntaxNode| self.at.indent(node.text_range().start());
        let binds = self.pat.kind() != SyntaxKind::WILDCARD_PAT;
        let first = if binds { format!("let {} = {}", source(&self.pat), source(&self.scrutinee)) } else { source(&self.scrutinee).into() };
        let assigned = place.map_or_else(String::new, |place| format!("{place} = "));
        let indent = " ".repeat(line_of(&self.scrutinee));
        if !self.needs_a_block(binds)? {
            return Some(format!("{first};\n{indent}{assigned}{}", self.body));
        }
        let inner = " ".repeat(line_of(&self.pat));
        let indent_of = |text: &str, line| text.lines().nth(line).and_then(|l| l.find(|c: char| !c.is_whitespace())).unwrap_or(0);
        let body = if place.is_some() || !self.body.starts_with('{') {
            reindented_after(&self.body, 1, indent_of(&self.body, 1))
        } else {
            let body = self.body.trim_start_matches('{').trim_end_matches('}').trim();
            reindented_after(body, 0, indent_of(body, 0).saturating_sub(4))
        };
        Some(format!("{{\n{inner}{first};\n{inner}{assigned}{body}\n{indent}}}"))
    }

    /// `None` where that isn't known.
    fn needs_a_block(&self, binds: bool) -> Option<bool> {
        let mut node = self.outer.clone();
        let mut parent = node.parent()?;
        if let Some(list) = ast::StmtList::cast(parent.clone())
            && list.statements().next().is_none()
        {
            return Some(false);
        }
        let is_assigned = ast::BinExpr::cast(parent.clone()).is_some_and(|b| b.op_kind() == Some(ast::BinaryOp::Assignment { op: None }));
        if is_assigned {
            node = with_parens(&parent);
            parent = node.parent()?;
        }
        match parent.kind() {
            SyntaxKind::EXPR_STMT if binds && !is_assigned => self.is_used_later(&parent),
            SyntaxKind::EXPR_STMT | SyntaxKind::STMT_LIST | SyntaxKind::LET_STMT | SyntaxKind::RECORD_EXPR_FIELD | SyntaxKind::STATIC => {
                Some(false)
            }
            SyntaxKind::CONST => Some(parent.parent().is_none_or(|p| p.kind() != SyntaxKind::ASSOC_ITEM_LIST)),
            SyntaxKind::MATCH_ARM => {
                let value = ast::MatchArm::cast(parent)?.expr()?;
                Some(matches!(peel_parens(value)?, ast::Expr::MatchExpr(_)))
            }
            SyntaxKind::ARG_LIST => Some(true),
            kind => ast::Expr::can_cast(kind).then_some(true),
        }
    }

    /// Whether a name of the pattern is one that what comes after the statement `stmt` uses, as another variable.
    fn is_used_later(&self, stmt: &SyntaxNode) -> Option<bool> {
        let mut names = names_in(&self.pat);
        let later = stmt.siblings(ra_ap_syntax::Direction::Next).skip(1);
        match later.map(|s| mentions_in_order(&s, &mut names)).max() {
            Some(Mention::Maybe) => None,
            found => Some(found == Some(Mention::Yes)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Mention {
    No,
    /// In the tokens of a macro.
    Maybe,
    Yes,
}

fn names_in(pat: &SyntaxNode) -> BTreeSet<String> {
    pat.descendants().filter_map(ast::IdentPat::cast).filter_map(|p| Some(p.name()?.text().to_string())).collect()
}

/// [`mentions`] of a statement, or what ends a block: a `let` takes its names away from what comes after it.
fn mentions_in_order(node: &SyntaxNode, names: &mut BTreeSet<String>) -> Mention {
    let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return mentions(node, names) };
    let of = |node: Option<&SyntaxNode>, names: &BTreeSet<String>| node.map_or(Mention::No, |n| mentions(n, names));
    let value = of(stmt.initializer().as_ref().map(AstNode::syntax), names);
    if let Some(pat) = stmt.pat() {
        for name in names_in(pat.syntax()) {
            names.remove(&name);
        }
    }
    value.max(of(stmt.let_else().as_ref().map(AstNode::syntax), names))
}

/// Clippy's `VarBindingVisitor`: whether `node` uses a variable that has one of `names`, and isn't one of its own.
fn mentions(node: &SyntaxNode, names: &BTreeSet<String>) -> Mention {
    let without = |pats: &mut dyn Iterator<Item = ast::Pat>| {
        let mut left = names.clone();
        pats.flat_map(|p| names_in(p.syntax())).for_each(|name| _ = left.remove(&name));
        left
    };
    let of = |e: Option<ast::Expr>, names: &BTreeSet<String>| e.map_or(Mention::No, |e| mentions(e.syntax(), names));
    let is_word = |c: char| c == '_' || c.is_alphanumeric();
    match node.kind() {
        _ if names.is_empty() => Mention::No,
        SyntaxKind::MACRO_CALL => {
            let mut tokens = node.descendants_with_tokens().filter_map(NodeOrToken::into_token);
            if tokens.any(|t| t.text().split(|c| !is_word(c)).any(|word| names.contains(word))) { Mention::Maybe } else { Mention::No }
        }
        kind if ast::Item::can_cast(kind) => Mention::No,
        SyntaxKind::PATH_EXPR => {
            if names.contains(&node.text().to_string()) {
                Mention::Yes
            } else {
                Mention::No
            }
        }
        SyntaxKind::STMT_LIST => {
            let mut left = names.clone();
            node.children().map(|s| mentions_in_order(&s, &mut left)).max().unwrap_or(Mention::No)
        }
        SyntaxKind::CLOSURE_EXPR => {
            let Some(closure) = ast::ClosureExpr::cast(node.clone()) else { return Mention::Maybe };
            of(closure.body(), &without(&mut closure.param_list().into_iter().flat_map(|l| l.params()).filter_map(|p| p.pat())))
        }
        SyntaxKind::MATCH_ARM => {
            let Some(arm) = ast::MatchArm::cast(node.clone()) else { return Mention::Maybe };
            let left = without(&mut arm.pat().into_iter());
            arm.guard().map_or(Mention::No, |g| mentions(g.syntax(), &left)).max(of(arm.expr(), &left))
        }
        SyntaxKind::FOR_EXPR => {
            let Some(this) = ast::ForExpr::cast(node.clone()) else { return Mention::Maybe };
            let left = without(&mut this.pat().into_iter());
            of(this.iterable(), names).max(of(this.loop_body().map(ast::Expr::BlockExpr), &left))
        }
        // The names of an `if let` are those of its first block, or of a `while let`'s.
        SyntaxKind::IF_EXPR | SyntaxKind::WHILE_EXPR => {
            let bound = node.children().find_map(ast::LetExpr::cast).and_then(|l| l.pat());
            let left = without(&mut bound.into_iter());
            let mut blocks = 0;
            let each = node.children().map(|child| {
                blocks += usize::from(child.kind() == SyntaxKind::BLOCK_EXPR);
                mentions(&child, if child.kind() == SyntaxKind::BLOCK_EXPR && blocks == 1 { &left } else { names })
            });
            each.max().unwrap_or(Mention::No)
        }
        _ => node.children().map(|child| mentions(&child, names)).max().unwrap_or(Mention::No),
    }
}
