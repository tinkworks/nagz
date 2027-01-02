//! `uninhabited_references` of clippy's `nursery` group: a function that returns a reference to a type with no values, and a `*` that reads one.
//!
//! Ported from clippy's `uninhabited_references.rs` (rust-clippy at `rust-1.100.0`), a late pass that asks the compiler whether a type has values. Here that is
//! read of `!`, of `Infallible` and of the types that the file defines.

use super::arguments::is_value_s_end;
use super::constructs::is_checked;
use super::definitions::type_at;
use super::idioms::around;
use super::impls::types::{args_of, std_type, unparen};
use super::options::ty::{Cx, Ty};
use super::restrictions::may_leave_out;
use super::scan::Demand;
use super::{Place, Sink, Std, segments};
use crate::source::own_attrs;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::UninhabitedReferences];

const ANY: Demand = Demand::of(LINTS);

/// What this gets wrong, for [`Lint::gap`].
pub(crate) const GAP: &str = "a type that another file or crate defines, one whose parameter is given a type without values, and one of which a field or a variant is under a `cfg`; a `*` on something \
     whose type isn't written, or on a raw pointer; a `*` that gives a `!` or an `Infallible` where another type may be asked for; a function in the arguments of a macro, and what a macro writes";

/// How many types inside each other are looked at.
const DEEPEST: u32 = 8;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::FN | SyntaxKind::PREFIX_EXPR)
}

/// Can there be a finding in `tree`, the arguments of a macro: has it a `*` that reads, and doesn't multiply?
pub(super) fn may_find(tree: &SyntaxNode) -> bool {
    if !ANY.is_there() {
        return false;
    }
    let tokens = tree.descendants_with_tokens().filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia());
    let mut last = SyntaxKind::EOF;
    for token in tokens {
        if token.kind() == SyntaxKind::STAR && !is_value_s_end(last) {
            return true;
        }
        last = token.kind();
    }
    false
}

/// Run the lint on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() || !may_be_one(node) {
        return;
    }
    let (at, message) = match node.kind() {
        SyntaxKind::FN if outside.is_none() => {
            let Some(ty) = returned(node) else { return };
            (ty.syntax().text_range().start(), "dereferencing a reference to an uninhabited type would be undefined behavior")
        }
        SyntaxKind::PREFIX_EXPR if reads_one(node, outside) => {
            (node.text_range().start(), "dereferencing a reference to an uninhabited type is undefined behavior")
        }
        _ => return,
    };
    if is_checked(node, config, outside) {
        sink(Lint::UninhabitedReferences, node, at, message.into());
    }
}

/// Is `node` a function that returns something with a `&` at its start, or a `*`? The green tree says so without a node made, and most are neither.
fn may_be_one(node: &SyntaxNode) -> bool {
    let green = node.green();
    if node.kind() == SyntaxKind::PREFIX_EXPR {
        let first = green.children().find_map(NodeOrToken::into_token);
        return first.is_some_and(|t| SyntaxKind::from(t.kind().0) == SyntaxKind::STAR);
    }
    let returned = green.children().filter_map(NodeOrToken::into_node).find(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::RET_TYPE);
    returned.is_some_and(|ty| {
        let mut types = ty.children().filter_map(NodeOrToken::into_node);
        types.any(|ty| matches!(SyntaxKind::from(ty.kind().0), SyntaxKind::PAREN_TYPE | SyntaxKind::REF_TYPE))
    })
}

/// The type that the function `node` returns, when it has a body and that is a reference to a type without values.
fn returned(node: &SyntaxNode) -> Option<ast::RefType> {
    let function = ast::Fn::cast(node.clone())?;
    // To clippy an `async fn` returns a future.
    if function.body().is_none() || function.async_token().is_some() || function.gen_token().is_some() {
        return None;
    }
    let ast::Type::RefType(ty) = unparen(function.ret_type()?.ty()?) else { return None };
    is_empty(&ty.ty()?, DEEPEST).then_some(ty)
}

/// Is `node` a `*a` of a type without values?
fn reads_one(node: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let Some(read) = ast::PrefixExpr::cast(node.clone()).filter(|e| e.op_kind() == Some(ast::UnaryOp::Deref)) else { return false };
    let cx = Cx::new(node, outside);
    match cx.expr(&ast::Expr::PrefixExpr(read)) {
        Ty::Never => stays(node),
        // A method borrows what it is called on, and clippy asks for the type after that.
        Ty::Adt(name) => !is_a_receiver(node) && cx.facts.adt(&name).is_some_and(|item| has_no_values(item, DEEPEST)),
        _ => false,
    }
}

/// The node that is `node` with the parentheses around it, and what that is in.
fn out_of_parens(node: &SyntaxNode) -> (SyntaxNode, Option<SyntaxNode>) {
    let mut at = node.clone();
    while let Some(parens) = at.parent().filter(|p| p.kind() == SyntaxKind::PAREN_EXPR) {
        at = parens;
    }
    let parent = at.parent();
    (at, parent)
}

fn is_a_receiver(node: &SyntaxNode) -> bool {
    let (at, parent) = out_of_parens(node);
    parent.and_then(ast::MethodCallExpr::cast).and_then(|c| c.receiver()).is_some_and(|r| *r.syntax() == at)
}

/// Is `node`, of the type `!`, where nothing makes another type of it: what a `match` is on, what a `&` borrows, or what `let _` takes?
fn stays(node: &SyntaxNode) -> bool {
    let (at, parent) = out_of_parens(node);
    let Some(parent) = parent else { return false };
    match parent.kind() {
        SyntaxKind::MATCH_EXPR | SyntaxKind::REF_EXPR => true,
        SyntaxKind::LET_STMT => ast::LetStmt::cast(parent).is_some_and(|l| {
            l.ty().is_none() && matches!(l.pat(), Some(ast::Pat::WildcardPat(_))) && l.initializer().is_some_and(|e| *e.syntax() == at)
        }),
        _ => false,
    }
}

/// Has the type `ty` surely no values?
fn is_empty(ty: &ast::Type, fuel: u32) -> bool {
    let Some(fuel) = fuel.checked_sub(1) else { return false };
    let of = |ty: Option<ast::Type>| ty.is_some_and(|ty| is_empty(&ty, fuel));
    match ty {
        ast::Type::NeverType(_) => true,
        ast::Type::ParenType(ty) => of(ty.ty()),
        ast::Type::TupleType(ty) => ty.fields().any(|ty| is_empty(&ty, fuel)),
        ast::Type::ArrayType(ty) => {
            let length = ty.const_arg().map(|n| n.syntax().text().to_string());
            length.is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0)) && of(ty.ty())
        }
        ast::Type::PathType(path) => {
            let Some(path) = path.path() else { return false };
            match std_type(ty) {
                Some(Std::Infallible) => return true,
                Some(Std::Result) => {
                    let arguments = args_of(&path);
                    let all = arguments.iter().filter_map(|a| if let ast::GenericArg::TypeArg(a) = a { a.ty() } else { None });
                    return arguments.len() == 2 && all.filter(|ty| is_empty(ty, fuel)).count() == 2;
                }
                _ => {}
            }
            let Some(names) = segments(&path) else { return false };
            if names == ["Self"] {
                let around = around(path.syntax(), None);
                let is_owner = |n: &&SyntaxNode| matches!(n.kind(), SyntaxKind::IMPL | SyntaxKind::TRAIT);
                let of_an_impl = around.iter().find(is_owner).cloned().and_then(ast::Impl::cast).and_then(|i| i.self_ty());
                return of(of_an_impl);
            }
            type_at(&names, path.syntax()).is_some_and(|item| has_no_values(&item, fuel))
        }
        _ => false,
    }
}

/// Has the type that `item` defines surely no values: an enum of which no variant can be, or a struct of which a field can't?
fn has_no_values(item: &SyntaxNode, fuel: u32) -> bool {
    // What a `cfg` leaves out may be the one that counts.
    let is_open = |n: &SyntaxNode| own_attrs(n).any(|a| may_leave_out(&a));
    let has_an_empty_field = |list: Option<ast::FieldList>| {
        let fields: Vec<(SyntaxNode, Option<ast::Type>)> = match list {
            Some(ast::FieldList::RecordFieldList(list)) => list.fields().map(|f| (f.syntax().clone(), f.ty())).collect(),
            Some(ast::FieldList::TupleFieldList(list)) => list.fields().map(|f| (f.syntax().clone(), f.ty())).collect(),
            None => Vec::new(),
        };
        fields.iter().any(|(field, ty)| !is_open(field) && ty.as_ref().is_some_and(|ty| is_empty(ty, fuel)))
    };
    if let Some(of) = ast::Enum::cast(item.clone()) {
        return of.variant_list().is_some_and(|all| all.variants().all(|v| !is_open(v.syntax()) && has_an_empty_field(v.field_list())));
    }
    ast::Struct::cast(item.clone()).is_some_and(|of| has_an_empty_field(of.field_list()))
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2027-01-01).

    const TYPES: &str = "use std::convert::Infallible; enum E {} struct S { a: E } enum F { A(E) } enum G { A(E), B } ";

    /// The columns of the findings in `text`, after the types.
    fn columns(text: &str) -> Vec<usize> {
        let all = places(Lint::UninhabitedReferences, &format!("{TYPES}\n{text}"));
        all.into_iter().map(|(line, column)| if line == 2 { column as usize } else { 0 }).collect()
    }

    #[test]
    fn a_reference_to_nothing_is_not_to_be_returned() {
        for (ty, is_found) in [
            ("&'static Infallible", true),
            ("&'static !", true),
            ("&'static mut E", true),
            ("&'static S", true),
            ("&'static F", true),
            ("&'static G", false),
            ("&'static (E, u8)", true),
            ("&'static [E; 1]", true),
            ("&'static [E; 0]", false),
            ("&'static [E]", false),
            ("&'static Result<E, E>", true),
            ("&'static Result<u8, E>", false),
            ("&'static Option<E>", false),
            ("&'static Box<E>", false),
            ("&'static &'static E", false),
            ("Option<&'static E>", false),
            ("E", false),
        ] {
            assert_eq!(columns(&format!("fn f() -> {ty} {{ loop {{}} }}")), if is_found { vec![11] } else { vec![] }, "{ty}");
        }
        assert_eq!(columns("fn f() -> (&'static E) { loop {} }"), [12]);
        assert_eq!(columns("trait T { fn f(&self) -> &E; fn g(&self) -> &E { loop {} } fn h(&self) -> &Self { self } }"), [45]);
        assert_eq!(columns("impl E { fn f(&self) -> &Self { self } } impl G { fn f(&self) -> &Self { self } }"), [25]);
        assert_eq!(columns("async fn f(e: &E) -> &E { e }"), [0; 0]);
    }

    #[test]
    fn nothing_is_not_to_be_read() {
        for (text, want) in [
            ("fn f(e: &E) { match *e {} }", vec![21]),
            ("fn f(e: &E) { let _ = &*e; }", vec![24]),
            ("fn f(e: &&E) { match **e {} }", vec![22]),
            ("fn f(e: Box<E>) { match *e {} }", vec![25]),
            ("fn f(e: &G) { match *e { _ => {} } }", vec![]),
            ("fn f(e: &E) { match e { _ => {} } }", vec![]),
            ("fn f(e: &Infallible) { match *e {} }", vec![30]),
            ("fn f(e: &!) { match (*e) {} }", vec![22]),
            ("fn f(e: &!) { let _ = *e; }", vec![23]),
            // The compiler makes a `u8` of it.
            ("fn f(e: &!) -> u8 { *e }", vec![]),
            ("fn f(e: &E) { println!(\"{}\", match *e {}); }", vec![36]),
            ("fn f() { let g = |e: &E| match *e {}; }", vec![32]),
            ("impl E { fn f(&self) { match *self {} } }", vec![30]),
            ("impl S { fn f(&self) { let _ = *self; } }", vec![32]),
        ] {
            assert_eq!(columns(text), want, "{text}");
        }
    }
}
