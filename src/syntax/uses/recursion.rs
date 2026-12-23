//! `only_used_in_recursion` and `self_only_used_in_recursion`: a parameter that a function only hands to its own calls.
//!
//! clippy follows each use of a parameter up to the call that takes it, and a use that ends anywhere else keeps the
//! parameter. So does this: a use that it can't follow, or a call that may be of another function, counts as such a use.

use super::super::idioms::resolve::{Mode, Ns, bound_in_function, hides_a_value, resolve};
use super::super::{Sink, any_token, bare};
use super::disallowed::{binding, starts_with_generic, written_type};
use crate::Lint;
use ra_ap_syntax::ast::{self, AstNode, AstToken, HasGenericParams, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};
use std::collections::{HashMap, HashSet};

/// How many expressions deep a value is followed, and an operand is read.
const DEEPEST: u8 = 8;

/// What the function is, which says how it is called.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Free,
    Inherent,
    /// A trait's own function with a body.
    Provided,
}

struct Param {
    name: String,
    /// The index among the arguments of `Self::f(self, ..)`.
    index: usize,
    at: SyntaxToken,
    is_tuple: bool,
    /// The indexes that its own calls take it at: `None` when something else uses it.
    uses: Option<Vec<usize>>,
}

struct Function<'a> {
    node: &'a SyntaxNode,
    name: String,
    kind: Kind,
}

/// Run both lints on `node`, a `fn` with a body.
pub(super) fn check(node: &SyntaxNode, sink: &mut Sink<'_>) {
    let Some((function, body)) = recursive(node) else { return };
    let Some(mut params) = params(node, function.kind) else { return };
    if params.is_empty() || super::is_rewritten(node) || !read(&function, &body, &mut params) {
        return;
    }
    // clippy looks at the functions in a function when it leaves the outermost, whose attributes set the level of them all.
    let Some(outermost) = node.ancestors().filter(|n| n.kind() == SyntaxKind::FN).last() else { return };
    if outermost.ancestors().any(|n| matches!(n.kind(), SyntaxKind::CONST | SyntaxKind::STATIC)) {
        return;
    }
    for param in only_in_recursion(&params) {
        let start = param.at.text_range().start();
        if param.name == "self" {
            sink(Lint::SelfOnlyUsedInRecursion, &outermost, start, "`self` is only used in recursion".into());
        } else {
            let message = format!(
                "parameter is only used in recursion\n  = help: if this is intentional, prefix it with an underscore: `_{}`",
                param.name
            );
            sink(Lint::OnlyUsedInRecursion, &outermost, start, message.into());
        }
    }
}

/// The function `node` and its body, when it may call itself and its calls can be told from those of another.
fn recursive(node: &SyntaxNode) -> Option<(Function<'_>, SyntaxNode)> {
    let parent = node.parent()?;
    let name = calls_itself(node, parent.kind() == SyntaxKind::ASSOC_ITEM_LIST)?;
    let function = ast::Fn::cast(node.clone())?;
    let body = function.body()?.syntax().clone();
    // The parameters of an `async fn` are moved into its future: clippy sees a use of each.
    if function.async_token().is_some() || function.gen_token().is_some() {
        return None;
    }
    let kind = match parent.kind() {
        SyntaxKind::SOURCE_FILE | SyntaxKind::ITEM_LIST | SyntaxKind::STMT_LIST => Kind::Free,
        SyntaxKind::ASSOC_ITEM_LIST => {
            let owner = parent.parent()?;
            if let Some(owner) = ast::Trait::cast(owner.clone()) {
                // A call with other arguments for the generics is of another function.
                let by_impl = function.param_list()?.syntax().descendants().any(|n| n.kind() == SyntaxKind::IMPL_TRAIT_TYPE);
                if owner.generic_param_list().is_some() || function.generic_param_list().is_some() || by_impl {
                    return None;
                }
                Kind::Provided
            } else if ast::Impl::cast(owner)?.for_token().is_none() {
                Kind::Inherent
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some((Function { node, name, kind }, body))
}

/// The name of the function `node`, when it has what may be a call of it: `f`, or `self.f` or `Self::f` for one of an `impl` or a
/// `trait`. Few functions have one, so this reads the tokens and makes no node.
fn calls_itself(node: &SyntaxNode, is_method: bool) -> Option<String> {
    let is = |a: u16, b: SyntaxKind| a == b as u16;
    let mut name: Option<String> = None;
    // The two tokens before, without space and comments.
    let (mut before, mut last) = (0, 0);
    let found = any_token(node, |token, text| {
        if is(token, SyntaxKind::WHITESPACE) || is(token, SyntaxKind::COMMENT) {
            return false;
        }
        let of_a_value = is(last, SyntaxKind::DOT);
        let of_a_path = is(last, SyntaxKind::COLON2);
        let own = if is_method {
            (of_a_value && is(before, SyntaxKind::SELF_KW)) || (of_a_path && is(before, SyntaxKind::SELF_TYPE_KW))
        } else {
            !of_a_value && !of_a_path
        };
        let is_name = is(token, SyntaxKind::IDENT);
        if is_name && is(last, SyntaxKind::FN_KW) && name.is_none() {
            name = Some(bare(text).to_string());
            return false;
        }
        (before, last) = (last, token);
        own && is_name && name.as_deref() == Some(bare(text))
    });
    name.filter(|_| found)
}

/// The parameters that are looked at: those with a plain name that doesn't start with `_`. `None` where a `cfg` may take one out.
fn params(node: &SyntaxNode, kind: Kind) -> Option<Vec<Param>> {
    let list = ast::Fn::cast(node.clone())?.param_list()?;
    if list.syntax().descendants().any(|n| n.kind() == SyntaxKind::ATTR) {
        return None;
    }
    let mut out = Vec::new();
    let receiver = list.self_param();
    let first = usize::from(receiver.is_some());
    // A trait's method has its `self` for every type that implements it.
    if let Some(at) = receiver.filter(|_| kind == Kind::Inherent).and_then(|s| s.name()?.syntax().first_token()) {
        out.push(Param { name: "self".into(), index: 0, at, is_tuple: false, uses: Some(Vec::new()) });
    }
    for (i, param) in list.params().enumerate() {
        let Some(ast::Pat::IdentPat(pat)) = param.pat() else { continue };
        let Some(at) = pat.name().and_then(|n| n.syntax().first_token()).filter(|_| pat.pat().is_none()) else { continue };
        let name = bare(at.text()).to_string();
        if !name.starts_with('_') {
            let is_tuple = matches!(param.ty(), Some(ast::Type::TupleType(_)));
            out.push(Param { name, index: first + i, at, is_tuple, uses: Some(Vec::new()) });
        }
    }
    Some(out)
}

/// Read the uses of `params` in `body`. `false` where a `cfg` may take a part of the body out.
fn read(function: &Function<'_>, body: &SyntaxNode, params: &mut [Param]) -> bool {
    let by_name: HashMap<String, usize> = params.iter().enumerate().map(|(i, p)| (p.name.clone(), i)).collect();
    for token in crate::work::counted(body.descendants_with_tokens()).filter_map(NodeOrToken::into_token) {
        let Some(parent) = token.parent() else { continue };
        let kind = token.kind();
        if kind == SyntaxKind::POUND && parent.kind() == SyntaxKind::ATTR && parent.text().to_string().contains("cfg") {
            return false;
        }
        let in_macro = parent.kind() == SyntaxKind::TOKEN_TREE;
        if ast::String::can_cast(kind) && in_macro {
            // It may be a format string that names a parameter.
            for word in token.text().split(|c: char| c != '_' && !c.is_alphanumeric()) {
                if let Some(&at) = by_name.get(word) {
                    params[at].uses = None;
                }
            }
        }
        if !matches!(kind, SyntaxKind::IDENT | SyntaxKind::SELF_KW) {
            continue;
        }
        let Some(&at) = by_name.get(bare(token.text())).filter(|&&at| params[at].uses.is_some()) else { continue };
        let used = if in_macro { Use::Other } else { used(function, &parent, &params[at]) };
        match (used, &mut params[at].uses) {
            (Use::Call(index), Some(uses)) => uses.push(index),
            (Use::Other, uses) => *uses = None,
            _ => {}
        }
    }
    true
}

/// What a use of a parameter is.
enum Use {
    /// The name is of something else, or the value goes nowhere but to the parameter itself.
    None,
    /// The argument of that index of the function's own call.
    Call(usize),
    Other,
}

/// What the name `name_ref`, which is the parameter's, is a use for.
fn used(function: &Function<'_>, name_ref: &SyntaxNode, param: &Param) -> Use {
    if name_ref.kind() != SyntaxKind::NAME_REF {
        // A binding or an item of the name.
        return Use::Other;
    }
    let Some(parent) = name_ref.parent() else { return Use::Other };
    match parent.kind() {
        SyntaxKind::PATH_SEGMENT => {}
        SyntaxKind::FIELD_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::RECORD_EXPR_FIELD | SyntaxKind::RECORD_PAT_FIELD => {
            return Use::None;
        }
        _ => return Use::Other,
    }
    let Some(path) = parent.parent() else { return Use::Other };
    let single = ast::Path::cast(path.clone()).is_some_and(|p| p.qualifier().is_none());
    match path.parent() {
        Some(expr) if expr.kind() == SyntaxKind::PATH_EXPR && single => follow(function, expr, param).unwrap_or(Use::Other),
        // `a::b`, of which this is a part, and a type.
        Some(outer) if matches!(outer.kind(), SyntaxKind::PATH | SyntaxKind::PATH_EXPR | SyntaxKind::PATH_TYPE) => Use::None,
        _ => Use::Other,
    }
}

/// Follow the value of `expr`, which is the parameter, to what takes it.
fn follow(function: &Function<'_>, expr: SyntaxNode, param: &Param) -> Option<Use> {
    let mut at = expr;
    let mut plain = true;
    for _ in 0..DEEPEST {
        let parent = at.parent()?;
        match parent.kind() {
            SyntaxKind::PAREN_EXPR => {}
            SyntaxKind::REF_EXPR | SyntaxKind::CAST_EXPR => plain = false,
            // The value is dropped.
            SyntaxKind::EXPR_STMT => return Some(Use::None),
            SyntaxKind::PREFIX_EXPR if is_primitive(&ast::Expr::cast(at.clone())?, function.node, DEEPEST) => plain = false,
            // `t.0` of a tuple: anything else may be reached through a `Deref`.
            SyntaxKind::FIELD_EXPR if plain && param.is_tuple => plain = false,
            SyntaxKind::BIN_EXPR => {
                let binary = ast::BinExpr::cast(parent.clone())?;
                let (lhs, rhs) = (binary.lhs()?, binary.rhs()?);
                if let ast::BinaryOp::Assignment { .. } = binary.op_kind()? {
                    let own = *lhs.syntax() == at || is_name(&lhs, &param.name);
                    return own.then_some(Use::None);
                }
                if !(is_primitive(&lhs, function.node, DEEPEST) && is_primitive(&rhs, function.node, DEEPEST)) {
                    return None;
                }
                plain = false;
            }
            SyntaxKind::METHOD_CALL_EXPR => {
                let call = ast::MethodCallExpr::cast(parent)?;
                return (plain && is_own_method(function, &call)).then_some(Use::Call(0));
            }
            SyntaxKind::ARG_LIST => {
                let index = ast::ArgList::cast(parent.clone())?.args().position(|a| *a.syntax() == at)?;
                let call = parent.parent()?;
                if let Some(call) = ast::MethodCallExpr::cast(call.clone()) {
                    return is_own_method(function, &call).then_some(Use::Call(index + 1));
                }
                return is_own_path(function, &ast::CallExpr::cast(call)?.expr()?).then_some(Use::Call(index));
            }
            _ => return None,
        }
        at = parent;
    }
    None
}

/// Is `expr` the name `name` alone?
fn is_name(expr: &ast::Expr, name: &str) -> bool {
    let ast::Expr::PathExpr(p) = expr else { return false };
    p.path().is_some_and(|p| p.qualifier().is_none() && p.segment().and_then(|s| s.name_ref()).is_some_and(|n| bare(n.text()) == name))
}

/// Is `node` in the `impl` or the `trait` of the function, and in no other inside it?
fn in_own_items(function: &Function<'_>, node: &SyntaxNode) -> bool {
    node.ancestors().find(|n| n.kind() == SyntaxKind::ASSOC_ITEM_LIST) == function.node.parent()
}

/// Is `call`, on `self` itself, of the function? The receiver has the very type that the method takes, and the type's own method,
/// or the one of the trait that `Self` is known to have, comes before all others.
fn is_own_method(function: &Function<'_>, call: &ast::MethodCallExpr) -> bool {
    function.kind != Kind::Free
        && call.name_ref().is_some_and(|n| bare(n.text()) == function.name)
        && call.receiver().is_some_and(|r| is_name(&r, "self"))
        && in_own_items(function, call.syntax())
}

/// Does `callee` name the function: `f`, or `Self::f` for one of an `impl` or a `trait`?
fn is_own_path(function: &Function<'_>, callee: &ast::Expr) -> bool {
    let ast::Expr::PathExpr(expr) = callee else { return false };
    let Some(path) = expr.path() else { return false };
    let last = path.segment().and_then(|s| s.name_ref());
    if last.is_none_or(|n| bare(n.text()) != function.name) {
        return false;
    }
    match (path.qualifier(), function.kind) {
        (None, Kind::Free) => {
            let global = path.segment().is_some_and(|s| s.coloncolon_token().is_some());
            let home = function.node.parent();
            !global
                && home.is_some_and(|home| !hides_a_value(expr.syntax(), &home, &function.name))
                && !bound_in_function(expr.syntax(), None, &function.name)
        }
        (Some(q), Kind::Inherent | Kind::Provided) => q.syntax().text() == "Self" && in_own_items(function, expr.syntax()),
        _ => false,
    }
}

/// Is `expr` of a primitive type, as far as it says?
fn is_primitive(expr: &ast::Expr, node: &SyntaxNode, depth: u8) -> bool {
    let Some(depth) = depth.checked_sub(1) else { return false };
    match expr {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| is_primitive(&e, node, depth)),
        ast::Expr::Literal(l) => {
            !matches!(l.kind(), ast::LiteralKind::String(_) | ast::LiteralKind::ByteString(_) | ast::LiteralKind::CString(_))
        }
        ast::Expr::CastExpr(c) => c.ty().is_some_and(|t| is_primitive_type(&t, c.syntax())),
        ast::Expr::PrefixExpr(p) => p.op_kind() != Some(ast::UnaryOp::Deref) && p.expr().is_some_and(|e| is_primitive(&e, node, depth)),
        ast::Expr::BinExpr(b) => match b.op_kind() {
            Some(ast::BinaryOp::LogicOp(_) | ast::BinaryOp::CmpOp(_)) => true,
            Some(ast::BinaryOp::ArithOp(_)) => [b.lhs(), b.rhs()].iter().flatten().all(|e| is_primitive(e, node, depth)),
            _ => false,
        },
        ast::Expr::PathExpr(p) => {
            let Some(name) = p.path().filter(|p| p.qualifier().is_none()).and_then(|p| p.segment()?.name_ref()) else { return false };
            let written = binding(bare(name.text()), node, None).and_then(|pat| written_type(&pat));
            written.is_some_and(|ty| is_primitive_type(&ty, ty.syntax()))
        }
        _ => false,
    }
}

/// Is `ty`, written at `node`, a primitive type?
fn is_primitive_type(ty: &ast::Type, node: &SyntaxNode) -> bool {
    let ast::Type::PathType(p) = ty else { return false };
    let Some(path) = p.path().filter(|p| !starts_with_generic(p, node, None)) else { return false };
    let found = resolve(&path, Ns::Type, node, None, &|_| false, &Mode { prelude: true, crates: &[] });
    found.is_some_and(|f| matches!(f.as_slice(), [one] if one != "str" && super::paths::is_primitive(one)))
}

/// Those of `params` that nothing but the function's own calls take: clippy's `flag_for_linting`. One that is handed on at the
/// place of a parameter that something else uses, that nothing uses or that isn't looked at is needed too, and so on.
fn only_in_recursion(params: &[Param]) -> Vec<&Param> {
    // By place, the parameters that are handed on there.
    let mut givers: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, param) in params.iter().enumerate() {
        for &at in param.uses.iter().flatten().filter(|&&at| at != param.index) {
            givers.entry(at).or_default().push(i);
        }
    }
    let mut lint: Vec<bool> = params.iter().map(|p| p.uses.as_ref().is_some_and(|u| !u.is_empty())).collect();
    let candidates: HashSet<usize> = params.iter().zip(&lint).filter_map(|(p, lint)| lint.then_some(p.index)).collect();
    let mut needed: Vec<usize> = givers.keys().copied().filter(|at| !candidates.contains(at)).collect();
    while let Some(at) = needed.pop() {
        for i in givers.remove(&at).unwrap_or_default() {
            if std::mem::replace(&mut lint[i], false) {
                needed.push(params[i].index);
            }
        }
    }
    params.iter().zip(lint).filter_map(|(p, lint)| lint.then_some(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::Lint;

    fn params(text: &str) -> Vec<(u32, u32)> {
        places(Lint::OnlyUsedInRecursion, text)
    }

    #[test]
    fn a_parameter_that_only_its_own_calls_take_is_found() {
        assert_eq!(params("fn f(x: u8, y: u8) -> u8 { if x == 0 { 1 } else { f(x - 1, y) } }\n"), [(1, 13)]);
        assert_eq!(params("fn f(n: u8, mut y: u8) { y += 1; y = y + 1; f(1, -(y * 2) as u8) }\n"), [(1, 17)]);
        assert_eq!(params("fn f(y: u8, z: u8) { f(z, y) }\n"), [(1, 6), (1, 13)]);
        assert_eq!(params("fn f(t: (u8, u8), n: u8) { f((1, 1), t.0); }\n").len(), 0);
    }

    #[test]
    fn a_parameter_that_something_else_takes_is_not() {
        for text in [
            "fn f(x: u8) { g(x); f(x) }",
            "fn f(x: u8) { println!(\"{x}\"); f(x) }",
            "fn f(x: u8) { m!(x); f(x) }",
            "fn f(x: u8) { let y = x; f(x) }",
            "fn f(x: u8) { S { x }; f(x) }",
            "fn f(x: u8, y: u8) { f(y, 1) }",
            "fn f(_x: u8) { f(_x) }",
            "fn f(x: T) { f(x + 1) }",
            "fn f<u8>(x: u8) { f(x + 1) }",
            "fn f(x: &[u8]) { f(&x[1..]) }",
            "fn f(x: u8) { f(1) }",
            "async fn f(x: u8) { f(x) }",
            "fn f(x: u8) { #[cfg(a)] g(x); f(x) }",
            "fn f(x: u8) { f(x); return x; }",
        ] {
            assert_eq!(params(text), [], "{text}");
        }
    }

    #[test]
    fn a_call_of_another_function_is_a_use() {
        for text in [
            "fn f(x: u8) { fn f(x: u8) {} f(x) }",
            "fn f(x: u8) { use a::f; f(x) }",
            "fn f(x: u8) { use a::*; f(x) }",
            "fn f(x: u8) { let f = |_| (); f(x) }",
            "fn f(x: u8) { a::f(x) }",
            "impl S { fn f(&self, x: u8) { self.next.f(x) } }",
            "impl S { fn f(&self, x: u8) { f(x) } }",
            "impl T for S { fn f(&self, x: u8) { self.f(x) } }",
            "trait T<A> { fn f(&self, x: u8) { self.f(x) } }",
            "impl S { fn f(x: u8) { impl R { fn g(x: u8) { Self::f(x) } } } }",
            "#[rewrite] fn f(x: u8) { f(x) }",
        ] {
            assert_eq!(params(text), [], "{text}");
        }
    }

    #[test]
    fn a_method_calls_itself_on_self() {
        let text = "impl S {\n    fn f(&self, x: u8) { self.f(x) }\n    fn g(self, x: u8) { Self::g(self, x) }\n}\n";
        assert_eq!(params(text), [(2, 17), (3, 16)]);
        assert_eq!(places(Lint::SelfOnlyUsedInRecursion, text), [(2, 11), (3, 10)]);
        let provided = "trait T { fn f(&self, x: u8) { self.f(x) } fn g(x: u8) { Self::g(x) } }\n";
        assert_eq!(params(provided), [(1, 23), (1, 49)]);
        assert_eq!(places(Lint::SelfOnlyUsedInRecursion, provided), []);
    }

    #[test]
    fn the_level_is_the_outermost_function_s() {
        let inner = "fn g(x: u8) { g(x) }";
        assert_eq!(params(&format!("fn f() {{\n#[allow(clippy::only_used_in_recursion)]\n{inner}\n}}\n")).len(), 1);
        assert_eq!(params(&format!("#[allow(clippy::only_used_in_recursion)]\nfn f() {{\n{inner}\n}}\n")).len(), 0);
    }

    #[test]
    fn parameters_that_need_each_other_end() {
        // Each is handed on at the place of every other: clippy tries each path through them.
        let n = 40;
        let list = (0..n).map(|i| format!("a{i}: u8")).collect::<Vec<_>>().join(", ");
        let turned = |by: usize| (0..n).map(|i| format!("a{}", (i + by) % n)).collect::<Vec<_>>().join(", ");
        let calls: String = (0..n).map(|by| format!("f({}); ", turned(by))).collect();
        assert_eq!(params(&format!("fn f({list}) {{ {calls} }}")).len(), n);
        assert_eq!(params(&format!("fn f({list}) {{ {calls} g(a7); }}")).len(), 0);
        // One that is needed only through others, and one that isn't.
        assert_eq!(params("fn f(a: u8, b: u8, c: u8, d: u8) { f(b, c, 1, d); g(a) }"), [(1, 27)]);
    }
}
