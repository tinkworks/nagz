//! The suggestions on comparisons and casts, and on what is written with a call instead.

use super::sugg::{Binding, Sugg, binding, peel_parens, with_parens};
use super::{At, Suggestion, edit, insert, span, sure};
use crate::source::head_start;
use crate::syntax::numbers::{checked_cast, legacy_constant_at};
use crate::syntax::options::keeps_its_type;
use ra_ap_syntax::ast::{
    self, AstNode, BinaryOp, CmpOp, HasArgList, HasAttrs, HasGenericArgs, HasName, Ordering, RangeItem, RangeOp, UnaryOp,
};
use ra_ap_syntax::{Edition, SyntaxKind, TextRange};

/// `x == y || x < y` as `x <= y`.
pub(super) fn double_comparison(at: &At<'_>) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let outer = with_parens(whole.syntax());
    let (ast::Expr::BinExpr(left), ast::Expr::BinExpr(right)) = (peel_parens(whole.lhs()?)?, peel_parens(whole.rhs()?)?) else {
        return None;
    };
    // The span has the parentheses, and clippy writes none: `(x == y || x < y) == z` would be `x <= y == z`.
    if binding(&outer) > Binding::Loose {
        return None;
    }
    let (l, r) = (left.op_token()?, right.op_token()?);
    let is_or = whole.op_token()?.text() == "||";
    let simpler = match (is_or, l.text(), r.text()) {
        (true, "==", "<") | (true, "<", "==") => "<=",
        (true, "==", ">") | (true, ">", "==") => ">=",
        (true, "<", ">") | (true, ">", "<") => "!=",
        (false, "<=", ">=") | (false, ">=", "<=") => "==",
        (false, "!=", ">=") | (false, ">=", "!=") => ">",
        (false, "!=", "<=") | (false, "<=", "!=") => "<",
        _ => return None,
    };
    let (a, b) = (left.lhs()?, left.rhs()?);
    // Of what a macro makes clippy has the text in the macro.
    if [&a, &b].into_iter().any(is_macro) {
        return None;
    }
    let new = format!("{} {simpler} {}", at.source(a.syntax().text_range()), at.source(b.syntax().text_range()));
    sure("try", vec![edit(outer.text_range(), new)])
}

pub(super) fn is_macro(e: &ast::Expr) -> bool {
    matches!(peel_parens(e.clone()), Some(ast::Expr::MacroExpr(_)) | None)
}

/// `a + 1 <= b` as `a < b`.
pub(super) fn plus_one(at: &At<'_>) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let (lhs, rhs) = (whole.lhs()?, whole.rhs()?);
    let is_less = match whole.op_kind()? {
        BinaryOp::CmpOp(CmpOp::Ord { ordering, strict: false }) => ordering == Ordering::Less,
        _ => return None,
    };
    let (lhs, rhs) = if is_less {
        without_one(&lhs, "+").map(|l| (l, rhs.clone())).or_else(|| Some((lhs, without_one(&rhs, "-")?)))
    } else {
        without_one(&lhs, "-").map(|l| (l, rhs.clone())).or_else(|| Some((lhs, without_one(&rhs, "+")?)))
    }?;
    let is_cast = matches!(lhs, ast::Expr::CastExpr(_));
    let mut left = Sugg::with_parens(at, &lhs)?;
    // `x as usize < y` would be the start of generic arguments.
    if is_cast && is_less {
        left = left.receiver();
    }
    let new = format!("{left} {} {}", if is_less { "<" } else { ">" }, Sugg::with_parens(at, &rhs)?);
    let range = whole.syntax().text_range();
    (range.start() == at.start).then(|| sure("change it to", vec![edit(range, new)]))?
}

/// `x` of `x + 1` and `1 + x`, or of `x - 1` and `-1 + x`.
fn without_one(e: &ast::Expr, op: &str) -> Option<ast::Expr> {
    let ast::Expr::BinExpr(sum) = e else { return None };
    let is_one =
        |e: &ast::Expr| matches!(e, ast::Expr::Literal(l) if matches!(l.kind(), ast::LiteralKind::IntNumber(n) if n.value() == Ok(1)));
    let is_minus_one =
        |e: &ast::Expr| matches!(e, ast::Expr::PrefixExpr(p) if p.op_kind() == Some(UnaryOp::Neg) && p.expr().is_some_and(|e| is_one(&e)));
    let (lhs, rhs) = (sum.lhs()?, sum.rhs()?);
    match (op, sum.op_token()?.text()) {
        ("+", "+") | ("-", "-") if is_one(&rhs) => Some(lhs),
        ("+", "+") if is_one(&lhs) => Some(rhs),
        ("-", "+") if is_minus_one(&lhs) => Some(rhs),
        _ => None,
    }
}

/// Is the comparison `==`, and not `!=`?
fn is_equal(whole: &ast::BinExpr) -> Option<bool> {
    match whole.op_kind()? {
        BinaryOp::CmpOp(CmpOp::Eq { negated }) => Some(!negated),
        _ => None,
    }
}

/// `whole` as `call`, or as `!call`, which isn't one thing to a method after it.
fn as_a_call(whole: &ast::BinExpr, help: &'static str, call: &str) -> Option<Suggestion> {
    let outer = with_parens(whole.syntax());
    let is_equal = is_equal(whole)?;
    if !is_equal && binding(&outer) == Binding::Postfix {
        return None;
    }
    sure(help, vec![edit(outer.text_range(), format!("{}{call}", if is_equal { "" } else { "!" }))])
}

/// `s.chars().next() == Some('a')` as `s.starts_with('a')`; `method` is that.
pub(super) fn chars(at: &At<'_>, method: &str) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let (lhs, rhs) = (whole.lhs()?, whole.rhs()?);
    let sides = [(&lhs, &rhs), (&rhs, &lhs)];
    let (text, other) = sides.into_iter().find_map(|(chain, other)| Some((called_chars(chain)?, other)))?;
    let wanted = match peel_parens(other.clone())? {
        ast::Expr::Literal(l) => match l.kind() {
            ast::LiteralKind::Char(c) => format!("'{}'", c.value().ok()?.escape_default()),
            _ => return None,
        },
        ast::Expr::CallExpr(some) => {
            let arg = some.arg_list()?.args().next().filter(|arg| !is_macro(arg))?;
            at.source(arg.syntax().text_range()).to_string()
        }
        _ => return None,
    };
    as_a_call(&whole, "like this", &format!("{}.{method}({wanted})", at.source(text.syntax().text_range())))
}

/// `s` of `s.chars().next()`, or of one with another method there or an `unwrap` after it.
fn called_chars(chain: &ast::Expr) -> Option<ast::Expr> {
    let mut e = peel_parens(chain.clone())?;
    // `chars`, `next` and `unwrap`.
    for _ in 0..3 {
        let ast::Expr::MethodCallExpr(call) = e else { return None };
        let receiver = call.receiver()?;
        if call.name_ref()?.text() == "chars" {
            return (!is_macro(&receiver)).then_some(receiver);
        }
        e = peel_parens(receiver)?;
    }
    None
}

/// `p == ptr::null()` as `p.is_null()`.
pub(super) fn is_null(at: &At<'_>) -> Option<Suggestion> {
    let whole = ast::BinExpr::cast(at.node.clone())?;
    let (lhs, rhs) = (whole.lhs()?, whole.rhs()?);
    let is_null = |e: &ast::Expr| Some(crate::syntax::is_null_call(&peel_parens(e.clone())?, at.node, None));
    let pointer = if is_null(&lhs)? { rhs } else { lhs };
    as_a_call(&whole, "try", &format!("{}.is_null()", Sugg::of(at, &pointer)?.receiver()))
}

/// `x <= i32::MAX as u32` as `i32::try_from(x).is_ok()`.
pub(super) fn try_from(at: &At<'_>) -> Option<Suggestion> {
    // `TryFrom` isn't in the prelude before.
    if at.config.edition < 2021 {
        return None;
    }
    let (to, cast) = checked_cast(&ast::BinExpr::cast(at.node.clone())?)?;
    let cast = at.source(with_parens(cast.syntax()).text_range());
    sure("try", vec![edit(with_parens(at.node).text_range(), format!("{to}::try_from({cast}).is_ok()"))])
}

/// `0 as *const T` as `std::ptr::null::<T>()`.
pub(super) fn null_pointer(at: &At<'_>) -> Option<Suggestion> {
    let ast::Type::PtrType(to) = ast::CastExpr::cast(at.node.clone())?.ty()? else { return None };
    let name = if to.mut_token().is_some() { "null_mut" } else { "null" };
    let of = match to.ty()? {
        ast::Type::InferType(_) => String::new(),
        ty => format!("::<{}>", at.source(ty.syntax().text_range())),
    };
    sure("try", vec![edit(with_parens(at.node).text_range(), format!("{}::ptr::{name}{of}()", at.std()))])
}

/// `&[b'a', b'b']` as `b"ab"`.
pub(super) fn byte_string(at: &At<'_>) -> Option<Suggestion> {
    let outer = with_parens(at.node);
    let (array, star) = match ast::Expr::cast(at.node.clone())? {
        ast::Expr::RefExpr(r) => (peel_parens(r.expr()?)?, ""),
        array => (array, "*"),
    };
    // Where a slice is made of the array, as for a method, clippy writes no `*`: the types say where.
    if !star.is_empty() && binding(&outer) == Binding::Postfix {
        return None;
    }
    let ast::Expr::ArrayExpr(array) = array else { return None };
    let ast::ArrayExprKind::ElementList(bytes) = array.kind() else { return None };
    let mut text = String::new();
    for byte in bytes {
        let ast::Expr::Literal(byte) = peel_parens(byte)? else { return None };
        text.push_str(match byte.token().text().strip_prefix("b'")?.strip_suffix('\'')? {
            "\"" => "\\\"",
            "\\'" => "'",
            other => other,
        });
    }
    sure("try", vec![edit(outer.text_range(), format!("{star}b\"{text}\""))])
}

/// `std::u32::MAX` and `u32::max_value()` as `u32::MAX`.
pub(super) fn associated_constant(at: &At<'_>) -> Option<Suggestion> {
    let new = if let Some(call) = ast::CallExpr::cast(at.node.clone()) {
        let ast::Expr::PathExpr(callee) = peel_parens(call.expr()?)? else { return None };
        let path = callee.path()?;
        let name = if path.segment()?.name_ref()?.text() == "max_value" { "MAX" } else { "MIN" };
        let ty = path.qualifier()?;
        // `<u32>::max_value()`: the type is what is in the brackets.
        let range = match ty.segment()?.kind()? {
            ast::PathSegmentKind::Type { type_ref: Some(ty), .. } => ty.syntax().text_range(),
            _ => ty.syntax().text_range(),
        };
        format!("{}::{name}", at.source(range))
    } else {
        let (module, name) = legacy_constant_at(at.node, None)?;
        format!("{module}::{name}")
    };
    sure("use the associated constant instead", vec![edit(with_parens(at.node).text_range(), new)])
}

/// `iter::Empty::<T>::default()` as `std::iter::empty::<T>()`.
pub(super) fn empty_iterator(at: &At<'_>) -> Option<Suggestion> {
    let ast::Expr::PathExpr(callee) = peel_parens(ast::CallExpr::cast(at.node.clone())?.expr()?)? else { return None };
    let ty = callee.path()?.qualifier()?.segment()?;
    let ty = match ty.kind()? {
        ast::PathSegmentKind::Type { type_ref: Some(ast::Type::PathType(ty)), .. } => ty.path()?.segment()?,
        _ => ty,
    };
    let mut args = ty.generic_arg_list().into_iter().flat_map(|list| list.generic_args());
    let of = args.find_map(|arg| match arg {
        ast::GenericArg::TypeArg(ty) => ty.ty(),
        _ => None,
    });
    let of = of.map_or_else(String::new, |ty| format!("::<{}>", at.source(ty.syntax().text_range())));
    sure("try", vec![edit(with_parens(at.node).text_range(), format!("{}::iter::empty{of}()", at.std()))])
}

/// The `.write(true)` of a chain that has an `.append(true)`.
pub(super) fn write_option(at: &At<'_>) -> Option<Suggestion> {
    let call = ast::MethodCallExpr::cast(at.token()?.parent()?)?;
    let range = span(at.start, call.arg_list()?.syntax().text_range().end())?;
    sure("remove `.write(true)`", vec![edit(range, "")])
}

/// `S { 1: b, 0: a }` as `S(a, b)`.
pub(super) fn tuple_struct(at: &At<'_>) -> Option<Suggestion> {
    let this = ast::RecordExpr::cast(at.node.clone())?;
    let mut values = Vec::new();
    for field in this.record_expr_field_list()?.fields() {
        let (number, value) = (field.name_ref()?.text().parse::<usize>().ok()?, field.expr()?);
        // Clippy isn't sure of the text of a range.
        if matches!(peel_parens(value.clone())?, ast::Expr::RangeExpr(_)) {
            return None;
        }
        values.push((number, at.source(value.syntax().text_range())));
    }
    values.sort_by_key(|(number, _)| *number);
    let values: Vec<&str> = values.into_iter().map(|(_, text)| text).collect();
    let new = format!("{}({})", at.source(this.path()?.syntax().text_range()), values.join(", "));
    sure("use tuple initialization", vec![edit(with_parens(at.node).text_range(), new)])
}

/// `a.map(f).unwrap_or(b)` as `a.map_or(b, f)`, and its like. What clippy says of the finding has which it is.
pub(super) fn map_or(at: &At<'_>) -> Option<Suggestion> {
    let unwrap = ast::MethodCallExpr::cast(at.node.clone())?;
    let mapped = unwrap.receiver()?;
    let ast::Expr::MethodCallExpr(map) = peel_parens(mapped.clone())? else { return None };
    let f = map.arg_list()?.args().next()?.syntax().text_range();
    let arg = unwrap.arg_list()?.args().next();
    let outer = with_parens(at.node).text_range();
    if at.said.contains("unwrap_or_else(") {
        let receiver = at.source(map.receiver()?.syntax().text_range());
        let new = format!("{receiver}.map_or_else({}, {})", at.source(arg?.syntax().text_range()), at.source(f));
        return sure("try", vec![edit(outer, new)]);
    }
    // Clippy would take the `)` with the call, and not the `(`.
    if outer != unwrap.syntax().text_range() {
        return None;
    }
    let is_option = at.said.contains("`Option`");
    let (name, help) = if at.said.contains("unwrap_or_default(") {
        ("map_or_default", "use instead")
    } else if at.said.contains("unwrap_or(None)") {
        ("and_then", "use `and_then(<f>)` instead")
    } else if !at.said.contains("unwrap_or(false)") {
        ("map_or", "use `map_or(<a>, <f>)` instead")
    } else if is_option {
        ("is_some_and", "use `is_some_and(<f>)` instead")
    } else {
        ("is_ok_and", "use `is_ok_and(<f>)` instead")
    };
    let mut edits =
        vec![edit(map.name_ref()?.syntax().text_range(), name), edit(span(mapped.syntax().text_range().end(), outer.end())?, "")];
    if name == "map_or" {
        let arg = arg?;
        // As the first argument it has to be of the closure's type by itself: clippy has no edit where it was made that.
        if !keeps_its_type(at.node, &peel_parens(arg.clone())?) {
            return None;
        }
        edits.push(insert(f.start(), &format!("{}, ", at.source(arg.syntax().text_range()))));
    }
    sure(help, edits)
}

/// `1 | 2 | 3` as `1..=3`.
pub(super) fn range_pattern(at: &At<'_>) -> Option<Suggestion> {
    let or = ast::OrPat::cast(at.node.clone())?;
    let number = |pat: ast::Pat| {
        let ast::Pat::LiteralPat(literal) = peel_pat(pat)? else { return None };
        let ast::LiteralKind::IntNumber(int) = literal.literal()?.kind() else { return None };
        let value = i128::try_from(int.value().ok()?).ok()?;
        Some((if literal.minus_token().is_some() { -value } else { value }, literal.syntax().text_range()))
    };
    let mut min: Option<(i128, TextRange)> = None;
    let mut max: Option<(i128, TextRange)> = None;
    let mut op = "..=";
    for pat in or.pats().map(peel_pat) {
        let pat = pat?;
        // One number, or a range whose end counts only when it is beyond the others.
        let (from, to, kind, beyond) = if let ast::Pat::RangePat(range) = &pat {
            let mut to = number(range.end()?)?;
            let exclusive = range.op_kind()? == RangeOp::Exclusive;
            to.0 -= i128::from(exclusive);
            (number(range.start()?)?, to, if exclusive { ".." } else { "..=" }, 1)
        } else {
            let one = number(pat)?;
            (one, one, "..=", 0)
        };
        if min.is_none_or(|(least, _)| from.0 < least) {
            min = Some(from);
        }
        if max.is_none_or(|(most, _)| to.0 >= most.saturating_add(beyond)) {
            (max, op) = (Some(to), kind);
        }
    }
    let new = format!("{}{op}{}", at.source(min?.1), at.source(max?.1));
    sure("try", vec![edit(span(at.start, or.syntax().text_range().end())?, new)])
}

fn peel_pat(mut pat: ast::Pat) -> Option<ast::Pat> {
    while let ast::Pat::ParenPat(p) = &pat {
        pat = p.pat()?;
    }
    Some(pat)
}

/// `&(ref a, _)` as `(a, _)`.
pub(super) fn borrowed_reference(at: &At<'_>) -> Option<Suggestion> {
    let outer = ast::RefPat::cast(at.node.clone())?;
    let inner = outer.pat()?;
    let fields: Vec<ast::Pat> = match &inner {
        ast::Pat::IdentPat(pat) => {
            let range = span(at.start, pat.name()?.syntax().text_range().start())?;
            return sure("try removing the `&ref` part", vec![edit(range, "")]);
        }
        ast::Pat::SlicePat(pat) => pat.pats().collect(),
        ast::Pat::TuplePat(pat) => pat.fields().collect(),
        ast::Pat::TupleStructPat(pat) => pat.fields().collect(),
        ast::Pat::RecordPat(pat) => pat.record_pat_field_list()?.fields().filter_map(|f| f.pat()).collect(),
        // Of one in parentheses, the `(` would go with the `&`, and its `)` stay.
        _ => return None,
    };
    let mut edits = vec![edit(span(at.start, inner.syntax().text_range().start())?, "")];
    for field in fields {
        if let ast::Pat::IdentPat(pat) = peel_pat(field)? {
            let name = pat.name()?.syntax().text_range();
            edits.push(edit(span(head_start(pat.syntax()), name.start())?, ""));
        }
    }
    sure("try removing the `&` and `ref` parts", edits)
}

/// `let ref a = b;` as `let a = &b;`.
pub(super) fn ref_binding(at: &At<'_>) -> Option<Suggestion> {
    // One of an `async fn`'s parameter has no `let` in the file.
    let stmt = ast::LetStmt::cast(at.node.clone())?;
    let ast::Pat::IdentPat(pat) = stmt.pat()? else { return None };
    if stmt.attrs().next().is_some() {
        return None;
    }
    let reference = if pat.mut_token().is_some() { "&mut " } else { "&" };
    let ty = stmt.ty().map_or_else(String::new, |ty| format!(": {reference}{}", at.source(ty.syntax().text_range())));
    let value = Sugg::of(at, &stmt.initializer()?)?.prefixed(reference);
    sure("try", vec![edit(stmt.syntax().text_range(), format!("let {}{ty} = {value};", pat.name()?.text()))])
}

/// `dbg!(a)` as `a`.
pub(super) fn without_dbg(at: &At<'_>) -> Option<Suggestion> {
    let help = "remove the invocation before committing it to a version control system";
    let call = ast::MacroCall::cast(at.node.clone())?;
    // One in the arguments of another macro has that one's node.
    if at.start != head_start(call.syntax()) {
        return None;
    }
    let range = span(at.start, call.syntax().text_range().end())?;
    let tree = call.token_tree()?;
    // A file that ends too early has no closing one.
    let open = tree.syntax().first_token()?.text_range();
    let close = tree.r_paren_token().or_else(|| tree.r_brack_token()).or_else(|| tree.r_curly_token())?.text_range();
    let inside = at.source(span(open.end(), close.start())?);
    let parsed = ast::Expr::parse(&format!("({inside}\n)"), Edition::CURRENT);
    if !parsed.errors().is_empty() {
        return None;
    }
    let expr = call.syntax().parent().and_then(ast::MacroExpr::cast);
    let (around, stmt) = match &expr {
        Some(expr) => (binding(expr.syntax()), expr.syntax().parent().and_then(ast::ExprStmt::cast)),
        None => (Binding::Loose, None),
    };
    let new = match parsed.tree() {
        ast::Expr::ParenExpr(one) => {
            let value = one.expr()?;
            // Clippy writes `dbg!(a + b) * c` as `a + b * c`.
            if around > Binding::Loose && !is_one_thing(&value) || expr.is_some_and(|e| has_operator_around(&e)) && !is_one_thing(&value) {
                return None;
            }
            value.syntax().text().to_string()
        }
        ast::Expr::TupleExpr(all) => {
            let all: Vec<ast::Expr> = all.fields().collect();
            match all.as_slice() {
                // A statement of its own goes with its `;`.
                [] => match stmt.and_then(|s| s.semicolon_token()) {
                    Some(semicolon) => return sure(help, vec![edit(span(at.start, semicolon.text_range().end())?, "")]),
                    None => "()".to_string(),
                },
                [one] if !is_one_thing(one) && around > Binding::Loose => return None,
                [one] => one.syntax().text().to_string(),
                [first, .., last] => {
                    let of = span(first.syntax().text_range().start(), last.syntax().text_range().end())?;
                    let root = first.syntax().ancestors().last()?;
                    format!("({})", &root.text().to_string()[of])
                }
            }
        }
        _ => return None,
    };
    sure(help, vec![edit(range, new)])
}

/// Is `e` read as one thing whatever operator is beside it?
fn is_one_thing(e: &ast::Expr) -> bool {
    matches!(
        e,
        ast::Expr::Literal(_)
            | ast::Expr::PathExpr(_)
            | ast::Expr::ParenExpr(_)
            | ast::Expr::TupleExpr(_)
            | ast::Expr::ArrayExpr(_)
            | ast::Expr::CallExpr(_)
            | ast::Expr::MethodCallExpr(_)
            | ast::Expr::FieldExpr(_)
            | ast::Expr::IndexExpr(_)
            | ast::Expr::TryExpr(_)
            | ast::Expr::AwaitExpr(_)
            | ast::Expr::MacroExpr(_)
    )
}

/// Is `e` a side of an operator, a loose one too, or of a range or a `let` in a condition?
fn has_operator_around(e: &ast::MacroExpr) -> bool {
    e.syntax().parent().is_some_and(|p| matches!(p.kind(), SyntaxKind::BIN_EXPR | SyntaxKind::RANGE_EXPR | SyntaxKind::LET_EXPR))
}
