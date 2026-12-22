//! `option_option` (`clippy_lints/src/types/option_option.rs`, called from `types/mod.rs`) and `ref_option_ref`
//! (`clippy_lints/src/ref_option_ref.rs`): `Option<Option<T>>` and `&Option<&T>`.
//!
//! Which types clippy gives to `option_option` is the walk of `types/mod.rs`: the signatures of functions that have a body or
//! are a trait's without one (not those of an `impl` of a trait, nor closures), the fields of structs, enums and unions, the
//! types of `const`s and `static`s and of a trait's associated items, and what is inside those types, but not the type of a
//! `let`, a cast, a `type` alias or an `impl` header. `ref_option_ref` sees every type.

use super::super::Place;
use super::super::Sink;
use super::super::idioms::resolve::std_type;
use super::reach::may_be_exported;
use crate::complexity::score;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasGenericArgs};
use ra_ap_syntax::{SyntaxKind, SyntaxNode};

/// Run the lints of this file on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    use SyntaxKind as K;
    match node.kind() {
        K::REF_TYPE => ref_option_ref(node, outside, sink),
        K::FN => function(node, config, outside, sink),
        K::RECORD_FIELD | K::TUPLE_FIELD => {
            if let Some(ty) = node.children().find_map(ast::Type::cast) {
                top(node, &ty, false, || may_be_exported(node), config, outside, sink);
            }
        }
        K::CONST | K::STATIC | K::TYPE_ALIAS => assoc_or_item(node, config, outside, sink),
        _ => {}
    }
}

/// The const or static `node`, or the associated type with a default in a trait.
fn assoc_or_item(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(parent) = node.parent() else { return };
    let owner = (parent.kind() == SyntaxKind::ASSOC_ITEM_LIST).then(|| parent.parent()).flatten();
    let asks = match owner.as_ref().map(SyntaxNode::kind) {
        // A trait's items are as exported as the trait.
        Some(SyntaxKind::TRAIT) => true,
        // The consts of an `impl` are never exported, to clippy; a trait's `impl` is left alone; a `type` alias is only
        // looked at in a trait, where its default is a type.
        Some(SyntaxKind::IMPL) | None if node.kind() == SyntaxKind::TYPE_ALIAS => return,
        Some(SyntaxKind::IMPL) => {
            if owner.and_then(ast::Impl::cast).is_some_and(|i| i.for_token().is_some()) {
                return;
            }
            false
        }
        Some(_) => return,
        // An extern block's `static` is a foreign item.
        None if parent.kind() == SyntaxKind::EXTERN_ITEM_LIST => return,
        None => true,
    };
    let ty = match node.kind() {
        SyntaxKind::CONST => ast::Const::cast(node.clone()).and_then(|c| c.ty()),
        SyntaxKind::STATIC => ast::Static::cast(node.clone()).and_then(|c| c.ty()),
        _ => ast::TypeAlias::cast(node.clone()).and_then(|c| c.ty()),
    };
    if let Some(ty) = ty {
        top(node, &ty, false, || asks && may_be_exported(node), config, outside, sink);
    }
}

/// The parameters and the return type of a function that isn't in an `impl` of a trait.
fn function(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(function) = ast::Fn::cast(node.clone()) else { return };
    if let Some(parent) = node.parent() {
        match parent.kind() {
            SyntaxKind::EXTERN_ITEM_LIST => return,
            SyntaxKind::ASSOC_ITEM_LIST if parent.parent().and_then(ast::Impl::cast).is_some_and(|i| i.for_token().is_some()) => return,
            _ => {}
        }
    }
    let exported = || may_be_exported(node);
    if let Some(params) = function.param_list() {
        for ty in params.self_param().and_then(|s| s.ty()).into_iter().chain(params.params().filter_map(|p| p.ty())) {
            top(node, &ty, true, exported, config, outside, sink);
        }
    }
    if let Some(ty) = function.ret_type().and_then(|r| r.ty()) {
        top(node, &ty, false, exported, config, outside, sink);
    }
}

/// `ty`, which is not in a body, with the item `level` that it is the type of and whether it is exported.
fn top(
    level: &SyntaxNode,
    ty: &ast::Type,
    parameter: bool,
    exported: impl FnOnce() -> bool,
    config: &Config,
    outside: Option<&Place<'_>>,
    sink: &mut Sink<'_>,
) {
    // Only a type that has the word `Option` can be one of the two lints', unless the file gives `Option` another name.
    if !crate::syntax::scan::names().option_renamed && !crate::syntax::scan::has_ident(ty.syntax(), "Option") {
        return;
    }
    // What the lints of `types` may not change in what a crate exports, and the type of a whole item either way.
    // `type_complexity` stops the walk where it reports a type, at the first, un-nested type only.
    if score(ty, parameter) > config.type_complexity_threshold {
        return;
    }
    if config.items.avoid_breaking_exported_api && exported() {
        return;
    }
    walk(level, ty, outside, sink);
}

/// What `check_ty` finds in `ty` and in the types in it.
fn walk(level: &SyntaxNode, ty: &ast::Type, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    match ty {
        ast::Type::ParenType(p) => {
            if let Some(inner) = p.ty() {
                walk(level, &inner, outside, sink);
            }
        }
        ast::Type::PathType(p) => {
            let Some(path) = p.path() else { return };
            if is_option_option(p, &path, outside) {
                sink(Lint::OptionOption, level, p.syntax().text_range().start(), "use of `Option<Option<T>>`".into());
                return;
            }
            // The other lints of `check_ty` that report a type end the walk there; whether one does depends on the types
            // that the names stand for, so what they could end it on isn't looked into.
            if may_be_reported_by_another(&path) {
                return;
            }
            for inner in types_of(&path) {
                walk(level, &inner, outside, sink);
            }
        }
        ast::Type::RefType(r) => {
            // `&Box<T>` is `borrowed_box`'s, which ends the walk.
            let Some(inner) = r.ty() else { return };
            if r.mut_token().is_none() && last_name(&peel(inner.clone())).is_some_and(|n| n == "Box") {
                return;
            }
            walk(level, &inner, outside, sink);
        }
        ast::Type::SliceType(s) => {
            if let Some(inner) = s.ty() {
                walk(level, &inner, outside, sink);
            }
        }
        ast::Type::ArrayType(a) => {
            if let Some(inner) = a.ty() {
                walk(level, &inner, outside, sink);
            }
        }
        ast::Type::PtrType(p) => {
            if let Some(inner) = p.ty() {
                walk(level, &inner, outside, sink);
            }
        }
        ast::Type::TupleType(t) => {
            for inner in t.fields() {
                walk(level, &inner, outside, sink);
            }
        }
        _ => {}
    }
}

/// The types that `path` holds, that `check_ty` goes into: the arguments of each of its segments and the types of
/// `<T as Trait>`.
fn types_of(path: &ast::Path) -> Vec<ast::Type> {
    let mut out = Vec::new();
    for part in std::iter::successors(Some(path.clone()), ast::Path::qualifier) {
        let Some(segment) = part.segment() else { continue };
        if let Some(list) = segment.generic_arg_list() {
            for arg in list.generic_args() {
                if let ast::GenericArg::TypeArg(t) = arg {
                    out.extend(t.ty());
                }
            }
        }
        if let Some(anchor) = segment.type_anchor() {
            out.extend(anchor.syntax().children().filter_map(ast::Type::cast));
        }
    }
    out
}

/// `ty` without its parentheses.
fn peel(mut ty: ast::Type) -> ast::Type {
    while let ast::Type::ParenType(p) = &ty {
        let Some(inner) = p.ty() else { break };
        ty = inner;
    }
    ty
}

/// The name that a path type ends in.
fn last_name(ty: &ast::Type) -> Option<String> {
    let ast::Type::PathType(p) = ty else { return None };
    p.path()?.segment()?.name_ref().map(|n| n.text().to_string())
}

/// Is `path` a name that `redundant_allocation`, `rc_buffer`, `vec_box`, `box_collection`, `linked_list`, `rc_mutex` or
/// `owned_cow` report in some types, and one of those types in it? Then they may end the walk, which this doesn't guess.
fn may_be_reported_by_another(path: &ast::Path) -> bool {
    const OUTER: &[&str] = &["Box", "Rc", "Arc", "Vec", "LinkedList", "Cow"];
    const INNER: &[&str] = &[
        "Box",
        "Rc",
        "Arc",
        "Vec",
        "String",
        "PathBuf",
        "OsString",
        "HashMap",
        "HashSet",
        "BTreeMap",
        "BTreeSet",
        "VecDeque",
        "BinaryHeap",
        "Mutex",
        "LinkedList",
        "Path",
        "OsStr",
        "str",
    ];
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    if !OUTER.contains(&name.text()) {
        return false;
    }
    if name.text() == "LinkedList" {
        return true;
    }
    types_of(path).into_iter().take(2).any(|t| {
        let t = peel(t);
        matches!(t, ast::Type::RefType(_)) || last_name(&t).is_some_and(|n| INNER.contains(&n.as_str()))
    })
}

/// Is `path` written as std's `Option`?
fn is_option(path: &ast::Path, at: &SyntaxNode, outside: Option<&Place<'_>>) -> bool {
    let is = |p: &[String]| p == ["std", "option", "Option"];
    std_type(path, at, outside, &is).is_some_and(|p| is(&p))
}

/// `Option<Option<T>>`, of std's.
fn is_option_option(ty: &ast::PathType, path: &ast::Path, outside: Option<&Place<'_>>) -> bool {
    let Some(first) = path.segment().and_then(|s| s.generic_arg_list()).and_then(|l| {
        l.generic_args().find_map(|a| match a {
            ast::GenericArg::TypeArg(t) => Some(t),
            _ => None,
        })
    }) else {
        return false;
    };
    let Some(ast::Type::PathType(inner)) = first.ty().map(peel) else { return false };
    let Some(inner_path) = inner.path() else { return false };
    is_option(path, ty.syntax(), outside) && is_option(&inner_path, inner.syntax(), outside)
}

/// `&Option<&T>`.
fn ref_option_ref(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(outer) = ast::RefType::cast(node.clone()) else { return };
    if outer.mut_token().is_some() {
        return;
    }
    let Some(ast::Type::PathType(option)) = outer.ty().map(peel) else { return };
    let Some(path) = option.path() else { return };
    let Some(list) = path.segment().and_then(|s| s.generic_arg_list()) else { return };
    let first = list.generic_args().find_map(|a| match a {
        ast::GenericArg::TypeArg(t) => t.ty(),
        _ => None,
    });
    let Some(ast::Type::RefType(inner)) = first.map(peel) else { return };
    if inner.mut_token().is_some() || !is_option(&path, option.syntax(), outside) {
        return;
    }
    sink(
        Lint::RefOptionRef,
        node,
        node.text_range().start(),
        "since `&` implements the `Copy` trait, `&Option<&T>` can be simplified to `Option<&T>`".into(),
    );
}

#[cfg(test)]
mod tests {
    use super::super::tests::{at, places};
    use crate::{Config, Lint};

    const O: Lint = Lint::OptionOption;
    const R: Lint = Lint::RefOptionRef;

    fn breaking(c: &mut Config) {
        c.items.avoid_breaking_exported_api = false;
    }

    #[test]
    fn option_of_option_in_what_clippy_looks_at() {
        assert_eq!(places(O, "fn f(x: Option<Option<u8>>) {}"), [(1, 9)]);
        assert_eq!(places(O, "fn f() -> Option<Option<u8>> { None }"), [(1, 11)]);
        assert_eq!(places(O, "struct S { a: Option<Option<u8>> }"), [(1, 15)]);
        assert_eq!(places(O, "struct S(Option<Option<u8>>);"), [(1, 10)]);
        assert_eq!(places(O, "enum E { A(Option<Option<u8>>), B { b: Option<Option<u8>> } }"), [(1, 12), (1, 40)]);
        assert_eq!(places(O, "union U { a: Option<Option<u8>> }"), [(1, 14)]);
        assert_eq!(places(O, "const C: Option<Option<u8>> = None;"), [(1, 10)]);
        assert_eq!(places(O, "static C: Option<Option<u8>> = None;"), [(1, 11)]);
        assert_eq!(places(O, "trait T { fn f(x: Option<Option<u8>>); }"), [(1, 19)]);
        assert_eq!(places(O, "trait T { fn f(x: Option<Option<u8>>) {} }"), [(1, 19)]);
        assert_eq!(places(O, "trait T { const C: Option<Option<u8>>; type X = Option<Option<u8>>; }"), [(1, 20), (1, 49)]);
        assert_eq!(places(O, "impl S { fn f(&self, x: Option<Option<u8>>) {} const C: Option<Option<u8>> = None; }"), [(1, 25), (1, 57)]);
        assert_eq!(places(O, "fn f(x: Vec<Option<Option<u8>>>, y: (u8, &[Option<Option<u8>>])) {}"), [(1, 13), (1, 44)]);
        assert_eq!(places(O, "fn f(x: std::option::Option<std::option::Option<u8>>) {}"), [(1, 9)]);
        assert_eq!(places(O, "fn f(x: core::option::Option<::core::option::Option<u8>>) {}"), [(1, 9)]);
        assert_eq!(places(O, "fn f(x: Box<dyn Fn(Option<Option<u8>>)>) {}"), []);
        assert_eq!(places(O, "fn f(x: Option<Option<u8>>, y: Option<Option<u8>>) {}"), [(1, 9), (1, 32)]);
        assert_eq!(places(O, "fn f() { fn g(x: Option<Option<u8>>) {} }"), [(1, 18)]);
    }

    #[test]
    fn where_clippy_does_not_look() {
        assert_eq!(places(O, "fn f() { let x: Option<Option<u8>> = None; let c = |y: Option<Option<u8>>| 1; }"), []);
        assert_eq!(places(O, "fn f() { let x = 1 as Option<Option<u8>>; }"), []);
        assert_eq!(places(O, "type T = Option<Option<u8>>;"), []);
        assert_eq!(places(O, "impl Trait<Option<Option<u8>>> for S {}"), []);
        assert_eq!(places(O, "impl T for S { fn f(x: Option<Option<u8>>) {} const C: Option<Option<u8>> = None; }"), []);
        assert_eq!(places(O, "extern \"C\" { fn f(x: Option<Option<u8>>); static S: Option<Option<u8>>; }"), []);
        assert_eq!(places(O, "fn f(x: fn(Option<Option<u8>>)) {}"), []);
        assert_eq!(places(O, "fn f(x: Option<u8>, y: Option<Vec<Option<u8>>>) {}"), []);
    }

    /// As real clippy 1.100.1 has it (2026-12-21).
    #[test]
    fn a_glob_of_a_module_of_the_file_gives_only_what_the_module_has() {
        let f = "fn f(x: &Option<&u8>) {}\n";
        let of = |before: &str| places(R, &format!("{before}\n{f}")).len();
        assert_eq!(of("use self::m::*; mod m { pub fn g() {} }"), 1);
        assert_eq!(of("use self::m::n::*; mod m { pub mod n { pub struct S; } }"), 1);
        assert_eq!(of("use self::E::*; enum E { A, B }"), 1);
        assert_eq!(of("use self::m::*; mod m { pub use self::n::*; pub mod n {} }"), 1);
        // One that has the name, or may have it.
        for unknown in [
            "use self::m::*; mod m { pub struct Option<T>(T); }",
            "use self::m::*; mod m { pub use self::n::*; pub mod n { pub struct Option<T>(T); } }",
            "use self::m::*; mod m { pub use crate::x::*; }",
            "use self::m::*; mod m { pub use super::*; }",
            "use self::m::*; mod m { items!(); }",
            "use self::m::*; #[cfg(unix)] mod m {} #[cfg(windows)] mod m {}",
            "use self::m::*; mod m;",
            "use self::m::*;",
        ] {
            assert_eq!(of(unknown), 0, "{unknown}");
        }
        assert_eq!(places(R, "mod m {}\nfn f() { use self::m::*; fn g(x: &Option<&u8>) {} }").len(), 1);
    }

    #[test]
    fn only_std_option_is_one() {
        assert_eq!(places(O, "struct Option<T>(T);\nfn f(x: Option<Option<u8>>) {}"), []);
        assert_eq!(places(O, "mod m { pub struct Option<T>(T); }\nuse m::Option;\nfn f(x: Option<Option<u8>>) {}"), []);
        assert_eq!(places(O, "use m::*;\nfn f(x: Option<Option<u8>>) {}"), []);
        assert_eq!(places(O, "use std::option::Option as O;\nfn f(x: O<O<u8>>) {}"), [(2, 9)]);
        assert_eq!(places(O, "use std::option;\nfn f(x: option::Option<option::Option<u8>>) {}"), [(2, 9)]);
        assert_eq!(places(O, "struct Option<T>(T);\nfn f(x: Option<std::option::Option<u8>>) {}"), []);
        assert_eq!(places(O, "type A = Option<u8>;\nfn f(x: Option<A>, y: A) {}"), []);
        assert_eq!(places(O, "fn f(x: Option<Self::O>) {}"), []);
    }

    #[test]
    fn what_a_crate_exports_is_left_alone_unless_the_option_says() {
        let text =
            "pub fn f(x: Option<Option<u8>>) {}\npub struct S { pub a: Option<Option<u8>> }\npub const C: Option<Option<u8>> = None;";
        assert_eq!(places(O, text), []);
        assert_eq!(at(O, breaking, text), [(1, 13), (2, 23), (3, 14)]);
        // Not `pub`, not exported, and in a body nothing is.
        assert_eq!(places(O, "pub(crate) fn f(x: Option<Option<u8>>) {}\nfn g(x: Option<Option<u8>>) {}"), [(1, 20), (2, 9)]);
        assert_eq!(places(O, "pub struct S { a: Option<Option<u8>> }"), [(1, 19)]);
        assert_eq!(places(O, "fn f() { pub fn g(x: Option<Option<u8>>) {} }"), [(1, 22)]);
        // A method is as exported as its type; a type of the file that is private has none.
        assert_eq!(places(O, "pub struct S;\nimpl S { pub fn f(x: Option<Option<u8>>) {} fn g(x: Option<Option<u8>>) {} }"), [(2, 53)]);
        assert_eq!(places(O, "struct S;\nimpl S { pub fn f(x: Option<Option<u8>>) {} }"), [(2, 22)]);
        // The consts of an `impl` are never exported, a trait's are as the trait.
        assert_eq!(places(O, "pub struct S;\nimpl S { pub const C: Option<Option<u8>> = None; }"), [(2, 23)]);
        assert_eq!(places(O, "pub trait T { fn f(x: Option<Option<u8>>); }\ntrait U { fn f(x: Option<Option<u8>>); }"), [(2, 19)]);
        // A `pub` item of a module that isn't `pub` may be re-exported, unless the module is for tests.
        assert_eq!(places(O, "mod m { pub fn f(x: Option<Option<u8>>) {} }"), [(1, 21)]);
        assert_eq!(places(O, "mod m { pub fn f(x: Option<Option<u8>>) {} }\npub use m::f;"), []);
        assert_eq!(places(O, "mod m { pub fn f(x: Option<Option<u8>>) {} }\npub(crate) use m::f;"), [(1, 21)]);
        assert_eq!(places(O, "mod m { pub fn f(x: Option<Option<u8>>) {} }\npub use m::*;"), []);
        assert_eq!(places(O, "pub mod m { mod n { pub fn f(x: Option<Option<u8>>) {} } }"), [(1, 33)]);
        assert_eq!(places(O, "pub mod m { pub mod n { pub fn f(x: Option<Option<u8>>) {} } }"), []);
        assert_eq!(places(O, "pub mod m { pub mod n { pub(crate) fn f(x: Option<Option<u8>>) {} } }"), [(1, 44)]);
        assert_eq!(places(O, "#[cfg(test)]\nmod m { pub fn f(x: Option<Option<u8>>) {} }"), [(2, 21)]);
        assert_eq!(places(O, "pub enum E { A(Option<Option<u8>>) }\nenum F { A(Option<Option<u8>>) }"), [(2, 12)]);
    }

    #[test]
    fn a_type_that_other_lints_report_is_not_gone_into() {
        assert_eq!(places(O, "fn f(x: Rc<Box<Option<Option<u8>>>>) {}"), []);
        assert_eq!(places(O, "fn f(x: Vec<Box<Option<Option<u8>>>>) {}"), []);
        assert_eq!(places(O, "fn f(x: &Box<Option<Option<u8>>>) {}"), []);
        assert_eq!(places(O, "fn f(x: LinkedList<Option<Option<u8>>>) {}"), []);
        assert_eq!(places(O, "fn f(x: Box<Option<Option<u8>>>) {}"), [(1, 13)]);
        assert_eq!(places(O, "fn f(x: Arc<Option<Option<u8>>>) {}"), [(1, 13)]);
    }

    #[test]
    fn a_type_that_is_too_complex_is_left_to_type_complexity() {
        let none = |c: &mut Config| c.type_complexity_threshold = 0;
        let some = |c: &mut Config| c.type_complexity_threshold = 1000;
        assert_eq!(at(O, none, "fn f(x: Option<Option<u8>>) {}"), []);
        assert_eq!(at(O, some, "fn f(x: Option<Option<u8>>) {}"), [(1, 9)]);
        // The score is of the whole type, once: what is in it isn't scored again.
        assert_eq!(at(O, none, "fn f(x: Vec<Option<Option<u8>>>) {}"), []);
    }

    #[test]
    fn allow_on_the_field_or_the_function() {
        assert_eq!(places(O, "struct S { #[allow(clippy::option_option)] a: Option<Option<u8>>, b: Option<Option<u8>> }"), [(1, 70)]);
        assert_eq!(places(O, "#[allow(clippy::option_option)]\nfn f(x: Option<Option<u8>>) {}"), []);
    }

    #[test]
    fn a_reference_to_an_option_of_a_reference() {
        assert_eq!(places(R, "fn f(x: &Option<&u8>) {}"), [(1, 9)]);
        assert_eq!(places(R, "fn f(x: &'a Option<&'b u8>) {}"), [(1, 9)]);
        assert_eq!(places(R, "fn f() { let x: &Option<&u8> = &Some(&0); let y = a as &std::option::Option<&u8>; }"), [(1, 17), (1, 56)]);
        assert_eq!(places(R, "type T = Vec<&Option<&u8>>;"), [(1, 14)]);
        assert_eq!(places(R, "impl T for S { fn f(x: &Option<&u8>) {} }"), [(1, 24)]);
        assert_eq!(places(R, "fn f(x: &Option<&Option<&u8>>) {}"), [(1, 9), (1, 17)]);
        assert_eq!(places(R, "fn f(x: &(Option<&u8>)) {}"), [(1, 9)]);
    }

    #[test]
    fn what_is_not_a_reference_to_an_option_of_a_reference() {
        assert_eq!(places(R, "fn f(x: &mut Option<&u8>) {}"), []);
        assert_eq!(places(R, "fn f(x: &Option<u8>) {}"), []);
        assert_eq!(places(R, "fn f(x: &Option<&mut u8>) {}\nfn g(x: &Option<Box<&u8>>) {}"), []);
        assert_eq!(places(R, "fn f(x: Option<&u8>) {}"), []);
        assert_eq!(places(R, "fn f(x: &Vec<&u8>) {}"), []);
        assert_eq!(places(R, "struct Option<T>(T);\nfn f(x: &Option<&u8>) {}"), []);
        assert_eq!(places(R, "type A<T> = Option<T>;\nfn f(x: &A<&u8>) {}"), []);
        assert_eq!(places(R, "fn f(x: &Option<&u8>) {}\n#[allow(clippy::ref_option_ref)]\nfn g(x: &Option<&u8>) {}"), [(1, 9)]);
        // Exported or not, it is reported.
        assert_eq!(places(R, "pub fn f(x: &Option<&u8>) {}"), [(1, 13)]);
    }
}
