//! Lints on an `impl` of one of std's traits, or of serde's: `partialeq_ne_impl`, `serde_api_misuse`,
//! `suspicious_arithmetic_impl`, `suspicious_op_assign_impl` and `to_string_trait_impl`.
//!
//! Ported from clippy 1.100.1's file of each name (`suspicious_trait_impl.rs` holds two). Which trait an `impl` is of is
//! [`super::scope`]'s answer: a trait of the crate with the name of one of std's is none of these, and one the file
//! can't follow is left alone.

use super::scope::{self, Name};
use super::std_items::{Std, which};
use super::{Place, Sink};
use crate::source::{head_start, may_have};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, ArithOp, BinaryOp, HasName, UnaryOp};
use ra_ap_syntax::{AstNode, SyntaxKind, SyntaxNode, TextSize};

/// The names of the traits that a lint of this file is about.
const TRAITS: &[&str] = &[
    "PartialEq",
    "ToString",
    "Visitor",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "BitAnd",
    "BitOr",
    "BitXor",
    "Shl",
    "Shr",
    "AddAssign",
    "SubAssign",
    "MulAssign",
    "DivAssign",
    "RemAssign",
    "BitAndAssign",
    "BitOrAssign",
    "BitXorAssign",
    "ShlAssign",
    "ShrAssign",
];

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::IMPL)
}

pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if outside.is_some() || node.kind() != SyntaxKind::IMPL {
        return;
    }
    let Some(imp) = ast::Impl::cast(node.clone()) else { return };
    let Some(ast::Type::PathType(ty)) = imp.trait_() else { return };
    let Some(path) = ty.path() else { return };
    // Only a few names are the traits of this family, and one is looked up in the scopes around it only if it is one of
    // them, by its name or by one that a `use` of the file gives it.
    let Some(last) = path.segment().and_then(|s| s.name_ref()) else { return };
    if !TRAITS.contains(&last.text()) && !scope::renames_one_of(node, last.text(), TRAITS) {
        return;
    }
    let name = scope::resolve(&path);
    match which(&name) {
        Some(Std::PartialEq) => partialeq_ne_impl(&imp, config, sink),
        Some(Std::ToString) => {
            let message = "direct implementation of `ToString`";
            sink(Lint::ToStringTraitImpl, node, head_start(node), message.into());
        }
        Some(op) => suspicious(&imp, op, sink),
        None => serde_api_misuse(&imp, &name, sink),
    }
}

/// `fn ne` in an `impl PartialEq`.
fn partialeq_ne_impl(imp: &ast::Impl, config: &Config, sink: &mut Sink<'_>) {
    if may_have(imp.syntax(), "automatically_derived", config) {
        return;
    }
    for item in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        let ast::AssocItem::Fn(f) = item else { continue };
        if f.name().is_some_and(|n| n.text() == "ne") {
            sink(Lint::PartialeqNeImpl, f.syntax(), head_start(f.syntax()), "re-implementing `PartialEq::ne` is unnecessary".into());
        }
    }
}

/// `visit_string` without `visit_str` in an `impl` of serde's `Visitor`.
fn serde_api_misuse(imp: &ast::Impl, name: &Name, sink: &mut Sink<'_>) {
    if !matches!(name, Name::Foreign(path) if path.iter().map(String::as_str).eq(["serde", "de", "Visitor"])) {
        return;
    }
    let (mut seen_str, mut seen_string) = (false, None);
    for item in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        if let ast::AssocItem::Fn(f) = item {
            match f.name().as_ref().map(ast::Name::text) {
                Some("visit_str") => seen_str = true,
                Some("visit_string") => seen_string = Some(head_start(f.syntax())),
                _ => {}
            }
        }
    }
    if let Some(at) = seen_string.filter(|_| !seen_str) {
        // `span_lint`: the level is the `impl`'s, not the method's.
        sink(
            Lint::SerdeApiMisuse,
            imp.syntax(),
            at,
            "you should not implement `visit_string` without also implementing `visit_str`".into(),
        );
    }
}

/// What an operator is, to the traits: its own and the one with `Assign`.
fn traits_of(op: ArithOp) -> (Std, Std) {
    match op {
        ArithOp::Add => (Std::Add, Std::AddAssign),
        ArithOp::Sub => (Std::Sub, Std::SubAssign),
        ArithOp::Mul => (Std::Mul, Std::MulAssign),
        ArithOp::Div => (Std::Div, Std::DivAssign),
        ArithOp::Rem => (Std::Rem, Std::RemAssign),
        ArithOp::BitXor => (Std::BitXor, Std::BitXorAssign),
        ArithOp::BitAnd => (Std::BitAnd, Std::BitAndAssign),
        ArithOp::BitOr => (Std::BitOr, Std::BitOrAssign),
        ArithOp::Shl => (Std::Shl, Std::ShlAssign),
        ArithOp::Shr => (Std::Shr, Std::ShrAssign),
    }
}

/// The name of an operator trait in a message.
fn trait_name(t: Std) -> String {
    format!("{t:?}")
}

fn is_assign(t: Std) -> bool {
    trait_name(t).ends_with("Assign")
}

/// An operator that a method of an `impl` of `of` uses, which isn't its own.
struct Candidate {
    node: SyntaxNode,
    at: TextSize,
    op: ArithOp,
}

/// What a method's body has: the operators that clippy counts, those it may report, and whether a macro is in it.
#[derive(Default)]
struct Body {
    counted: usize,
    candidates: Vec<Candidate>,
    has_macro: bool,
}

/// `in_closure`: below a closure or a block of its own, whose operators clippy doesn't count.
fn walk(node: &SyntaxNode, in_closure: bool, out: &mut Body) {
    // The length of `[x; n]` is a constant of its own.
    let length = ast::ArrayExpr::cast(node.clone()).filter(|a| a.semicolon_token().is_some()).and_then(|a| a.exprs().nth(1));
    for child in node.children().filter(|c| Some(c) != length.as_ref().map(AstNode::syntax)) {
        let kind = child.kind();
        if matches!(kind, SyntaxKind::MACRO_CALL | SyntaxKind::MACRO_EXPR) {
            out.has_macro = true;
            continue;
        }
        // Items are bodies of their own, and a pattern, a type or a constant argument isn't an expression of this one.
        if ast::Item::can_cast(kind) || ast::Pat::can_cast(kind) || ast::Type::can_cast(kind) || kind == SyntaxKind::CONST_ARG {
            continue;
        }
        let mut inner = in_closure;
        match kind {
            SyntaxKind::CLOSURE_EXPR => inner = true,
            SyntaxKind::BLOCK_EXPR => {
                if let Some(b) = ast::BlockExpr::cast(child.clone()) {
                    inner |= b.async_token().is_some() || b.const_token().is_some() || b.gen_token().is_some();
                }
            }
            SyntaxKind::BIN_EXPR => {
                if let Some((token, op)) = ast::BinExpr::cast(child.clone()).and_then(|b| b.op_details()) {
                    let arith = match op {
                        BinaryOp::ArithOp(op) | BinaryOp::Assignment { op: Some(op) } => Some(op),
                        _ => None,
                    };
                    // A plain `=` is no operator to clippy.
                    if op != (BinaryOp::Assignment { op: None }) && !inner {
                        out.counted += 1;
                    }
                    if let Some(op) = arith {
                        out.candidates.push(Candidate { node: child.clone(), at: token.text_range().start(), op });
                    }
                }
            }
            SyntaxKind::PREFIX_EXPR => {
                let op = ast::PrefixExpr::cast(child.clone()).and_then(|p| p.op_kind());
                if matches!(op, Some(UnaryOp::Not | UnaryOp::Neg)) && !inner {
                    out.counted += 1;
                }
            }
            _ => {}
        }
        walk(&child, inner, out);
    }
}

/// A method of an `impl` of an operator trait that has one operator, and it is another's.
fn suspicious(imp: &ast::Impl, of: Std, sink: &mut Sink<'_>) {
    let lint = if is_assign(of) {
        Lint::SuspiciousOpAssignImpl
    } else if matches!(
        of,
        Std::Add | Std::Sub | Std::Mul | Std::Div | Std::Rem | Std::BitAnd | Std::BitOr | Std::BitXor | Std::Shl | Std::Shr
    ) {
        Lint::SuspiciousArithmeticImpl
    } else {
        return;
    };
    for item in imp.assoc_item_list().into_iter().flat_map(|l| l.assoc_items()) {
        let ast::AssocItem::Fn(f) = item else { continue };
        let Some(body) = f.body() else { continue };
        let mut found = Body::default();
        walk(body.syntax(), false, &mut found);
        // What a macro expands to counts, and isn't known.
        if found.has_macro || found.counted != 1 {
            continue;
        }
        for Candidate { node, at, op } in found.candidates {
            let (own, assign) = traits_of(op);
            if of == own || of == assign {
                continue;
            }
            let message = format!("suspicious use of `{op}` in `{}` impl", trait_name(of));
            sink(lint, &node, at, message.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    #[test]
    fn a_trait_of_the_crate_is_none_of_std_s() {
        let own =
            "trait ToString { fn to_string(&self) -> String; }\nimpl ToString for S { fn to_string(&self) -> String { String::new() } }\n";
        assert_eq!(places(Lint::ToStringTraitImpl, own), []);
        for text in [
            "impl ToString for S { }\n",
            "impl std::string::ToString for S { }\n",
            "use std::string::ToString as T;\nimpl T for S { }\n",
            "mod m { impl alloc::string::ToString for S { } }\n",
        ] {
            assert_eq!(places(Lint::ToStringTraitImpl, text).len(), 1, "{text}");
        }
        assert_eq!(places(Lint::ToStringTraitImpl, "use super::*;\nimpl ToString for S { }\n"), []);
    }

    #[test]
    fn ne_is_reported_at_the_method() {
        let text = "#[derive(Clone)]\nstruct S;\nimpl PartialEq for S {\n    fn eq(&self, _: &S) -> bool { true }\n    #[inline]\n    fn ne(&self, _: &S) -> bool { false }\n}\n";
        assert_eq!(found(Lint::PartialeqNeImpl, text), [(6, 5, "re-implementing `PartialEq::ne` is unnecessary".to_string())]);
        let derived = "#[automatically_derived]\nimpl PartialEq for S { fn ne(&self, _: &S) -> bool { false } }\n";
        assert_eq!(places(Lint::PartialeqNeImpl, derived), []);
        let here = "not(target_os = \"none\")";
        let cases = [
            ("all()", 0),
            (here, 0),
            ("target_os = \"none\"", 1),
            ("debug_assertions", 0),
            ("any()", 1),
            ("test", 1),
            ("all(test, unix)", 1),
        ];
        for (when, found) in cases {
            let text = derived.replace("automatically_derived", &format!("cfg_attr({when}, automatically_derived)"));
            assert_eq!(places(Lint::PartialeqNeImpl, &text).len(), found, "{when}");
        }
        assert_eq!(places(Lint::PartialeqNeImpl, "impl PartialOrd for S { fn ne(&self, _: &S) -> bool { false } }\n"), []);
    }

    #[test]
    fn visit_string_needs_visit_str() {
        let visitor = |items: &str| format!("use serde::de::Visitor;\nimpl<'de> Visitor<'de> for V {{ {items} }}\n");
        assert_eq!(places(Lint::SerdeApiMisuse, &visitor("fn visit_string(&self) {}")).len(), 1);
        assert_eq!(places(Lint::SerdeApiMisuse, &visitor("fn visit_string(&self) {} fn visit_str(&self) {}")).len(), 0);
        assert_eq!(places(Lint::SerdeApiMisuse, "impl<'de> serde::de::Visitor<'de> for V { fn visit_string(&self) {} }\n").len(), 1);
        assert_eq!(
            places(Lint::SerdeApiMisuse, "use serde::de;\nimpl<'de> de::Visitor<'de> for V { fn visit_string(&self) {} }\n").len(),
            1
        );
        assert_eq!(places(Lint::SerdeApiMisuse, "trait Visitor {}\nimpl Visitor for V { fn visit_string(&self) {} }\n").len(), 0);
    }

    #[test]
    fn one_operator_that_is_not_the_trait_s_is_suspicious() {
        let text = "use std::ops::Add;\nimpl Add for S { fn add(self, o: S) -> S { S(self.0 - o.0) } }\nimpl std::ops::AddAssign for S { fn add_assign(&mut self, o: S) { self.0 *= o.0; } }\n";
        let got = found(Lint::SuspiciousArithmeticImpl, text);
        assert_eq!(got, [(2, 53, "suspicious use of `-` in `Add` impl".to_string())]);
        let got = found(Lint::SuspiciousOpAssignImpl, text);
        assert_eq!(got, [(3, 74, "suspicious use of `*` in `AddAssign` impl".to_string())]);
    }

    #[test]
    fn what_clippy_counts_decides_whether_it_is_alone() {
        let add = |body: &str| format!("use std::ops::Add;\nimpl Add for S {{ fn add(self, o: S) -> S {{ {body} }} }}\n");
        let n = |body: &str| places(Lint::SuspiciousArithmeticImpl, &add(body)).len();
        assert_eq!(n("S(self.0 - o.0)"), 1);
        // Another operator, or a comparison, a negation or a `!` beside it, makes it two.
        assert_eq!(n("S(self.0 - o.0 + 1)"), 0);
        assert_eq!(n("if self.0 > o.0 { S(self.0 - o.0) } else { S(0) }"), 0);
        assert_eq!(n("S(-self.0 - 1)"), 0);
        assert_eq!(n("S(self.0 + o.0)"), 0);
        // One in a closure isn't counted, so the one outside it is alone; the one inside is reported too.
        assert_eq!(n("let f = |a: u8| a - 1; S(self.0 * o.0)"), 2);
        assert_eq!(n("let f = |a: u8| a - 1; S(self.0)"), 0);
        // A dereference, an assignment, a cast and an index are no operators.
        assert_eq!(n("let mut x = *self.0; x = x as u8; S(o.0[1 - 0])"), 1);
        // What a macro writes is unknown.
        assert_eq!(n("S(self.0 - o.0 + m!())"), 0);
        assert_eq!(n("assert!(true); S(self.0 - o.0)"), 0);
        // An item or a constant has its own body.
        assert_eq!(n("fn g() -> u8 { 1 + 2 } S(self.0 - o.0)"), 1);
        assert_eq!(n("let a = [0u8; 1 + 1]; S(self.0 - o.0)"), 1);
    }

    #[test]
    fn only_a_method_of_an_impl_of_one_of_stds_operators() {
        let text = "use std::ops::{Add, Neg};\nimpl Add for S { fn add(self, o: S) -> S { fn inner() -> u8 { 1 - 1 } S(0) } }\nimpl Neg for S { fn neg(self) -> S { S(1 - 1) } }\nimpl Add for S { const C: u8 = 1 - 1; }\n";
        assert_eq!(places(Lint::SuspiciousArithmeticImpl, text), []);
    }
}
