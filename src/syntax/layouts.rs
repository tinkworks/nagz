//! Lints on a type whose layout is asked for without a `#[repr]`: `trailing_empty_array` of clippy's `nursery` and `default_union_representation` of
//! its `restriction` group.
//!
//! Ported from their files in clippy (rust-clippy at `rust-1.100.0`), where each is a late pass: the one asks for the length of an array, which
//! [`Cx`] reads where it is a number or a constant that is set to one, and the other for the fields that take no space, which [`is_nothing`] tells.

use super::constructs::is_checked;
use super::idioms::resolve::{Ns, std_path};
use super::options::facts::facts;
use super::options::ty::{Cx, Length, Ty};
use super::scan::{Demand, wanted};
use super::std_values::alias;
use super::{Place, Sink, bare};
use crate::source::{cfg_attr, head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, SyntaxToken};

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::DefaultUnionRepresentation, Lint::TrailingEmptyArray];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::STRUCT | SyntaxKind::UNION)
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    match node.kind() {
        SyntaxKind::STRUCT if wanted(Lint::TrailingEmptyArray) => array(node, outside, sink),
        SyntaxKind::UNION if wanted(Lint::DefaultUnionRepresentation) => union(node, outside, sink),
        _ => {}
    }
}

/// Is one of what the attributes of `node` say in a `repr(..)` such that `ask` says yes? `None` when a `cfg_attr` gives a `repr`, so that it may be.
fn has_repr(node: &SyntaxNode, ask: impl Fn(&str) -> bool) -> Option<bool> {
    let mut found = false;
    for attribute in own_attrs(node) {
        if let Some(said) = attribute.strip_prefix("repr(").and_then(|r| r.strip_suffix(')')) {
            found |= said.split(',').any(|one| ask(one.trim()));
        } else if cfg_attr(&attribute).is_some_and(|(_, given)| given.iter().any(|a| a.contains("repr("))) {
            return None;
        }
    }
    Some(found)
}

/// Is `field` there in some builds only?
fn is_under_a_cfg(field: &SyntaxNode) -> bool {
    own_attrs(field).any(|a| a.starts_with("cfg"))
}

/// `struct S { a: u8, b: [u8; 0] }`.
fn array(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(item) = ast::Struct::cast(node.clone()) else { return };
    let last = match item.field_list() {
        Some(ast::FieldList::RecordFieldList(list)) => list.fields().last().map(|f| (f.syntax().clone(), f.ty())),
        Some(ast::FieldList::TupleFieldList(list)) => list.fields().last().map(|f| (f.syntax().clone(), f.ty())),
        None => None,
    };
    let Some((field, Some(ty))) = last else { return };
    // Most are of a type that has a name, and only an alias of the file with that is an array.
    let may_be_one = match &ty {
        ast::Type::ArrayType(_) | ast::Type::ParenType(_) => true,
        ast::Type::PathType(p) => p.path().is_some_and(|path| names_an_alias(&path, outside)),
        _ => false,
    };
    if !may_be_one || is_under_a_cfg(&field) {
        return;
    }
    if matches!(Cx::new(node, outside).ty(&ty), Ty::Array(_, Length::Is(0))) && has_repr(node, |_| true) == Some(false) {
        let message = "trailing zero-sized array in a struct which is not marked with a `repr` attribute";
        sink(Lint::TrailingEmptyArray, node, head_start(node), message.into());
    }
}

/// Is `path` a name alone, of an alias of the file?
fn names_an_alias(path: &ast::Path, outside: Option<&Place<'_>>) -> bool {
    if path.qualifier().is_some() {
        return false;
    }
    let Some(name) = path.segment().filter(|s| s.generic_arg_list().is_none()).and_then(|s| s.name_ref()) else { return false };
    let facts = facts(path.syntax(), outside);
    facts.defs.get(bare(name.text())).is_some_and(|items| items.iter().any(|item| item.kind() == SyntaxKind::TYPE_ALIAS))
}

/// `union U { a: u8, b: i8 }`.
fn union(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(item) = ast::Union::cast(node.clone()) else { return };
    if has_repr(node, |one| one == "C") != Some(false) {
        return;
    }
    let cx = Cx::new(node, outside);
    let fields = item.record_field_list().into_iter().flat_map(|l| l.fields()).filter(|f| !is_under_a_cfg(f.syntax()));
    let sized = counted(fields).filter(|f| f.ty().is_some_and(|ty| !is_nothing(&ty, &cx, DEEPEST)));
    if sized.take(2).count() == 2 {
        sink(Lint::DefaultUnionRepresentation, node, head_start(node), "this union has the default representation".into());
    }
}

/// How deep [`is_nothing`] looks into the types of the file.
const DEEPEST: usize = 8;

/// Do the values of `ty` take no space? Rustc doesn't say it of one whose layout a parameter decides, and a name that isn't known is taken for one that does.
fn is_nothing(ty: &ast::Type, cx: &Cx<'_>, depth: usize) -> bool {
    let Some(depth) = depth.checked_sub(1) else { return false };
    match ty {
        ast::Type::ParenType(p) => p.ty().is_some_and(|t| is_nothing(&t, cx, depth)),
        ast::Type::TupleType(t) => t.fields().all(|t| is_nothing(&t, cx, depth)),
        ast::Type::ArrayType(a) => {
            let Some(of) = a.ty() else { return false };
            let is_a_parameter = |t: &SyntaxToken| t.kind() == SyntaxKind::IDENT && cx.facts.generics.contains(bare(t.text()));
            let is_empty = matches!(cx.ty(ty), Ty::Array(_, Length::Is(0)));
            let mut tokens = of.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
            (is_empty && !tokens.any(|t| is_a_parameter(&t))) || is_nothing(&of, cx, depth)
        }
        ast::Type::PathType(p) => p.path().is_some_and(|path| is_a_name_of_nothing(&path, cx, depth)),
        _ => false,
    }
}

/// [`is_nothing`] for the type that `path` names.
fn is_a_name_of_nothing(path: &ast::Path, cx: &Cx<'_>, depth: usize) -> bool {
    let Some(segment) = path.segment() else { return false };
    let Some(name) = segment.name_ref().map(|n| bare(n.text()).to_string()) else { return false };
    if let Some(ty) = alias(path, cx.outside) {
        return is_nothing(&ty, cx, depth);
    }
    if path.qualifier().is_none()
        && let Some(item) = cx.facts.adt(&name)
    {
        let all = |list: Option<ast::FieldList>| match list {
            Some(ast::FieldList::RecordFieldList(l)) => l.fields().all(|f| f.ty().is_some_and(|t| is_nothing(&t, cx, depth))),
            Some(ast::FieldList::TupleFieldList(l)) => l.fields().all(|f| f.ty().is_some_and(|t| is_nothing(&t, cx, depth))),
            None => true,
        };
        if let Some(item) = ast::Struct::cast(item.clone()) {
            return all(item.field_list());
        }
        // One of two variants says which it is.
        let Some(variants) = ast::Enum::cast(item.clone()).and_then(|e| e.variant_list()) else { return false };
        return variants.variants().count() < 2 && variants.variants().all(|v| all(v.field_list()));
    }
    let is_known = |p: &[String]| {
        let p: Vec<&str> = p.iter().map(String::as_str).collect();
        matches!(p.as_slice(), ["std", "marker", "PhantomData" | "PhantomPinned"] | ["std", "mem", "ManuallyDrop" | "MaybeUninit"])
    };
    let Some(found) = std_path(path, Ns::Type, path.syntax(), cx.outside, &is_known).filter(|p| is_known(p)) else { return false };
    if found[1] == "marker" {
        return true;
    }
    let of = segment.generic_arg_list().into_iter().flat_map(|l| l.generic_args()).find_map(|a| match a {
        ast::GenericArg::TypeArg(t) => t.ty(),
        _ => None,
    });
    of.is_some_and(|t| is_nothing(&t, cx, depth))
}

/// What each lint of this module gets wrong ([`Lint::gap`]).
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::TrailingEmptyArray => {
            "an array whose length isn't written as a number, or as a constant of the file that is set to one, is missed (`[u8; 1 - 1]`, a constant or an alias of another file); so is a \
             struct with a `repr` that a `cfg_attr` gives, one whose last field is under a `cfg`, one that a macro writes, and code under a `cfg` that nagz can't tell to be on here"
        }
        Lint::DefaultUnionRepresentation => {
            "a field of a type that takes no space is counted for one that does where the type is of another file or crate, or is a struct or an alias that takes none only by what its parameter is \
             given (`W<()>`), so a union with one may be reported; a union with a `repr` that a `cfg_attr` gives is \
             missed, a field under a `cfg` isn't counted, and code under a `cfg` that nagz can't tell to be on here is missed, as is a union that a macro is given"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;

    // The places and the answers in these tests are clippy 1.100.1's (2026-12-30).

    #[test]
    fn an_empty_array_at_the_end_is_found() {
        let count = |text: &str| places(Lint::TrailingEmptyArray, text).len();
        for text in [
            "struct S { a: u8, b: [u8; 0] }",
            "struct S([u8; 0]);",
            "struct S<T> { b: [T; 0] }",
            "struct S([u8; Z]); const Z: usize = 0;",
            "struct S(E); type E = [u8; 0];",
            "#[derive(Clone)] #[must_use] struct S([u8; 0]);",
            "fn f() { struct S([u8; 0]); }",
            "fn f() { println!(\"{}\", { #[cfg(test)] println!(\"{}\", { struct S([u8; 0]); 1 }); 1 }); }",
        ] {
            assert_eq!(count(text), 1, "{text}");
        }
        for text in [
            "struct S([u8; 1]);",
            "struct S([u8; 0], u8);",
            "struct S([[u8; 0]; 1]);",
            "struct S<const N: usize>([u8; N]);",
            "enum S { A([u8; 0]) }",
            "struct S;",
            "struct S {}",
            "#[repr(C)] struct S([u8; 0]);",
            "#[repr(align(1))] struct S([u8; 0]);",
            "#[cfg_attr(a, repr(C))] struct S([u8; 0]);",
            "struct S(u8, #[cfg(a)] [u8; 0]);",
            "#[cfg(test)] mod t { struct S([u8; 0]); }",
            "fn f() { println!(\"{}\", { mod m { #![cfg(test)] struct S([u8; 0]); } 1 }); }",
        ] {
            assert_eq!(count(text), 0, "{text}");
        }
        let message = "trailing zero-sized array in a struct which is not marked with a `repr` attribute".to_string();
        assert_eq!(found(Lint::TrailingEmptyArray, "#[must_use]\npub struct S([u8; 0]);"), [(2, 1, message)]);
    }

    #[test]
    fn a_union_of_two_that_take_space_is_found() {
        let count = |ty: &str| {
            let types = "use std::{marker::PhantomData, mem::ManuallyDrop};\nstruct Unit;\nstruct Empty {}\nstruct One(u8);\nstruct Zeros((), Unit);\nenum A { A }\nenum B { A, B }\ntype Nothing = ();\ntype Byte = u8;\n";
            places(Lint::DefaultUnionRepresentation, &format!("{types}union U<T: Copy> {{ a: u8, b: {ty} }}")).len()
        };
        for ty in ["i8", "One", "B", "T", "[T; 0]", "ManuallyDrop<String>", "ManuallyDrop<T>", "Byte", "([T; 0],)", "a::Other", "[u8; 1]"] {
            assert_eq!(count(ty), 1, "{ty}");
        }
        for ty in [
            "()",
            "((), ())",
            "Unit",
            "Nothing",
            "ManuallyDrop<Nothing>",
            "Empty",
            "Zeros",
            "A",
            "PhantomData<u8>",
            "PhantomData<T>",
            "ManuallyDrop<()>",
            "ManuallyDrop<Unit>",
            "[u8; 0]",
            "[(); 5]",
            "std::marker::PhantomPinned",
        ] {
            assert_eq!(count(ty), 0, "{ty}");
        }
    }

    #[test]
    fn a_union_that_says_its_layout_is_left_alone() {
        let count = |attribute: &str| places(Lint::DefaultUnionRepresentation, &format!("{attribute}\nunion U {{ a: u8, b: i8 }}")).len();
        for attribute in ["", "#[repr(packed)]", "#[repr(align(32))]", "#[derive(Clone, Copy)]"] {
            assert_eq!(count(attribute), 1, "{attribute}");
        }
        for attribute in ["#[repr(C)]", "#[repr(C, packed)]", "#[repr(C)] #[repr(align(4))]", "#[cfg_attr(a, repr(C))]"] {
            assert_eq!(count(attribute), 0, "{attribute}");
        }
        assert_eq!(places(Lint::DefaultUnionRepresentation, "union U { a: u8, #[cfg(a)] b: i8 }"), []);
        let message = "this union has the default representation".to_string();
        assert_eq!(found(Lint::DefaultUnionRepresentation, "\npub(crate) union U { a: u8, b: i8 }"), [(2, 1, message)]);
    }

    #[test]
    fn they_are_off_until_something_turns_them_on() {
        for (lint, group, text) in [
            (Lint::TrailingEmptyArray, "nursery", "struct S([u8; 0]);"),
            (Lint::DefaultUnionRepresentation, "restriction", "union U { a: u8, b: i8 }"),
        ] {
            let count = |text: &str| crate::lint_source(text, &crate::Config::default()).iter().filter(|f| f.lint == lint).count();
            assert_eq!(count(text), 0);
            assert_eq!(count(&format!("#![warn(clippy::{group})]\n{text}")), 1);
        }
    }
}
