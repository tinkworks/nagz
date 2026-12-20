//! `struct_excessive_bools` and `fn_params_excessive_bools` (`clippy_lints/src/excessive_bools.rs`): more `bool`s than
//! `max-struct-bools` fields or `max-fn-params-bools` parameters.

use super::super::Sink;
use crate::source::{head_start, own_attrs};
use crate::{Config, Lint};
use ra_ap_syntax::AstToken;
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Is `ty` written `bool`? A type that a `type` alias or a generic parameter named `bool` makes isn't looked for.
pub(super) fn is_bool(ty: &ast::Type) -> bool {
    let mut ty = ty.clone();
    while let ast::Type::ParenType(p) = &ty {
        let Some(inner) = p.ty() else { return false };
        ty = inner;
    }
    let ast::Type::PathType(path) = ty else { return false };
    path.path().is_some_and(|p| is_primitive(&p, "bool"))
}

/// Is `path` the primitive type `name`, written alone or as `std::primitive::name`?
pub(super) fn is_primitive(path: &ast::Path, name: &str) -> bool {
    let plain = |p: &ast::Path, want: &str| {
        p.segment()
            .is_some_and(|s| s.generic_arg_list().is_none() && s.type_anchor().is_none() && s.name_ref().is_some_and(|n| n.text() == want))
    };
    if !plain(path, name) {
        return false;
    }
    match path.qualifier() {
        None => true,
        Some(q) => {
            plain(&q, "primitive")
                && q.qualifier().is_some_and(|c| plain(&c, "std") || plain(&c, "core"))
                && q.qualifier().and_then(|c| c.qualifier()).is_none()
        }
    }
}

/// `struct S { a: bool, .. }`, of any kind of struct, with more `bool`s than the option allows.
pub(super) fn structure(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(item) = ast::Struct::cast(node.clone()) else { return };
    let types: Vec<Option<ast::Type>> = match item.field_list() {
        Some(ast::FieldList::RecordFieldList(l)) => l.fields().map(|f| f.ty()).collect(),
        Some(ast::FieldList::TupleFieldList(l)) => l.fields().map(|f| f.ty()).collect(),
        None => Vec::new(),
    };
    let max = config.max_struct_bools;
    if types.len() as u64 <= max || (types.iter().flatten().filter(|t| is_bool(t)).count() as u64) <= max {
        return;
    }
    // Any `repr`: a layout that an enum would change. One under a `cfg_attr` may or may not be there: not said.
    if own_attrs(node).any(|a| has_repr(&a)) {
        return;
    }
    sink(Lint::StructExcessiveBools, node, head_start(node), format!("more than {max} bools in a struct").into());
}

/// Is the attribute `attr`, as `source::attr_text` gives it, a `repr`, or a `cfg_attr` that may give one?
fn has_repr(attr: &str) -> bool {
    if let Some((when, attrs)) = crate::source::cfg_attr(attr) {
        // Where the predicate is known to be off there is none; where it isn't known, it may be there.
        return crate::cfg::holds(when, false) != Some(false) && attrs.into_iter().any(has_repr);
    }
    attr == "repr" || attr.starts_with("repr(")
}

/// A function with more `bool` parameters than the option allows: not one of a trait's `impl`, of another ABI than Rust's,
/// or of a block of `extern`; a method of a trait that has no body is the trait's own.
pub(super) fn function(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    let max = config.max_fn_params_bools;
    if function.abi().is_some_and(|a| a.abi_string().is_none_or(|s| s.text() != "\"Rust\"")) {
        return;
    }
    if let Some(parent) = node.parent() {
        match parent.kind() {
            SyntaxKind::EXTERN_ITEM_LIST => return,
            SyntaxKind::ASSOC_ITEM_LIST if parent.parent().and_then(ast::Impl::cast).is_some_and(|i| i.for_token().is_some()) => return,
            _ => {}
        }
    }
    let Some(params) = function.param_list() else { return };
    let own = params.self_param().and_then(|s| s.ty()).into_iter();
    if (own.chain(params.params().filter_map(|p| p.ty())).filter(is_bool).count() as u64) <= max {
        return;
    }
    sink(Lint::FnParamsExcessiveBools, node, head_start(node), format!("more than {max} bools in function parameters").into());
}

#[cfg(test)]
mod tests {
    use super::super::tests::{at, places};
    use crate::Lint;

    const S: Lint = Lint::StructExcessiveBools;
    const F: Lint = Lint::FnParamsExcessiveBools;

    #[test]
    fn a_struct_has_more_bools_than_the_option_allows() {
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: bool }"), [(1, 1)]);
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool }"), []);
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: u8 }"), []);
        assert_eq!(places(S, "struct S(bool, bool, bool, bool);"), [(1, 1)]);
        let two = |c: &mut crate::Config| c.max_struct_bools = 2;
        assert_eq!(at(S, two, "struct S { a: bool, b: bool, c: bool }"), [(1, 1)]);
        assert_eq!(at(S, two, "struct S { a: bool, b: bool }"), []);
        let none = |c: &mut crate::Config| c.max_struct_bools = 0;
        assert_eq!(at(S, none, "struct S { a: bool }"), [(1, 1)]);
        assert_eq!(at(S, none, "struct S {}\nstruct T;\nstruct U { a: u8 }"), []);
    }

    #[test]
    fn only_a_bool_written_as_one_is_counted() {
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: &bool, e: Option<bool>, f: Vec<bool>, g: [bool; 2] }"), []);
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: (bool) }"), [(1, 1)]);
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: std::primitive::bool }"), [(1, 1)]);
        assert_eq!(places(S, "struct S { a: bool, b: bool, c: bool, d: other::bool }"), []);
    }

    #[test]
    fn a_struct_with_a_repr_is_left_alone() {
        let many = "struct S { a: bool, b: bool, c: bool, d: bool }";
        assert_eq!(places(S, &format!("#[repr(C)]\n{many}")), []);
        assert_eq!(places(S, &format!("#[repr(transparent)]\n{many}")), []);
        assert_eq!(places(S, &format!("#[derive(Clone)]\n{many}")), [(2, 1)]);
        assert_eq!(places(S, &format!("#[cfg_attr(all(), repr(C))]\n{many}")), []);
        assert_eq!(places(S, &format!("#[cfg_attr(any(), repr(C))]\n{many}")), [(2, 1)]);
        assert_eq!(places(S, &format!("#[cfg_attr(unknown_thing, repr(C))]\n{many}")), []);
        assert_eq!(places(S, &format!("#[cfg_attr(all(), derive(Clone))]\n{many}")), [(2, 1)]);
        assert_eq!(places(S, &format!("#[allow(clippy::struct_excessive_bools)]\n{many}")), []);
        assert_eq!(places(S, &format!("/// docs\n#[derive(Clone)]\npub {many}")), [(3, 1)]);
    }

    #[test]
    fn a_function_has_more_bool_parameters_than_the_option_allows() {
        let four = "a: bool, b: bool, c: bool, d: bool";
        assert_eq!(places(F, &format!("fn f({four}) {{}}")), [(1, 1)]);
        assert_eq!(places(F, &format!("pub const fn f({four}) {{}}")), [(1, 1)]);
        assert_eq!(places(F, "fn f(a: bool, b: bool, c: bool) {}"), []);
        assert_eq!(places(F, "fn f(a: bool, b: bool, c: bool, d: &bool, e: Option<bool>) {}"), []);
        let none = |c: &mut crate::Config| c.max_fn_params_bools = 0;
        assert_eq!(at(F, none, "fn f(a: bool) {}"), [(1, 1)]);
        assert_eq!(at(F, none, "fn f(a: u8) {}\nfn g() {}"), []);
    }

    #[test]
    fn methods_count_without_their_self() {
        let four = "a: bool, b: bool, c: bool, d: bool";
        assert_eq!(places(F, &format!("impl S {{ fn f(&self, {four}) {{}} }}")), [(1, 10)]);
        assert_eq!(places(F, "impl S { fn f(&self, a: bool, b: bool, c: bool) {} }"), []);
        assert_eq!(places(F, &format!("trait T {{ fn f({four}); }}")), [(1, 11)]);
        assert_eq!(places(F, &format!("trait T {{ fn f({four}) {{}} }}")), [(1, 11)]);
        assert_eq!(places(F, &format!("fn g() {{ fn f({four}) {{}} }}")), [(1, 10)]);
    }

    #[test]
    fn a_trait_impl_and_another_abi_are_left_alone() {
        let four = "a: bool, b: bool, c: bool, d: bool";
        assert_eq!(places(F, &format!("impl T for S {{ fn f({four}) {{}} }}")), []);
        assert_eq!(places(F, &format!("extern \"C\" fn f({four}) {{}}")), []);
        assert_eq!(places(F, &format!("extern fn f({four}) {{}}")), []);
        assert_eq!(places(F, &format!("extern \"C\" {{ fn f({four}); }}")), []);
        assert_eq!(places(F, &format!("extern \"Rust\" fn f({four}) {{}}")), [(1, 1)]);
        assert_eq!(places(F, &format!("fn g(x: u8) {{ let c = |{four}| 1; }}")), []);
        assert_eq!(places(F, &format!("#[allow(clippy::fn_params_excessive_bools)]\nfn f({four}) {{}}")), []);
        assert_eq!(places(F, &format!("impl T for S {{ fn f() {{ fn g({four}) {{}} }} }}")), [(1, 25)]);
    }
}
