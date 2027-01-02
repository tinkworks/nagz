//! `missing_asserts_for_indexing` of clippy's `restriction` group: `a[0] + a[1]` of a slice whose length nothing asserts before.
//!
//! Ported from the file of its name in clippy (rust-clippy at `rust-1.100.0`), a late pass. It goes through each body in the order that rustc has its parts in,
//! and keeps for each slice what was asserted and which indices were used. The type is read where it is written, or from what gives slices, as `windows`.

use super::arguments::{self, OwnMacros};
use super::binders::{binder, holder, item_of, matched, one_name, receiver_of};
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::idioms::peel_parens;
use super::options::ty::{Cx, Ty};
use super::restrictions::is_built;
use super::scan::Demand;
use super::usages::late_start;
use super::{Place, Sink, bare, leading};
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, BinaryOp, CmpOp, HasArgList, Ordering, RangeItem, RangeOp};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use std::collections::HashSet;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::MissingAssertsForIndexing];

const LINT: Lint = Lint::MissingAssertsForIndexing;

const ON: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for: those that have a body of their own.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BLOCK_EXPR | K::CLOSURE_EXPR | K::CONST | K::FN | K::STATIC)
}

/// Can the token have the lint find something in the arguments of a macro of std's? A closure there has a body, which matters if it has an index. `solid` is
/// the kind of the token before it that is no space.
pub(super) fn may_matter(token: &SyntaxToken, solid: SyntaxKind) -> bool {
    use SyntaxKind as K;
    let starts_a_closure =
        token.kind() == K::PIPE && matches!(solid, K::COMMA | K::EQ | K::L_CURLY | K::L_PAREN | K::MOVE_KW | K::SEMICOLON);
    (starts_a_closure || token.kind() == K::ASYNC_KW) && token.parent().is_some_and(|tree| has_two_indices(&tree))
}

/// Is the lint on?
pub(super) fn is_on() -> bool {
    ON.is_there()
}

/// Run the lint on the body of `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    // The function that a macro's arguments are put in has a body of none.
    let is_made = outside.is_some() && node.ancestors().nth(2).is_none();
    if !wants(node.kind()) || !ON.is_there() || is_made {
        return;
    }
    // Off the tokens first: most have no index with a number.
    if (node.kind() == SyntaxKind::BLOCK_EXPR && !is_a_body(node)) || !has_two_indices(node) {
        return;
    }
    let body = match node.kind() {
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(node.clone()).and_then(|b| b.stmt_list()).map(|l| l.syntax().clone()),
        SyntaxKind::CLOSURE_EXPR => ast::ClosureExpr::cast(node.clone()).and_then(|c| c.body()).map(|b| b.syntax().clone()),
        SyntaxKind::CONST => ast::Const::cast(node.clone()).and_then(|c| c.body()).map(|b| b.syntax().clone()),
        SyntaxKind::STATIC => ast::Static::cast(node.clone()).and_then(|c| c.body()).map(|b| b.syntax().clone()),
        _ => ast::Fn::cast(node.clone()).and_then(|f| f.body()).map(|b| b.syntax().clone()),
    };
    let Some(body) = body else { return };
    let mut walk = Walk { config, own, slices: Vec::new(), unclear: HashSet::new() };
    walk.visit(&body, outside, 0);
    for slice in &walk.slices {
        let Some(message) = slice.message() else { continue };
        if !slice.names.iter().any(|(name, _)| walk.unclear.contains(name)) && is_checked(node, config, outside) {
            // Clippy's levels are those of the body, whatever is allowed at the index.
            sink(LINT, node, slice.first, message.into());
        }
    }
}

/// Has the block `node` a body of its own to rustc: is it `async`, `const` or `gen`?
fn is_a_body(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    node.green()
        .children()
        .filter_map(NodeOrToken::into_token)
        .any(|t| matches!(K::from(t.kind().0), K::ASYNC_KW | K::CONST_KW | K::GEN_KW))
}

/// Are there two indices in `node` that have a number in them, as far as the tokens tell? It makes no node.
fn has_two_indices(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let (mut count, mut last, mut is_open) = (0, K::EOF, false);
    super::any_token(node, |kind, _| {
        let kind = SyntaxKind::from(kind);
        match kind {
            // Not that of a type or an array.
            K::L_BRACK => is_open = matches!(last, K::IDENT | K::R_PAREN | K::R_BRACK | K::QUESTION | K::INT_NUMBER | K::SELF_KW),
            K::R_BRACK => is_open = false,
            K::INT_NUMBER if is_open => {
                count += 1;
                is_open = false;
            }
            _ => {}
        }
        if !kind.is_trivia() {
            last = kind;
        }
        count > 1
    })
}

/// How the length of a slice was compared with a number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Asserted {
    /// It is less: that asserts nothing of use.
    Less,
    MoreThan(u128),
    AtLeast(u128),
    Equal(u128),
}

/// One slice of a body.
struct Slice {
    place: ast::Expr,
    /// The variables in `place`, and where each is bound.
    names: Vec<(String, Option<SyntaxNode>)>,
    asserted: Option<Asserted>,
    /// Where the first index into it is, by its place in the file.
    first: TextSize,
    count: usize,
    highest: u128,
    is_first_highest: bool,
}

impl Slice {
    /// What is said of the slice, if it has a finding.
    fn message(&self) -> Option<&'static str> {
        if self.count < 2 || self.is_first_highest {
            return None;
        }
        let is_too_little = match self.asserted {
            None => return Some("indexing into a slice multiple times without an `assert`"),
            Some(Asserted::Less) => true,
            Some(Asserted::MoreThan(n)) => n < self.highest,
            Some(Asserted::AtLeast(n) | Asserted::Equal(n)) => n <= self.highest,
        };
        is_too_little.then_some("indexing into a slice multiple times with an `assert` that does not cover the highest index")
    }
}

struct Walk<'a> {
    config: &'a Config,
    own: &'a OwnMacros<'a>,
    slices: Vec<Slice>,
    /// The names that a macro is given which may do anything with them.
    unclear: HashSet<String>,
}

impl Walk<'_> {
    /// Go through `node`, in the arguments of `outside`. A place in its tree is `shift` before that in the tree of the body.
    fn visit(&mut self, node: &SyntaxNode, outside: Option<&Place<'_>>, shift: i64) {
        use SyntaxKind as K;
        step(1);
        let kind = node.kind();
        if ast::Type::can_cast(kind) && kind != K::MACRO_TYPE
            || (ast::Item::can_cast(kind) && kind != K::MACRO_CALL)
            || matches!(kind, K::ATTR | K::CLOSURE_EXPR)
        {
            return;
        }
        if kind == K::BLOCK_EXPR && is_a_body(node) {
            return;
        }
        if leading(node).next().is_some() && !is_built(node, self.config, outside) {
            return;
        }
        match kind {
            K::MACRO_CALL => return self.macro_call(node, outside, shift),
            K::INDEX_EXPR => self.index(node, outside, shift),
            K::IF_EXPR => self.condition(node, outside),
            K::BIN_EXPR => {
                // What is assigned is evaluated first.
                let e = ast::BinExpr::cast(node.clone());
                if let Some(e) = e.filter(|e| matches!(e.op_kind(), Some(BinaryOp::Assignment { .. }))) {
                    [e.rhs(), e.lhs()].into_iter().flatten().for_each(|e| self.visit(e.syntax(), outside, shift));
                    return;
                }
            }
            _ => {}
        }
        for child in node.children() {
            self.visit(&child, outside, shift);
        }
    }

    /// The call of a macro: of std's, what it is given is gone through.
    fn macro_call(&mut self, node: &SyntaxNode, outside: Option<&Place<'_>>, shift: i64) {
        let Some(call) = ast::MacroCall::cast(node.clone()) else { return };
        let Some((values, moved)) = arguments::values_and_shift(&call, self.own) else {
            self.unclear.extend(arguments::words(node));
            return;
        };
        let Some((name, _)) = arguments::name_and_tree(node) else { return };
        let depth = outside.map_or(0, |p| p.depth + 1);
        let place = Place { call: node, outside, format: Some(usize::MAX), depth };
        let nodes: Vec<ast::Expr> = values.nodes.iter().filter_map(|n| ast::Expr::cast(n.clone())).collect();
        let name = bare(name.text());
        match (name.strip_prefix("debug_").unwrap_or(name), nodes.as_slice()) {
            ("assert", [asked, ..]) => {
                if let Some(ast::Expr::BinExpr(b)) = peel_parens(asked.clone())
                    && let (Some(op), Some(l), Some(r)) = (b.op_kind(), b.lhs(), b.rhs())
                {
                    self.compared(op, &l, &r, Some(&place));
                }
            }
            ("assert_eq", [l, r, ..]) => self.compared(BinaryOp::CmpOp(CmpOp::Eq { negated: false }), l, r, Some(&place)),
            _ => {}
        }
        for value in &values.nodes {
            // An array or a pattern comes with the function that it was put in.
            let made =
                Some(value).filter(|v| v.kind() == SyntaxKind::SOURCE_FILE).and_then(|v| v.children().find_map(ast::Fn::cast)?.body());
            self.visit(made.as_ref().map_or(value, |b| b.syntax()), Some(&place), shift + moved);
        }
    }

    /// `if !(a.len() > 2) { panic!() }`, which is what `assert!` writes.
    fn condition(&mut self, node: &SyntaxNode, outside: Option<&Place<'_>>) {
        let Some(asked) = ast::IfExpr::cast(node.clone()) else { return };
        let Some(ast::Expr::PrefixExpr(not)) = asked.condition().and_then(peel_parens) else { return };
        if not.op_kind() != Some(ast::UnaryOp::Not) {
            return;
        }
        let Some(ast::Expr::BinExpr(b)) = not.expr().and_then(peel_parens) else { return };
        let last = asked.then_branch().and_then(|b| b.stmt_list()).and_then(|l| l.tail_expr());
        let (Some(op), Some(l), Some(r), Some(last)) = (b.op_kind(), b.lhs(), b.rhs(), last) else { return };
        let ends = match &last {
            ast::Expr::ReturnExpr(_) | ast::Expr::BreakExpr(_) | ast::Expr::ContinueExpr(_) => true,
            ast::Expr::MacroExpr(m) => {
                let name = m.macro_call().and_then(|c| arguments::name_and_tree(c.syntax()));
                name.is_some_and(|(n, _)| matches!(bare(n.text()), "panic" | "todo" | "unimplemented" | "unreachable"))
            }
            // Whether a function ever returns isn't known.
            _ if asked.else_branch().is_none() => {
                self.unclear.extend(arguments::words(b.syntax()));
                false
            }
            _ => false,
        };
        if ends {
            self.compared(op, &l, &r, outside);
        }
    }

    /// `l` and `r` are asserted to compare so.
    fn compared(&mut self, op: BinaryOp, l: &ast::Expr, r: &ast::Expr, outside: Option<&Place<'_>>) {
        let BinaryOp::CmpOp(op) = op else { return };
        let (Some(l), Some(r)) = (peel_parens(l.clone()), peel_parens(r.clone())) else { return };
        let (length, number, is_turned) = match (number(&l), number(&r)) {
            (None, Some(n)) => (l, n, false),
            (Some(n), None) => (r, n, true),
            _ => return,
        };
        let asserted = match op {
            CmpOp::Eq { negated: true } => return,
            CmpOp::Eq { negated: false } => Asserted::Equal(number),
            CmpOp::Ord { ordering, strict } => match ((ordering == Ordering::Greater) != is_turned, strict) {
                (true, true) => Asserted::MoreThan(number),
                (true, false) => Asserted::AtLeast(number),
                (false, _) => Asserted::Less,
            },
        };
        let ast::Expr::MethodCallExpr(length) = length else { return };
        if length.name_ref().is_none_or(|n| n.text() != "len") || length.arg_list().is_some_and(|l| l.args().next().is_some()) {
            return;
        }
        let Some(on) = length.receiver().and_then(peel_parens) else { return };
        // One that was indexed or asserted before stays as it is.
        if self.is_a_slice(&on, outside) {
            let names = names_in(&on, outside);
            if self.find(&on, &names).is_none() {
                self.slices.push(Slice {
                    place: on,
                    names,
                    asserted: Some(asserted),
                    first: 0.into(),
                    count: 0,
                    highest: 0,
                    is_first_highest: true,
                });
            }
        }
    }

    /// `a[0]`, and `a[..2]`.
    fn index(&mut self, node: &SyntaxNode, outside: Option<&Place<'_>>, shift: i64) {
        let Some(index) = ast::IndexExpr::cast(node.clone()) else { return };
        let (Some(on), Some(by)) = (index.base().and_then(peel_parens), index.index().and_then(peel_parens)) else { return };
        let highest = match &by {
            ast::Expr::RangeExpr(range) => {
                let end = range.end().and_then(peel_parens).and_then(|e| number(&e)).filter(|n| *n > 0);
                match range.op_kind() {
                    Some(RangeOp::Exclusive) => end.map(|n| n - 1),
                    Some(RangeOp::Inclusive) => end,
                    None => None,
                }
            }
            by => number(by),
        };
        let Some(highest) = highest else { return };
        if !self.is_a_slice(&on, outside) {
            return;
        }
        let start = i64::from(u32::from(late_start(node))) + shift;
        let Some(first) = u32::try_from(start).ok().map(TextSize::from) else { return };
        let names = names_in(&on, outside);
        match self.find(&on, &names) {
            Some(at) => {
                let slice = &mut self.slices[at];
                if slice.count == 0 {
                    (slice.first, slice.highest) = (first, highest);
                }
                slice.count += 1;
                slice.first = slice.first.min(first);
                slice.is_first_highest &= slice.highest >= highest;
                slice.highest = slice.highest.max(highest);
            }
            None => self.slices.push(Slice { place: on, names, asserted: None, first, count: 1, highest, is_first_highest: true }),
        }
    }

    /// Which of the slices is `place`, whose variables are `names`?
    fn find(&self, place: &ast::Expr, names: &[(String, Option<SyntaxNode>)]) -> Option<usize> {
        counted(self.slices.iter()).position(|s| s.names == names && Eq::new(false).expr(&s.place, place))
    }

    /// Is `e` a slice, behind references and pointers or not?
    fn is_a_slice(&self, e: &ast::Expr, outside: Option<&Place<'_>>) -> bool {
        let mut ty = Cx::new(e.syntax(), outside).exact(self.own).with_pointers().expr(e).peeled();
        if ty == Ty::Unknown
            && let Some(name) = one_name(e)
            && let Some(pat) = binder(&name, e.syntax(), outside).filter(|p| p.pat().is_none() && p.ref_token().is_none())
        {
            let place = if pat.syntax().ancestors().last() == e.syntax().ancestors().last() { outside } else { None };
            // The closure of a method that lends each item has a reference to a slice, which is one here too.
            let given = holder(pat.syntax()).and_then(|h| match h.kind() {
                SyntaxKind::PARAM => receiver_of(&h, true).and_then(|on| item_of(&on, self.own, place)),
                _ => None,
            });
            ty = given.or_else(|| matched(pat.syntax(), self.own, place)).map_or(Ty::Unknown, Ty::peeled);
        }
        while let Ty::Owner(of, _) = ty {
            ty = of.peeled();
        }
        matches!(ty, Ty::Slice(_))
    }
}

/// The number that `e` is, if it is written as one.
fn number(e: &ast::Expr) -> Option<u128> {
    let ast::Expr::Literal(literal) = e else { return None };
    match literal.kind() {
        ast::LiteralKind::IntNumber(n) => n.value().ok(),
        _ => None,
    }
}

/// The variables in `place`, and where each is bound: two of one name may not be the same.
fn names_in(place: &ast::Expr, outside: Option<&Place<'_>>) -> Vec<(String, Option<SyntaxNode>)> {
    let paths = counted(place.syntax().descendants()).filter_map(ast::PathExpr::cast).map(ast::Expr::PathExpr);
    let names = paths.filter_map(|p| Some((one_name(&p)?, p)));
    names.map(|(name, p)| (binder(&name, p.syntax(), outside).map(|i| i.syntax().clone()), name)).map(|(at, name)| (name, at)).collect()
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "a slice is known by a written type, a function of the file or what of std's gives slices to a closure or a `for`: one from another file, a pattern or `split_at` is missed, and so is one \
     that a macro which isn't std's is given or writes, but for a function that is all in its arguments, a `static`, a comparison of a length in a function's own `if` whose block ends in a call, and code under a `cfg` that nagz can't tell to be on here";

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    const NONE: [u32; 0] = [];

    /// The columns of the findings in the body `body` of a function, from where it starts.
    fn columns(body: &str) -> Vec<u32> {
        let head = "fn f(v: &[u8], w: &mut [u8], a: [u8; 9], b: Vec<u8>, n: usize) { ";
        let start = u32::try_from(head.len()).expect("a short line");
        places(Lint::MissingAssertsForIndexing, &format!("{head}{body} }}")).into_iter().map(|(_, column)| column - start).collect()
    }

    #[test]
    fn indices_that_rise_are_found_at_the_first() {
        assert_eq!(columns("v[0] + v[1];"), [1]);
        assert_eq!(columns("v[1] + v[0];"), NONE);
        assert_eq!(columns("v[1] + v[1];"), NONE);
        assert_eq!(columns("v[..2]; v[..=2];"), [1]);
        assert_eq!(columns("v[n]; v[1..]; v[1];"), NONE);
        assert_eq!(columns("a[0] + a[1]; b[0] + b[1];"), NONE);
        // What is assigned is evaluated first.
        assert_eq!(columns("w[1] = w[0];"), [1]);
        assert_eq!(columns("w[0] = w[1];"), NONE);
    }

    #[test]
    fn an_assertion_has_to_cover_the_highest() {
        for (asserted, found) in [
            ("assert!(v.len() > 1)", 0),
            ("assert!(v.len() > 0)", 1),
            ("assert!(2 <= v.len())", 0),
            ("assert!(v.len() >= 1)", 1),
            ("assert!(v.len() < 9)", 1),
            ("assert_eq!(v.len(), 2)", 0),
            ("debug_assert_eq!(1, v.len())", 1),
            ("assert_ne!(v.len(), 9)", 1),
            ("assert!(w.len() > 1)", 1),
            ("if !(v.len() > 1) { panic!() }", 0),
        ] {
            assert_eq!(columns(&format!("{asserted}; v[0] + v[1];")).len(), found, "{asserted}");
        }
        assert_eq!(columns("v[0]; assert!(v.len() > 1); v[1];"), [1]);
    }

    #[test]
    fn a_name_that_is_bound_again_is_another_slice() {
        assert_eq!(columns("v[0]; let v = w; v[1];"), NONE);
        assert_eq!(columns("v[0]; { let x = 1; v[1]; }"), [1]);
    }

    #[test]
    fn each_body_counts_for_itself() {
        assert_eq!(columns("v[0]; || v[1];"), NONE);
        assert_eq!(columns("|| v[0] + v[1];"), [4]);
        assert_eq!(columns("b.windows(2).all(|w| w[0] < w[1]);"), [22]);
        assert_eq!(columns("assert!(v.windows(2).all(|w| w[0] < w[1]));"), [30]);
        assert_eq!(columns("b.windows(2).filter(|w| w[0] < w[1]);"), [25]);
        assert_eq!(columns("for w in v.chunks(2) { w[0] + w[1]; }"), [24]);
    }

    #[test]
    fn the_arguments_of_std_s_macros_are_read() {
        assert_eq!(columns("println!(\"{} {}\", v[0], v[1]);"), [19]);
        assert_eq!(columns("vec![v[0], v[1]];"), [6]);
        assert_eq!(columns("v[0]; v[1]; other!(v);"), NONE);
    }
}
