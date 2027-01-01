//! `tuple_array_conversions` of clippy's `nursery`: `[t.0, t.1]` and `|(a, b)| [a, b]`, where `t.into()` does it.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), a late pass. It asks whether what is taken apart is a tuple, or an array, of
//! the types that what is made has. The types are read where they are written ([`matched`] for a pattern).

use super::arguments::{OwnMacros, is_wrapper};
use super::binders::{binder, end_of, holder, is_an_array_of, matched, one_name};
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::handling::{Use, names_of};
use super::idioms::{msrv_allows, peel_parens};
use super::options::ty::{Cx, Ty};
use super::scan::Demand;
use super::usages::{late_start, with_parentheses};
use super::{Place, Sink, bare};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::TupleArrayConversions];

const LINT: Lint = Lint::TupleArrayConversions;

const ON: Demand = Demand::of(LINTS);

/// The most values of a tuple or an array that std has a `From` for.
const MOST: usize = 12;

const TO_ARRAY: &str = "it looks like you're trying to convert a tuple to an array";
const TO_TUPLE: &str = "it looks like you're trying to convert an array to a tuple";

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::ARRAY_EXPR | SyntaxKind::TUPLE_EXPR)
}

/// Can the token have the lint find something in the arguments of a macro of std's? `solid` is the kind of the token before it that is no space. Only
/// brackets that hold names, fields and indices, with a comma between them, can be one, and of the round ones those with an index: `(a, b)` is in many.
pub(super) fn may_matter(token: &SyntaxToken, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    if !matches!(token.kind(), K::L_BRACK | K::L_PAREN) || matches!(solid, K::IDENT | K::R_PAREN | K::R_BRACK | K::BANG) {
        return false;
    }
    let Some(tree) = token.parent() else { return false };
    let (mut has_a_comma, mut has_an_index, mut last) = (false, false, K::EOF);
    let is_plain = counted(tree.green().children()).all(|part| {
        let kind = K::from(part.kind().0);
        has_a_comma |= kind == K::COMMA;
        has_an_index |= kind == K::TOKEN_TREE;
        // A number is a field alone: `[1, 2]` is in many.
        let is_a_part = match kind {
            K::FLOAT_NUMBER | K::INT_NUMBER => last == K::DOT,
            K::COMMA | K::DOT | K::IDENT | K::SELF_KW | K::TOKEN_TREE | K::L_BRACK | K::L_PAREN | K::R_BRACK | K::R_PAREN => true,
            kind => kind.is_trivia(),
        };
        last = kind;
        is_a_part
    });
    is_plain && has_a_comma && (has_an_index || token.kind() == K::L_BRACK)
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    ON.is_there()
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !ON.is_there() {
        return;
    }
    let (parts, is_array) = if let Some(array) = ast::ArrayExpr::cast(node.clone()) {
        let ast::ArrayExprKind::ElementList(all) = array.kind() else { return };
        (all.collect::<Vec<_>>(), true)
    } else {
        (ast::TupleExpr::cast(node.clone()).into_iter().flat_map(|t| t.fields()).collect(), false)
    };
    if parts.is_empty() || parts.len() > MOST {
        return;
    }
    let Some(parts) = parts.into_iter().map(peel_parens).collect::<Option<Vec<_>>>() else { return };
    let at = At { node, own, outside, is_array };
    let is_one = match &parts[0] {
        ast::Expr::FieldExpr(_) if is_array => at.is_of_fields(&parts) && msrv_allows(node, outside, config, 71),
        ast::Expr::IndexExpr(_) if !is_array => at.is_of_indices(&parts) && msrv_allows(node, outside, config, 71),
        // Nearly every `[a]` is of a variable that no `(a,)` binds.
        ast::Expr::PathExpr(_) if parts.len() > 1 => at.is_of_a_pattern(&parts),
        _ => false,
    };
    // The brackets of a `vec!` are none of an array.
    let is_a_macro_s = is_array
        && outside.is_some_and(|p| p.format.is_none())
        && !node.ancestors().skip(1).any(|n| ast::Expr::can_cast(n.kind()) && n.kind() != SyntaxKind::BLOCK_EXPR);
    if is_one && !is_a_macro_s && !is_wrapper(node, outside) && !is_set(node) && is_checked(node, config, outside) {
        sink(LINT, node, late_start(node), if is_array { TO_ARRAY } else { TO_TUPLE }.into());
    }
}

/// Is `node` what an assignment sets, `(a[0], a[1]) = b`?
fn is_set(node: &SyntaxNode) -> bool {
    counted(node.ancestors()).take_while(|n| ast::Expr::can_cast(n.kind()) || n.kind() == SyntaxKind::ARG_LIST).any(|n| {
        let of = n.parent().and_then(ast::BinExpr::cast).filter(|b| b.op_kind() == Some(ast::BinaryOp::Assignment { op: None }));
        of.and_then(|b| b.lhs()).is_some_and(|l| *l.syntax() == n)
    })
}

/// Is `ty` one of a value that is copied when it is used twice?
fn is_copied(ty: &Ty, cx: &Cx<'_>) -> bool {
    match ty {
        Ty::Prim | Ty::Int(_) | Ty::Float | Ty::Ref(_, false) => true,
        Ty::Adt(name) => cx.is_a_copy(name) == Some(true),
        _ => false,
    }
}

/// The type of `base`, without the references and pointers around it.
fn type_of(base: &ast::Expr, cx: &Cx<'_>) -> Ty {
    let mut ty = cx.expr(base).peeled();
    while let Ty::Owner(of, _) = ty {
        ty = of.peeled();
    }
    ty
}

/// The array or the tuple that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
    is_array: bool,
}

impl At<'_> {
    fn cx(&self) -> Cx<'_> {
        Cx::new(self.node, self.outside).exact(self.own).with_pointers()
    }

    /// `[t.0, t.1]`, of a tuple with as many.
    fn is_of_fields(&self, parts: &[ast::Expr]) -> bool {
        let mut bases = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let ast::Expr::FieldExpr(field) = part else { return false };
            if field.name_ref().is_none_or(|n| n.text() != i.to_string()) {
                return false;
            }
            bases.extend(field.expr());
        }
        if bases.len() != parts.len() || !are_one(&bases) {
            return false;
        }
        let cx = self.cx();
        let Ty::Tuple(of) = type_of(&bases[0], &cx) else { return false };
        of.len() == parts.len() && of.iter().all(|ty| is_copied(ty, &cx)) && self.has_the_types(&of)
    }

    /// `(a[0], a[1])`, of an array with as many.
    fn is_of_indices(&self, parts: &[ast::Expr]) -> bool {
        let mut bases = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let ast::Expr::IndexExpr(index) = part else { return false };
            let Some(ast::Expr::Literal(by)) = index.index().and_then(peel_parens) else { return false };
            let ast::LiteralKind::IntNumber(n) = by.kind() else { return false };
            if n.value().ok() != u128::try_from(i).ok() {
                return false;
            }
            bases.extend(index.base());
        }
        if bases.len() != parts.len() || !are_one(&bases) {
            return false;
        }
        let cx = self.cx();
        let ty = type_of(&bases[0], &cx);
        is_an_array_of(&ty, parts.len()).is_some_and(|of| is_copied(of, &cx) && self.has_the_types(std::slice::from_ref(of)))
    }

    /// `[a, b]`, where the pattern `(a, b)` binds the two and nothing else uses them.
    fn is_of_a_pattern(&self, parts: &[ast::Expr]) -> bool {
        let Some(names) = parts.iter().map(one_name).collect::<Option<Vec<_>>>() else { return false };
        let Some(first) = binder(&names[0], self.node, self.outside) else { return false };
        let Some(pattern) = holder(first.syntax()) else { return false };
        let fields: Vec<ast::Pat> = match (ast::TuplePat::cast(pattern.clone()), ast::SlicePat::cast(pattern.clone())) {
            (Some(t), _) if self.is_array => t.fields().collect(),
            (_, Some(s)) if !self.is_array => s.pats().collect(),
            _ => return false,
        };
        let binds = |(pat, name): (&ast::Pat, &String)| match pat {
            ast::Pat::IdentPat(i) => i.name().is_some_and(|n| bare(n.text()) == name) && i.ref_token().is_none() && i.pat().is_none(),
            _ => false,
        };
        if fields.len() != names.len() || !fields.iter().zip(&names).all(binds) {
            return false;
        }
        // Another `let` may have hidden one of them.
        let is_its_own = |name: &String| binder(name, self.node, self.outside).and_then(|i| holder(i.syntax())).as_ref() == Some(&pattern);
        if !names[1..].iter().all(is_its_own) || !self.are_used_once(&names, &pattern) {
            return false;
        }
        let place = if pattern.ancestors().last() == self.node.ancestors().last() { self.outside } else { None };
        let of = matched(&pattern, self.own, place);
        let is_lent = holder(&pattern).is_some_and(|h| h.kind() == SyntaxKind::REF_PAT);
        match of {
            Some(Ty::Tuple(of)) if self.is_array => of.len() == names.len() && self.has_the_types(&of),
            Some(ty) if !self.is_array => is_an_array_of(&ty, names.len()).is_some_and(|of| self.has_the_types(std::slice::from_ref(of))),
            // `&(a, b)` is of a tuple whatever its types are, and `&[a, b]` of an array, where nothing else is matched.
            None if is_lent => (self.is_array || is_sure(&pattern)) && self.has_the_types(&[Ty::Unknown]),
            _ => false,
        }
    }

    /// Is each of `names`, which `pattern` binds, used at most once?
    fn are_used_once(&self, names: &[String], pattern: &SyntaxNode) -> bool {
        use SyntaxKind as K;
        let is_a_part = |n: &SyntaxNode| {
            (ast::Pat::can_cast(n.kind()) && n.kind() != K::OR_PAT) || matches!(n.kind(), K::RECORD_PAT_FIELD | K::RECORD_PAT_FIELD_LIST)
        };
        let Some(holder) = counted(pattern.ancestors()).find(|n| !is_a_part(n)) else { return false };
        let place = if pattern.ancestors().last() == self.node.ancestors().last() { self.outside } else { None };
        let in_arguments = place.is_some();
        let whole = match holder.kind() {
            K::MATCH_ARM => Some(TextRange::new(pattern.text_range().end(), holder.text_range().end())),
            K::FOR_EXPR | K::PARAM => {
                let of = if holder.kind() == K::PARAM { holder.parent().and_then(|l| l.parent()) } else { Some(holder) };
                of.map(|of| TextRange::new(pattern.text_range().end(), of.text_range().end()))
            }
            K::LET_EXPR => {
                let of = counted(holder.ancestors()).find(|n| matches!(n.kind(), K::MATCH_ARM | K::IF_EXPR | K::WHILE_EXPR));
                // Clippy has no finding on what the guard of an arm binds.
                let Some(of) = of.filter(|n| n.kind() != K::MATCH_ARM) else { return false };
                let then = of.children().find(|c| c.kind() == K::BLOCK_EXPR && c.text_range().start() > holder.text_range().start());
                let Some(then) = then else { return false };
                Some(TextRange::new(holder.text_range().end(), then.text_range().end()))
            }
            K::LET_STMT => None,
            _ => return false,
        };
        let all = names_of(pattern, in_arguments);
        names.iter().all(|name| {
            let range = match (&whole, holder_list(pattern)) {
                (Some(range), _) => *range,
                (None, Some((stmt, list))) => TextRange::new(stmt, end_of(name, &list, stmt, in_arguments)),
                (None, None) => return false,
            };
            let uses = all.from(name, range.start()).take_while(|(at, _)| *at < range.end());
            uses.filter(|(_, used)| matches!(used, Use::Read | Use::Write | Use::Token)).count() <= 1
        })
    }

    /// Has what is made the types `of`, which what is taken apart has? One that is written for it may be another, that they are coerced to.
    fn has_the_types(&self, of: &[Ty]) -> bool {
        let is_plain =
            |ty: &Ty| matches!(ty, Ty::Prim | Ty::Int(_) | Ty::Float | Ty::Adt(_) | Ty::String | Ty::Vec(_) | Ty::Param(_) | Ty::Named);
        let is_free = || {
            let whole = with_parentheses(self.node);
            whole.parent().is_some_and(|p| match p.kind() {
                SyntaxKind::LET_STMT => ast::LetStmt::cast(p).is_some_and(|l| l.ty().is_none()),
                SyntaxKind::CLOSURE_EXPR => ast::ClosureExpr::cast(p).is_some_and(|c| c.ret_type().is_none()),
                SyntaxKind::STMT_LIST => {
                    let closure = p.parent().and_then(|b| b.parent()).and_then(ast::ClosureExpr::cast);
                    closure.is_some_and(|c| c.ret_type().is_none())
                }
                _ => false,
            })
        };
        // A function has a type of its own, and two of them become a pointer to one.
        !of.contains(&Ty::Fn) && (of.iter().all(is_plain) || (is_free() && of.iter().all(|ty| *ty == of[0])))
    }
}

/// Where the `let` ends that has the pattern `pattern`, and the block that it is in.
fn holder_list(pattern: &SyntaxNode) -> Option<(ra_ap_syntax::TextSize, SyntaxNode)> {
    let stmt = counted(pattern.ancestors()).find(|n| n.kind() == SyntaxKind::LET_STMT)?;
    Some((stmt.text_range().end(), stmt.parent().filter(|l| l.kind() == SyntaxKind::STMT_LIST)?))
}

/// Is `pattern` where one that may not match isn't allowed: a parameter, a `for`, or a `let` with no `else`?
fn is_sure(pattern: &SyntaxNode) -> bool {
    let holder =
        counted(pattern.ancestors()).find(|n| !matches!(n.kind(), SyntaxKind::SLICE_PAT | SyntaxKind::REF_PAT | SyntaxKind::PAREN_PAT));
    holder.is_some_and(|h| match h.kind() {
        SyntaxKind::PARAM | SyntaxKind::FOR_EXPR => true,
        SyntaxKind::LET_STMT => ast::LetStmt::cast(h).is_some_and(|l| l.let_else().is_none()),
        _ => false,
    })
}

/// Are `bases` all the same place to clippy?
fn are_one(bases: &[ast::Expr]) -> bool {
    bases[1..].iter().all(|b| Eq::new(false).expr(&bases[0], b))
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "`let (a,) = b; [a]` is missed, and so is `let [a, b] = c;` with the `(a, b)` in the arguments of a macro that has nothing else to look at; the types are read where they are written: a tuple or an array is missed that comes from a function of another file, a pattern or a closure's parameter whose type isn't, and so is one \
     whose parts have a type that may not be `Copy`, such as that of a parameter `T`, references where another type is asked for, one that a macro writes, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    fn count(body: &str) -> usize {
        let head = "struct M; fn f(t: (u8, u8), m: (M, M), a: [u8; 2], s: &[u8], o: Option<(u8, u8)>, l: Vec<(u8, u8)>)";
        places(Lint::TupleArrayConversions, &format!("{head} {{ {body} }}")).len()
    }

    #[test]
    fn all_the_parts_in_their_order_are_a_conversion() {
        for body in ["[t.0, t.1];", "(a[0], a[1]);", "vec![[t.0, t.1]];"] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "[t.1, t.0];",
            "[t.0];",
            "(t.0, t.1);",
            "(s[0], s[1]);",
            "[m.0, m.1];",
            "vec![t.0, t.1];",
            "(a[0], a[1]) = t;",
            "[t.0, t.1, 1];",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
    }

    #[test]
    fn a_pattern_that_is_put_together_again_is_a_conversion() {
        for body in [
            "let (x, y) = t; [x, y];",
            "let [x, y] = a; (x, y);",
            "let (x, y) = m; [x, y];",
            "match t { (x, y) => [x, y] };",
            "if let Some((x, y)) = o { [x, y]; }",
            "for (x, y) in l { [x, y]; }",
            "l.iter().map(|&(x, y)| [x, y]);",
            "l.iter().zip(s).map(|(x, y)| [x, y]);",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "let (x, y) = t; [y, x];",
            "let (x, y) = &t; [x, y];",
            "let (x, y, ..) = t; [x, y];",
            "let (ref x, y) = t; [x, y];",
            "l.iter().map(|(x, y)| [x, y]);",
            "let x = 1; let y = 2; [x, y];",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
    }

    #[test]
    fn a_part_that_is_used_again_keeps_the_pattern() {
        assert_eq!(count("let (x, y) = t; [x, y]; drop(x);"), 0);
        assert_eq!(count("let (x, y) = t; [x, y]; println!(\"{x}\");"), 0);
        assert_eq!(count("let (x, y) = t; [x, y]; let x = 1; drop(x);"), 1);
    }

    #[test]
    fn what_a_guard_binds_has_none() {
        for body in ["[x, y]", "drop(x); [x, y]"] {
            let arm = format!("match 1 {{ _ if let Some((x, y)) = o => {{ {body} }} _ => [0, 0] }}");
            assert_eq!(count(&format!("let z = {arm};")), 0, "{body}");
            assert_eq!(count(&format!("let z = if true {{ {arm} }} else {{ [0, 0] }};")), 0, "{body}");
        }
        // One that the arm's own pattern binds, or an `if` in the arm, has.
        assert_eq!(count("match o { Some((x, y)) if true => [x, y], _ => [0, 0] };"), 1);
        assert_eq!(count("match 1 { _ if true => { if let Some((x, y)) = o { [x, y]; } } _ => {} }"), 1);
    }

    #[test]
    fn a_type_that_is_written_may_be_another() {
        assert_eq!(count("let (x, y) = (Box::new(M), Box::new(M)); let _: [Box<dyn T>; 2] = [x, y];"), 0);
    }

    #[test]
    fn the_msrv_has_the_conversion_for_fields_alone() {
        let of =
            |body: &str| places(Lint::TupleArrayConversions, &format!("#[clippy::msrv = \"1.70\"] fn f(t: (u8, u8)) {{ {body} }}")).len();
        assert_eq!([of("[t.0, t.1];"), of("let (x, y) = t; [x, y];")], [0, 1]);
    }
}
