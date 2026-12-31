//! The tests of the lints of [`super`] that [`super::types`] doesn't have.

use super::super::tests::{found, places};
use crate::{Config, Level, Lint, lint_source};

fn numbered(text: &str) -> Vec<(u32, u32)> {
    places(Lint::InitNumberedFields, text)
}

#[test]
fn a_tuple_struct_with_fields_in_a_struct_expression_is_reported_at_its_start() {
    let text = "struct S(u8, u8);\nfn f() { let _ = S { 1: 2, 0: 1 }; let _ = (S { 0: 1, 1: 2 }); }";
    assert_eq!(numbered(text), [(2, 18), (2, 44)]);
    let message = found(Lint::InitNumberedFields, "struct S(u8);\nfn f() { S { 0: 1 }; }");
    assert_eq!(message, [(2, 10, "used a field initializer for a tuple struct".to_string())]);
    assert_eq!(numbered("struct S(u8);\nimpl S { fn f() -> Self { Self { 0: 1 } } }"), [(2, 27)]);
}

#[test]
fn a_base_or_a_name_that_is_no_number_is_left() {
    assert_eq!(numbered("struct S(u8, u8);\nfn f() { S { 0: 1, 1: 2, ..s }; S { 0: 1, a: 2 }; S { a }; S {}; }"), []);
}

#[test]
fn what_is_out_of_order_has_no_side_effect() {
    let text = |a: &str, b: &str| format!("struct S(u8, u8);\nfn f() {{ S {{ {a}, {b} }}; }}");
    let count = |a: &str, b: &str| numbered(&text(a, b)).len();
    assert_eq!(count("1: x", "0: y"), 1);
    assert_eq!(count("1: x.y", "0: -z"), 1);
    assert_eq!(count("1: g()", "0: 1"), 0);
    assert_eq!(count("0: g()", "1: 1"), 1);
    assert_eq!(count("1: 1", "0: x.m()"), 0);
    assert_eq!(count("1: 1", "0: { x }"), 0);
    assert_eq!(count("1: 1", "0: a = 1"), 0);
    assert_eq!(count("1: 1", "0: a += 1"), 0);
    assert_eq!(count("1: 1", "0: 1..=2"), 0);
    assert_eq!(count("1: 1", "0: 1..2"), 1);
    assert_eq!(count("1: 1", "0: Some(a.b)"), 1);
    assert_eq!(count("1: 1", "0: Some(f())"), 0);
    assert_eq!(count("1: 1", "0: f(1)"), 0);
    assert_eq!(count("1: 1", "0: (a, f()).0"), 0);
    assert_eq!(count("1: 1", "0: [a; 2][0]"), 1);
    assert_eq!(count("1: 1", "0: P { a: f() }"), 0);
    assert_eq!(count("1: 1", "0: P { a: 1 }"), 1);
    assert_eq!(count("1: 1", "0: m!()"), 0);
    assert_eq!(count("1: 1", "0: || 1"), 0);
    assert_eq!(count("1: 1", "0: a as u8"), 1);
    assert_eq!(count("1: 1", "0: &a[1]"), 1);
    assert_eq!(count("1: 1", "0: a && b"), 1);
}

#[test]
fn the_name_is_a_struct_or_a_variant_the_module_declares_or_self() {
    assert_eq!(numbered("struct S(u8);\nfn f() { S { 0: 1 }; }").len(), 1);
    assert_eq!(numbered("type S = T;\nfn f() { S { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("struct T(u8);\ntype S = T;\nfn f() { S { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("use a::S;\nfn f() { S { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("fn f() { S { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("enum E { V(u8) }\nfn f() { E::V { 0: 1 }; }").len(), 1);
    assert_eq!(numbered("enum E { V(u8) }\nfn f() { E::W { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("struct E(u8);\nfn f() { E::V { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("mod m { pub struct S(pub u8); }\nfn f() { m::S { 0: 1 }; }").len(), 0);
    assert_eq!(numbered("struct S(u8);\nmod m { fn f() { S { 0: 1 }; } }").len(), 0);
    assert_eq!(numbered("struct S(u8);\nmod m { struct S(u8); fn f() { S { 0: 1 }; } }").len(), 1);
    assert_eq!(numbered("fn f() { struct S(u8); S { 0: 1 }; }").len(), 1);
    assert_eq!(numbered("fn f() { struct S(u8); { type S = u8; S { 0: 1 }; } }").len(), 0);
    assert_eq!(numbered("struct S(u8); struct S(u8);\nfn f() { S { 0: 1 }; }").len(), 0);
}

#[test]
fn the_level_of_a_struct_expression_is_its_own() {
    let text = "struct S(u8);\nfn f() { #[allow(clippy::init_numbered_fields)] S { 0: 1 }; S { 0: 1 }; }";
    assert_eq!(numbered(text).len(), 1);
}

fn no_mangle(text: &str) -> Vec<(u32, u32)> {
    places(Lint::NoMangleWithRustAbi, text)
}

#[test]
fn no_mangle_on_a_function_of_the_rust_abi_is_reported_where_the_function_starts() {
    assert_eq!(no_mangle("#[no_mangle]\npub fn f() {}"), [(2, 1)]);
    assert_eq!(no_mangle("#[unsafe(no_mangle)] pub(crate) const unsafe fn f() {}"), [(1, 22)]);
    assert_eq!(no_mangle("#[no_mangle]\n// c\npub\nfn f() {}"), [(3, 1)]);
    assert_eq!(no_mangle("/// docs\n#[no_mangle]\n#[inline]\nunsafe fn f() {}"), [(4, 1)]);
    assert_eq!(no_mangle("mod m { #[no_mangle] fn f() { #[no_mangle] fn g() {} } }"), [(1, 22), (1, 44)]);
    let message = found(Lint::NoMangleWithRustAbi, "#[ unsafe( no_mangle ) ]\nfn f() {}");
    assert_eq!(message, [(2, 1, "`#[ unsafe( no_mangle ) ]` set on a function with the default (`Rust`) ABI".to_string())]);
    // The lint's name in a `cfg_attr` is no `no_mangle` that may be on.
    assert_eq!(no_mangle("#[cfg_attr(not(test), warn(clippy::no_mangle_with_rust_abi))]\n#[no_mangle]\nfn f() {}"), [(3, 1)]);
    assert_eq!(no_mangle("#[cfg_attr(unix, cfg_attr(test, unsafe(no_mangle)))]\n#[no_mangle]\nfn f() {}"), []);
    // One is a repeat.
    assert_eq!(no_mangle("#[no_mangle]\n#[unsafe(no_mangle)]\nfn f() {}"), [(3, 1)]);
}

#[test]
fn no_mangle_is_not_for_an_abi_a_method_or_another_attribute() {
    for text in [
        "#[no_mangle] extern \"C\" fn f() {}",
        "#[no_mangle] extern fn f() {}",
        "#[no_mangle] extern \"Rust\" fn f() {}",
        "#[no_mangle] pub unsafe extern \"C\" fn f() {}",
        "struct S; impl S { #[no_mangle] fn f() {} }",
        "trait T { #[no_mangle] fn f() {} }",
        "extern \"C\" { #[no_mangle] fn f(); }",
        "#[export_name = \"a\"] fn f() {}",
        "#[no_mangle_not] fn f() {}",
        "#[cfg_attr(all(), no_mangle)] fn f() {}",
        "#[no_mangle] static S: u8 = 0;",
        "fn f() {}",
    ] {
        assert_eq!(no_mangle(text), [], "{text}");
    }
    assert_eq!(no_mangle("#[allow(clippy::no_mangle_with_rust_abi)] #[no_mangle] fn f() {}"), []);
}

fn underscore(text: &str) -> Vec<(u32, u32)> {
    places(Lint::PubUnderscoreFields, text)
}

#[test]
fn a_pub_field_that_starts_with_an_underscore_is_reported_at_its_visibility() {
    assert_eq!(underscore("pub struct S {\n    pub _a: u8,\n    pub __b: u8,\n    pub c: u8,\n    _d: u8,\n}"), [(2, 5), (3, 5)]);
    let message = found(Lint::PubUnderscoreFields, "pub struct S { pub _a: u8 }");
    let says = "field marked as public but also inferred as unused because it's prefixed with `_`";
    assert_eq!(message, [(1, 16, says.to_string())]);
    assert_eq!(underscore("pub struct S {\n    /// d\n    #[a]\n    pub\n    _a: u8,\n}"), [(4, 5)]);
}

#[test]
fn it_is_for_a_field_of_a_struct_that_is_reachable() {
    assert_eq!(underscore("struct S { pub _a: u8 }"), []);
    assert_eq!(underscore("pub(crate) struct S { pub _a: u8 }"), []);
    assert_eq!(underscore("pub struct S { pub(crate) _a: u8, pub(in crate) _b: u8, pub(self) _c: u8 }"), []);
    assert_eq!(underscore("pub mod m { pub struct S { pub _a: u8 } }").len(), 1);
    assert_eq!(underscore("mod m { pub struct S { pub _a: u8 } }"), []);
    assert_eq!(underscore("pub mod m { mod n { pub struct S { pub _a: u8 } } }"), []);
    assert_eq!(underscore("pub fn f() { pub struct S { pub _a: u8 } }"), []);
    assert_eq!(underscore("pub enum E { A { _a: u8 } }"), []);
    assert_eq!(underscore("pub union U { pub _a: u8 }"), []);
    assert_eq!(underscore("pub struct S(pub u8);"), []);
}

/// #42: seed 1007 at 60 cases.
#[test]
fn a_pub_use_of_the_file_makes_a_struct_reachable() {
    let of = |uses: &str| underscore(&format!("mod m {{ pub struct S {{ pub _a: u8 }} }}\n{uses}")).len();
    for (uses, want) in [
        ("pub use self::m::*;", 1),
        ("pub use self::m::S;", 1),
        ("pub use self::m::{S as T};", 1),
        ("pub use self::m::{self as n, T};", 0),
        ("pub use self::{m::{T, S}};", 1),
        ("pub mod n { pub use super::m::S; }", 1),
        ("mod n { pub use super::m::S; }", 0),
        ("mod n { pub use super::m::S; }\npub use self::n::*;", 1),
        ("mod n { pub use super::m::S as T; }\npub use self::n::S;", 0),
        ("mod n { pub use super::m::S as T; }\npub use self::n::T;", 1),
        ("mod n { pub use super::m::*; }\npub use self::n::S;", 1),
        ("mod n { pub use super::o::*; }\nmod o { pub use super::n::*; pub use super::m::*; }", 0),
        ("pub use self::m::S as _;", 1),
        ("use self::m::*;", 0),
        ("pub(crate) use self::m::*;", 0),
        ("fn f() { pub use self::m::*; }", 0),
        ("#[cfg(any())]\npub use self::m::*;", 0),
        ("#[cfg(all())]\npub use self::m::*;", 1),
        // What else has the name hides that of a glob.
        ("pub use self::m::*;\nstruct S;", 0),
        ("pub use self::m::*;\nuse a::S;", 0),
        ("pub use self::m::*;\nuse a::B as S;", 0),
        ("pub use self::m::*;\nfn S() {}", 1),
        ("pub use self::m::*;\nuse a::*;", 1),
        ("pub use self::m::*;\nm!(S);", 0),
        ("pub use self::m::*;\nm!(T);", 1),
        // Of another file, as far as this one says.
        ("pub use crate::m::*;", 0),
        ("pub use super::m::*;", 0),
    ] {
        assert_eq!(of(uses), want, "{uses}");
    }
    let inside = |vis: &str| format!("mod m {{ {vis}mod n {{ pub struct S {{ pub _a: u8 }} }} }}\npub use self::m::*;");
    assert_eq!(underscore(&inside("pub ")).len(), 1);
    assert_eq!(underscore(&inside("")), []);
}

#[test]
fn modules_that_all_have_a_glob_of_each_other_end() {
    let globs: String = (0..40).map(|i| format!("pub use super::m{i}::*; ")).collect();
    let text: String = (0..40).map(|i| format!("mod m{i} {{ {globs} pub struct S{i} {{ pub _a: u8 }} }}\n")).collect();
    assert_eq!(underscore(&text), []);
}

#[test]
fn a_path_without_self_is_of_the_crate_in_edition_2015() {
    let of = |edition| {
        let mut config = Config::default();
        config.edition = edition;
        config.set(Lint::PubUnderscoreFields, Level::Warn);
        let found = crate::lint_source("mod m { pub struct S { pub _a: u8 } }\npub use m::*;", &config);
        found.iter().filter(|f| f.lint == Lint::PubUnderscoreFields).count()
    };
    assert_eq!([2015, 2018, 2021, 2024].map(of), [0, 1, 1, 1]);
}

#[test]
fn a_hidden_field_and_a_phantom_one_are_left() {
    assert_eq!(underscore("pub struct S { #[doc(hidden)] pub _a: u8 }"), []);
    assert_eq!(underscore("pub struct S { #[doc(alias = \"a\", hidden)] pub _a: u8 }"), []);
    assert_eq!(underscore("pub struct S { #[doc = \"a\"] pub _a: u8 }").len(), 1);
    assert_eq!(underscore("pub struct S { #[cfg_attr(a, doc(hidden))] pub _a: u8 }"), []);
    assert_eq!(underscore("pub struct S { pub _a: PhantomData<u8>, pub _b: std::marker::PhantomPinned }"), []);
    assert_eq!(underscore("pub struct S { pub _a: Option<PhantomData<u8>> }").len(), 1);
}

#[test]
fn the_level_of_a_field_is_its_own() {
    assert_eq!(underscore("pub struct S { #[allow(clippy::pub_underscore_fields)] pub _a: u8, pub _b: u8 }").len(), 1);
    assert_eq!(underscore("#[allow(clippy::pub_underscore_fields)] pub struct S { pub _a: u8 }"), []);
}

#[test]
fn all_pub_fields_is_every_visibility_that_there_is() {
    let text = "struct S { pub _a: u8, pub(crate) _b: u8, _c: u8 }\nfn f() { struct T { pub(super) _d: u8 } }";
    let mut config = Config::default();
    for &other in Lint::ALL {
        config.set(other, Level::Allow);
    }
    config.set(Lint::PubUnderscoreFields, Level::Warn);
    assert_eq!(lint_source(text, &config).len(), 0);
    config.apply_clippy_toml("pub-underscore-fields-behavior = \"AllPubFields\"").expect("valid");
    let at: Vec<_> = lint_source(text, &config).into_iter().map(|f| (f.line, f.column)).collect();
    assert_eq!(at, [(1, 12), (1, 24), (2, 21)]);
    config.apply_clippy_toml("pub-underscore-fields-behavior = \"PubliclyExported\"").expect("valid");
    assert_eq!(lint_source(text, &config).len(), 0);
    assert!(config.apply_clippy_toml("pub-underscore-fields-behavior = \"Other\"").is_err());
    assert!(config.apply_clippy_toml("pub-underscore-fields-behavior = 1").is_err());
}

#[test]
fn a_name_that_a_parent_module_s_glob_gives_is_known_when_the_parent_is_in_the_file() {
    let in_tests = |parent: &str| format!("{parent}\nmod tests {{ use super::*; fn f(x: &Box<u8>) {{}} }}");
    assert_eq!(places(Lint::BorrowedBox, &in_tests("")).len(), 1);
    assert_eq!(places(Lint::BorrowedBox, &in_tests("struct Box<T>(T);")).len(), 0);
    assert_eq!(places(Lint::BorrowedBox, &in_tests("use other::*;")).len(), 0);
}

#[test]
fn an_item_under_a_target_s_cfg_is_left_unless_it_is_on_here() {
    let under = |cfg: &str| numbered(&format!("#[cfg({cfg})]\nstruct S(u8);\n#[cfg({cfg})]\nfn f() {{ S {{ 0: 1 }}; }}"));
    assert_eq!(under("target_os = \"none\""), []);
    assert_eq!(under("target_feature = \"neon\""), []);
    assert_eq!(under("any(unix, windows)"), [(4, 10)]);
    assert_eq!(numbered("struct S(u8);\n#[cfg(test)]\nfn f() { S { 0: 1 }; }"), [(3, 10)]);
}
