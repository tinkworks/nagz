//! `pointers_in_nomem_asm_block`: a pointer that goes into an `asm!` whose options say that it touches no memory.

use super::super::arguments::{Above, Inner};
use super::super::bare;
use super::super::idioms::resolve::{Mode, Ns, resolve};
use super::disallowed::{binding, starts_with_generic, type_of, written_type};
use crate::Lint;
use crate::nesting;
use ra_ap_syntax::ast::{self, AstNode, HasArgList};
use ra_ap_syntax::{NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};

/// Run the lint on `call`, a call of a macro named `name` with the arguments `tree`.
pub(super) fn check(call: &SyntaxNode, name: &SyntaxToken, tree: &SyntaxNode, year: u16, sink: &mut Inner<'_>) {
    if name.text() != "asm" || !is_std_s(call) {
        return;
    }
    let tokens: Vec<SyntaxElement> = tree.children_with_tokens().filter(|t| !t.kind().is_trivia()).collect();
    // A `cfg` may take an operand out.
    if tokens.len() < 2 || tokens.iter().any(|t| t.kind() == SyntaxKind::POUND) {
        return;
    }
    let pieces: Vec<&[SyntaxElement]> = tokens[1..tokens.len() - 1].split(|t| t.kind() == SyntaxKind::COMMA).collect();
    if !pieces.iter().any(|p| is_nomem(p)) {
        return;
    }
    for piece in pieces {
        let Some((start, value)) = operand(piece) else { continue };
        // clippy points at the first pointer: after one that isn't known, which that is isn't either.
        match is_pointer(&value, call, year) {
            Some(false) => {}
            None => return,
            Some(true) => {
                let message = "passing pointers to nomem asm block\n  \
                               = note: the option `nomem` means that no memory write or read happens inside the asm! block\n  \
                               = note: if this is intentional and no pointers are read or written to, consider allowing the lint";
                sink(Lint::PointersInNomemAsmBlock, start, message.into(), Above::default());
                return;
            }
        }
    }
}

/// Is the macro that `call` names `std::arch::asm`?
fn is_std_s(call: &SyntaxNode) -> bool {
    let wanted = |p: &[String]| matches!(p, [a, b, c] if a == "std" && b == "arch" && c == "asm");
    let path = ast::MacroCall::cast(call.clone()).and_then(|c| c.path());
    path.and_then(|p| resolve(&p, Ns::Value, call, None, &wanted, &Mode::default())).is_some_and(|p| wanted(&p))
}

/// Is `piece` an `options(..)` with `nomem`?
fn is_nomem(piece: &[SyntaxElement]) -> bool {
    let [NodeOrToken::Token(name), NodeOrToken::Node(list)] = piece else { return false };
    name.text() == "options" && list.children_with_tokens().filter_map(NodeOrToken::into_token).any(|t| t.text() == "nomem")
}

/// The place of `piece`, its name if it has one, and the text of the value that it puts in, when it is an operand that does.
fn operand(piece: &[SyntaxElement]) -> Option<(TextSize, String)> {
    let named = matches!(piece, [_, equals, ..] if equals.kind() == SyntaxKind::EQ);
    let start = piece.first()?.text_range().start();
    let piece = if named { &piece[2..] } else { piece };
    let [NodeOrToken::Token(direction), NodeOrToken::Node(_), value @ ..] = piece else { return None };
    if !matches!(direction.text(), "in" | "inout" | "inlateout") {
        return None;
    }
    // `a => b`: what goes in is before the arrow.
    let is_arrow = |i: usize| {
        value[i].kind() == SyntaxKind::FAT_ARROW
            || (value[i].kind() == SyntaxKind::EQ && value.get(i + 1).is_some_and(|t| t.kind() == SyntaxKind::R_ANGLE))
    };
    let end = (0..value.len()).find(|&i| is_arrow(i)).unwrap_or(value.len());
    let (first, last) = (value.first()?, value[..end].last()?);
    let text = std::iter::successors(Some(first.clone()), SyntaxElement::next_sibling_or_token);
    let end = last.text_range().end();
    let text = text.take_while(|t| t.text_range().end() <= end).map(|t| t.to_string()).collect();
    Some((start, text))
}

/// Is the value written `text` a pointer? `None` when it doesn't say.
fn is_pointer(text: &str, call: &SyntaxNode, year: u16) -> Option<bool> {
    let parsed = nesting::parse(&format!("fn f() {{ let _ = {text}; }}"), nesting::edition(year))?;
    if !parsed.errors().is_empty() {
        return None;
    }
    let stmt = parsed.tree().syntax().descendants().find_map(ast::LetStmt::cast)?;
    value(&stmt.initializer()?, call, 8)
}

fn value(expr: &ast::Expr, call: &SyntaxNode, depth: u8) -> Option<bool> {
    let depth = depth.checked_sub(1)?;
    match expr {
        ast::Expr::ParenExpr(p) => value(&p.expr()?, call, depth),
        ast::Expr::RefExpr(r) => r.raw_token().is_some().then_some(true),
        ast::Expr::CastExpr(c) => written(&c.ty()?, call),
        ast::Expr::Literal(l) => matches!(l.kind(), ast::LiteralKind::IntNumber(_) | ast::LiteralKind::FloatNumber(_)).then_some(false),
        // A pointer has a `+` with nothing, so what comes out of one is a number.
        ast::Expr::BinExpr(b) => match (b.op_kind()?, value(&b.lhs()?, call, depth)?) {
            (ast::BinaryOp::ArithOp(_), false) => Some(false),
            _ => None,
        },
        ast::Expr::MethodCallExpr(m) => {
            let name = m.name_ref()?;
            let gives = matches!(name.text(), "as_ptr" | "as_mut_ptr") && m.arg_list()?.args().next().is_none();
            let ty = type_of(&m.receiver()?, call, None, 4).filter(|_| gives)?;
            let ty: Vec<&str> = ty.iter().map(String::as_str).collect();
            matches!(ty.as_slice(), ["str"] | ["std", "vec", "Vec"] | ["std", "string", "String"]).then_some(true)
        }
        ast::Expr::PathExpr(p) => {
            let path = p.path().filter(|p| p.qualifier().is_none())?;
            let pat = binding(bare(path.segment()?.name_ref()?.text()), call, None)?;
            if let Some(ty) = written_type(&pat) {
                return written(&ty, call);
            }
            let stmt = pat.syntax().parent().and_then(ast::LetStmt::cast).filter(|s| s.let_else().is_none())?;
            value(&stmt.initializer()?, call, depth)
        }
        _ => None,
    }
}

fn written(ty: &ast::Type, call: &SyntaxNode) -> Option<bool> {
    match ty {
        ast::Type::ParenType(p) => written(&p.ty()?, call),
        ast::Type::PtrType(_) | ast::Type::FnPtrType(_) => Some(true),
        ast::Type::PathType(p) => {
            let path = p.path().filter(|p| !starts_with_generic(p, call, None))?;
            let found = resolve(&path, Ns::Type, call, None, &|_| false, &Mode { prelude: true, crates: &[] })?;
            matches!(found.as_slice(), [one] if super::paths::is_primitive(one)).then_some(false)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::places;
    use crate::Lint;

    fn found(params: &str, asm: &str) -> Vec<(u32, u32)> {
        places(Lint::PointersInNomemAsmBlock, &format!("use std::arch::asm;\nfn f({params}) {{ let q = p; unsafe {{\n{asm}; }} }}\n"))
    }

    #[test]
    fn a_pointer_that_goes_in_is_found() {
        for operand in
            ["in(reg) p", "inout(reg) p", "inlateout(reg) p => _", "in(\"x0\") q", "in(reg) 1 as *mut u8", "in(reg) \"a\".as_ptr()"]
        {
            assert_eq!(found("p: *const u8", &format!("asm!(\"\", {operand}, options(nomem))")), [(3, 10)], "{operand}");
        }
        assert_eq!(found("p: fn()", "asm!(\"\", x = in(reg) p, options(nostack), options(pure, nomem))"), [(3, 10)]);
        assert_eq!(found("p: *mut u8", "std::arch::asm!(\"\", in(reg) 1,\n in(reg) p, options(nomem))"), [(4, 2)]);
    }

    #[test]
    fn what_is_no_pointer_or_goes_out_is_not() {
        for operand in
            ["in(reg) p as usize", "out(reg) p", "lateout(reg) p", "const 1", "sym p", "in(reg) 1", "in(reg) g()", "in(reg) g(), in(reg) p"]
        {
            assert_eq!(found("p: *const u8", &format!("asm!(\"\", {operand}, options(nomem))")), [], "{operand}");
        }
        assert_eq!(found("p: *const u8", "asm!(\"\", in(reg) p, options(nostack))"), []);
        assert_eq!(found("p: *const u8", "asm!(\"\", #[cfg(a)] in(reg) p, options(nomem))"), []);
        assert_eq!(found("p: *const u8", "my::asm!(\"\", in(reg) p, options(nomem))"), []);
        assert_eq!(found("p: P", "asm!(\"\", in(reg) p, options(nomem))"), []);
        assert_eq!(places(Lint::PointersInNomemAsmBlock, "fn f(p: *mut u8) { asm!(\"\", in(reg) p, options(nomem)) }"), []);
    }
}
