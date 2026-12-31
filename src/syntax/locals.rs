//! Lints on what a `let` makes: `needless_type_cast` and `unused_peekable` of clippy's `nursery` group, and `redundant_type_annotations` of its
//! `restriction`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. They ask what a function gives, and whether it has
//! parameters for types: one that is in another file, or a method that nagz doesn't know, has no finding.

use super::arguments::OwnMacros;
use super::constructs::is_checked;
use super::handling::{Local, names_of};
use super::idioms::{around, peel_parens};
use super::literals::suffix;
use super::options::ty::{Cx, Ty, path_names};
use super::scan::{Demand, has_ident, wanted};
use super::usages::with_parentheses;
use super::{Place, Sink, any_token, bare};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::ops::Deref;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::NeedlessTypeCast, Lint::RedundantTypeAnnotations, Lint::UnusedPeekable];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::LET_STMT
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !ANY.is_there() || own.is_within() {
        return;
    }
    // Most have no type and no iterator, and their green tree says so.
    let (has_a_type, may_peek) = (says_a_type(node), wanted(Lint::UnusedPeekable) && calls_peekable(node.green()));
    if !has_a_type && !may_peek {
        return;
    }
    let Some(stmt) = ast::LetStmt::cast(node.clone()) else { return };
    let at = At { node, own, outside };
    let mut found = Vec::new();
    if has_a_type && wanted(Lint::RedundantTypeAnnotations) && at.is_redundant(&stmt) == Some(true) {
        found.push((Lint::RedundantTypeAnnotations, node.clone(), head_start(node), "redundant type annotation".to_string()));
    }
    if has_a_type
        && wanted(Lint::NeedlessTypeCast)
        && let Some((ty, message)) = at.always_cast(&stmt)
    {
        // The levels are those of the function: clippy looks at whole bodies.
        found.push((Lint::NeedlessTypeCast, at.body(), ty.text_range().start(), message));
    }
    if wanted(Lint::UnusedPeekable)
        && let Some(name) = at.never_peeked(&stmt)
    {
        let message = "`peek` never called on `Peekable` iterator".to_string();
        found.push((Lint::UnusedPeekable, node.clone(), name.text_range().start(), message));
    }
    if found.is_empty() || !is_checked(node, config, outside) {
        return;
    }
    for (lint, levels, start, message) in found {
        sink(lint, &levels, start, message.into());
    }
}

type Green = <GreenNode as Deref>::Target;

/// Is a type written in the `let` `node`?
fn says_a_type(node: &SyntaxNode) -> bool {
    node.green().children().filter_map(NodeOrToken::into_node).any(|n| ast::Type::can_cast(SyntaxKind::from(n.kind().0)))
}

/// Is a method `peekable` called last in what `node`, a `let` or a value, is set to?
fn calls_peekable(node: &Green) -> bool {
    let mut at = node.to_owned();
    loop {
        let inner = |wanted: fn(SyntaxKind) -> bool| {
            at.children().rev().filter_map(NodeOrToken::into_node).find(|n| wanted(SyntaxKind::from(n.kind().0))).map(ToOwned::to_owned)
        };
        match SyntaxKind::from(at.kind().0) {
            SyntaxKind::METHOD_CALL_EXPR => {
                let name = inner(|kind| kind == SyntaxKind::NAME_REF);
                return name.is_some_and(|n| n.children().any(|c| c.as_token().is_some_and(|t| t.text() == "peekable")));
            }
            SyntaxKind::LET_STMT | SyntaxKind::PAREN_EXPR | SyntaxKind::REF_EXPR => {
                let Some(value) =
                    inner(|kind| matches!(kind, SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::PAREN_EXPR | SyntaxKind::REF_EXPR))
                else {
                    return false;
                };
                at = value;
            }
            _ => return false,
        }
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
pub(super) fn may_matter(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::LET_KW
}

/// Is one of the lints of this module on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// The `let` that is looked at, and where it is.
struct At<'a> {
    node: &'a SyntaxNode,
    own: &'a OwnMacros<'a>,
    outside: Option<&'a Place<'a>>,
}

impl<'a> At<'a> {
    fn cx(&self) -> Cx<'a> {
        Cx::new(self.node, self.outside).exact(self.own)
    }

    /// The function, closure or constant around the `let`, in the same tree.
    fn body(&self) -> SyntaxNode {
        use SyntaxKind as K;
        // In a macro's arguments the outermost function is the one that they were put in.
        let last = usize::from(self.outside.is_some());
        let mut bodies: Vec<SyntaxNode> =
            self.node.ancestors().filter(|n| matches!(n.kind(), K::CLOSURE_EXPR | K::CONST | K::FN | K::STATIC)).collect();
        bodies.truncate(bodies.len().saturating_sub(last));
        bodies.into_iter().next().unwrap_or_else(|| self.node.clone())
    }

    /// `let a: u32 = f();` of a function that gives a `u32`: does the value say its type by itself? `None` as `false`, for what isn't known.
    fn is_redundant(&self, stmt: &ast::LetStmt) -> Option<bool> {
        let written = peel_type(stmt.ty()?)?;
        match peel_parens(stmt.initializer()?)? {
            ast::Expr::Literal(literal) => Some(match literal.kind() {
                ast::LiteralKind::String(_)
                | ast::LiteralKind::CString(_)
                | ast::LiteralKind::Byte(_)
                | ast::LiteralKind::Char(_)
                | ast::LiteralKind::Bool(_) => true,
                ast::LiteralKind::ByteString(_) => {
                    matches!(written, ast::Type::RefType(r) if matches!(peel_type(r.ty()?)?, ast::Type::ArrayType(_)))
                }
                ast::LiteralKind::IntNumber(_) | ast::LiteralKind::FloatNumber(_) => suffix(&literal.syntax().text().to_string()).is_some(),
            }),
            // `u32::MAX`.
            ast::Expr::PathExpr(value) => {
                let cx = self.cx();
                let to = primitive(&written, &cx)?;
                let of = value.path()?.qualifier()?;
                let names = match of.segment()?.type_anchor() {
                    Some(anchor) => primitive(&anchor.syntax().children().find_map(ast::Type::cast)?, &cx),
                    None => path_names(&of).and_then(|mut names| if names.len() == 1 { names.pop() } else { None }),
                };
                Some(names? == to)
            }
            ast::Expr::CallExpr(call) => {
                let ast::Expr::PathExpr(callee) = peel_parens(call.expr()?)? else { return None };
                let cx = self.cx();
                if let Some(function) = self.function(&callee, &cx) {
                    return Some(!has_parameters(&function) && !is_of_a_generic(&function) && gives(&function, &written, false, &cx));
                }
                let names = path_names(&callee.path()?)?;
                let last = names.last()?;
                let of = callee.path()?.qualifier()?;
                if matches!(last.as_str(), "max_value" | "min_value") {
                    return Some(primitive(&written, &cx)? == *names.first()? && names.len() == 2);
                }
                let is_the_type = || {
                    let ast::Type::PathType(p) = &written else { return false };
                    p.path()
                        .and_then(|p| p.segment()?.name_ref())
                        .is_some_and(|n| Some(bare(n.text())) == names.iter().rev().nth(1).map(String::as_str))
                };
                Some(
                    matches!(last.as_str(), "new" | "with_capacity")
                        && is_the_type()
                        && cx.named(&of) == Some(Ty::String)
                        && cx.ty(&written) == Ty::String,
                )
            }
            ast::Expr::MethodCallExpr(call) => {
                let name = call.name_ref()?;
                let name = bare(name.text());
                let cx = self.cx();
                let (to, is_a_reference) = match written {
                    ast::Type::RefType(r) => (peel_type(r.ty()?)?, true),
                    other => (other, false),
                };
                match cx.expr(&call.receiver()?).peeled() {
                    Ty::Adt(adt) => {
                        let [function] = <[ast::Fn; 1]>::try_from(cx.methods_of(&adt, name)).ok()?;
                        let is_its_own = impl_of(&function).is_some_and(|i| i.trait_().is_none());
                        Some(
                            is_its_own
                                && !has_parameters(&function)
                                && !is_of_a_generic(&function)
                                && gives(&function, &to, is_a_reference, &cx),
                        )
                    }
                    on @ (Ty::Str | Ty::String) if !is_a_reference && !cx.facts.defs.contains_key(name) => Some(match name {
                        "len" => primitive(&to, &cx)? == "usize",
                        "capacity" => on == Ty::String && primitive(&to, &cx)? == "usize",
                        "is_ascii" | "is_empty" => primitive(&to, &cx)? == "bool",
                        "to_ascii_lowercase" | "to_ascii_uppercase" | "to_lowercase" | "to_uppercase" => {
                            is_named(&to, "String") && cx.ty(&to) == Ty::String
                        }
                        _ => false,
                    }),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// May the name `name` of `callee` be that of a variable? It is asked of the names of the whole file, which costs nothing for each call.
    fn may_be_local(&self, callee: &ast::PathExpr, name: &str, cx: &Cx<'_>) -> bool {
        if self.outside.is_some() { cx.is_local(callee) } else { names_of(self.node, false).is_bound(name) }
    }

    /// The function of this file that `callee` names.
    fn function(&self, callee: &ast::PathExpr, cx: &Cx<'_>) -> Option<ast::Fn> {
        let path = callee.path()?;
        if let Some(of) = path.qualifier() {
            let Some(Ty::Adt(adt)) = cx.named(&of) else { return None };
            let [one] = <[ast::Fn; 1]>::try_from(cx.methods_of(&adt, bare(path.segment()?.name_ref()?.text()))).ok()?;
            return impl_of(&one).filter(|i| i.trait_().is_none()).map(|_| one);
        }
        let name = path.segment()?.name_ref()?;
        let name = bare(name.text());
        // By the file's index: a look through the block for each call would grow with its square.
        let functions: Vec<&SyntaxNode> = cx.facts.defs.get(name)?.iter().filter(|n| n.kind() == SyntaxKind::FN).collect();
        if functions.is_empty() || self.may_be_local(callee, name, cx) {
            return None;
        }
        for scope in around(callee.syntax(), self.outside) {
            if !matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                continue;
            }
            let mut found = counted(functions.iter()).filter(|f| f.parent().as_ref() == Some(&scope));
            if let Some(one) = found.next() {
                return ast::Fn::cast((*one).clone()).filter(|_| found.next().is_none());
            }
            // No name goes from one module into another by itself.
            if scope.kind() != SyntaxKind::STMT_LIST {
                break;
            }
        }
        None
    }

    /// `let a: u8 = 1;` where each use of it is `a as i32`: the type, and what to say of it.
    fn always_cast(&self, stmt: &ast::LetStmt) -> Option<(SyntaxNode, String)> {
        let ty = stmt.ty()?;
        let Some(ast::Pat::IdentPat(pat)) = stmt.pat() else { return None };
        let name = pat.name()?;
        if pat.ref_token().is_some() {
            return None;
        }
        let list = self.node.parent().filter(|p| p.kind() == SyntaxKind::STMT_LIST)?;
        // The names first: most variables are used otherwise.
        let from = written_name(&ty).filter(|n| is_number(n))?;
        let names = names_of(self.node, self.outside.is_some());
        let uses = Local::new(bare(name.text()), self.node, &list, &names).paths()?;
        let mut to: Option<String> = None;
        let mut casts = Vec::new();
        for path in &uses {
            let whole = with_parentheses(path.syntax());
            let cast = whole.parent().and_then(ast::CastExpr::cast)?;
            let target = written_name(&cast.ty()?).filter(|n| is_number(n) || matches!(n.as_str(), "bool" | "char"))?;
            if to.get_or_insert_with(|| target.clone()) != &target {
                return None;
            }
            casts.push(cast);
        }
        let to = to.filter(|to| *to != from)?;
        let cx = self.cx();
        if [&from, &to].into_iter().any(|name| cx.facts.declares_type(name) || cx.facts.generics.contains(name.as_str())) {
            return None;
        }
        if let Some(value) = stmt.initializer() {
            let is_a_number = may_be_another(&value);
            if !is_a_number && (uses.len() == 1 || !self.is_of_one_type(&value, &cx)) {
                return None;
            }
        }
        if !casts.iter().all(|cast| self.is_of_that_type(cast.syntax(), &cx)) {
            return None;
        }
        Some((ty.syntax().clone(), format!("this binding is defined as `{from}` but is always cast to `{to}`")))
    }

    /// Is the type of `value` known to be the same whatever is asked of it, with no function in it that gives what is wanted?
    fn is_of_one_type(&self, value: &ast::Expr, cx: &Cx<'_>) -> bool {
        crate::work::step(1);
        let of = |e: Option<ast::Expr>| e.is_some_and(|e| self.is_of_one_type(&e, cx));
        if any_token(value.syntax(), |kind, _| kind == SyntaxKind::UNSAFE_KW as u16) {
            return false;
        }
        match value {
            ast::Expr::ParenExpr(p) => of(p.expr()),
            ast::Expr::Literal(_)
            | ast::Expr::PathExpr(_)
            | ast::Expr::PrefixExpr(_)
            | ast::Expr::BinExpr(_)
            | ast::Expr::CastExpr(_)
            | ast::Expr::FieldExpr(_)
            | ast::Expr::IndexExpr(_) => true,
            ast::Expr::BlockExpr(b) => b.modifier().is_none() && of(b.stmt_list().and_then(|l| l.tail_expr())),
            ast::Expr::IfExpr(i) => {
                of(i.then_branch().map(ast::Expr::BlockExpr))
                    && match i.else_branch() {
                        Some(ast::ElseBranch::Block(b)) => of(Some(ast::Expr::BlockExpr(b))),
                        Some(ast::ElseBranch::IfExpr(i)) => of(Some(ast::Expr::IfExpr(i))),
                        None => true,
                    }
            }
            ast::Expr::MatchExpr(m) => m.match_arm_list().is_some_and(|l| counted(l.arms()).all(|arm| of(arm.expr()))),
            ast::Expr::CallExpr(c) => match c.expr().and_then(peel_parens) {
                Some(ast::Expr::PathExpr(callee)) => {
                    self.function(&callee, cx).is_some_and(|f| !has_parameters(&f) && !is_of_a_generic(&f))
                }
                _ => false,
            },
            ast::Expr::MethodCallExpr(m) => {
                let Some(name) = m.name_ref() else { return false };
                let name = bare(name.text());
                if !cx.facts.defs.contains_key(name) {
                    return GIVES_A_NUMBER.contains(&name) || is_of_numbers(name);
                }
                let Some(on) = m.receiver() else { return false };
                matches!(cx.expr(&on).peeled(), Ty::Adt(adt)
                    if matches!(cx.methods_of(&adt, name).as_slice(), [f] if !has_parameters(f) && !is_of_a_generic(f)))
            }
            _ => false,
        }
    }

    /// Is the value `cast` given to nothing that has a parameter for its type, or that may have one?
    fn is_of_that_type(&self, cast: &SyntaxNode, cx: &Cx<'_>) -> bool {
        let mut at = with_parentheses(cast);
        let mut is_the_cast = true;
        while let Some(parent) = at.parent() {
            crate::work::step(1);
            match parent.kind() {
                SyntaxKind::ARG_LIST => {
                    let Some(call) = parent.parent() else { return false };
                    let is_known = if let Some(call) = ast::MethodCallExpr::cast(call.clone()) {
                        has_no_parameter(&call, false, cx)
                    } else {
                        ast::CallExpr::cast(call.clone()).is_some_and(|call| self.is_plain(&call, cx))
                    };
                    if !is_known {
                        return false;
                    }
                    at = call;
                }
                SyntaxKind::METHOD_CALL_EXPR => {
                    let Some(call) = ast::MethodCallExpr::cast(parent.clone()) else { return false };
                    if !has_no_parameter(&call, is_the_cast, cx) {
                        return false;
                    }
                    at = parent;
                }
                SyntaxKind::CLOSURE_EXPR => return true,
                // A callee that is made of it.
                SyntaxKind::CALL_EXPR => return false,
                // Clippy goes up from one expression to the next, and stops at anything else.
                kind if ast::Expr::can_cast(kind) => at = parent,
                _ => return true,
            }
            is_the_cast = false;
        }
        true
    }

    /// Is `call` one of a function that has no parameter for a type?
    fn is_plain(&self, call: &ast::CallExpr, cx: &Cx<'_>) -> bool {
        let Some(ast::Expr::PathExpr(callee)) = call.expr().and_then(peel_parens) else { return false };
        if let Some(function) = self.function(&callee, cx) {
            return !has_parameters(&function);
        }
        let Some(names) = callee.path().and_then(|p| path_names(&p)) else { return false };
        match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            // A struct's brackets.
            [one] => {
                let item = cx.facts.adt(one).filter(|_| !self.may_be_local(&callee, one, cx));
                item.and_then(|i| ast::Struct::cast(i.clone())).is_some_and(|s| s.generic_param_list().is_none())
            }
            [to, "from"] => is_number(to) && !cx.facts.declares_type(to),
            ["std", "process", "exit"] | ["process", "exit"] => !cx.facts.declares("process"),
            _ => false,
        }
    }

    /// `let a = b.iter().peekable();` with no `a.peek()`: the name.
    fn never_peeked(&self, stmt: &ast::LetStmt) -> Option<SyntaxNode> {
        let Some(ast::Pat::IdentPat(pat)) = stmt.pat() else { return None };
        if !is_peekable(stmt) || pat.ref_token().is_some() {
            return None;
        }
        let list = self.node.parent().filter(|p| p.kind() == SyntaxKind::STMT_LIST)?;
        let name = pat.name()?;
        let block = ast::StmtList::cast(list.clone())?;
        let last = block.tail_expr();
        if last.is_none() && !is_followed(self.node) {
            return None;
        }
        let names = names_of(self.node, self.outside.is_some());
        let uses = Local::new(bare(name.text()), self.node, &list, &names).paths()?;
        let cx = self.cx();
        // Another trait's, as that of a `Stream`, gives another type.
        let is_of_another_crate = || {
            let root = super::options::facts::file_root(self.node, self.outside);
            cx.facts.defs.contains_key("peekable")
                || cx.facts.declares("Peekable")
                || ["Stream", "StreamExt"].iter().any(|n| has_ident(&root, n))
        };
        let is_used = uses.iter().any(|path| is_peeked(path, &cx));
        (!is_used && !last.is_some_and(|e| gives_a_peekable(e, &list)) && !is_of_another_crate()).then(|| name.syntax().clone())
    }
}

/// Is `call` one of a method that has no parameter for a type? With `of_a_number` it is called on a number.
fn has_no_parameter(call: &ast::MethodCallExpr, of_a_number: bool, cx: &Cx<'_>) -> bool {
    let Some(name) = call.name_ref() else { return false };
    let name = bare(name.text());
    if !cx.facts.defs.contains_key(name) {
        // Of those that a number has, only `hash` takes any type.
        return if of_a_number { name != "hash" } else { PLAIN_METHODS.contains(&name) || is_of_numbers(name) };
    }
    let Some(on) = call.receiver() else { return false };
    matches!(cx.expr(&on).peeled(), Ty::Adt(adt) if matches!(cx.methods_of(&adt, name).as_slice(), [f] if !has_parameters(f)))
}

/// Is there a statement or an item after `node`?
fn is_followed(node: &SyntaxNode) -> bool {
    let mut after = std::iter::successors(node.next_sibling_or_token(), ra_ap_syntax::SyntaxElement::next_sibling_or_token);
    after.any(|e| e.as_node().is_some())
}

/// Is the value of `stmt` made by `peekable`, or its type written so?
fn is_peekable(stmt: &ast::LetStmt) -> bool {
    let Some(mut value) = stmt.initializer().and_then(peel_parens) else { return false };
    if let ast::Expr::RefExpr(r) = &value {
        let Some(inner) = r.expr().and_then(peel_parens).filter(|_| r.mut_token().is_some()) else { return false };
        value = inner;
    }
    if is_made_peekable(&value) {
        return true;
    }
    let is_so_written = || stmt.ty().and_then(peel_type).is_some_and(|ty| is_named(&ty, "Peekable"));
    !matches!(value, ast::Expr::MacroExpr(_)) && is_so_written()
}

fn is_made_peekable(value: &ast::Expr) -> bool {
    let ast::Expr::MethodCallExpr(call) = value else { return false };
    call.name_ref().is_some_and(|n| n.text() == "peekable") && call.arg_list().is_none_or(|l| l.args().next().is_none())
}

/// Does `last`, at the end of the block `list`, give a `Peekable`: is it a call of `peekable`, or a variable of the block that is made by one?
fn gives_a_peekable(last: ast::Expr, list: &SyntaxNode) -> bool {
    let mut at = Some(last);
    while let Some(e) = at.take().and_then(peel_parens) {
        match e {
            ast::Expr::RefExpr(r) => at = r.expr(),
            ast::Expr::PrefixExpr(p) if p.op_kind() == Some(ast::UnaryOp::Deref) => at = p.expr(),
            ast::Expr::PathExpr(p) => {
                let Some(name) = p.path().and_then(|p| p.as_single_name_ref()) else { return false };
                let lets = counted(list.children()).filter_map(ast::LetStmt::cast);
                let of_the_name = lets.filter(
                    |l| matches!(l.pat(), Some(ast::Pat::IdentPat(i)) if i.name().is_some_and(|n| bare(n.text()) == bare(name.text()))),
                );
                return of_the_name.last().is_some_and(|l| is_peekable(&l));
            }
            other => return is_made_peekable(&other),
        }
    }
    false
}

/// Methods of an iterator that take another one: a `Peekable` that they are given is as good as any.
const TAKE_ANOTHER: &[&str] = &["chain", "cmp", "eq", "ge", "gt", "le", "lt", "ne", "partial_cmp", "zip"];

/// May `path`, a `Peekable`, be looked into where it stands, or go where it is? As clippy goes up from it.
fn is_peeked(path: &ast::PathExpr, cx: &Cx<'_>) -> bool {
    use SyntaxKind as K;
    let mut at = with_parentheses(path.syntax());
    while let Some(parent) = at.parent() {
        crate::work::step(1);
        let method = |call: &SyntaxNode| {
            let name = ast::MethodCallExpr::cast(call.clone()).and_then(|c| c.name_ref());
            name.map_or_default(|n| bare(n.text()).to_string())
        };
        match parent.kind() {
            K::PREFIX_EXPR => {}
            K::REF_EXPR => {
                if ast::RefExpr::cast(parent.clone()).is_some_and(|r| r.mut_token().is_none()) {
                    return false;
                }
            }
            K::ARG_LIST => {
                let call = parent.parent().filter(|c| c.kind() == K::METHOD_CALL_EXPR);
                return !call.is_some_and(|c| {
                    let name = method(&c);
                    TAKE_ANOTHER.contains(&name.as_str()) && !cx.facts.defs.contains_key(&name)
                });
            }
            K::METHOD_CALL_EXPR => match method(&parent).as_str() {
                "next_if" | "next_if_eq" | "peek" | "peek_mut" => return true,
                "by_ref" => {}
                _ => return false,
            },
            K::EXPR_STMT | K::FOR_EXPR | K::MATCH_ARM => return false,
            _ => return true,
        }
        at = with_parentheses(&parent);
    }
    true
}

/// `ty` without parentheses.
fn peel_type(mut ty: ast::Type) -> Option<ast::Type> {
    while let ast::Type::ParenType(inner) = ty {
        ty = inner.ty()?;
    }
    Some(ty)
}

/// The one name that `ty` is, in parentheses or not.
fn written_name(ty: &ast::Type) -> Option<String> {
    let ast::Type::PathType(p) = peel_type(ty.clone())? else { return None };
    let path = p.path()?;
    if path.qualifier().is_some() || path.segment()?.generic_arg_list().is_some() {
        return None;
    }
    Some(bare(path.segment()?.name_ref()?.text()).to_string())
}

/// Is `name` the last one of the path `ty`?
fn is_named(ty: &ast::Type, name: &str) -> bool {
    matches!(ty, ast::Type::PathType(p) if p.path().and_then(|p| p.segment()?.name_ref()).is_some_and(|n| bare(n.text()) == name))
}

fn is_number(name: &str) -> bool {
    matches!(name, "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize")
}

/// The name of `ty` where it is a number, a `bool` or a `char`.
fn primitive(ty: &ast::Type, cx: &Cx<'_>) -> Option<String> {
    let name = written_name(ty).filter(|n| is_number(n) || matches!(n.as_str(), "bool" | "char"))?;
    (!cx.facts.declares_type(&name) && !cx.facts.generics.contains(&name)).then_some(name)
}

fn impl_of(function: &ast::Fn) -> Option<ast::Impl> {
    function.syntax().parent()?.parent().and_then(ast::Impl::cast)
}

/// Has `item` a parameter for a type or a constant?
fn has_a_type_parameter(item: &impl HasGenericParams) -> bool {
    item.generic_param_list().is_some_and(|l| l.type_or_const_params().next().is_some())
}

/// Has `function` a parameter for a type or a constant, an `impl Trait` that it takes too?
fn has_parameters(function: &ast::Fn) -> bool {
    let takes_any = |l: ast::ParamList| counted(l.syntax().descendants()).any(|n| n.kind() == SyntaxKind::IMPL_TRAIT_TYPE);
    has_a_type_parameter(function) || function.param_list().is_some_and(takes_any)
}

/// Is `function` one of an `impl` with any parameter?
fn is_of_a_generic(function: &ast::Fn) -> bool {
    impl_of(function).is_some_and(|i| i.generic_param_list().is_some())
}

/// Does `function` write that it gives the type `to`, or with `behind_a_reference` a reference to it? A `str` is none to clippy, nor is a type with parameters.
fn gives(function: &ast::Fn, to: &ast::Type, behind_a_reference: bool, cx: &Cx<'_>) -> bool {
    let Some(mut given) = function.ret_type().and_then(|r| peel_type(r.ty()?)).filter(|_| function.async_token().is_none()) else {
        return false;
    };
    let mut ty = cx.returned(function);
    if behind_a_reference {
        while let ast::Type::RefType(r) = &given {
            let Some(inner) = r.ty().and_then(peel_type) else { return false };
            given = inner;
        }
        ty = ty.peeled();
    }
    if let Some(name) = primitive(to, cx) {
        return primitive(&given, cx) == Some(name);
    }
    match &ty {
        Ty::Adt(name) => {
            let is_generic = |i: &SyntaxNode| ast::AnyHasGenericParams::cast(i.clone()).is_some_and(|i| i.generic_param_list().is_some());
            is_named(to, name) && cx.facts.adt(name).is_some_and(|i| !is_generic(i)) && cx.ty(to) == ty
        }
        Ty::String => is_named(to, "String") && cx.ty(to) == ty,
        _ => false,
    }
}

/// May `value` be of another type of number as it is: is it made of literals without a suffix?
fn may_be_another(value: &ast::Expr) -> bool {
    let of = |e: Option<ast::Expr>| e.is_some_and(|e| may_be_another(&e));
    match value {
        ast::Expr::ParenExpr(p) => of(p.expr()),
        ast::Expr::Literal(l) => {
            let text = l.syntax().text().to_string();
            matches!(l.kind(), ast::LiteralKind::IntNumber(_) | ast::LiteralKind::FloatNumber(_)) && suffix(&text).is_none()
        }
        ast::Expr::PrefixExpr(p) => p.op_kind() == Some(ast::UnaryOp::Neg) && of(p.expr()),
        ast::Expr::BinExpr(b) => !matches!(b.op_kind(), None | Some(ast::BinaryOp::Assignment { .. })) && of(b.lhs()) && of(b.rhs()),
        _ => false,
    }
}

/// Is `name` one of the many methods of numbers that std calls alike? None has a parameter for a type.
fn is_of_numbers(name: &str) -> bool {
    ["checked_", "overflowing_", "saturating_", "wrapping_"].iter().any(|start| name.starts_with(start))
        || matches!(
            name,
            "abs" | "abs_diff" | "div_ceil" | "div_euclid" | "pow" | "powf" | "powi" | "rem_euclid" | "rotate_left" | "rotate_right"
        )
}

/// Methods of std's that give a `usize` or a `u32`, whatever they are called on.
const GIVES_A_NUMBER: &[&str] = &["capacity", "count", "count_ones", "count_zeros", "leading_zeros", "len", "trailing_zeros"];

/// Methods of std's that have no parameter for a type of their own, on every type that has one of the name.
const PLAIN_METHODS: &[&str] = &[
    "clamp",
    "insert",
    "max",
    "min",
    "nth",
    "push",
    "push_back",
    "push_front",
    "resize",
    "skip",
    "step_by",
    "swap",
    "swap_remove",
    "take",
    "truncate",
    "unwrap_or",
];

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::NeedlessTypeCast => {
            "a variable whose type is an alias, or that is made by a function or given to one that nagz doesn't know to have no parameter for a type (one of another file, a method that few types \
             have), is missed; so is one that is named in a macro's arguments, one that is cast to a pointer or an alias, one that a macro writes or that is in the arguments of one that isn't \
             std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::RedundantTypeAnnotations => {
            "a call is known where the function is in the file and named by itself or by its type, or is one of a few of `String`'s and `str`'s: any other is missed, as is a number's method, a \
             type that is another by an alias of the function's, a `let` that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on here"
        }
        _ => {
            "an iterator is known by a call of `peekable` right there, or by its type that is written: one that a variable, a block or a function gives is missed, and so is one that is named in a macro's \
             arguments, one in a file that names a `Stream`, one that a macro writes or that is in the arguments of one that isn't std's, and code under a `cfg` that nagz can't tell to be on \
             here; a block that ends in a function's call which gives a `Peekable` has a finding, and clippy has none there"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The answers in these tests are clippy 1.100.1's (2026-12-31), but for what `gap` says is missed.

    #[test]
    fn a_type_that_the_value_says_is_redundant() {
        let items = "struct S; struct G<T>(T);\n\
                     impl S { fn new() -> Self { S } fn n(&self) -> u32 { 1 } fn r(&self) -> &u32 { b } fn g<T>() -> u32 { 1 } fn s(&self) -> &str { b } }\n\
                     impl<T> G<T> { fn n(&self) -> u32 { 1 } }\n\
                     trait T { fn t(&self) -> u32; } impl T for S { fn t(&self) -> u32 { 1 } }\n\
                     fn n() -> u32 { 1 } fn s() -> String { b } fn g<T>() -> u32 { 1 } fn i(a: impl T) -> u32 { 1 } fn t() -> &'static str { b }\n\
                     async fn w() -> u32 { 1 }";
        let count = |body: &str| {
            let text = format!("{items}\nfn f(p: S, q: G<u8>, x: &str, y: String, v: Vec<u8>) {{\n{body}\n}}");
            places(Lint::RedundantTypeAnnotations, &text).len()
        };
        for body in [
            "let a: &str = \"a\";",
            "let a: Alias = \"a\";",
            "let a: &[u8; 1] = b\"a\";",
            "let a: u8 = b'a';",
            "let a: char = 'a';",
            "let a: bool = (true);",
            "let a: u8 = 1_u8;",
            "let a: f32 = 1f32;",
            "let a: u32 = u32::MAX;",
            "let a: u32 = <u32>::MAX;",
            "let a: u32 = u32::max_value();",
            "let a: u32 = n();",
            "let a: String = s();",
            "let a: std::string::String = s();",
            "let a: String = String::new();",
            "let a: S = S::new();",
            "let mut a: u32 = p.n();",
            "let a: &u32 = p.r();",
            "let a: usize = x.len();",
            "let a: String = x.to_uppercase();",
            "let a: bool = y.is_empty();",
            "assert!({ let a: &str = \"a\"; a.is_empty() });",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "let a = \"a\";",
            "let a: &[u8] = b\"a\";",
            "let a: u8 = 1;",
            "let a: f32 = 1.0;",
            "let a: i8 = -1i8;",
            "let a: u32 = std::u32::MAX;",
            "let a: u64 = u32::MAX as u64;",
            "let a: u32 = g::<u8>();",
            "let a: u32 = i(p);",
            "let a: &str = t();",
            "let a: &str = p.s();",
            "let a: u32 = S::g::<u8>();",
            "let a: u32 = p.t();",
            "let a: u32 = q.n();",
            "let a: u32 = w();",
            "let a: usize = v.len();",
            "let a: String = String::from(\"a\");",
            "let a: String = x.to_string();",
            "let a: String = x.replace(\"a\", \"b\");",
            "let a: Vec<u8> = Vec::new();",
            "let n = || 1; let a: u32 = n();",
            "let a: u32 = m!();",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        let text = "fn f() {\n    #[a] let a: &str = \"a\"; }";
        assert_eq!(found(Lint::RedundantTypeAnnotations, text), [(2, 10, "redundant type annotation".to_string())]);
        assert_eq!(places(Lint::RedundantTypeAnnotations, "mod m { fn n() -> u8 { 1 } }\nfn f() { let a: u8 = n(); }"), []);
    }

    #[test]
    fn a_number_that_is_always_cast_is_found() {
        let items = "struct S; struct N(i32); struct G<T>(T);\nimpl S { fn n(&self, a: i32) {} fn g<T>(&self, a: T) {} }\n\
                     fn n(a: i32) -> i32 { a } fn g<T>(a: T) -> T { a } fn i(a: impl T) {} fn m() -> u8 { 1 }";
        let count = |body: &str| {
            let text = format!("{items}\nfn f(p: S, v: Vec<i32>, o: Option<u32>) {{\n{body}\n}}");
            places(Lint::NeedlessTypeCast, &text).len()
        };
        for body in [
            "let a: u8 = 1; a as i32",
            "let a: u8 = 1 + 2; a as i32;",
            "let a: i8 = -1; a as i32;",
            "let a: u8 = (1); (a) as i32;",
            "let a: u8 = 1; a as char;",
            "let a: u8 = m(); a as i32 + a as i32;",
            "let a: u8 = if b { 1 } else { m() }; a as i32 + a as i32;",
            "let a: usize = v.len(); a as i32 + a as i32;",
            "let a: u8 = 1; n(a as i32);",
            "let a: u8 = 1; N(a as i32);",
            "let a: u8 = 1; u64::from(a as u32);",
            "let a: u8 = 1; std::process::exit(a as i32);",
            "let a: u8 = 1; v.push(a as i32);",
            "let a: u8 = 1; p.n(a as i32);",
            "let a: u8 = 1; o.unwrap_or(a as u32);",
            "let a: u8 = 1; (a as i32).max(1);",
            "let a: u8 = 1; g(|| a as i32);",
            "let a: u8 = 1; g(S { b: a as i32 });",
            "let a: u8 = 1; v[a as usize];",
            "let a: u8 = 1; a as i32; let a = 2; g(a);",
            "let a: u8 = 1; { let a = 2; g(a); } a as i32;",
            "let mut a: u8 = 1; a as i32;",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "let a: u8 = 1;",
            "let a = 1u8; a as i32;",
            "let a: u8 = 1; a as u8;",
            "let a: u8 = 1; a as i32; a as u32;",
            "let a: u8 = 1; a as i32; a;",
            "let mut a: u8 = 1; a as i32; a += 1;",
            "let a: u8 = 1u8; a as i32;",
            "let a: u8 = m(); a as i32;",
            "let a: u8 = g(1); a as i32 + a as i32;",
            "let a: u8 = if b { 1 } else { g(1) }; a as i32 + a as i32;",
            "let a: u8 = unsafe { 1 }; a as i32 + a as i32;",
            "let a: u8 = 1; g(a as i32);",
            "let a: u8 = 1; i(a as i32);",
            "let a: u8 = 1; g(n(a as i32));",
            "let a: u8 = 1; Some(a as i32);",
            "let a: u8 = 1; G(a as i32);",
            "let a: u8 = 1; other(a as i32);",
            "let a: u8 = 1; p.g(a as i32);",
            "let a: u8 = 1; a as i32; println!(\"{a}\");",
            "let ref a: u8 = 1; a as i32;",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        let message = "this binding is defined as `u8` but is always cast to `i32`".to_string();
        assert_eq!(found(Lint::NeedlessTypeCast, "fn f() { let a: u8 = 1; a as i32; }"), [(1, 17, message)]);
        // The level is that of the function.
        let allowed = "#[allow(clippy::needless_type_cast)]";
        assert_eq!(places(Lint::NeedlessTypeCast, &format!("fn f() {{ {allowed}\nlet a: u8 = 1; a as i32; }}")).len(), 1);
        assert_eq!(places(Lint::NeedlessTypeCast, &format!("{allowed}\nfn f() {{ let a: u8 = 1; a as i32; }}")), []);
    }

    #[test]
    fn a_peekable_that_is_never_peeked_is_found() {
        let count = |body: &str| places(Lint::UnusedPeekable, &format!("fn f(v: V, w: W) {{\n{body}\n}}")).len();
        for body in [
            "let a = v.peekable(); w",
            "let mut a = v.peekable(); a.next();",
            "let a = v.peekable(); for x in a {}",
            "let mut a = v.peekable(); for x in &mut a {}",
            "let mut a = v.peekable(); a.by_ref().next();",
            "let a = v.peekable(); g(&a);",
            "let a = v.peekable(); w.zip(a);",
            "let a = v.peekable(); g(a.next());",
            "let a = v.peekable(); a;",
            "let a = v.peekable(); match b { 1 => a, _ => c }",
            "let a = (v.peekable()); 1",
            "let a = &mut v.peekable(); 1",
            "let a: Peekable<_> = w; 1",
            "let a = v.peekable(); { let a = v.peekable(); a.peek(); } 1",
        ] {
            assert_eq!(count(body), 1, "{body}");
        }
        for body in [
            "let a = v.peekable();",
            "let mut a = v.peekable(); a.peek();",
            "let mut a = v.peekable(); a.next_if(b);",
            "let mut a = v.peekable(); a.by_ref().peek();",
            "let mut a = v.peekable(); (&mut a).peek();",
            "let mut a = v.peekable(); || a.peek();",
            "let a = v.peekable(); g(a);",
            "let mut a = v.peekable(); g(&mut a);",
            "let a = v.peekable(); w.take_it(a);",
            "let a = v.peekable(); S { a };",
            "let a = v.peekable(); let b = a;",
            "let a = v.peekable(); a = b;",
            "let a = v.peekable(); return a;",
            "let a = v.peekable(); m!(a);",
            "let a = v.peekable(); a",
            "let a = v.peekable(); let b = v.peekable(); b.next(); &mut *b",
            "let a = v.peekable(); w.peekable()",
            "let a = &v.peekable(); 1",
            "let a = v.peekable(1); 1",
        ] {
            assert_eq!(count(body), 0, "{body}");
        }
        let message = "`peek` never called on `Peekable` iterator".to_string();
        assert_eq!(found(Lint::UnusedPeekable, "fn f() { let mut a = v.peekable(); 1 }"), [(1, 18, message)]);
        assert_eq!(places(Lint::UnusedPeekable, "use futures::StreamExt;\nfn f() { let a = v.peekable(); 1 }"), []);
        assert_eq!(places(Lint::UnusedPeekable, "impl S { fn peekable(self) {} }\nfn f() { let a = v.peekable(); 1 }"), []);
    }

    /// With four times as many of each, the steps grow by about four: by sixteen if each variable looks at the whole block.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 5] = [
            ("numbers of one name", |n| "let a: u8 = 1; g(a as i32); ".repeat(n)),
            ("numbers of many names", |n| (0..n).map(|i| format!("let a{i}: u8 = 1; g(a{i} as i32); ")).collect()),
            ("one that is cast often", |n| format!("let a: u8 = 1; {}", "a as i32; ".repeat(n))),
            ("iterators", |n| (0..n).map(|i| format!("let a{i} = v.peekable(); a{i}.next(); ")).collect()),
            ("one that is asked often", |n| format!("let a = v.peekable(); {}", "a.next(); ".repeat(n))),
        ];
        let mut config = crate::Config::default();
        for lint in super::LINTS {
            config.set(*lint, crate::Level::Warn);
        }
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = format!("fn g(a: i32) {{}} fn f(v: V) {{ {} }}", input(n));
                crate::work::steps(|| drop(crate::lint_source(&text, &config)))
            });
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
