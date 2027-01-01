//! Lints on what is written the long way round, or in no order: `iter_over_hash_type` and `return_and_then` of clippy's `restriction` group,
//! `search_is_some`, `set_contains_or_insert` and `unnecessary_struct_initialization` of its `nursery`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. The types are read where they are written, with what
//! only [`Cx::exact`] tells: a value of another type, or of none that is known, has no finding.

use super::arguments::OwnMacros;
use super::calls::ends_in;
use super::constructs::is_checked;
use super::flow::spanless::Eq;
use super::idioms::peel_parens;
use super::options::ty::{Bag, Cx, Keys, Ty, path_names};
use super::scan::{Demand, wanted};
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericParams, HasName, UnaryOp};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, WalkEvent};

/// The lints of this module.
pub(super) const LINTS: &[Lint] =
    &[Lint::IterOverHashType, Lint::ReturnAndThen, Lint::SearchIsSome, Lint::SetContainsOrInsert, Lint::UnnecessaryStructInitialization];

const ANY: Demand = Demand::of(LINTS);
const ON_METHODS: Demand = Demand::of(&[Lint::ReturnAndThen, Lint::SearchIsSome]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::FOR_EXPR | K::IF_EXPR | K::METHOD_CALL_EXPR | K::RANGE_EXPR | K::RECORD_EXPR)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    let at = At { node, config, own, outside };
    match node.kind() {
        K::FOR_EXPR if wanted(Lint::IterOverHashType) => at.each(sink),
        K::IF_EXPR if wanted(Lint::SetContainsOrInsert) => at.asked_first(sink),
        K::METHOD_CALL_EXPR if ON_METHODS.is_there() => at.method(sink),
        K::RANGE_EXPR if wanted(Lint::UnnecessaryStructInitialization) => at.range(sink),
        K::RECORD_EXPR if wanted(Lint::UnnecessaryStructInitialization) => at.made_anew(sink),
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's? `solid` is the kind of the token before it that is no space.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, solid: SyntaxKind) -> bool {
    match kind {
        SyntaxKind::FOR_KW => wanted(Lint::IterOverHashType),
        // `S {` and `S::<u8> {`.
        SyntaxKind::L_CURLY => {
            matches!(solid, SyntaxKind::IDENT | SyntaxKind::R_ANGLE | SyntaxKind::SELF_TYPE_KW)
                && wanted(Lint::UnnecessaryStructInitialization)
        }
        SyntaxKind::IDENT => match bare(text) {
            "and_then" => wanted(Lint::ReturnAndThen),
            "is_none" | "is_some" => wanted(Lint::SearchIsSome),
            "contains" => wanted(Lint::SetContainsOrInsert),
            // `a.start..a.end`.
            "start" => wanted(Lint::UnnecessaryStructInitialization),
            _ => false,
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// The node that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    config: &'a Config,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

/// The pointer that is made of a value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pointer {
    No,
    Shared,
    Mut,
    /// There may be one.
    Unknown,
}

/// What a step through a block says of a set.
enum Step {
    Inserted(SyntaxNode),
    /// Something else may have changed it, or nagz can't tell.
    Changed,
}

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    fn report(&self, lint: Lint, message: impl Into<std::borrow::Cow<'static, str>>, sink: &mut Sink<'_>) {
        sink(lint, self.node, late_start(self.node), message.into());
    }

    /// `for a in &map {}`.
    fn each(&self, sink: &mut Sink<'_>) {
        let Some(over) = ast::ForExpr::cast(self.node.clone()).and_then(|f| f.iterable()) else { return };
        // Most loops say by the way they are written that they are over something else.
        if !may_be_a_table(&over) {
            return;
        }
        let ty = self.cx().expr(&over).peeled();
        if matches!(ty, Ty::Keyed(_, Keys::HashMap) | Ty::Bag(Bag::HashSet) | Ty::Iter(true)) {
            self.report(Lint::IterOverHashType, "iteration over unordered hash-based type", sink);
        }
    }

    /// `if !set.contains(&a) { set.insert(a); }`.
    fn asked_first(&self, sink: &mut Sink<'_>) {
        let Some(whole) = ast::IfExpr::cast(self.node.clone()) else { return };
        let mut asked = whole.condition().and_then(peel_parens);
        while let Some(ast::Expr::PrefixExpr(not)) = &asked {
            if not.op_kind() != Some(UnaryOp::Not) {
                return;
            }
            asked = not.expr().and_then(peel_parens);
        }
        let Some(ast::Expr::MethodCallExpr(asked)) = asked else { return };
        let Some((set, value)) = of_a_set(&asked, "contains") else { return };
        let (Some(name), Some(then)) = (asked.name_ref(), whole.then_branch()) else { return };
        let of = match self.cx().expr(&set).peeled() {
            Ty::Bag(Bag::HashSet) => "HashSet",
            Ty::Bag(Bag::BTreeSet) => "BTreeSet",
            _ => return,
        };
        let Some(Step::Inserted(insert)) = self.first_step(&then, &set, &value) else { return };
        if is_checked(&insert, self.config, self.outside) {
            let message = format!("usage of `{of}::insert` after `{of}::contains`");
            sink(Lint::SetContainsOrInsert, self.node, head_start(name.syntax()), message.into());
        }
    }

    /// The first thing in `then` that inserts `value` into `set`, or that may change it.
    fn first_step(&self, then: &ast::BlockExpr, set: &ast::Expr, value: &ast::Expr) -> Option<Step> {
        let names_in = |e: &ast::Expr| -> Vec<String> {
            let tokens = e.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
            tokens.filter(|t| t.kind() == SyntaxKind::IDENT).map(|t| bare(t.text()).to_string()).collect()
        };
        let of_set = names_in(set);
        let names: Vec<String> = of_set.iter().cloned().chain(names_in(value)).collect();
        let mut nodes = then.syntax().preorder();
        while let Some(event) = nodes.next() {
            let WalkEvent::Enter(node) = event else { continue };
            crate::work::step(1);
            if ast::Item::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL {
                nodes.skip_subtree();
                continue;
            }
            if let Some(call) = ast::MacroCall::cast(node.clone()) {
                // One that names the set may do anything with it.
                let mut tokens = call.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
                if of_set.is_empty() || tokens.any(|t| of_set.iter().any(|name| t.text().contains(name.as_str()))) {
                    return Some(Step::Changed);
                }
                continue;
            }
            // Another value of one of the names.
            if let Some(name) = ast::IdentPat::cast(node.clone()).and_then(|p| p.name())
                && names.iter().any(|n| n == bare(name.text()))
            {
                return Some(Step::Changed);
            }
            if let Some(call) = ast::MethodCallExpr::cast(node.clone())
                && let Some((on, given)) = of_a_set(&call, "insert")
                && Eq::new(true).expr(set, &on)
                && Eq::new(true).expr(value, &given)
            {
                return Some(Step::Inserted(node));
            }
            if node.kind() == set.syntax().kind()
                && let Some(e) = ast::Expr::cast(node)
                && Eq::new(true).expr(set, &e)
                && self.may_be_changed(&e)
            {
                return Some(Step::Changed);
            }
        }
        None
    }

    /// May what is around `set`, a set, change it?
    fn may_be_changed(&self, set: &ast::Expr) -> bool {
        const READS: &[&str] = &[
            "capacity",
            "clone",
            "contains",
            "difference",
            "first",
            "get",
            "hasher",
            "intersection",
            "is_disjoint",
            "is_empty",
            "is_subset",
            "is_superset",
            "iter",
            "last",
            "len",
            "range",
            "symmetric_difference",
            "union",
        ];
        let Some(parent) = parent(set.syntax()) else { return true };
        if let Some(call) = ast::MethodCallExpr::cast(parent.clone()) {
            return call.name_ref().is_none_or(|n| !READS.contains(&bare(n.text())));
        }
        let is_lent_as_mut = ast::RefExpr::cast(parent).is_some_and(|r| r.mut_token().is_some());
        is_lent_as_mut || matches!(self.cx().expr(set), Ty::Ref(_, true))
    }

    /// `a.iter().find(f).is_some()` and `a.and_then(|x| f(x))`.
    fn method(&self, sink: &mut Sink<'_>) {
        let is_one = |name: &str| match bare(name) {
            "and_then" => wanted(Lint::ReturnAndThen),
            "is_none" | "is_some" => wanted(Lint::SearchIsSome),
            _ => false,
        };
        if !ends_in(self.node, Some(SyntaxKind::NAME_REF), is_one) {
            return;
        }
        let Some(call) = ast::MethodCallExpr::cast(self.node.clone()) else { return };
        let (Some(name), Some(on), Some(list)) = (call.name_ref(), call.receiver().and_then(peel_parens), call.arg_list()) else {
            return;
        };
        let mut arguments = list.args();
        match (bare(name.text()), arguments.next(), arguments.next()) {
            ("and_then", Some(f), None) => self.chained(&on, f, sink),
            (asks @ ("is_none" | "is_some"), None, _) => self.searched(&on, asks, sink),
            _ => {}
        }
    }

    /// `search.is_some()`, for the call `search` of a `find` or a `position`.
    fn searched(&self, search: &ast::Expr, asks: &str, sink: &mut Sink<'_>) {
        let ast::Expr::MethodCallExpr(search) = search else { return };
        let (Some(name), Some(on)) = (search.name_ref(), search.receiver().and_then(peel_parens)) else { return };
        let by = bare(name.text());
        if !matches!(by, "find" | "position" | "rposition") {
            return;
        }
        let mut arguments = search.arg_list().into_iter().flat_map(|l| l.args());
        let (Some(wanted), None) = (arguments.next().and_then(peel_parens), arguments.next()) else { return };
        // Clippy looks at nothing that a macro writes.
        if matches!(on, ast::Expr::MacroExpr(_)) || matches!(wanted, ast::Expr::MacroExpr(_)) {
            return;
        }
        let cx = self.cx();
        let is_text = |ty: Ty| matches!(ty.peeled(), Ty::Str | Ty::String);
        let message = match cx.expr(&on).peeled() {
            Ty::Iter(_) => format!("called `{asks}()` after searching an `Iterator` with `{by}`"),
            Ty::Str | Ty::String if by == "find" && is_text(cx.expr(&wanted)) => {
                format!("called `{asks}()` after calling `find()` on a string")
            }
            _ => return,
        };
        let start = if asks == "is_some" { head_start(name.syntax()) } else { late_start(self.node) };
        sink(Lint::SearchIsSome, self.node, start, message.into());
    }

    /// `on.and_then(f)` that a body gives.
    fn chained(&self, on: &ast::Expr, f: ast::Expr, sink: &mut Sink<'_>) {
        let Some(ast::Expr::ClosureExpr(f)) = peel_parens(f) else { return };
        if matches!(on, ast::Expr::MacroExpr(_)) || !is_returned(self.node) {
            return;
        }
        let (inner, variant) = match self.cx().expr(on) {
            Ty::Option(inner) => (*inner, "Some"),
            Ty::Result(inner) | Ty::Sure(inner) => (*inner, "Ok"),
            _ => return,
        };
        // What borrows from a value that the statement drops can't have a name.
        if matches!(inner, Ty::Ref(..) | Ty::Unknown) && !is_of_a_text(on) && !self.keeps_nothing(on) {
            return;
        }
        // Clippy has another lint for one that always gives a `Some`, and one for a value that is there whether it is asked for or not.
        if f.body().is_none_or(|body| is_a_map(&body, variant) || (!uses_what_it_is_given(&f, &body) && !is_a_call(&body))) {
            return;
        }
        self.report(Lint::ReturnAndThen, "use the `?` operator instead of an `and_then` call", sink);
    }

    /// Does `e` make no value that is dropped at the end of its statement, as far as nagz can tell? To clippy a reference that isn't a place is one where it is
    /// given to a function that asks for a reference, as rustc borrows it anew: the `"a"` of `f("a")`.
    fn keeps_nothing(&self, e: &ast::Expr) -> bool {
        const TAKES: &[&str] = &[
            "and",
            "and_then",
            "cloned",
            "copied",
            "err",
            "expect",
            "filter",
            "flatten",
            "map",
            "map_err",
            "ok",
            "ok_or",
            "ok_or_else",
            "or",
            "or_else",
            "unwrap",
            "unwrap_or",
            "unwrap_or_else",
            "xor",
            "zip",
        ];
        const ENDS: &[&str] = &["last", "max", "max_by", "max_by_key", "min", "min_by", "min_by_key", "reduce"];
        crate::work::step(1);
        let is_no_reference = |e: &ast::Expr| match e {
            ast::Expr::CallExpr(_) | ast::Expr::MethodCallExpr(_) => !matches!(self.cx().expr(e), Ty::Ref(..) | Ty::Unknown),
            _ => true,
        };
        let is_kept = |a: ast::Expr| peel_parens(a).is_some_and(|a| is_no_reference(&a) && self.keeps_nothing(&a));
        let all = |list: Option<ast::ArgList>| list.into_iter().flat_map(|l| l.args()).all(is_kept);
        match e {
            ast::Expr::Literal(l) => !is_a_text(l),
            ast::Expr::ClosureExpr(_) => true,
            ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| self.keeps_nothing(&e)),
            ast::Expr::CallExpr(c) => matches!(c.expr(), Some(ast::Expr::PathExpr(_))) && all(c.arg_list()),
            ast::Expr::MethodCallExpr(m) => {
                let Some(on) = m.receiver().and_then(peel_parens) else { return false };
                let is_taken = || {
                    let is_one_of = |names: &[&str]| m.name_ref().is_some_and(|n| names.contains(&bare(n.text())));
                    let is_by_value = match self.cx().expr(&on) {
                        Ty::Option(_) | Ty::Result(_) | Ty::Sure(_) => is_one_of(TAKES),
                        Ty::Iter(_) => is_one_of(ENDS),
                        _ => false,
                    };
                    is_by_value && self.keeps_nothing(&on)
                };
                // What these ask for may be of any type, so that nothing is borrowed anew.
                let is_a_pattern = || {
                    let mut arguments = m.arg_list().into_iter().flat_map(|l| l.args());
                    m.name_ref().is_some_and(|n| matches!(bare(n.text()), "strip_prefix" | "strip_suffix"))
                        && matches!(arguments.next(), Some(ast::Expr::Literal(_)))
                        && matches!(self.cx().expr(&on).peeled(), Ty::Str | Ty::String)
                };
                (self.is_a_place(&on) || is_taken()) && (is_a_pattern() || all(m.arg_list()))
            }
            _ => self.is_a_place(e),
        }
    }

    /// Is `e` a name, or a part or a reference of one?
    fn is_a_place(&self, e: &ast::Expr) -> bool {
        crate::work::step(1);
        let of = |e: Option<ast::Expr>| e.is_some_and(|e| self.is_a_place(&e));
        match e {
            ast::Expr::PathExpr(_) => true,
            ast::Expr::ParenExpr(p) => of(p.expr()),
            ast::Expr::FieldExpr(f) => of(f.expr()),
            ast::Expr::IndexExpr(i) => of(i.base()) && i.index().is_some_and(|i| self.keeps_nothing(&i)),
            ast::Expr::RefExpr(r) => of(r.expr()),
            ast::Expr::PrefixExpr(p) => p.op_kind() == Some(UnaryOp::Deref) && of(p.expr()),
            _ => false,
        }
    }

    /// `S { ..a }` and `S { a: b.a, b: b.b }`.
    fn made_anew(&self, sink: &mut Sink<'_>) {
        let Some(made) = ast::RecordExpr::cast(self.node.clone()) else { return };
        let Some(list) = made.record_expr_field_list() else { return };
        let mut from: Option<ast::PathExpr> = None;
        for field in list.fields() {
            crate::work::step(1);
            // The value of a shorthand is no field.
            let (Some(name), Some(ast::Expr::FieldExpr(value))) = (field.name_ref(), field.expr().and_then(peel_parens)) else { return };
            let Some(ast::Expr::PathExpr(of)) = value.expr().and_then(peel_parens) else { return };
            let is_same = value.name_ref().is_some_and(|n| bare(n.text()) == bare(name.text()));
            if !is_same || own_attrs(field.syntax()).next().is_some() || from.as_ref().is_some_and(|f| !is_one_path(f, &of)) {
                return;
            }
            from.get_or_insert(of);
        }
        let base = list.spread().and_then(peel_parens);
        if let Some(from) = &from {
            // The fields may be those of another type.
            let cx = self.cx();
            let ty = cx.expr(&ast::Expr::RecordExpr(made));
            let from = ast::Expr::PathExpr(from.clone());
            let Ty::Adt(name) = &ty else { return };
            // With a base rustc has them of one type already.
            let is_settled = base.is_some() || cx.facts.adt(name).is_some_and(are_parameters_fields);
            if !is_settled || ty != cx.expr(&from) || !self.can_stand_here(&from) {
                return;
            }
        }
        // `S { a, .. }` with the defaults of its fields has nothing after the dots.
        if list.dotdot_token().is_some() && base.is_none() {
            return;
        }
        if let Some(base) = &base {
            let pointed_to = match base {
                ast::Expr::PrefixExpr(p) if p.op_kind() == Some(UnaryOp::Deref) => p.expr().and_then(peel_parens),
                _ => None,
            };
            let is_of_the_fields = |from: &ast::PathExpr| match (base, &pointed_to) {
                (_, Some(ast::Expr::PathExpr(p))) | (ast::Expr::PathExpr(p), None) => is_one_path(from, p),
                _ => false,
            };
            if from.as_ref().is_some_and(|from| !is_of_the_fields(from))
                || !self.can_stand_here(base)
                // What a reference is to can't be moved.
                || (matches!(pointed_to, Some(ast::Expr::PathExpr(_))) && self.is_a_copy() != Some(true))
            {
                return;
            }
        } else if from.is_none() {
            return;
        }
        self.report(Lint::UnnecessaryStructInitialization, "unnecessary struct building", sink);
    }

    /// `a.start..a.end`, which is a struct to clippy.
    fn range(&self, sink: &mut Sink<'_>) {
        let Some(range) = ast::RangeExpr::cast(self.node.clone()) else { return };
        if ast::RangeItem::op_kind(&range) != Some(ast::RangeOp::Exclusive) {
            return;
        }
        // The path that the field `name` is of.
        let of = |e: Option<ast::Expr>, name: &str| match e.and_then(peel_parens)? {
            ast::Expr::FieldExpr(f) if f.name_ref().is_some_and(|n| n.text() == name) => match f.expr().and_then(peel_parens)? {
                ast::Expr::PathExpr(p) => Some(p),
                _ => None,
            },
            _ => None,
        };
        let Some(start) = of(ast::RangeItem::start(&range), "start") else { return };
        let Some(end) = of(ast::RangeItem::end(&range), "end") else { return };
        let is_one = is_one_path(&start, &end);
        let from = ast::Expr::PathExpr(start);
        if is_one && self.cx().expr(&from) == Ty::Iter(false) && self.can_stand_here(&from) {
            // Without the parentheses around it, which are no part of what rustc makes of it.
            sink(Lint::UnnecessaryStructInitialization, self.node, head_start(self.node), "unnecessary struct building".into());
        }
    }

    /// Is the type of the struct `node` a `Copy`?
    fn is_a_copy(&self) -> Option<bool> {
        if self.node.kind() == SyntaxKind::RANGE_EXPR {
            return Some(false);
        }
        let cx = self.cx();
        match ast::Expr::cast(self.node.clone()).map(|e| cx.expr(&e)) {
            Some(Ty::Adt(name)) => cx.is_a_copy(&name),
            _ => None,
        }
    }

    /// Would `value` do where the struct `node` is, for what makes a pointer of it?
    fn can_stand_here(&self, value: &ast::Expr) -> bool {
        let pointer = self.pointer();
        if pointer == Pointer::No {
            return true;
        }
        let is_local = matches!(value, ast::Expr::PathExpr(p) if self.cx().is_local(p));
        // The pointer would be to `value`, and not to a copy of it.
        if is_local && self.is_a_copy() != Some(false) {
            return false;
        }
        pointer != Pointer::Mut || self.is_mutable(value)
    }

    /// The pointer that the expression around the struct `node` gives.
    fn pointer(&self) -> Pointer {
        let Some(around) = parent(self.node) else { return Pointer::No };
        // An argument is a part of the call.
        let around = if around.kind() == SyntaxKind::ARG_LIST { around.parent().unwrap_or(around) } else { around };
        match ast::Expr::cast(around) {
            Some(ast::Expr::RefExpr(r)) if r.mut_token().is_some() => Pointer::Mut,
            Some(ast::Expr::RefExpr(_)) => Pointer::Shared,
            Some(e @ (ast::Expr::CallExpr(_) | ast::Expr::MethodCallExpr(_))) => match self.cx().expr(&e) {
                Ty::Ref(_, true) => Pointer::Mut,
                Ty::Ref(_, false) => Pointer::Shared,
                Ty::Unknown => Pointer::Unknown,
                _ => Pointer::No,
            },
            _ => Pointer::No,
        }
    }

    /// Can `value` be changed where it is? A local can't be unless it is known to be `mut`.
    fn is_mutable(&self, value: &ast::Expr) -> bool {
        match value {
            ast::Expr::FieldExpr(f) => f.expr().and_then(peel_parens).is_none_or(|of| self.is_mutable(&of)),
            ast::Expr::PathExpr(p) if self.cx().is_local(p) => {
                let Some(name) = p.path().and_then(|p| path_names(&p)).and_then(|mut names| names.pop()) else { return false };
                let Some(body) = self.node.ancestors().find(|n| n.kind() == SyntaxKind::FN) else { return false };
                let named = counted(body.descendants()).filter_map(ast::IdentPat::cast);
                let mut named = named.filter(|i| i.name().is_some_and(|n| bare(n.text()) == name));
                // Of two of a name, which one is meant isn't looked for.
                matches!((named.next(), named.next()), (Some(one), None) if one.mut_token().is_some())
            }
            ast::Expr::PathExpr(p) => {
                let cx = self.cx();
                let name = p.path().and_then(|p| path_names(&p)).and_then(|mut names| names.pop()).unwrap_or_default();
                !cx.facts.defs.get(&name).is_some_and(|all| all.iter().any(|d| d.kind() == SyntaxKind::STATIC))
            }
            _ => true,
        }
    }
}

/// The node that `node` is a part of, without the parentheses around it, which rustc no longer has.
fn parent(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR)
}

/// May `e` be a hash table or an iterator of its own, by the way it is written?
fn may_be_a_table(e: &ast::Expr) -> bool {
    match e {
        ast::Expr::RangeExpr(_) | ast::Expr::ArrayExpr(_) | ast::Expr::Literal(_) | ast::Expr::MacroExpr(_) => false,
        ast::Expr::MethodCallExpr(m) => m.name_ref().is_none_or(|n| {
            !matches!(
                bare(n.text()),
                "chars" | "enumerate" | "filter" | "into_keys" | "into_values" | "lines" | "map" | "rev" | "skip" | "split" | "zip"
            )
        }),
        _ => true,
    }
}

/// Is each parameter of the struct `item` the type of a field, so that two with the same fields are of one type? `AstPtr<N>` with a `PhantomData<N>` can be made
/// of an `AstPtr<U>`.
fn are_parameters_fields(item: &SyntaxNode) -> bool {
    let Some(item) = ast::Struct::cast(item.clone()) else { return false };
    let types: Vec<String> = match item.field_list() {
        Some(ast::FieldList::RecordFieldList(l)) => l.fields().filter_map(|f| f.ty()).map(|t| t.syntax().text().to_string()).collect(),
        Some(ast::FieldList::TupleFieldList(l)) => l.fields().filter_map(|f| f.ty()).map(|t| t.syntax().text().to_string()).collect(),
        None => Vec::new(),
    };
    let mut parameters = item.generic_param_list().into_iter().flat_map(|l| l.type_or_const_params());
    parameters.all(|p| match p {
        ast::TypeOrConstParam::Type(t) => t.name().is_some_and(|n| types.iter().any(|ty| ty == n.text())),
        ast::TypeOrConstParam::Const(_) => false,
    })
}

fn is_one_path(a: &ast::PathExpr, b: &ast::PathExpr) -> bool {
    a.syntax().text() == b.syntax().text()
}

/// What `call`, of the method `name`, is on and is given, without the references and the `*`s, which say nothing of either.
fn of_a_set(call: &ast::MethodCallExpr, name: &str) -> Option<(ast::Expr, ast::Expr)> {
    call.name_ref().filter(|n| bare(n.text()) == name)?;
    let mut arguments = call.arg_list()?.args();
    let (Some(given), None) = (arguments.next(), arguments.next()) else { return None };
    let mut given = without_references(given)?;
    while let ast::Expr::PrefixExpr(p) = &given {
        if p.op_kind() != Some(UnaryOp::Deref) {
            break;
        }
        given = peel_parens(p.expr()?)?;
    }
    if matches!(given, ast::Expr::MacroExpr(_)) {
        return None;
    }
    Some((without_references(call.receiver()?)?, given))
}

fn without_references(e: ast::Expr) -> Option<ast::Expr> {
    let mut e = peel_parens(e)?;
    while let ast::Expr::RefExpr(r) = &e {
        e = peel_parens(r.expr()?)?;
    }
    Some(e)
}

/// Is `node` what the body around it gives: its last value, that of a `return`, or that of a `break` out of what is one of these? Clippy says no in an
/// `async fn`, whose body rustc puts into a block of its own.
fn is_returned(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let mut at = node.clone();
    loop {
        crate::work::step(1);
        let Some(parent) = at.parent() else { return false };
        let is = |part: Option<ast::Expr>| part.is_some_and(|part| *part.syntax() == at);
        let goes_on = match parent.kind() {
            K::RETURN_EXPR => return true,
            K::PAREN_EXPR | K::MATCH_ARM_LIST => true,
            K::STMT_LIST => is(ast::StmtList::cast(parent.clone()).and_then(|l| l.tail_expr())),
            K::MATCH_ARM => is(ast::MatchArm::cast(parent.clone()).and_then(|a| a.expr())),
            K::MATCH_EXPR => at.kind() == K::MATCH_ARM_LIST,
            K::IF_EXPR => !is(ast::IfExpr::cast(parent.clone()).and_then(|i| i.condition())),
            K::BLOCK_EXPR => match ast::BlockExpr::cast(parent.clone()) {
                Some(b) if b.async_token().is_some() => return true,
                Some(b) => b.gen_token().is_none() && b.const_token().is_none() && b.try_block_modifier().is_none(),
                None => false,
            },
            K::FN => return ast::Fn::cast(parent).is_some_and(|f| f.async_token().is_none() && f.gen_token().is_none()),
            K::CLOSURE_EXPR => return ast::ClosureExpr::cast(parent).is_some_and(|c| c.async_token().is_none() && is(c.body())),
            K::BREAK_EXPR => {
                let Some(target) = left_by(&parent) else { return false };
                at = target;
                continue;
            }
            _ => false,
        };
        if !goes_on {
            return false;
        }
        at = parent;
    }
}

fn is_a_text(literal: &ast::Literal) -> bool {
    matches!(literal.kind(), ast::LiteralKind::ByteString(_) | ast::LiteralKind::CString(_) | ast::LiteralKind::String(_))
}

/// Is `e` a `Some("a")` or an `Ok("a")`, by itself?
fn is_of_a_text(e: &ast::Expr) -> bool {
    let ast::Expr::CallExpr(call) = e else { return false };
    let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
    matches!(call.expr(), Some(ast::Expr::PathExpr(_)))
        && matches!((arguments.next(), arguments.next()), (Some(ast::Expr::Literal(l)), None) if is_a_text(&l))
        && call.expr().is_some_and(|c| matches!(c.syntax().text().to_string().as_str(), "Ok" | "Some"))
}

/// The loop or the block that the `break` `node` leaves.
fn left_by(node: &SyntaxNode) -> Option<SyntaxNode> {
    use SyntaxKind as K;
    let label = ast::BreakExpr::cast(node.clone())?.lifetime().map(|l| l.text().to_string());
    let of = |n: &SyntaxNode| n.children().find_map(ast::Label::cast)?.lifetime().map(|l| l.text().to_string());
    counted(node.ancestors())
        .take_while(|n| !matches!(n.kind(), K::CLOSURE_EXPR | K::FN))
        .filter(|n| matches!(n.kind(), K::BLOCK_EXPR | K::FOR_EXPR | K::LOOP_EXPR | K::WHILE_EXPR))
        .find(|n| if label.is_some() { of(n) == label } else { n.kind() != K::BLOCK_EXPR })
}

/// The nodes of `body` that are run with it: not those in a closure or an item of its own.
fn run_with(body: &SyntaxNode) -> Vec<SyntaxNode> {
    let mut out = Vec::new();
    let mut nodes = body.preorder();
    while let Some(event) = nodes.next() {
        let WalkEvent::Enter(node) = event else { continue };
        crate::work::step(1);
        let is_apart =
            node.kind() == SyntaxKind::CLOSURE_EXPR || (ast::Item::can_cast(node.kind()) && node.kind() != SyntaxKind::MACRO_CALL);
        if is_apart && node != *body {
            nodes.skip_subtree();
            continue;
        }
        out.push(node);
    }
    out
}

/// Does a closure of the body `body` always give a `variant`, `Some` or `Ok`, which clippy's `bind_instead_of_map` is for? A `?` may give something else.
fn is_a_map(body: &ast::Expr, variant: &str) -> bool {
    let nodes = run_with(body.syntax());
    if nodes.iter().any(|n| n.kind() == SyntaxKind::TRY_EXPR) {
        return false;
    }
    let mut returned = nodes.into_iter().filter_map(ast::ReturnExpr::cast);
    is_always(body, variant) && returned.all(|r| r.expr().is_some_and(|e| is_always(&e, variant)))
}

/// Is the value of `e` a call of `variant` in each of its branches?
fn is_always(e: &ast::Expr, variant: &str) -> bool {
    crate::work::step(1);
    let of = |e: Option<ast::Expr>| e.is_some_and(|e| is_always(&e, variant));
    match e {
        ast::Expr::ParenExpr(p) => of(p.expr()),
        ast::Expr::BlockExpr(b) => b.async_token().is_none() && of(b.stmt_list().and_then(|l| l.tail_expr())),
        ast::Expr::IfExpr(i) => {
            let last = match i.else_branch() {
                Some(ast::ElseBranch::Block(b)) => Some(ast::Expr::BlockExpr(b)),
                Some(ast::ElseBranch::IfExpr(i)) => Some(ast::Expr::IfExpr(i)),
                None => None,
            };
            of(i.then_branch().map(ast::Expr::BlockExpr)) && of(last)
        }
        ast::Expr::MatchExpr(m) => m.match_arm_list().is_some_and(|l| counted(l.arms()).all(|arm| of(arm.expr()))),
        ast::Expr::CallExpr(c) => {
            let callee = match c.expr().and_then(peel_parens) {
                Some(ast::Expr::PathExpr(p)) => p.path().and_then(|p| p.segment()?.name_ref()),
                _ => None,
            };
            let given = c.arg_list().map_or_default(|l| l.args().collect::<Vec<_>>());
            let returns = |e: &ast::Expr| run_with(e.syntax()).iter().any(|n| n.kind() == SyntaxKind::RETURN_EXPR);
            callee.is_some_and(|n| bare(n.text()) == variant) && matches!(given.as_slice(), [one] if !returns(one))
        }
        _ => false,
    }
}

/// Does the body `body` of the closure `f` name something that its parameters bind?
fn uses_what_it_is_given(f: &ast::ClosureExpr, body: &ast::Expr) -> bool {
    let Some(list) = f.param_list() else { return false };
    let bound = counted(list.syntax().descendants()).filter_map(ast::IdentPat::cast).filter_map(|i| i.name());
    let bound: Vec<String> = bound.map(|n| bare(n.text()).to_string()).collect();
    let tokens = body.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.into_iter().any(|t| match t.kind() {
        SyntaxKind::IDENT => bound.iter().any(|name| name == bare(t.text())),
        // `format!("{x}")`.
        SyntaxKind::STRING => bound.iter().any(|name| t.text().contains(name.as_str())),
        _ => false,
    })
}

/// Is `body` the call of a function by its name alone, which clippy never takes for a value that costs nothing?
fn is_a_call(body: &ast::Expr) -> bool {
    match peel_parens(body.clone()) {
        Some(ast::Expr::BlockExpr(b)) => {
            let list = b.stmt_list().filter(|l| l.statements().next().is_none());
            list.and_then(|l| l.tail_expr()).is_some_and(|e| is_a_call(&e))
        }
        Some(ast::Expr::CallExpr(c)) => {
            let Some(ast::Expr::PathExpr(p)) = c.expr() else { return false };
            let names = p.path().and_then(|p| path_names(&p)).unwrap_or_default();
            matches!(names.as_slice(), [one] if one.starts_with(|c: char| c.is_lowercase()))
        }
        _ => false,
    }
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::IterOverHashType => {
            "a `HashMap` or a `HashSet` is known by a written type or by what of std's makes it: one from a function of another file, an alias with parameters, a pattern or a closure's parameter is \
             missed, and so is a loop that a macro that nagz can't expand writes or gets, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::ReturnAndThen => {
            "an `Option` or a `Result` is known by a written type or by a method of std's: one from another file's function or a method of another type is missed, and so is one whose value may be a \
             reference to something that is dropped with the statement, a closure that uses nothing of what it is given and is no plain call, one that a macro that nagz can't expand writes or gets, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::SearchIsSome => {
            "an iterator is known by the methods of std's types that give one, and what an `iter`, an `into_iter`, a `chars` or a `lines` gives is taken for one: that of another function or method \
             is missed, and so is a text that isn't known for one, a search that a macro that nagz can't expand writes or gets, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::SetContainsOrInsert => {
            "a set is known by a written type or by what of std's makes it: one from a function of another file, a pattern or a closure's parameter is missed, and so is an `insert` after a macro \
             that names the set or in the arguments of one, one after a new binding of a name that is asked for, a check that a macro that nagz can't expand writes or gets, and \
             code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::UnnecessaryStructInitialization => {
            "fields are only compared for a struct of the file, each of whose type parameters is the type of a field: one of another file has a finding for `S { ..a }` alone, and none where a pointer is made of it or `a` is behind one; a `Range` is known \
             by a written type or by the range that it is, and one that isn't known so is missed, as are `a.start..` and `..a.end`; so is a struct that a macro writes or that is in the arguments of one that isn't std's, and code \
             under a `cfg` that nagz can't tell to be on here"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers are those of clippy 1.100.1 on the same shapes in the fixtures (2026-12-31); of what a gap names, nagz's.

    /// The columns of `lint` in the body of a function with the parameters `parameters`, which gives `gives`.
    fn columns(lint: Lint, parameters: &str, gives: &str, body: &str) -> Vec<u32> {
        let text = format!("use std::collections::*;\nfn f({parameters}) -> {gives} {{\n{body}\n}}");
        places(lint, &text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_loop_over_a_hash_table_is_found() {
        let of = |ty: &str, over: &str| columns(Lint::IterOverHashType, &format!("mut a: {ty}"), "()", &format!("for x in {over} {{}}"));
        for over in [
            "a",
            "&a",
            "&mut a",
            "a.iter()",
            "a.keys()",
            "a.values_mut()",
            "a.drain()",
            "a.clone()",
            "(&a).into_iter()",
            "a.iter().by_ref()",
        ] {
            assert_eq!(of("HashMap<u8, u8>", over), [1], "{over}");
        }
        for over in ["a.iter().map(f)", "a.into_iter()", "a.into_keys()", "a.keys().copied()", "g(&a)", "[&a]"] {
            assert_eq!(of("HashMap<u8, u8>", over), [0; 0], "{over}");
        }
        for (ty, over, want) in [
            ("HashSet<u8>", "&a", vec![1]),
            ("&HashSet<u8>", "a", vec![1]),
            ("Box<HashSet<u8>>", "a.iter()", vec![1]),
            ("HashSet<u8>", "a.union(&a)", vec![]),
            ("BTreeMap<u8, u8>", "a.keys()", vec![]),
            ("BTreeSet<u8>", "&a", vec![]),
            ("Vec<u8>", "&a", vec![]),
        ] {
            assert_eq!(of(ty, over), want, "{ty} {over}");
        }
        let message = "iteration over unordered hash-based type".to_string();
        let text = "use std::collections::HashSet;\nfn f(a: HashSet<u8>) { 'a: for x in &a {} }";
        assert_eq!(found(Lint::IterOverHashType, text), [(2, 24, message)]);
    }

    #[test]
    fn an_insert_after_a_contains_is_found() {
        let of = |body: &str| columns(Lint::SetContainsOrInsert, "a: &mut HashSet<u8>, mut b: BTreeSet<u8>, c: u8, d: &u8", "()", body);
        for body in [
            "if !a.contains(&c) { a.insert(c); }",
            "if !b.contains(&c) { b.insert(c); }",
            "if !a.contains(d) { a.insert(*d); }",
            "if !a.contains(&c) { g(a.len()); if c > 1 { a.insert(c); } }",
            "if !a.contains(&c) { b.insert(c); println!(\"b\"); a.insert(c); }",
        ] {
            assert_eq!(of(body), [7], "{body}");
        }
        for body in [
            "if !a.contains(&c) { a.insert(1); }",
            "if !a.contains(&c) { a.insert(1); a.insert(c); }",
            "if !a.contains(&c) { b.insert(c); }",
            "if !a.contains(&c) { a.clear(); a.insert(c); }",
            "if !a.contains(&c) { g(a); a.insert(c); }",
            "if !b.contains(&c) { g(&mut b); b.insert(c); }",
            "if !a.contains(&c) { println!(\"{a:?}\"); a.insert(c); }",
            "if !a.contains(&c) { let c = 1; a.insert(c); }",
            "if !a.contains(&c) { fn g(a: &mut HashSet<u8>, c: u8) { a.insert(c); } }",
            "if !a.contains(&c) {} else { a.insert(c); }",
            "if !a.contains(&c) && c > 1 { a.insert(c); }",
            "if -a.contains(&c) { a.insert(c); }",
            "while !a.contains(&c) { a.insert(c); }",
        ] {
            assert_eq!(of(body), [0; 0], "{body}");
        }
        let text = "use std::collections::BTreeSet;\nfn f(a: &mut BTreeSet<u8>) { if a.contains(&1) { a.insert(1); } }";
        let message = "usage of `BTreeSet::insert` after `BTreeSet::contains`".to_string();
        assert_eq!(found(Lint::SetContainsOrInsert, text), [(2, 35, message)]);
    }

    #[test]
    fn a_search_that_is_only_asked_for_is_found() {
        let of = |body: &str| columns(Lint::SearchIsSome, "a: &[u8], b: &str, c: String, d: Other", "()", body);
        for (body, want) in [
            ("a.iter().find(g).is_some();", vec![10]),
            ("a.iter().find(g).is_none();", vec![1]),
            ("a.iter().rev().position(g).is_some();", vec![16]),
            ("a.iter().rposition(g).is_some();", vec![10]),
            ("(0..3).find(g).is_some();", vec![8]),
            ("let mut e = b.chars(); e.find(g).is_some();", vec![26]),
            ("d.iter().find(g).is_some();", vec![10]),
            ("b.find(\"a\").is_some();", vec![3]),
            ("b.find(&c).is_none();", vec![1]),
            ("println!(\"{}\", b.find(\"a\").is_some());", vec![18]),
            ("b.find('a').is_some();", vec![]),
            ("b.find(g).is_some();", vec![]),
            ("d.find(g).is_some();", vec![]),
            ("a.iter().find_map(g).is_some();", vec![]),
            ("a.iter().find(g).is_some_and(g);", vec![]),
            ("a.iter().find(g).copied().is_some();", vec![]),
            ("format!(\"a\").find(\"a\").is_some();", vec![]),
        ] {
            assert_eq!(of(body), want, "{body}");
        }
        let message = "called `is_none()` after calling `find()` on a string".to_string();
        assert_eq!(found(Lint::SearchIsSome, "fn f() { \"a\".find(\"b\").is_none(); }"), [(1, 10, message)]);
        let message = "called `is_some()` after searching an `Iterator` with `position`".to_string();
        assert_eq!(found(Lint::SearchIsSome, "fn f(a: &[u8]) { a.iter().position(g).is_some(); }"), [(1, 27, message)]);
    }

    #[test]
    fn an_and_then_that_a_body_gives_is_found() {
        let of = |body: &str| columns(Lint::ReturnAndThen, "a: Option<u8>, b: &str, c: Option<&u8>, d: String", "Option<u8>", body).len();
        for body in [
            "a.and_then(|x| g(x))",
            "return a.and_then(|x| g(x));",
            "if g() { a.and_then(|x| g(x)) } else { None }",
            "match 1 { 1 => (a.and_then(|x| g(x))), _ => None }",
            "loop { break a.and_then(|x| g(x)); }",
            "'a: loop { loop { break 'a a.and_then(|x| g(x)); } }",
            "'a: { break 'a a.and_then(|x| g(x)); }",
            "let e = || a.and_then(|x| g(x)); None",
            "g(async { a.and_then(|x| g(x)) }); None",
            "a.and_then(|_| g(1))",
            "a.and_then(|x| Some(g(x)?))",
            "a.and_then(|x| { if x > 1 { return None; } Some(x) })",
            "c.and_then(|x| g(x))",
            "b.strip_prefix(\"a\").and_then(|x| g(x))",
            "a.map(g).and_then(|x| g(x))",
            "b.chars().max().and_then(|x| g(x))",
            "Some(\"a\").and_then(|x| g(x))",
            "c.filter(|x| **x > 1).and_then(|x| g(x))",
        ] {
            assert_eq!(of(body), 1, "{body}");
        }
        for body in [
            "a.and_then(g)",
            "a.and_then(|x| g(x)); None",
            "let e = a.and_then(|x| g(x)); e",
            "a.and_then(|x| g(x)).or(None)",
            "Some(a.and_then(|x| g(x))?)",
            "if let Some(e) = a.and_then(|x| g(x)) {} None",
            "loop { a.and_then(|x| g(x)) }",
            "'a: loop { let e = loop { break a.and_then(|x| g(x)); }; }",
            "a.and_then(|x| Some(x + 1))",
            "a.and_then(|x| { if x > 1 { return Some(1); } Some(x) })",
            "a.and_then(|x| match x { 1 => Some(1), _ => Some(x) })",
            "a.and_then(|_| None)",
            "d.trim().to_string().strip_prefix(\"a\").and_then(|x| g(x))",
            "fn h(a: &str) -> Option<&u8> { None } h(\"a\").and_then(|x| g(x))",
            "c.or(Some(\"a\")).and_then(|x| g(x))",
            "HashMap::<&str, u8>::new().get(\"a\").and_then(|x| g(x))",
            "g().and_then(|x| g(x))",
        ] {
            assert_eq!(of(body), 0, "{body}");
        }
        assert_eq!(places(Lint::ReturnAndThen, "async fn f(a: Option<u8>) -> Option<u8> { a.and_then(|x| g(x)) }"), []);
        let message = "use the `?` operator instead of an `and_then` call".to_string();
        assert_eq!(found(Lint::ReturnAndThen, "fn f(a: Option<u8>) -> Option<u8> { a.and_then(|x| g(x)) }"), [(1, 37, message)]);
    }

    #[test]
    fn a_struct_that_is_made_anew_is_found() {
        let of = |parameters: &str, body: &str| {
            let types = "struct S { a: u8, b: u8 }\n#[derive(Clone, Copy)] struct T { a: u8 }\nconst K: T = T { a: 1 };";
            places(Lint::UnnecessaryStructInitialization, &format!("{types}\nfn f({parameters}) {{ {body} }}")).len()
        };
        for (parameters, body) in [
            ("a: S", "g(S { ..a });"),
            ("a: S", "g(S { a: a.a, b: a.b });"),
            ("a: S", "g(S { a: a.a, ..a });"),
            ("a: S", "let b = &S { ..a };"),
            ("mut a: S", "let b = &mut S { ..a };"),
            ("a: T", "let b = T { ..a };"),
            ("a: &T", "let b = T { ..*a };"),
            ("", "let b = &T { ..K };"),
            ("a: Other", "let b = Other { ..a };"),
        ] {
            assert_eq!(of(parameters, body), 1, "{body}");
        }
        for (parameters, body) in [
            ("a: S", "let b = &mut S { ..a };"),
            ("a: T", "let b = &T { ..a };"),
            ("a: T", "let b = &T { a: a.a };"),
            ("a: &S", "let b = S { ..*a };"),
            ("a: &S", "let b = S { a: a.a, b: a.b };"),
            ("a: S, b: S", "let c = S { a: a.a, b: b.b };"),
            ("a: S, b: S", "let c = S { a: a.a, ..b };"),
            ("a: S", "let c = S { a: a.b, b: a.a };"),
            ("a: S, b: u8", "let c = S { b, a: a.a };"),
            ("a: S", "let c = S { a: 1, ..a };"),
            ("a: Other", "let c = Other { a: a.a };"),
            ("a: Other", "let c = &Other { ..a };"),
            ("", "let c = S { a: g().a, b: g().b };"),
        ] {
            assert_eq!(of(parameters, body), 0, "{body}");
        }
        for (parameters, body, want) in [
            ("a: std::ops::Range<u8>", "let b = a.start..a.end;", 1),
            ("a: &[u8], b: std::ops::Range<usize>", "&a[b.start..b.end];", 1),
            ("", "let a = 0..5; g(a.start..a.end);", 1),
            ("a: &std::ops::Range<u8>", "let b = a.start..a.end;", 0),
            ("a: std::ops::Range<u8>", "let b = a.start..=a.end; let c = a.end..a.start; let d = &mut (a.start..a.end);", 0),
            ("a: std::ops::Range<u8>, b: std::ops::Range<u8>", "let c = a.start..b.end;", 0),
            ("a: Other", "let b = a.start..a.end;", 0),
        ] {
            assert_eq!(of(parameters, body), want, "{body}");
        }
        for (item, want) in [
            ("struct G<A> { a: A }", 1),
            ("struct G<A> { a: u8, of: PhantomData<A> }", 0),
            ("struct G<A> { a: Vec<A> }", 0),
            ("struct G<const N: usize> { a: [u8; N] }", 0),
        ] {
            let text = format!("{item}\nfn f(a: G) {{ g(G {{ a: a.a }}); }}");
            assert_eq!(places(Lint::UnnecessaryStructInitialization, &text).len(), want, "{item}");
        }
        let text = "struct S { a: u8 }\nfn f(a: S) -> S { S { a: a.a } }";
        assert_eq!(found(Lint::UnnecessaryStructInitialization, text), [(2, 19, "unnecessary struct building".to_string())]);
    }
}
