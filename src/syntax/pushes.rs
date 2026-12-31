//! Lints on a value that is made in one statement and changed in the next, and on what is pushed onto one: `useless_let_if_seq` of clippy's `nursery`,
//! `pathbuf_init_then_push` of its `restriction` group, `path_buf_push_overwrite` of `nursery` and `format_push_string` of `pedantic`.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass. The last three ask for a `PathBuf` or a `String`: the types
//! are read where they are written ([`super::options::ty`]). `useless_let_if_seq` leaves alone what has a cell in it, which [`Cells`] looks for.

use super::arguments::{OwnMacros, is_std};
use super::constructs::is_checked;
use super::flow::peel_parens;
use super::options::facts::{Facts, facts};
use super::options::ty::{Cx, Ty};
use super::scan::{Demand, wanted};
use super::scope::{Own, own as named};
use super::usages::late_start;
use super::{Place, Sink, bare};
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasArgList, HasGenericArgs, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::rc::Rc;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::FormatPushString, Lint::PathBufPushOverwrite, Lint::PathbufInitThenPush, Lint::UselessLetIfSeq];

const ANY: Demand = Demand::of(LINTS);
const ON_STATEMENTS: Demand = Demand::of(&[Lint::PathbufInitThenPush, Lint::UselessLetIfSeq]);
const ON_CALLS: Demand = Demand::of(&[Lint::FormatPushString, Lint::PathBufPushOverwrite]);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::BIN_EXPR | K::METHOD_CALL_EXPR | K::STMT_LIST)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    if !ANY.is_there() {
        return;
    }
    match node.kind() {
        K::STMT_LIST if ON_STATEMENTS.is_there() => statements(node, config, outside, sink),
        K::BIN_EXPR | K::METHOD_CALL_EXPR if ON_CALLS.is_there() => {
            let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
                if is_checked(at, config, outside) {
                    sink(lint, at, start, message);
                }
            };
            if node.kind() == K::METHOD_CALL_EXPR {
                call(node, own, outside, sink);
            } else if wanted(Lint::FormatPushString) {
                added(node, own, outside, sink);
            }
        }
        _ => {}
    }
}

/// Can the token have one of these lints find something in the arguments of a macro of std's?
/// `last` is the kind of the token before it.
pub(super) fn may_matter(kind: SyntaxKind, text: &str, last: SyntaxKind) -> bool {
    match kind {
        // `+=`.
        SyntaxKind::EQ => last == SyntaxKind::PLUS && wanted(Lint::FormatPushString),
        SyntaxKind::LET_KW => ON_STATEMENTS.is_there(),
        SyntaxKind::IDENT => match bare(text) {
            "push" => wanted(Lint::PathBufPushOverwrite) || wanted(Lint::PathbufInitThenPush),
            "push_str" => wanted(Lint::FormatPushString),
            _ => false,
        },
        _ => false,
    }
}

/// Is one of the lints that [`may_matter`] is for on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

/// Is there a `let` or an assignment before an `if` or a call of a method in the statements `node`? It reads the green tree: most blocks have none,
/// and this makes no node of them.
fn may_have_a_pair(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let mut sets = false;
    counted(node.green().children()).any(|child| {
        let NodeOrToken::Node(child) = child else { return false };
        let mut kind = SyntaxKind::from(child.kind().0);
        if kind == K::EXPR_STMT {
            let mut inner = child.children().filter_map(NodeOrToken::into_node).map(|n| SyntaxKind::from(n.kind().0));
            // After its attributes. A lone `;` has nothing, and is no statement.
            let Some(first) = inner.find(|k| *k != K::ATTR) else { return false };
            kind = first;
        }
        let found = sets && matches!(kind, K::IF_EXPR | K::METHOD_CALL_EXPR | K::PAREN_EXPR);
        sets = matches!(kind, K::BIN_EXPR | K::LET_STMT | K::PAREN_EXPR);
        found
    })
}

/// The two lints on a statement and the one after it.
fn statements(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !may_have_a_pair(node) {
        return;
    }
    let Some(list) = ast::StmtList::cast(node.clone()) else { return };
    let mut before: Option<ast::Stmt> = None;
    let is_there = |a: &SyntaxNode, b: &SyntaxNode| is_checked(a, config, outside) && is_checked(b, config, outside);
    for statement in counted(list.statements()) {
        // A lone `;` is no statement.
        if matches!(&statement, ast::Stmt::ExprStmt(s) if s.expr().is_none()) {
            continue;
        }
        if let (Some(first), ast::Stmt::ExprStmt(next)) = (&before, &statement)
            && let Some(expr) = next.expr()
        {
            match (first, &expr) {
                (ast::Stmt::LetStmt(first), ast::Expr::IfExpr(e)) if next.semicolon_token().is_none() => {
                    if wanted(Lint::UselessLetIfSeq) && is_let_and_if(first, e, outside) && is_there(first.syntax(), next.syntax()) {
                        sink(Lint::UselessLetIfSeq, first.syntax(), head_start(first.syntax()), IS_AN_EXPRESSION.into());
                    }
                }
                (first, _) => {
                    if wanted(Lint::PathbufInitThenPush)
                        && is_init_and_push(first, expr, outside)
                        && is_there(first.syntax(), next.syntax())
                        && !has_cfg(first.syntax(), next.syntax())
                    {
                        // The levels are those of the block: clippy hasn't gone into the statement yet.
                        let start = head_start(first.syntax());
                        sink(Lint::PathbufInitThenPush, node, start, "calls to `push` immediately after creation".into());
                    }
                }
            }
        }
        before = Some(statement);
    }
    if let (Some(ast::Stmt::LetStmt(first)), Some(ast::Expr::IfExpr(e))) = (&before, list.tail_expr())
        && wanted(Lint::UselessLetIfSeq)
        && is_let_and_if(first, &e, outside)
        && is_there(first.syntax(), e.syntax())
    {
        sink(Lint::UselessLetIfSeq, first.syntax(), head_start(first.syntax()), IS_AN_EXPRESSION.into());
    }
}

const IS_AN_EXPRESSION: &str = "`if _ { .. } else { .. }` is an expression";

/// The name that `pat` binds, when that is all that it does.
fn binding(pat: Option<ast::Pat>) -> Option<(String, bool)> {
    let ast::Pat::IdentPat(pat) = pat? else { return None };
    if pat.pat().is_some() {
        return None;
    }
    Some((bare(pat.name()?.text()).to_string(), pat.mut_token().is_some() && pat.ref_token().is_none()))
}

/// The local or the item that `e` is the name of.
fn name_of(e: ast::Expr) -> Option<String> {
    let ast::Expr::PathExpr(p) = peel_parens(e) else { return None };
    let path = p.path().filter(|p| p.qualifier().is_none())?;
    path.segment()?.name_ref().map(|n| bare(n.text()).to_string())
}

/// `let mut a = 1; if b { a = 2; }`.
fn is_let_and_if(first: &ast::LetStmt, e: &ast::IfExpr, outside: Option<&Place<'_>>) -> bool {
    let Some((name, _)) = binding(first.pat()) else { return false };
    let (Some(condition), Some(then)) = (e.condition(), e.then_branch()) else { return false };
    let Some(value) = last_assignment(&then, &name) else { return false };
    if is_used(condition.syntax(), &name) || is_used(value.syntax(), &name) || is_bound_by(condition, &name) {
        return false;
    }
    let default = match e.else_branch() {
        None => first.initializer(),
        Some(ast::ElseBranch::Block(other)) => last_assignment(&other, &name).or_else(|| first.initializer()),
        Some(ast::ElseBranch::IfExpr(_)) => None,
    };
    let Some(default) = default else { return false };
    let cells = Cells { facts: facts(first.syntax(), outside) };
    match first.ty() {
        Some(ty) => !cells.is_in(&ty, DEEPEST),
        None => !cells.is_in_value(&default, DEEPEST) && !cells.is_in_value(&value, DEEPEST),
    }
}

/// What the block `block` sets `name` to as the last that it does, when nothing in it reads or names `name` before.
fn last_assignment(block: &ast::BlockExpr, name: &str) -> Option<ast::Expr> {
    let list = block.stmt_list()?;
    if list.tail_expr().is_some() {
        return None;
    }
    let mut all: Vec<ast::Stmt> = counted(list.statements()).collect();
    let ast::Stmt::ExprStmt(last) = all.pop()? else { return None };
    last.semicolon_token()?;
    let ast::Expr::BinExpr(set) = peel_parens(last.expr()?) else { return None };
    if set.op_kind() != Some(ast::BinaryOp::Assignment { op: None }) || name_of(set.lhs()?)? != name {
        return None;
    }
    let is_free = all.iter().all(|s| {
        let binds = matches!(s, ast::Stmt::LetStmt(l) if l.pat().is_some_and(|p| super::scan::has_ident(p.syntax(), name)));
        !binds && !is_used(s.syntax(), name)
    });
    is_free.then(|| set.rhs())?
}

/// Does a `let` of the condition `e` bind `name`, so that the block after it has another local by that name?
fn is_bound_by(e: ast::Expr, name: &str) -> bool {
    let mut todo = vec![e];
    while let Some(e) = todo.pop() {
        crate::work::step(1);
        match e {
            ast::Expr::LetExpr(l) => {
                let mut patterns = l.pat().into_iter().flat_map(|p| p.syntax().descendants()).filter_map(ast::IdentPat::cast);
                if patterns.any(|p| p.name().is_some_and(|n| bare(n.text()) == name)) {
                    return true;
                }
            }
            // `let a = b && let c = d`.
            ast::Expr::BinExpr(b) => todo.extend([b.lhs(), b.rhs()].into_iter().flatten()),
            _ => {}
        }
    }
    false
}

/// Is the local `name` in `node`, in the arguments of a macro too?
fn is_used(node: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind as K;
    counted(node.descendants_with_tokens()).filter_map(NodeOrToken::into_token).any(|token| match token.kind() {
        K::IDENT if bare(token.text()) == name => {
            let Some(parent) = token.parent() else { return false };
            if parent.kind() == K::TOKEN_TREE {
                let dot = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).find(|t| !t.kind().is_trivia());
                // `a.name`, but not `a..name`.
                return dot.is_none_or(|dot| dot.kind() != K::DOT || dot.prev_token().is_some_and(|before| before.kind() == K::DOT));
            }
            let path = parent.parent().filter(|s| s.kind() == K::PATH_SEGMENT).and_then(|s| s.parent()).and_then(ast::Path::cast);
            path.is_some_and(|p| p.qualifier().is_none() && p.syntax().parent().is_some_and(|e| e.kind() == K::PATH_EXPR))
        }
        // `{name}` in what is printed.
        K::STRING if token.parent().is_some_and(|p| p.kind() == K::TOKEN_TREE) => {
            ast::String::cast(token.clone()).is_some_and(|s| super::arguments::names_in_format(s.text()).iter().any(|n| n == name))
        }
        _ => false,
    })
}

/// How many types in types [`Cells`] looks into.
const DEEPEST: u32 = 8;

/// Looks for what can be changed through a shared reference, as far as a type is written in the file: clippy asks rustc whether the type is `Freeze`.
struct Cells {
    facts: Rc<Facts>,
}

impl Cells {
    /// Is there a cell in a value of `ty` itself, not behind a pointer? A parameter's may have one.
    fn is_in(&self, ty: &ast::Type, depth: u32) -> bool {
        let Some(depth) = depth.checked_sub(1) else { return false };
        crate::work::step(1);
        match ty {
            ast::Type::ParenType(t) => t.ty().is_some_and(|t| self.is_in(&t, depth)),
            ast::Type::ArrayType(t) => t.ty().is_some_and(|t| self.is_in(&t, depth)),
            ast::Type::TupleType(t) => t.fields().any(|t| self.is_in(&t, depth)),
            ast::Type::PathType(t) => t.path().is_some_and(|p| self.is_named(&p, depth)),
            _ => false,
        }
    }

    /// [`Cells::is_in`] for a type by its path.
    fn is_named(&self, path: &ast::Path, depth: u32) -> bool {
        let Some(segment) = path.segment() else { return false };
        let Some(name) = segment.name_ref().map(|n| bare(n.text()).to_string()) else { return false };
        let first = path.first_segment().and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string());
        if first.is_some_and(|first| matches!(named(&first, path.syntax()), Own::Parameter)) {
            return true;
        }
        if let Some(adt) = self.facts.adt(&name) {
            let fields = adt.descendants().filter(|n| matches!(n.kind(), SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD));
            return counted(fields).filter_map(|f| f.children().find_map(ast::Type::cast)).any(|t| self.is_in(&t, depth));
        }
        if self.facts.declares(&name) {
            return false;
        }
        match name.as_str() {
            "Barrier" | "Cell" | "Condvar" | "LazyCell" | "LazyLock" | "Mutex" | "Once" | "OnceCell" | "OnceLock" | "RefCell"
            | "RwLock" | "UnsafeCell" => true,
            "Cow" | "ManuallyDrop" | "MaybeUninit" | "Option" | "Pin" | "Result" | "Reverse" | "Wrapping" => {
                let arguments = segment.generic_arg_list().into_iter().flat_map(|l| l.generic_args());
                arguments.filter_map(|a| if let ast::GenericArg::TypeArg(a) = a { a.ty() } else { None }).any(|t| self.is_in(&t, depth))
            }
            name => name.starts_with("Atomic"),
        }
    }

    /// Is there a cell in the value of `e`, by what makes it or by the type of the parameter that it is?
    fn is_in_value(&self, e: &ast::Expr, depth: u32) -> bool {
        let Some(depth) = depth.checked_sub(1) else { return false };
        crate::work::step(1);
        match e {
            ast::Expr::ParenExpr(e) => e.expr().is_some_and(|e| self.is_in_value(&e, depth)),
            ast::Expr::TupleExpr(e) => e.fields().any(|e| self.is_in_value(&e, depth)),
            ast::Expr::ArrayExpr(a) => a.exprs().next().is_some_and(|e| self.is_in_value(&e, depth)),
            ast::Expr::RecordExpr(r) => r.path().is_some_and(|p| self.is_named(&p, depth)),
            ast::Expr::CallExpr(c) => {
                let Some(ast::Expr::PathExpr(callee)) = c.expr().map(peel_parens) else { return false };
                let Some(path) = callee.path() else { return false };
                let last = path.segment().and_then(|s| s.name_ref()).map_or_default(|n| n.text().to_string());
                if matches!(last.as_str(), "Err" | "Ok" | "Some") {
                    return c.arg_list().and_then(|l| l.args().next()).is_some_and(|e| self.is_in_value(&e, depth));
                }
                // `Cell::new(1)`, and `S(1)`.
                match path.qualifier() {
                    Some(of) => self.is_named(&of, depth),
                    None => last.starts_with(char::is_uppercase) && self.is_named(&path, depth),
                }
            }
            ast::Expr::PathExpr(p) => {
                let Some(name) = name_of(e.clone()) else { return false };
                let function = p.syntax().ancestors().find_map(ast::Fn::cast);
                let parameters = function.and_then(|f| f.param_list()).into_iter().flat_map(|l| l.params());
                let ty = parameters.filter(|p| binding(p.pat()).is_some_and(|(n, _)| n == name)).find_map(|p| p.ty());
                ty.is_some_and(|t| self.is_in(&t, depth))
            }
            _ => false,
        }
    }
}

/// `let mut a = PathBuf::new(); a.push("b");`, and `a = PathBuf::new(); a.push("b");`.
fn is_init_and_push(first: &ast::Stmt, next: ast::Expr, outside: Option<&Place<'_>>) -> bool {
    let ast::Expr::MethodCallExpr(push) = peel_parens(next) else { return false };
    let is_push = push.name_ref().is_some_and(|n| bare(n.text()) == "push") && push.arg_list().is_some_and(|l| l.args().count() == 1);
    let Some(receiver) = push.receiver().filter(|_| is_push) else { return false };
    let Some(name) = name_of(receiver.clone()) else { return false };
    let (set, value) = match first {
        ast::Stmt::LetStmt(l) => match (binding(l.pat()), l.initializer()) {
            (Some((set, true)), Some(value)) => (set, value),
            _ => return false,
        },
        ast::Stmt::ExprStmt(s) => {
            let Some(ast::Expr::BinExpr(b)) = s.expr().map(peel_parens) else { return false };
            let is_set = b.op_kind() == Some(ast::BinaryOp::Assignment { op: None });
            match (b.lhs().filter(|_| is_set).and_then(name_of), b.rhs()) {
                (Some(set), Some(value)) => (set, value),
                _ => return false,
            }
        }
        ast::Stmt::Item(_) => return false,
    };
    if set != name || has_block(value.syntax()) {
        return false;
    }
    let cx = Cx::new(push.syntax(), outside);
    match cx.expr(&receiver) {
        Ty::PathBuf => true,
        // `let mut a; a = PathBuf::new();`.
        Ty::Unknown => matches!(first, ast::Stmt::ExprStmt(_)) && Cx::new(value.syntax(), outside).expr(&value) == Ty::PathBuf,
        _ => false,
    }
}

/// Is there a block in `node`, in a closure or in what a macro of std's writes too? Clippy forgets the statement before it there.
fn has_block(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    counted(node.descendants()).any(|n| match n.kind() {
        K::BLOCK_EXPR | K::AWAIT_EXPR => true,
        K::MACRO_CALL => {
            let name = ast::MacroCall::cast(n.clone()).and_then(|c| c.path()?.segment()?.name_ref());
            let has_none = |name: &str| matches!(name, "concat" | "env" | "file" | "include_str" | "module_path" | "stringify" | "vec");
            n.text().contains_char('{') || !name.is_some_and(|n| has_none(bare(n.text())))
        }
        _ => false,
    })
}

/// Is there a `#[cfg` from what `first` starts with, after its attributes, to the end of `last`?
fn has_cfg(first: &SyntaxNode, last: &SyntaxNode) -> bool {
    let start = head_start(first);
    let tokens = std::iter::successors(first.first_token(), SyntaxToken::next_token)
        .take_while(|t| t.text_range().end() <= last.text_range().end())
        .filter(|t| t.text_range().start() >= start && !t.kind().is_trivia());
    let mut before = (SyntaxKind::EOF, SyntaxKind::EOF);
    counted(tokens).any(|t| {
        let found = before == (SyntaxKind::POUND, SyntaxKind::L_BRACK) && t.text() == "cfg";
        before = (before.1, t.kind());
        found
    })
}

/// `a.push("/b")` and `a.push_str(&format!("b"))`.
fn call(node: &SyntaxNode, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let is_one = |name: &str| match bare(name) {
        "push" => wanted(Lint::PathBufPushOverwrite),
        "push_str" => wanted(Lint::FormatPushString),
        _ => false,
    };
    if !super::calls::ends_in(node, Some(SyntaxKind::NAME_REF), is_one) {
        return;
    }
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return };
    let (Some(receiver), Some(name)) = (call.receiver(), call.name_ref()) else { return };
    let mut arguments = call.arg_list().into_iter().flat_map(|l| l.args());
    let (Some(argument), None) = (arguments.next(), arguments.next()) else { return };
    let argument = peel_parens(argument);
    if bare(name.text()) == "push_str" {
        if has_format(argument, own) && is_string(node, &receiver, "push_str", outside) {
            sink(Lint::FormatPushString, node, late_start(node), IS_FORMATTED.into());
        }
        return;
    }
    let ast::Expr::Literal(literal) = &argument else { return };
    let ast::LiteralKind::String(text) = literal.kind() else { return };
    if text.value().is_ok_and(|t| t.starts_with('/')) && pointed_to(Cx::new(node, outside).expr(&receiver)) == Ty::PathBuf {
        let message = "calling `push` with '/' or '\\' (file system root) will overwrite the previous path definition";
        sink(Lint::PathBufPushOverwrite, node, argument.syntax().text_range().start(), message.into());
    }
}

/// `a += &format!("b")`.
fn added(node: &SyntaxNode, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !super::calls::has_a(node, SyntaxKind::PLUSEQ) {
        return;
    }
    let Some(e) = ast::BinExpr::cast(node.clone()) else { return };
    if e.op_kind() != Some(ast::BinaryOp::Assignment { op: Some(ast::ArithOp::Add) }) {
        return;
    }
    let (Some(to), Some(what)) = (e.lhs(), e.rhs()) else { return };
    if has_format(what, own) && is_string(node, &to, "add_assign", outside) {
        sink(Lint::FormatPushString, node, late_start(node), IS_FORMATTED.into());
    }
}

const IS_FORMATTED: &str = "`format!(..)` appended to existing `String`";

/// What a value of the type `ty` is or points to.
fn pointed_to(ty: Ty) -> Ty {
    let mut at = ty;
    while let Ty::Ref(inner, _) | Ty::Owner(inner, _) = at {
        at = *inner;
    }
    at
}

/// Is `e` a `String`, or something that isn't known and gets text by `method`, which the file has none of?
fn is_string(node: &SyntaxNode, e: &ast::Expr, method: &str, outside: Option<&Place<'_>>) -> bool {
    let cx = Cx::new(node, outside);
    match cx.expr(e) {
        Ty::Unknown => name_of(e.clone()).is_none_or(|n| n != "self") && !cx.facts.defs.contains_key(method),
        // `+=` doesn't look through a pointer.
        Ty::Owner(..) if method == "add_assign" => false,
        ty => pointed_to(ty) == Ty::String,
    }
}

/// Is `e` a `format!`, or does it come to one in a branch?
fn has_format(e: ast::Expr, own: &OwnMacros<'_>) -> bool {
    let mut todo = vec![e];
    while let Some(e) = todo.pop() {
        crate::work::step(1);
        match e {
            ast::Expr::ParenExpr(p) => todo.extend(p.expr()),
            ast::Expr::RefExpr(r) => todo.extend(r.expr()),
            // What is before the value of the block doesn't matter to clippy, nor does `unsafe`.
            ast::Expr::BlockExpr(b) => {
                let is_plain =
                    b.async_token().is_none() && b.const_token().is_none() && b.gen_token().is_none() && b.try_block_modifier().is_none();
                todo.extend(b.stmt_list().filter(|_| is_plain).and_then(|l| l.tail_expr()));
            }
            ast::Expr::IfExpr(e) => {
                todo.extend(e.then_branch().map(ast::Expr::BlockExpr));
                todo.extend(e.else_branch().map(|other| match other {
                    ast::ElseBranch::Block(b) => ast::Expr::BlockExpr(b),
                    ast::ElseBranch::IfExpr(e) => ast::Expr::IfExpr(e),
                }));
            }
            ast::Expr::MatchExpr(m) => todo.extend(m.match_arm_list().into_iter().flat_map(|l| l.arms()).filter_map(|a| a.expr())),
            ast::Expr::MacroExpr(m) => {
                let Some(call) = m.macro_call() else { continue };
                let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref());
                if name.is_some_and(|n| bare(n.text()) == "format") && is_std(&call, own) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::UselessLetIfSeq => {
            "a value with a cell in it (`Cell`, `Mutex`, an atomic number, a type parameter's), which clippy leaves alone, is reported where neither the type of the `let`, what makes the value nor \
             the type of the parameter that it is shows it; a name that a macro's arguments have and that isn't the local; code under a `cfg` that nagz can't tell to be on here; code that a macro writes, \
             which clippy reports, or that is in the arguments of a macro that isn't std's"
        }
        Lint::FormatPushString => {
            "`push_str` and `+=` on something whose type isn't written are taken for a `String`'s unless the file has a `push_str` or an `add_assign`: those of a type of another file or \
             crate are reported; one on `self` is missed where the type isn't seen to be a `String`; code under a `cfg` that nagz can't tell to be on here; code that a macro writes, which clippy \
             reports, or that is in the arguments of a macro that isn't std's"
        }
        _ => {
            "a path whose type isn't written: nagz knows what `PathBuf`'s own functions, `join` and the like and those of `std::env` give, a written type and the functions and fields of the \
             file; `to_path_buf` on something whose type isn't written is taken for std's unless the file has one: what a `Utf8Path` of camino gives is reported; code under a \
             `cfg` that nagz can't tell to be on here; code that a macro writes or that is in the arguments of a macro that isn't std's"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::{Config, Level, Lint, lint_source};

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    const NONE: [u32; 0] = [];

    /// The columns of `lint` in a function's `body`, from the body's start.
    fn columns(lint: Lint, body: &str) -> Vec<u32> {
        let text = format!("use std::path::{{Path, PathBuf}};\nfn f(x: &Path, s: &mut String, c: &Cell<u8>, t: T) {{\n{body}\n}}");
        places(lint, &text).into_iter().map(|(_, column)| column).collect()
    }

    #[test]
    fn a_let_and_the_if_that_sets_it_are_found() {
        let columns = |body: &str| columns(Lint::UselessLetIfSeq, body);
        for body in [
            "let mut a = 1; if b { a = 2; }",
            "let a; if b { a = 1; } else { a = 2; } c();",
            "let mut a = 1; if b { c(); a = 2; } else { d(); }",
            "let mut a = 1; if let Some(b) = c { (a) = b.a; }",
            "let mut a = 1;; if b { a = 2; }",
            "let mut a = c; if b { a = c; }",
            "let mut a = vec![Cell::new(1)]; if b { a = d; }",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        assert_eq!(columns("vec![{ let mut a = 1; if b { a = 2; } a }];"), [8]);
        for body in [
            "let mut a = 1; if a == 1 { a = 2; }",
            "let mut a = 1; if b { a = a + 1; }",
            "let mut a = 1; if b { c(a); a = 2; }",
            "let mut a = 1; if b { println!(\"{a}\"); a = 2; }",
            "let mut a = 1; if b { println!(\"{}\", a); a = 2; }",
            "let mut a = 1; if b { let a; a = 2; }",
            "let mut a = 1; if b { a += 2; }",
            "let mut a = 1; if b { a = 2 }",
            "let mut a = 1; if b { a = 2; };",
            "let mut a = 1; if b { a = 2; c(); }",
            "let mut a = 1; c(); if b { a = 2; }",
            "let a; if b { a = 1; } else if c { a = 2; } else { a = 3; }",
            "let a; if b { a = 1; } else { return; }",
            "let (mut a, c) = d; if b { a = 1; }",
            "let mut a = 1; if b { c = 2; }",
            "let mut a = 1; if b { c.a = 2; }",
            "let mut a = 1; if let Some(mut a) = b { a = 2; }",
            "let mut a = 1; if b && let S { a, .. } = c { a = 2; }",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn a_value_with_a_cell_in_it_stays() {
        let columns = |body: &str| columns(Lint::UselessLetIfSeq, body);
        for (of, count) in [
            ("a = Cell::new(1)", 0),
            ("a: AtomicBool = d", 0),
            ("a: Option<(u8, RefCell<u8>)> = None", 0),
            ("a = Some(Mutex::new(1))", 0),
            ("a: &Cell<u8> = c", 1),
            ("a = c", 1),
            ("a: Rc<Cell<u8>> = d", 1),
        ] {
            assert_eq!(columns(&format!("let mut {of}; if b {{ a = d; }}")).len(), count, "{of}");
        }
        let count = |text: &str| places(Lint::UselessLetIfSeq, text).len();
        assert_eq!(count("fn f<T>(x: T, y: T) { let mut a = x; if b { a = y; } }"), 0);
        assert_eq!(count("struct S { a: Cell<u8> } fn f(x: S) { let mut a = x; if b { a = y; } }"), 0);
        assert_eq!(count("struct S { a: Box<S> } fn f(x: S) { let mut a = x; if b { a = y; } }"), 1);
        // It has itself in it, which is no Rust and still ends.
        assert_eq!(count("struct S { a: S } fn f(x: S) { let mut a = x; if b { a = y; } }"), 1);
    }

    #[test]
    fn a_path_that_is_made_and_pushed_onto_is_found() {
        let columns = |body: &str| columns(Lint::PathbufInitThenPush, body);
        for body in [
            "let mut a = PathBuf::new(); a.push(b);",
            "let mut a: PathBuf = b; (a).push(\"b\");",
            "let mut a = x.join(\"a\"); a.push(b);",
            "let mut a = std::env::current_dir()?; a.push(b);",
            "let mut a = b.c().to_path_buf(); a.push(b);",
            "let mut a = match b { 1 => c, _ => PathBuf::new() }; a.push(b);",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        assert_eq!(columns("let mut a; a = PathBuf::new(); a.push(b);"), [12]);
        for body in [
            "let mut a = PathBuf::new(); a.push(b)",
            "let mut a = PathBuf::new(); b(); a.push(b);",
            "let mut a = PathBuf::new(); a.pop();",
            "let mut a = PathBuf::new(); b.push(c);",
            "let mut a = PathBuf::new(); a.push(b, c);",
            "let mut a = { PathBuf::new() }; a.push(b);",
            "let mut a = PathBuf::from(format!(\"b\")); a.push(b);",
            "let mut a = PathBuf::new(); #[cfg(all())] a.push(b);",
            "let mut a = Vec::new(); a.push(b);",
            "let mut a: Own = b; a.push(b);",
            "let a = PathBuf::new(); a.push(b);",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn a_root_that_is_pushed_onto_a_path_is_found() {
        let columns = |body: &str| columns(Lint::PathBufPushOverwrite, body);
        assert_eq!(columns("let mut a = PathBuf::new(); a.push(\"/b\"); a.push(r\"/b\");"), [36, 50]);
        assert_eq!(columns("x.to_path_buf().push((\"/\"));"), [23]);
        for body in [
            "let mut a = PathBuf::new(); a.push(\"b\");",
            "let mut a = PathBuf::new(); a.push(&\"/b\");",
            "a.push(\"/b\");",
            "let mut a = Vec::new(); a.push(\"/b\");",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
    }

    #[test]
    fn a_format_that_is_added_to_a_string_is_found() {
        let columns = |body: &str| columns(Lint::FormatPushString, body);
        for body in [
            "s.push_str(&format!(\"a\"));",
            "*s += &format!(\"a\");",
            "a.b.push_str(&std::format!(\"a\"));",
            "s.push_str(&{ b(); format!(\"a\") });",
            "s.push_str(&unsafe { format!(\"a\") });",
            "s.push_str(match b { 1 => c, _ => if d { e } else { &format!(\"a\") } });",
        ] {
            assert_eq!(columns(body), [1], "{body}");
        }
        for body in [
            "s.push_str(b);",
            "s.push_str(&b(format!(\"a\")));",
            "s.push_str(format!(\"a\").as_str());",
            "s.push_str(&async { format!(\"a\") });",
            "s.push(&format!(\"a\"));",
            "s -= &format!(\"a\");",
            "x.push_str(&format!(\"a\"));",
        ] {
            assert_eq!(columns(body), NONE, "{body}");
        }
        // Which `push_str` it is isn't known, and here it is.
        let own = "struct S;\nimpl S { fn push_str(&mut self, a: &str) { self.push_str(&format!(\"a\")); } }\n";
        assert_eq!(places(Lint::FormatPushString, &format!("{own}fn f() {{ a().push_str(&format!(\"a\")); }}")), []);
        assert_eq!(places(Lint::FormatPushString, &format!("{own}fn f(a: String) {{ a.push_str(&format!(\"a\")); }}")), [(3, 19)]);
        let own = "macro_rules! format { () => { 1 } }\n";
        assert_eq!(places(Lint::FormatPushString, &format!("{own}fn f(a: String) {{ a.push_str(&format!()); }}")), []);
    }

    /// Twice the code takes about twice the work.
    #[test]
    fn the_steps_grow_with_the_size() {
        let mut config = Config::default();
        for &lint in super::LINTS {
            config.set(lint, Level::Warn);
        }
        let texts: [fn(usize) -> String; 4] = [
            |n| format!("fn f() {{ {} }}", "let mut a = 1; if b { a = 2; }".repeat(n)),
            |n| format!("fn f() {{ let mut a = 1; if b {{ {} a = 2; }} }}", "c();".repeat(n)),
            |n| format!("fn f(a: PathBuf) {{ {} }}", "a.push(\"/a\");".repeat(n)),
            |n| format!("fn f(a: String) {{ {} }}", "a.push_str(&format!(\"a\"));".repeat(n)),
        ];
        for text in texts {
            let steps = |n: usize| crate::work::steps(|| drop(lint_source(&text(n), &config)));
            assert!(steps(400) < 5 * steps(100), "{}", &text(1));
        }
    }
}
