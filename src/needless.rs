//! `needless_bool` and `needless_range_loop`, ported from clippy 1.100's
//! `needless_bool.rs` and `loops/needless_range_loop.rs` as far as syntax and names reach.

use crate::Lint;
use crate::syntax::arguments::{self, OwnMacros};
use ra_ap_syntax::ast::{self, HasArgList, HasGenericArgs, HasLoopBody, HasName, RangeItem};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxKind, SyntaxNode};
use std::collections::HashSet;

type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, String) + 'a;

/// A block HIR would call a plain block: not `unsafe`, `async`, `const` or `try`.
fn plain(b: &ast::BlockExpr) -> bool {
    b.unsafe_token().is_none() && b.async_token().is_none() && b.const_token().is_none() && b.try_block_modifier().is_none()
}

/// HIR has no parentheses.
fn peel_parens(mut e: ast::Expr) -> ast::Expr {
    while let ast::Expr::ParenExpr(p) = &e {
        let Some(inner) = p.expr() else { break };
        e = inner;
    }
    e
}

/// clippy's `peel_blocks`, and with `with_stmt` its `peel_blocks_with_stmt`: a block with only a
/// tail, or (with `with_stmt`) only one expression statement, is its expression.
fn peel(e: ast::Expr, with_stmt: bool) -> ast::Expr {
    let mut e = peel_parens(e);
    loop {
        let ast::Expr::BlockExpr(b) = &e else { return e };
        if !plain(b) {
            return e;
        }
        let Some(list) = b.stmt_list() else { return e };
        let stmts: Vec<_> = list.statements().collect();
        let next = match (stmts.as_slice(), list.tail_expr()) {
            ([], Some(tail)) => tail,
            ([ast::Stmt::ExprStmt(s)], None) if with_stmt => match s.expr() {
                Some(inner) => inner,
                None => return e,
            },
            _ => return e,
        };
        e = peel_parens(next);
    }
}

fn bool_lit(e: &ast::Expr) -> Option<bool> {
    let ast::Expr::Literal(lit) = peel_parens(peel(e.clone(), false)) else { return None };
    match lit.kind() {
        ast::LiteralKind::Bool(b) => Some(b),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Bool(bool),
    RetBool(bool),
}

fn bool_block(e: &ast::Expr) -> Option<Value> {
    match peel(e.clone(), true) {
        ast::Expr::ReturnExpr(r) => Some(Value::RetBool(bool_lit(&r.expr()?)?)),
        _ => Some(Value::Bool(bool_lit(e)?)),
    }
}

/// `if let` and let chains aren't clippy's `higher::If`.
fn plain_if(i: &ast::IfExpr) -> bool {
    i.condition().is_some_and(|c| !c.syntax().descendants().any(|n| n.kind() == SyntaxKind::LET_EXPR))
}

fn has_comment(node: &SyntaxNode) -> bool {
    node.descendants_with_tokens().any(|t| t.kind() == SyntaxKind::COMMENT)
}

/// The first form: `if c { true } else { false }`, and the same with `return`s.
pub(crate) fn needless_bool_if(i: &ast::IfExpr, at: &mut Sink<'_>) {
    let (Some(then), Some(ast::ElseBranch::Block(other))) = (i.then_branch(), i.else_branch()) else { return };
    if !plain_if(i) || has_comment(i.syntax()) {
        return;
    }
    let (Some(a), Some(b)) = (bool_block(&ast::Expr::BlockExpr(then)), bool_block(&ast::Expr::BlockExpr(other))) else { return };
    let message = match (a, b) {
        (Value::RetBool(true), Value::RetBool(true)) | (Value::Bool(true), Value::Bool(true)) => {
            "this if-then-else expression will always return true"
        }
        (Value::RetBool(false), Value::RetBool(false)) | (Value::Bool(false), Value::Bool(false)) => {
            "this if-then-else expression will always return false"
        }
        (Value::RetBool(_), Value::RetBool(_)) | (Value::Bool(_), Value::Bool(_)) => "this if-then-else expression returns a bool literal",
        _ => return,
    };
    at(Lint::NeedlessBool, i.syntax(), message.into());
}

/// A bool literal, or a call of a constructor-looking path with one: `Ok(true)`.
fn bool_and_wrapper(e: &ast::Expr) -> Option<(Option<String>, bool)> {
    let e = peel(e.clone(), false);
    if let Some(v) = bool_lit(&e) {
        return Some((None, v));
    }
    let ast::Expr::CallExpr(call) = e else { return None };
    let args: Vec<_> = call.arg_list()?.args().collect();
    let [arg] = args.as_slice() else { return None };
    let ast::Expr::PathExpr(func) = call.expr()? else { return None };
    Some((Some(func.syntax().text().to_string().split_whitespace().collect()), bool_lit(arg)?))
}

/// A tuple-like constructor, by its spelling: the last segment starts with a capital letter.
/// clippy resolves the path; without names resolved, this is the guess.
fn ctor(path: &str) -> bool {
    path.rsplit("::").next().is_some_and(|last| last.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The `if` of a statement, if it is a plain one with no `else` whose branch is a `return`.
fn guard(stmt: &ast::Stmt) -> Option<(ast::IfExpr, ast::ReturnExpr)> {
    let ast::Stmt::ExprStmt(s) = stmt else { return None };
    let ast::Expr::IfExpr(i) = s.expr()? else { return None };
    if i.else_branch().is_some() || !plain_if(&i) {
        return None;
    }
    let ast::Expr::ReturnExpr(r) = peel(ast::Expr::BlockExpr(i.then_branch()?), true) else { return None };
    r.expr()?;
    Some((i, r))
}

/// The second form: `if c { return Ok(true); } Ok(false)` at the end of a block.
pub(crate) fn needless_bool_guard(list: &ast::StmtList, at: &mut Sink<'_>) {
    let Some(tail) = list.tail_expr() else { return };
    let stmts: Vec<_> = list.statements().collect();
    let Some((i, ret)) = stmts.last().and_then(guard) else { return };
    let (Some((then_func, then_val)), Some((tail_func, tail_val))) =
        (ret.expr().as_ref().and_then(bool_and_wrapper), bool_and_wrapper(&tail))
    else {
        return;
    };
    let same_ctor = match (&then_func, &tail_func) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b && ctor(a),
        _ => false,
    };
    if then_val == tail_val || !same_ctor {
        return;
    }
    // Another guard just before: replacing the last one wouldn't make the block simpler.
    if stmts.len() >= 2 && guard(&stmts[stmts.len() - 2]).is_some() {
        return;
    }
    let from = i.syntax().text_range().start();
    let to = tail.syntax().text_range().end();
    let comment = list.syntax().descendants_with_tokens().any(|t| {
        let r = t.text_range();
        t.kind() == SyntaxKind::COMMENT && r.start() >= from && r.end() <= to
    });
    if comment {
        return;
    }
    at(Lint::NeedlessBool, i.syntax(), "this `if` guard returns a bool literal and is followed by another".into());
}

/// Does `node` mention the name `name` as a path, or anywhere in a macro's arguments?
fn mentions(node: &SyntaxNode, name: &str) -> bool {
    node.descendants().any(|n| match n.kind() {
        SyntaxKind::PATH_EXPR => ast::PathExpr::cast(n).and_then(|p| single(&p)).as_deref() == Some(name),
        SyntaxKind::MACRO_CALL => has_word(&n, name),
        _ => false,
    })
}

/// Is `name` a token of the macro call `call`, or a word in one of its strings, which may be a format string?
fn has_word(call: &SyntaxNode, name: &str) -> bool {
    let mut tokens = call.descendants_with_tokens().filter_map(NodeOrToken::into_token);
    tokens.any(|t| match t.kind() {
        SyntaxKind::STRING => t.text().split(|c: char| c != '_' && !c.is_alphanumeric()).any(|w| w == name),
        _ => t.text() == name,
    })
}

/// How deep the arguments of one macro call may be in another's: each level is parsed again.
const DEEPEST: usize = 8;

/// The names that the patterns in `node` bind.
fn bound(node: &SyntaxNode) -> impl Iterator<Item = String> {
    node.descendants().filter_map(ast::IdentPat::cast).filter_map(|p| p.name()).map(|n| n.text().to_string())
}

/// The name of a one-segment path expression: `v`, `self`, `N`.
fn single(p: &ast::PathExpr) -> Option<String> {
    let path = p.path()?;
    if path.qualifier().is_some() || path.segment()?.generic_arg_list().is_some() {
        return None;
    }
    Some(path.segment()?.syntax().text().to_string())
}

/// clippy's `VarVisitor` over a loop's body, for the loop variable `var`.
#[derive(Default)]
struct Visitor {
    var: String,
    /// `(container, the indexed expression without spaces)`, in order.
    indexed_directly: Vec<(String, String, SyntaxNode)>,
    indexed_indirectly: bool,
    unnamed: bool,
    referenced: HashSet<String>,
    nonindex: bool,
    /// Names bound in the body.
    bound: HashSet<String>,
    /// The macro calls that aren't read.
    unread: Vec<SyntaxNode>,
    /// How many macro calls are around the place.
    depth: usize,
}

impl Visitor {
    fn uses_var(&self, e: &ast::Expr) -> bool {
        mentions(e.syntax(), &self.var)
    }

    /// An index expression `seq[idx]`; false when it has been handled and its parts are not walked.
    fn index(&mut self, idx: &ast::Expr, seq: &ast::Expr, whole: &SyntaxNode) -> bool {
        let mut used = 0;
        let mut direct = true;
        let is_var_path = |e: &ast::Expr| matches!(peel_parens(e.clone()), ast::Expr::PathExpr(_));
        if self.uses_var(idx) {
            used += 1;
            direct &= is_var_path(idx);
        }
        // `a.b[0][i][i]`: peel the indexes that use the variable.
        let mut nested = peel_parens(seq.clone());
        let mut nested_span = whole.clone();
        while let ast::Expr::IndexExpr(ix) = &nested {
            let (Some(inner), Some(i)) = (ix.base(), ix.index()) else { break };
            if !self.uses_var(&i) {
                break;
            }
            used += 1;
            direct &= is_var_path(&i);
            nested_span = ix.syntax().clone();
            nested = peel_parens(inner);
        }
        let mut root = nested.clone();
        loop {
            root = match &root {
                ast::Expr::IndexExpr(ix) => match ix.base() {
                    Some(b) => peel_parens(b),
                    None => break,
                },
                ast::Expr::FieldExpr(f) => match f.expr() {
                    Some(b) => peel_parens(b),
                    None => break,
                },
                _ => break,
            };
        }
        match used {
            0 => return true,
            n if n > 1 => self.nonindex = true,
            _ => {}
        }
        match &root {
            ast::Expr::PathExpr(p) => {
                let Some(name) = single(p) else { return true };
                if direct {
                    let text: String = nested.syntax().text().to_string().split_whitespace().collect();
                    if !self.indexed_directly.iter().any(|(n, t, _)| *n == name && *t == text) {
                        self.indexed_directly.push((name, text, nested_span));
                    }
                } else {
                    self.indexed_indirectly = true;
                }
                false
            }
            ast::Expr::ArrayExpr(_) => {
                if direct {
                    self.unnamed = true;
                } else {
                    self.indexed_indirectly = true;
                }
                false
            }
            _ => true,
        }
    }

    /// A path expression of the one name `name`.
    fn name(&mut self, name: String) {
        if name == self.var {
            self.nonindex = true;
        } else {
            self.referenced.insert(name);
        }
    }

    /// clippy sees what a macro call expands to, and for std's that is its arguments.
    fn macro_call(&mut self, call: &ast::MacroCall, own: &OwnMacros) {
        let Some(values) = arguments::values(call, own).filter(|_| self.depth < DEEPEST) else {
            self.unread.push(call.syntax().clone());
            return;
        };
        self.depth += 1;
        for name in values.captured {
            self.name(name);
        }
        for node in values.nodes {
            self.bound.extend(bound(&node));
            self.walk(&node, own);
        }
        self.depth -= 1;
    }

    fn walk(&mut self, node: &SyntaxNode, own: &OwnMacros) {
        if let Some(call) = ast::MacroCall::cast(node.clone()) {
            self.macro_call(&call, own);
            return;
        }
        if let Some(ix) = ast::IndexExpr::cast(node.clone())
            && let (Some(seq), Some(idx)) = (ix.base(), ix.index())
            && !self.index(&idx, &seq, node)
        {
            return;
        }
        if let Some(p) = ast::PathExpr::cast(node.clone())
            && let Some(name) = single(&p)
        {
            self.name(name);
        }
        for child in node.children() {
            self.walk(&child, own);
        }
    }
}

/// `for i in 0..n { .. v[i] .. }` where `v` is the only thing `i` indexes.
pub(crate) fn needless_range_loop(f: &ast::ForExpr, own: &OwnMacros, at: &mut Sink<'_>) {
    let (Some(ast::Pat::IdentPat(pat)), Some(iterable), Some(body)) = (f.pat(), f.iterable(), f.loop_body()) else { return };
    if pat.pat().is_some() {
        return;
    }
    let ast::Expr::RangeExpr(range) = peel_parens(iterable) else { return };
    let Some(start) = range.start() else { return };
    let Some(var) = pat.name().map(|n| n.text().to_string()) else { return };
    let mut v = Visitor { var: var.clone(), bound: bound(body.syntax()).collect(), ..Visitor::default() };
    v.walk(body.syntax(), own);
    if v.indexed_indirectly || v.unnamed || v.indexed_directly.len() != 1 {
        return;
    }
    let (indexed, text, _) = &v.indexed_directly[0];
    // Declared inside the loop: clippy's scope check (#601). A variable bound again under the loop variable's name is
    // another one, and which of the two an index uses isn't known here.
    if v.bound.contains(indexed) || v.bound.contains(&var) || v.referenced.contains(indexed) {
        return;
    }
    // What another macro makes of either name isn't known: it may index something else with the variable.
    if v.unread.iter().any(|call| has_word(call, indexed) || has_word(call, &var)) {
        return;
    }
    // Nor what a `macro_rules!` in the function does with them, which can name a variable that the call doesn't.
    if !v.unread.is_empty() && own.beside(f.syntax()).any(|m| has_word(m, indexed) || has_word(m, &var)) {
        return;
    }
    // clippy gives up when the container may be changed and the bounds name it; without the
    // types that say what is changed, any mention of it in a bound gives up here.
    let zero = matches!(peel_parens(start.clone()), ast::Expr::Literal(ref l) if l.syntax().text() == "0");
    if !zero && mentions(start.syntax(), indexed) {
        return;
    }
    if let Some(end) = range.end() {
        let len_call = matches!(peel_parens(end.clone()), ast::Expr::MethodCallExpr(ref m)
            if m.name_ref().is_some_and(|n| n.text() == "len")
                && m.arg_list().is_some_and(|a| a.args().next().is_none())
                && matches!(m.receiver(), Some(ast::Expr::PathExpr(ref p)) if single(p).as_deref() == Some(indexed.as_str())));
        if !len_call && mentions(end.syntax(), indexed) {
            return;
        }
    }
    let message = if v.nonindex {
        format!("the loop variable `{var}` is used to index `{text}`")
    } else {
        format!("the loop variable `{var}` is only used to index `{text}`")
    };
    at(Lint::NeedlessRangeLoop, range.syntax(), message);
}

#[cfg(test)]
mod tests {
    use crate::{Config, Lint, lint_source};

    fn found(text: &str, lint: Lint) -> Vec<u32> {
        lint_source(text, &Config::default()).into_iter().filter(|f| f.lint == lint).map(|f| f.line).collect()
    }

    #[test]
    fn needless_bool_finds_both_forms_and_leaves_the_rest() {
        let text = "fn a(c: bool) -> bool { if c { true } else { false } }
fn b(c: bool) -> bool { if c { return false; } else { return true; } }
fn c(c: bool) -> Result<bool, ()> {
    if c {
        return Ok(true);
    }
    Ok(false)
}
fn d(c: bool, x: bool) -> bool { if c { x } else { false } }
fn e(c: bool) -> bool { if c { true } else { // why
    false } }
fn f(o: Option<u8>) -> bool { if let Some(_) = o { true } else { false } }
fn g(c: bool) -> bool { if c { return true; } else { false } }
fn h(c: bool, d: bool) -> bool {
    if d {
        return true;
    }
    if c {
        return false;
    }
    true
}
";
        assert_eq!(found(text, Lint::NeedlessBool), [1, 2, 4]);
    }

    #[test]
    fn needless_range_loop_finds_one_container_indexed_by_the_variable() {
        let text = "fn a(v: &[u8]) -> u8 { let mut s = 0; for i in 0..v.len() { s += v[i]; } s }
fn b(m: &[[f32; 2]], out: &mut Vec<f32>) { for k in 0..2 { out.push(m[0][k]); } }
fn c(v: &[u8], w: &[u8]) -> u8 { let mut s = 0; for i in 0..3 { s += v[i] + w[i]; } s }
fn d(v: &[u8]) -> u8 { let mut s = 0; for i in 0..3 { s += v[i + 1]; } s }
fn e(v: &[u8]) -> usize { let mut s = 0; for i in 0..3 { s += v.len() + usize::from(v[i]); } s }
fn f(v: &[u8]) -> usize { let mut s = 0; for i in 0..3 { s += i * usize::from(v[i]); } s }
fn g() { for i in 0..3 { let v = [1, 2, 3]; let _ = v[i]; } }
fn h() -> u8 { let mut s = 0; for i in 0..3 { s += [1, 2, 3][i]; } s }
";
        assert_eq!(found(text, Lint::NeedlessRangeLoop), [1, 2, 6]);
    }

    /// Clippy 1.100.1 says the same of each (2026-12-20).
    #[test]
    fn needless_range_loop_leaves_a_macro_that_the_file_defines_alone() {
        let f = "fn f(a: &[u8]) { for i in 0..3 { println!(\"{}\", a[i]); } }\n";
        assert_eq!(found(f, Lint::NeedlessRangeLoop), [1]);
        for own in [
            "macro_rules! println { ($($t:tt)*) => {} }",
            "use crate::m::println;",
            "use crate::m::{n as println};",
            "m! { macro_rules! println { () => {} } }",
        ] {
            assert_eq!(found(&format!("{f}{own}\n"), Lint::NeedlessRangeLoop), [0; 0], "{own}");
        }
        for other in [
            "macro_rules! print { ($($t:tt)*) => {} }",
            "use std::println;",
            "use std::{print, println};",
            "use pretty_assertions::println;",
        ] {
            assert_eq!(found(&format!("{f}{other}\n"), Lint::NeedlessRangeLoop), [1], "{other}");
        }
        let qualified = "fn f(a: &[u8]) { for i in 0..3 { std::println!(\"{}\", a[i]); } }\nmacro_rules! println { () => {} }\n";
        assert_eq!(found(qualified, Lint::NeedlessRangeLoop), [1]);
    }

    #[test]
    fn needless_range_loop_reads_the_macros_of_its_function() {
        let of = |body: &str| {
            let text = format!(
                "fn f() {{ let a = [1u8, 2, 3]; macro_rules! len {{ () => {{ {body} }} }} let mut t = 0; for i in 0..3 {{ t += a[i] as usize + len!(); }} }}"
            );
            found(&text, Lint::NeedlessRangeLoop)
        };
        assert_eq!(of("a.len()"), [0; 0]);
        assert_eq!(of("3"), [1]);
    }

    /// What clippy 1.100.1 says of a loop over `i` with this body (2026-12-20): nothing (None), or whether the
    /// variable is used for more than the index.
    #[test]
    fn needless_range_loop_reads_the_arguments_of_std_s_macros() {
        for (body, want) in [
            ("assert!(a[i]);", Some(false)),
            ("assert!(a[i], \"at {i}\");", Some(true)),
            ("if a[i] { println!(\"{:i$}\", 1) }", Some(true)),
            ("if a[i] { println!(\"{i}\", i = n) }", Some(false)),
            ("if a[i] { println!(concat!(\"a\", \"{}\"), 1) }", Some(false)),
            ("if a[i] { stringify!(a); }", Some(false)),
            ("write!(s, \"{}\", a[i]);", Some(false)),
            ("if a[i] { eprintln!(\"{}\", vec![b[0]; i].len()) }", Some(true)),
            ("if a[i] { assert_eq!(b[i], 1); }", None),
            ("if a[i] { println!(\"{}\", a.len()) }", None),
            ("if a[i] { println!(\"{a:?}\") }", None),
            ("if a[i] { println!(\"{}\", a[i + 1]) }", None),
            ("if a[i] { println!(\"{}\", vec![b[i]].len()) }", None),
            ("assert!({ let a = [1, 2, 3]; a[i] == 1 });", None),
            ("let _ = a[dbg!(i)];", None),
            ("let _ = a[i]; let f = |i: usize| a[i];", None),
            // What another macro does isn't known; clippy reports the second of these if it drops its tokens.
            ("if a[i] { m!(b[i]) }", None),
            ("if a[i] { m!(a) }", None),
            ("if a[i] { m!(\"{a:?}\") }", None),
            ("if a[i] { m!(b) }", Some(false)),
        ] {
            let text = format!("fn f(a: &[bool], b: &[u8], n: usize) {{ for i in 0..3 {{ {body} }} }}");
            let found = lint_source(&text, &Config::default());
            let message = found.iter().find(|f| f.lint == Lint::NeedlessRangeLoop).map(|f| !f.message.contains(" only "));
            assert_eq!(message, want, "{body}");
        }
    }
}
