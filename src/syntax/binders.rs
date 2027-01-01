//! Which pattern binds a variable, for the lints that ask what stands around its binding: [`Cx`] says only the type of it.

use super::arguments::OwnMacros;
use super::handling::names_of;
use super::idioms::{around, peel_parens};
use super::options::ty::{Cx, Length, Ty, path_names};
use super::{Place, bare};
use crate::work::{counted, step};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName};
use ra_ap_syntax::{SyntaxKind, SyntaxNode, TextSize};

/// The name that `e` is, if it is one name and nothing else.
pub(super) fn one_name(e: &ast::Expr) -> Option<String> {
    let ast::Expr::PathExpr(path) = e else { return None };
    path.path()?.as_single_name_ref().map(|n| bare(n.text()).to_string())
}

/// The pattern in `of` that binds `name`.
fn in_pattern(of: &SyntaxNode, name: &str) -> Option<ast::IdentPat> {
    counted(of.descendants()).filter_map(ast::IdentPat::cast).find(|i| i.name().is_some_and(|n| bare(n.text()) == name))
}

/// The pattern that binds the variable `name`, used at `node` in the arguments of `outside`. `None` where it is no variable of the function.
pub(super) fn binder(name: &str, node: &SyntaxNode, outside: Option<&Place<'_>>) -> Option<ast::IdentPat> {
    use SyntaxKind as K;
    let chain = around(node, outside);
    for (i, scope) in chain.iter().enumerate() {
        step(1);
        let child = i.checked_sub(1).map(|j| &chain[j]).filter(|c| c.parent().as_ref() == Some(scope));
        let start = child.map_or_else(|| scope.text_range().end(), |c| c.text_range().start());
        // The last `let` in the condition that is before the node.
        let of_condition = |condition: &SyntaxNode| {
            let at = if child == Some(condition) { node.text_range().start() } else { condition.text_range().end() };
            let lets = counted(condition.descendants()).filter_map(ast::LetExpr::cast).filter(|l| l.syntax().text_range().end() <= at);
            lets.filter_map(|l| in_pattern(l.pat()?.syntax(), name)).last()
        };
        let found = match scope.kind() {
            K::STMT_LIST => {
                let names = names_of(scope, chain.last() != scope.ancestors().last().as_ref());
                let end = names.last_let(name, scope.text_range().start(), start);
                let is_it = |l: &ast::LetStmt| Some(l.syntax().text_range().end()) == end;
                let of = end.and_then(|_| counted(scope.children()).filter_map(ast::LetStmt::cast).find(is_it));
                of.and_then(|l| in_pattern(l.pat()?.syntax(), name))
            }
            K::CLOSURE_EXPR | K::FN => {
                let list = scope.children().find(|c| c.kind() == K::PARAM_LIST).filter(|l| Some(l) != child);
                list.and_then(|l| in_pattern(&l, name))
            }
            K::MATCH_ARM => {
                let arm = ast::MatchArm::cast(scope.clone())?;
                let guard = arm.guard().and_then(|g| of_condition(g.syntax()));
                guard.or_else(|| arm.pat().filter(|p| Some(p.syntax()) != child).and_then(|p| in_pattern(p.syntax(), name)))
            }
            K::FOR_EXPR => {
                let pattern = ast::ForExpr::cast(scope.clone())?.pat().filter(|_| child.is_some_and(|c| c.kind() == K::BLOCK_EXPR));
                pattern.and_then(|p| in_pattern(p.syntax(), name))
            }
            K::IF_EXPR | K::WHILE_EXPR => {
                let is_in_else = ast::IfExpr::cast(scope.clone()).and_then(|i| i.else_branch()).is_some_and(|e| match e {
                    ast::ElseBranch::Block(b) => Some(b.syntax()) == child,
                    ast::ElseBranch::IfExpr(i) => Some(i.syntax()) == child,
                });
                let condition = scope.children().find(|c| ast::Expr::can_cast(c.kind())).filter(|_| !is_in_else);
                condition.and_then(|c| of_condition(&c))
            }
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        // An item sees no variable of the function around it.
        if ast::Item::can_cast(scope.kind()) && scope.kind() != K::MACRO_CALL {
            return None;
        }
    }
    None
}

/// The pattern around `pat`, or what has it, without the parentheses.
pub(super) fn holder(pat: &SyntaxNode) -> Option<SyntaxNode> {
    counted(pat.ancestors().skip(1)).find(|n| n.kind() != SyntaxKind::PAREN_PAT)
}

/// The type of what `pat` is matched against, where that is known: from the type or the value that is written for it. `is_whole` is asked of a value of the
/// tree of `pat`, which `outside` has the arguments of.
pub(super) fn matched(pat: &SyntaxNode, own: &OwnMacros<'_>, outside: Option<&Place<'_>>) -> Option<Ty> {
    use SyntaxKind as K;
    step(1);
    let cx = |at: &SyntaxNode| Cx::new(at, outside);
    let of_value = |e: Option<ast::Expr>| e.map(|e| cx(e.syntax()).exact(own).with_pointers().expr(&e));
    let of_type = |t: ast::Type| cx(t.syntax()).exact(own).with_pointers().ty(&t);
    let holder = holder(pat)?;
    let known = match holder.kind() {
        K::PARAM => match ast::Param::cast(holder.clone())?.ty() {
            Some(ty) => of_type(ty),
            None => item_of(&receiver_of(&holder, false)?, own, outside)?,
        },
        K::LET_STMT => {
            let stmt = ast::LetStmt::cast(holder)?;
            match stmt.ty() {
                Some(ty) => of_type(ty),
                None => of_value(stmt.initializer())?,
            }
        }
        K::LET_EXPR => of_value(ast::LetExpr::cast(holder)?.expr())?,
        K::MATCH_ARM => {
            let whole = holder.parent().and_then(|l| l.parent()).and_then(ast::MatchExpr::cast)?;
            of_value(whole.expr())?
        }
        K::FOR_EXPR => {
            let over = ast::ForExpr::cast(holder)?.iterable()?;
            match item_of(&over, own, outside) {
                Some(item) => item,
                None => match of_value(Some(over))? {
                    Ty::Vec(of) | Ty::Array(of, _) => *of,
                    _ => return None,
                },
            }
        }
        K::REF_PAT => match matched(&holder, own, outside) {
            Some(Ty::Ref(of, _)) => *of,
            _ => return None,
        },
        K::IDENT_PAT => matched(&holder, own, outside)?,
        K::TUPLE_PAT => {
            let Ty::Tuple(of) = matched(&holder, own, outside)? else { return None };
            let at = ast::TuplePat::cast(holder)?.fields().position(|f| f.syntax().text_range().contains_range(pat.text_range()))?;
            of.get(at).cloned()?
        }
        K::TUPLE_STRUCT_PAT => {
            let names = path_names(&ast::TupleStructPat::cast(holder.clone())?.path()?)?;
            match (names.last()?.as_str(), matched(&holder, own, outside)?) {
                ("Some", Ty::Option(of)) | ("Ok", Ty::Result(of) | Ty::Sure(of)) => *of,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(known)
}

/// The methods of an iterator that hand a closure each item as it is, and not a reference to it.
const BY_VALUE: &[&str] = &["all", "any", "filter_map", "find_map", "flat_map", "for_each", "map", "map_while", "position", "try_for_each"];

/// Those that hand it a reference.
const LENT: &[&str] = &["filter", "find", "inspect", "partition", "skip_while", "take_while"];

/// What the method is called on that is given the closure with the one parameter `param`, for a method that hands it each item of an iterator,
/// or with `may_lend` a reference to it.
pub(super) fn receiver_of(param: &SyntaxNode, may_lend: bool) -> Option<ast::Expr> {
    let list = param.parent()?;
    let closure = list.parent().filter(|c| c.kind() == SyntaxKind::CLOSURE_EXPR)?;
    if list.children().count() != 1 {
        return None;
    }
    let call = ast::MethodCallExpr::cast(closure.parent()?.parent()?)?;
    if call.arg_list()?.args().count() != 1 {
        return None;
    }
    let name = call.name_ref()?;
    (BY_VALUE.contains(&bare(name.text())) || (may_lend && LENT.contains(&bare(name.text())))).then(|| call.receiver()).flatten()
}

/// What the iterator `over` gives, where the last method of it says: a pair for `zip` and `enumerate`, and a slice for `windows` and its like.
pub(super) fn item_of(over: &ast::Expr, own: &OwnMacros<'_>, outside: Option<&Place<'_>>) -> Option<Ty> {
    let ast::Expr::MethodCallExpr(call) = peel_parens(over.clone())? else { return None };
    let count = call.arg_list().map_or(0, |l| l.args().count());
    let name = call.name_ref()?;
    match (bare(name.text()), count) {
        ("zip", 1) | ("enumerate", 0) => Some(Ty::Tuple(vec![Ty::Unknown, Ty::Unknown])),
        ("windows" | "chunks" | "chunks_exact" | "rchunks" | "rchunks_exact", 1) => {
            // Another type's method of the name is given more than a number.
            let by = call.arg_list()?.args().next().and_then(peel_parens)?;
            if matches!(by, ast::Expr::TupleExpr(_) | ast::Expr::ArrayExpr(_) | ast::Expr::CallExpr(_)) {
                return None;
            }
            let on = call.receiver()?;
            let mut on = Cx::new(on.syntax(), outside).exact(own).expr(&on).peeled();
            while let Ty::Owner(of, _) = on {
                on = of.peeled();
            }
            match on {
                Ty::Vec(of) | Ty::Slice(of) | Ty::Array(of, _) => Some(Ty::Ref(Box::new(Ty::Slice(of)), false)),
                Ty::Unknown => Some(Ty::Ref(Box::new(Ty::Slice(Box::new(Ty::Unknown))), false)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Is it an array of `count` values?
pub(super) fn is_an_array_of(ty: &Ty, count: usize) -> Option<&Ty> {
    match ty {
        Ty::Array(of, Length::Is(n)) if u128::try_from(count).is_ok_and(|c| c == *n) => Some(of),
        _ => None,
    }
}

/// Where the block `list` has the next `let` that binds `name` after `at`, or the block itself, ends.
pub(super) fn end_of(name: &str, list: &SyntaxNode, at: TextSize, in_arguments: bool) -> TextSize {
    let names = names_of(list, in_arguments);
    let start = list.text_range().start();
    let next = names.from(name, at).find_map(|(_, used)| match used {
        super::handling::Use::Let(of, end) if of == start => Some(end),
        _ => None,
    });
    next.unwrap_or_else(|| list.text_range().end())
}
