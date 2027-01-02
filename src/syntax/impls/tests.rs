use crate::crate_lints::tests::found as in_crate;
use crate::syntax::tests::{found, places};
use crate::work::steps;
use crate::{Config, Level, Lint, lint_source};

const INTO: &str = "pub struct S;\nimpl Into<u8> for S {\n    fn into(self) -> u8 { 0 }\n}\n";
const TO_STRING: &str = "pub struct S;\nimpl S {\n    pub fn to_string(&self) -> String { String::new() }\n}\n";
const DISPLAY: &str =
    "impl std::fmt::Display for crate::S {\n    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }\n}\n";
const FROM: &str = "impl<T: Into<u8>> From<T> for crate::S {\n    fn from(_: T) -> Self { crate::S }\n}\n";

/// Each lint's fixture, whose marks `scripts/scoreboard.py fixtures` checks against real clippy.
#[test]
fn a_fixture_s_marks_are_what_nagz_finds() {
    let fixtures = [
        (Lint::DeriveOrdXorPartialOrd, "2024", include_str!("../../../fixtures/seeded/derive_ord_xor_partial_ord.rs.txt")),
        (Lint::DerivedHashWithManualEq, "2024", include_str!("../../../fixtures/seeded/derived_hash_with_manual_eq.rs.txt")),
        (Lint::FromOverInto, "2024", include_str!("../../../fixtures/seeded/from_over_into.rs.txt")),
        (Lint::ImplHashBorrowWithStrAndBytes, "2024", include_str!("../../../fixtures/seeded/impl_hash_borrow_with_str_and_bytes.rs.txt")),
        (Lint::InfallibleTryFrom, "2024", include_str!("../../../fixtures/seeded/infallible_try_from.rs.txt")),
        (Lint::InherentToString, "2024", include_str!("../../../fixtures/seeded/inherent_to_string.rs.txt")),
        (Lint::InherentToStringShadowDisplay, "2024", include_str!("../../../fixtures/seeded/inherent_to_string_shadow_display.rs.txt")),
        (Lint::ManualAsyncFn, "2021", include_str!("../../../fixtures/seeded/edition-2021/manual_async_fn_before_2024.rs.txt")),
        (Lint::ManualAsyncFn, "2024", include_str!("../../../fixtures/seeded/manual_async_fn.rs.txt")),
        (Lint::MustUseUnit, "2024", include_str!("../../../fixtures/seeded/must_use_unit.rs.txt")),
        (Lint::NewRetNoSelf, "2024", include_str!("../../../fixtures/seeded/new_ret_no_self.rs.txt")),
        (Lint::SelfNamedConstructors, "2024", include_str!("../../../fixtures/seeded/self_named_constructors.rs.txt")),
    ];
    for (lint, edition, text) in fixtures {
        let manifest = format!("[package]\nname = \"a\"\nedition = \"{edition}\"\n");
        let marks = text.lines().zip(1..).filter(|(l, _)| l.ends_with(&format!("//~ {}", lint.name())));
        let marks: Vec<String> = marks.map(|(_, n)| format!("src/lib.rs:{n}")).collect();
        assert_eq!(in_crate(&[("Cargo.toml", &manifest), ("src/lib.rs", text)], lint), marks, "{} {edition}", lint.name());
    }
}

#[test]
fn messages_are_clippy_s() {
    let text = "#[derive(Hash)]\npub struct A;\nimpl PartialEq for A {}\n";
    let message = "you are deriving `Hash` but have implemented `PartialEq` explicitly";
    assert_eq!(found(Lint::DerivedHashWithManualEq, text), [(1, 10, message.to_string())]);
    let text = "pub struct A;\nimpl A {\n    pub fn a() -> Self { A }\n}\n";
    assert_eq!(found(Lint::SelfNamedConstructors, text), [(3, 5, "constructor `a` has the same name as the type".to_string())]);
}

#[test]
fn an_impl_in_another_file_takes_the_finding_away() {
    for (lint, text, line, other) in [(Lint::FromOverInto, INTO, 3, FROM), (Lint::InherentToString, TO_STRING, 4, DISPLAY)] {
        let lib = format!("mod m;\n{text}");
        assert_eq!(in_crate(&[("src/lib.rs", &lib), ("src/m.rs", "")], lint), [format!("src/lib.rs:{line}")]);
        assert_eq!(in_crate(&[("src/lib.rs", &lib), ("src/m.rs", other)], lint).len(), 0, "{lint:?}: an impl");
        // The file isn't there, so what it has isn't known.
        assert_eq!(in_crate(&[("src/lib.rs", &lib)], lint).len(), 0, "{lint:?}: a file that is missing");
        // The other trait's `impl` changes nothing.
        let unrelated = if other == FROM { DISPLAY } else { FROM };
        assert_eq!(in_crate(&[("src/lib.rs", &lib), ("src/m.rs", unrelated)], lint).len(), 1);
    }
}

#[test]
fn a_macro_that_may_write_the_impl_takes_the_finding_away() {
    let display = |ty: &str| format!("macro_rules! m {{ () => {{ impl std::fmt::Display for {ty} {{}} }}; ($t:ty) => {{}}; }}\n");
    let of =
        |other: String| in_crate(&[("src/lib.rs", &format!("mod m;\n{TO_STRING}")), ("src/m.rs", &other)], Lint::InherentToString).len();
    assert_eq!(of(format!("{}m!(crate::Other);\n", display("$t"))), 1);
    assert_eq!(of(format!("{}m!(crate::S);\n", display("$t"))), 0);
    assert_eq!(of(format!("{}m!();\n", display("crate::S"))), 0);
    // A file beside the crate that a macro may load.
    let files = [("src/lib.rs", "load!(m);\nmod s;\n"), ("src/s.rs", TO_STRING), ("src/m.rs", DISPLAY)];
    assert_eq!(in_crate(&files, Lint::InherentToString).len(), 0);
}

/// Each as clippy 1.100.1 has it: it gives none of these, or another lint where the type has a `Display`.
#[test]
fn an_impl_in_a_body_takes_the_finding_away() {
    let of = |lint, text: &str, lib: &str, other: &str| {
        in_crate(&[("src/lib.rs", &format!("mod m;\n{text}{lib}")), ("src/m.rs", other)], lint).len()
    };
    let by_macro = "macro_rules! d { ($t:ty) => { impl std::fmt::Display for $t {} }; }\n";
    for (lint, text, imp) in [(Lint::FromOverInto, INTO, FROM), (Lint::InherentToString, TO_STRING, DISPLAY)] {
        let shapes = [
            format!("const _: () = {{\n{imp}}};\n"),
            format!("pub fn f() {{\n{imp}}}\n"),
            format!("pub struct T;\nimpl T {{ fn f() {{ if true {{\n{imp}}} }} }}\n"),
            format!("pub fn f() {{ let _ = || {{\n{imp}}}; }}\n"),
            format!("pub fn f() {{ type Other = crate::S; {} }}\n", imp.replace("for crate::S", "for Other")),
        ];
        for shape in &shapes {
            assert_eq!([of(lint, text, shape, ""), of(lint, text, "", shape)], [0, 0], "{lint:?}: {shape}");
        }
        assert_eq!(of(lint, text, "", &shapes[0].replace("for crate::S", "for Third")), 1, "{lint:?}: another type");
    }
    let call = |body: &str| of(Lint::InherentToString, TO_STRING, by_macro, &format!("use crate::S;\npub fn g() {{ {body} }}\n"));
    assert_eq!([call("d!(S);"), call("let _ = d!(S);"), call("assert!({ d!(S); true });"), call("include!(\"S.in\");")], [0; 4]);
    assert_eq!([call("println!(\"{}\", S.to_string());"), call("d!(Third); let _ = S;"), call("assert!(S != S);")], [1; 3]);
    // The alias is the crate's.
    let other = format!("pub fn g() {{ {} }}\n", DISPLAY.replace("crate::S", "crate::Other"));
    assert_eq!(of(Lint::InherentToString, TO_STRING, "type Other = S;\n", &other), 0);
    let renamed = format!("pub fn g() {{ use std::fmt::Display as D; {} }}\n", DISPLAY.replace("std::fmt::Display", "D"));
    assert_eq!(of(Lint::InherentToString, TO_STRING, "", &renamed), 0);
}

#[test]
fn a_parameter_that_is_left_out_may_be_the_type() {
    let of = |ty: &str| {
        let types = "struct A;\nstruct D<'a, const N: usize, T = A>(&'a T);\nstruct L<'a>(&'a u8);\n";
        places(Lint::NewRetNoSelf, &format!("{types}impl A {{\n    fn new() -> {ty} {{ g() }}\n}}\n")).len()
    };
    assert_eq!([of("D<'static, 3>"), of("D<3>"), of("Vec<D<3>>"), of("D<3, A>")], [0; 4]);
    assert_eq!([of("D<3, u8>"), of("L"), of("L<'static>")], [1; 3]);
}

#[test]
fn code_that_a_build_may_leave_out_is_silent() {
    let of = |attribute: &str| {
        let into = format!("struct T;\n{attribute}\nimpl Into<T> for u8 {{\n    fn into(self) -> T {{ T }}\n}}\n");
        let own = INTO.replace("impl", &format!("{attribute}\nimpl"));
        let unit = format!("{attribute}\n#[must_use]\nfn f() {{}}\n");
        [
            places(Lint::FromOverInto, &into).len(),
            in_crate(&[("src/lib.rs", &own)], Lint::FromOverInto).len(),
            places(Lint::MustUseUnit, &unit).len(),
        ]
    };
    assert_eq!(of("#[inline]"), [1, 1, 1]);
    assert_eq!(of("#[cfg(test)]"), [1, 1, 1]);
    assert_eq!(of("#[cfg(target_os = \"none\")]"), [0, 0, 0]);
    assert_eq!(of("#[cfg(any(unix, windows))]"), [1, 1, 1]);
    assert_eq!(of("#[cfg(feature = \"off\")]"), [0, 0, 0]);
}

/// #351. In a body too, an `impl<T> From<T>` counts in the builds that may have it, as clippy 1.100.1 has it.
#[test]
fn a_from_under_a_cfg_in_a_body_counts_in_the_builds_that_may_have_it() {
    let of = |around: &str, into: &str, from: &str| {
        let into = format!("{into}\nimpl Into<P> for S<u8> {{ fn into(self) -> P {{ P }} }}\n");
        let from = format!("{from}\nimpl<T: Copy> From<T> for S<T> {{ fn from(_: T) -> Self {{ todo!() }} }}\n");
        places(Lint::FromOverInto, &format!("{around}\npub fn f() {{\nstruct P;\nstruct S<T>(T);\n{into}{from}}}\n")).len()
    };
    // Off, in one of the two builds, on, and not known.
    let attributes = [
        "#[cfg(target_os = \"none\")]",
        "#[cfg(test)]",
        "#[cfg(not(test))]",
        "",
        "#[cfg(any(unix, windows))]",
        "#[cfg(target_feature = \"avx512f\")]",
    ];
    assert_eq!(attributes.map(|from| of("", "", from)), [1, 1, 1, 0, 0, 0]);
    // The `impl` of `Into` is in one build alone.
    assert_eq!(attributes.map(|from| of("", "#[cfg(test)]", from)), [1, 0, 1, 0, 0, 0]);
    assert_eq!(attributes.map(|from| of("#[test]", "", from)), [1, 0, 1, 0, 0, 0]);
    assert_eq!(attributes.map(|from| of("", "#[cfg(not(test))]", from)), [1, 1, 0, 0, 0, 0]);
}

#[test]
fn a_type_and_an_impl_are_compared_in_each_build_that_has_both() {
    // The `cfg`s of two types with one name and of the `impl`, and the lines of the findings.
    for (one, other, imp, want) in [
        ("any(unix, windows)", "not(any(unix, windows))", "all()", &[2][..]),
        ("target_os = \"none\"", "not(target_os = \"none\")", "all()", &[5]),
        ("test", "not(test)", "all()", &[2, 5]),
        ("test", "not(test)", "test", &[2]),
        ("test", "not(test)", "not(test)", &[5]),
        ("test", "not(test)", "target_os = \"none\"", &[]),
        // Which of them is there isn't known, or whether the `impl` is.
        ("target_feature = \"avx\"", "not(target_feature = \"avx\")", "all()", &[]),
        ("test", "not(test)", "target_feature = \"avx\"", &[]),
    ] {
        let two = format!(
            "#[cfg({one})]\n#[derive(Hash)]\npub struct A;\n#[cfg({other})]\n#[derive(Hash)]\npub struct A(u8);\n#[cfg({imp})]\nimpl PartialEq for A {{}}\n"
        );
        let lines: Vec<u32> = places(Lint::DerivedHashWithManualEq, &two).into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, want, "{one}, {other}, {imp}");
    }
    // Each build has the finding by an `impl` of its own, and it is there once.
    let twice = "#[derive(Hash)]\npub struct A;\n#[cfg(test)]\nimpl PartialEq for A {}\n#[cfg(not(test))]\nimpl PartialEq for A {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, twice), [(1, 10)]);
    let derived = "#[derive(PartialOrd)]\npub struct A;\n#[cfg(test)]\nimpl Ord for A {}\n";
    assert_eq!(places(Lint::DeriveOrdXorPartialOrd, derived), [(4, 1)]);
    // One `cfg` holds both: what isn't known to be on here is left alone, as all of this module's findings are.
    for (cfg, want) in
        [("any(unix, windows)", 1), ("test", 1), ("debug_assertions", 0), ("target_feature = \"avx\"", 0), ("target_os = \"none\"", 0)]
    {
        let both = format!("#[cfg({cfg})]\nmod m {{\n    #[derive(Hash)]\n    pub struct A;\n    impl PartialEq for A {{}}\n}}\n");
        assert_eq!(places(Lint::DerivedHashWithManualEq, &both).len(), want, "{cfg}");
    }
    // The name is an import in the other build, or an alias.
    let import = "#[cfg(test)]\nuse a::A;\n#[cfg(not(test))]\n#[derive(Hash)]\npub struct A;\n#[cfg(not(test))]\nimpl PartialEq for A {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, import), [(4, 10)]);
    for other in ["type A = u8;", "use a::B as A;", "extern crate a as A;"] {
        assert_eq!(places(Lint::DerivedHashWithManualEq, &import.replace("use a::A;", other)), [(4, 10)], "{other}");
    }
    // The `impl` is for what the import names.
    let of_the_import =
        "#[cfg(test)]\nuse a::A;\n#[cfg(not(test))]\n#[derive(Hash)]\npub struct A;\n#[cfg(test)]\nimpl PartialEq for A {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, of_the_import), []);
}

#[test]
fn an_impl_for_an_alias_is_one_for_the_type() {
    let of = |aliases: &str, ty: &str| {
        places(Lint::DerivedHashWithManualEq, &format!("#[derive(Hash)]\npub struct A;\n{aliases}\nimpl PartialEq for {ty} {{}}\n")).len()
    };
    assert_eq!(of("type B = A;", "B"), 1);
    assert_eq!(of("type C = B; type B = (A);", "C"), 1);
    // In the one build that has the `impl`, the alias is of the type, or it isn't.
    let two = |on: &str, off: &str| format!("#[cfg({on})]\ntype B = A;\n#[cfg({off})]\ntype B = u8;\n#[cfg(test)]");
    assert_eq!(of(&two("test", "not(test)"), "B"), 1);
    assert_eq!(of(&two("not(test)", "test"), "B"), 0);
    assert_eq!(of(&two("target_feature = \"avx\"", "not(target_feature = \"avx\")"), "B"), 0);
    // Another type, one that the file doesn't have, an alias with parameters, and one in a circle.
    for aliases in ["type B = &'static A;", "type B = Vec<A>;", "type B = m::A;", "type B<T> = A;", "type B = C; type C = B;"] {
        assert_eq!(of(aliases, "B"), 0, "{aliases}");
    }
    let generic = "#[derive(Hash)]\npub struct G<T>(T);\ntype B = G<u8>;\nimpl PartialEq for B {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, generic), []);
}

#[test]
fn the_argument_of_the_trait_may_be_another_name_of_the_type() {
    let of = |aliases: &str, head: &str| {
        let hash = format!("#[derive(Hash)]\npub struct A;\n{aliases}\nimpl PartialEq<{head} {{}}\n");
        let ord = hash.replace("Hash", "Ord").replace("PartialEq", "PartialOrd");
        let found = places(Lint::DerivedHashWithManualEq, &hash).len();
        assert_eq!(places(Lint::DeriveOrdXorPartialOrd, &ord).len(), found, "{aliases} {head}");
        found
    };
    for head in ["A> for B", "B> for A", "(B)> for A", "C> for B", "C> for A"] {
        assert_eq!(of("type B = A;\ntype C = B;", head), 1, "{head}");
    }
    // Another type: one of the file, a primitive one, and what has the type in it.
    for alias in ["pub struct D;\ntype B = D;", "type B = u8;", "type B = Vec<A>;", "type B = &'static A;"] {
        assert_eq!(of(alias, "B> for A"), 0, "{alias}");
    }
    assert_eq!(of("pub struct D;", "D> for A"), 0);
    // The type is one in both builds, and the alias is of it in one of them: the one that has the `impl`, or not.
    let two = |on: &str, off: &str, imp: &str| format!("#[cfg({on})]\ntype B = A;\n#[cfg({off})]\ntype B = u8;\n#[cfg({imp})]");
    assert_eq!(of(&two("test", "not(test)", "all()"), "B> for A"), 1);
    assert_eq!(of(&two("not(test)", "test", "all()"), "B> for A"), 1);
    assert_eq!(of(&two("test", "not(test)", "test"), "B> for A"), 1);
    assert_eq!(of(&two("not(test)", "test", "test"), "B> for A"), 0);
    assert_eq!(of(&two("target_feature = \"avx\"", "not(target_feature = \"avx\")", "all()"), "B> for A"), 0);
    // The alias is of the type for one argument only.
    let generic = "#[derive(Hash)]\npub struct G<T>(T);\ntype B = G<u8>;\nimpl<T> PartialEq<B> for G<T> {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, generic), []);
}

#[test]
fn an_import_that_renames_the_type_is_another_name_of_it() {
    let of = |imports: &str, head: &str| {
        let hash = format!("#[derive(Hash)]\npub struct A;\n{imports}\nimpl PartialEq{head} {{}}\n");
        let ord = hash.replace("Hash", "Ord").replace("PartialEq", "PartialOrd");
        let found = places(Lint::DerivedHashWithManualEq, &hash).len();
        assert_eq!(places(Lint::DeriveOrdXorPartialOrd, &ord).len(), found, "{imports} {head}");
        found
    };
    for imports in [
        "use self::A as B;",
        "use self::{A as B};",
        "use self::A as C;\nuse self::C as B;",
        "type C = A;\nuse self::C as B;",
        "use self::A as C;\ntype B = C;",
    ] {
        for head in ["<B> for A", "<A> for B", "<B> for B", " for B", "<(B)> for A"] {
            assert_eq!(of(imports, head), 1, "{imports} {head}");
        }
    }
    // Another type, what the file doesn't have, a parameter with the name, and a circle.
    for imports in ["pub struct D;\nuse self::D as B;", "use a::A as B;", "use self::m::A as B;", "use self::B as C;\nuse self::C as B;"] {
        assert_eq!(of(imports, "<B> for A"), 0, "{imports}");
    }
    assert_eq!(of("use self::A as B;", "<B> for A where A: Sized"), 1);
    assert_eq!(
        places(Lint::DerivedHashWithManualEq, "#[derive(Hash)]\npub struct A;\nuse self::A as B;\nimpl<B> PartialEq<B> for A {}\n"),
        []
    );
    // A build without the import may have another type by the name.
    for (cfg, want) in [("test", 1), ("not(test)", 1), ("target_os = \"none\"", 0), ("target_feature = \"avx\"", 0)] {
        assert_eq!(of(&format!("#[cfg({cfg})]\nuse self::A as B;"), "<B> for A"), want, "{cfg}");
    }
    assert_eq!(of("#[cfg(not(test))]\nuse self::A as B;\n#[cfg(test)]", "<B> for A"), 0);
    // From a module inside, and from a body.
    let inside = |within: &str| places(Lint::DerivedHashWithManualEq, &format!("#[derive(Hash)]\npub struct A;\n{within}\n"));
    assert_eq!(inside("mod i { use super::A as B; impl PartialEq<B> for B {} }"), [(1, 10)]);
    assert_eq!(inside("mod i { use super::A; impl PartialEq for A {} }"), [(1, 10)]);
    assert_eq!(inside("fn f() { use self::A as B; impl PartialEq<B> for A {} }"), [(1, 10)]);
    assert_eq!(inside("mod i { pub struct A; use self::A as B; impl PartialEq<B> for A {} }"), []);
    // `{self}` is the path before it.
    let of_enum = |within: &str| {
        let hash = format!("#[derive(Hash)]\npub enum E {{ V }}\n{within}\n");
        let ord = hash.replace("Hash", "Ord").replace("PartialEq", "PartialOrd");
        let found = places(Lint::DerivedHashWithManualEq, &hash);
        assert_eq!(places(Lint::DeriveOrdXorPartialOrd, &ord), found, "{within}");
        found
    };
    for import in ["use super::E;", "use super::E::{self, V};", "use super::{E::{V, self}};", "use super::E::{self as E, V};"] {
        assert_eq!(of_enum(&format!("mod i {{ {import} impl PartialEq for E {{}} }}")), [(1, 10)], "{import}");
    }
    assert_eq!(of_enum("mod i { use super::E::{self as F, V}; impl PartialEq for F {} }"), [(1, 10)]);
    // The `cfg`s are those of the import, and not those of a glob of what it names. The trait is named by its path, as the glob may have its name.
    let unknown = "#[cfg(target_feature = \"avx\")]";
    for glob in ["use super::E::*;", "use super::E::{*};"] {
        let with = |of_glob: &str, of_import: &str| {
            of_enum(&format!("mod i {{ {of_glob} {glob} {of_import} use super::E; impl std::cmp::PartialEq for E {{}} }}"))
        };
        assert_eq!(with("", ""), [(1, 10)], "{glob}");
        assert_eq!(with(unknown, ""), [(1, 10)], "{glob}");
        assert_eq!(with("", unknown), [], "{glob}");
    }
}

#[test]
fn the_borrows_of_an_imported_type_are_not_those_of_another_with_its_name() {
    let of = |import: &str, slice: &str| {
        let text = format!(
            "use std::borrow::Borrow;\n#[derive(Hash)]\npub struct A;\nmod i {{\n    use std::borrow::Borrow;\n    {import}\n    \
             impl Borrow<str> for A {{}}\n    impl Borrow<[u8]> for {slice} {{}}\n}}\n"
        );
        places(Lint::ImplHashBorrowWithStrAndBytes, &text).len()
    };
    assert_eq!(of("use super::A;", "A"), 1);
    assert_eq!(of("use super::A; use super::A as B;", "B"), 1);
    assert_eq!(of("pub struct A; use super::A as B;", "B"), 0);
}

#[test]
fn a_to_string_is_compared_with_the_display_that_each_build_has() {
    let with = |cfg: &str| DISPLAY.replace("impl", &format!("#[cfg({cfg})]\nimpl")).replace("crate::S", "S");
    // The `cfg` of the `Display`, and whether each lint has a finding.
    for (cfg, none, shadows) in [
        ("all()", 0, 1),
        ("any(unix, windows)", 0, 1),
        ("target_os = \"none\"", 1, 0),
        ("feature = \"off\"", 1, 0),
        ("test", 1, 1),
        ("not(test)", 1, 1),
        ("target_feature = \"avx\"", 0, 0),
        ("all(test, target_feature = \"avx\")", 1, 0),
    ] {
        let apart = format!("mod m;\n{TO_STRING}");
        let other = with(cfg).replace("for S", "for crate::S");
        let body = format!("fn f() {{\n{TO_STRING}{}}}\n", with(cfg));
        let deep = format!("fn f() {{\n{TO_STRING}const _: () = {{\n{}}};\n}}\n", with(cfg));
        let of = |lint, text: &str| in_crate(&[("src/lib.rs", text), ("src/m.rs", &other)], lint).len();
        assert_eq!(of(Lint::InherentToString, &format!("{TO_STRING}{}", with(cfg))), none, "{cfg}: beside it");
        assert_eq!(of(Lint::InherentToStringShadowDisplay, &format!("{TO_STRING}{}", with(cfg))), shadows, "{cfg}: beside it");
        assert_eq!(of(Lint::InherentToString, &apart), none, "{cfg}: in another file");
        let on_the_mod = [("src/lib.rs", &*format!("#[cfg({cfg})]\n{apart}")), ("src/m.rs", DISPLAY)];
        assert_eq!(in_crate(&on_the_mod, Lint::InherentToString).len(), none, "{cfg}: on the `mod`");
        assert_eq!(places(Lint::InherentToString, &body).len(), none, "{cfg}: in a body");
        assert_eq!(places(Lint::InherentToStringShadowDisplay, &body).len(), shadows, "{cfg}: in a body");
        assert_eq!(places(Lint::InherentToString, &deep).len(), none, "{cfg}: in a body's body");
    }
    // One of the two is there in each build.
    let both = format!("{TO_STRING}{}{}", with("test"), with("not(test)"));
    assert_eq!(in_crate(&[("src/lib.rs", &both)], Lint::InherentToString), Vec::<String>::new());
    assert_eq!(places(Lint::InherentToStringShadowDisplay, &both), [(3, 5)]);
    // The method is there only where the `Display` is.
    let method = TO_STRING.replace("    pub", "    #[cfg(test)]\n    pub");
    assert_eq!(in_crate(&[("src/lib.rs", &format!("{method}{}", with("test")))], Lint::InherentToString).len(), 0);
    assert_eq!(in_crate(&[("src/lib.rs", &format!("{method}{}", with("not(test)")))], Lint::InherentToString).len(), 1);
    // A `cfg` picks the type.
    let two = TO_STRING.replace("pub struct S;", "#[cfg(test)]\npub struct S;\n#[cfg(not(test))]\npub struct S(u8);");
    assert_eq!(in_crate(&[("src/lib.rs", &two)], Lint::InherentToString), ["src/lib.rs:6"]);
    let derived = two.replacen("pub struct", "#[derive(Display)]\npub struct", 1);
    assert_eq!(in_crate(&[("src/lib.rs", &derived)], Lint::InherentToString).len(), 0);
}

#[test]
fn a_display_in_another_module_or_a_body_is_shadowed() {
    let of = |lib: &str, other: &str| {
        let lib = format!("mod m;\n{TO_STRING}{lib}");
        in_crate(&[("src/lib.rs", &lib), ("src/m.rs", other)], Lint::InherentToStringShadowDisplay)
    };
    let method = format!("src/lib.rs:{}", 1 + TO_STRING.lines().position(|l| l.contains("fn to_string")).expect("the method") + 1);
    let display = |of: &str, ty: &str| DISPLAY.replace("std::fmt::Display", of).replace("crate::S", ty);
    // By its path, by an import, renamed, and by a glob.
    for other in [
        DISPLAY.to_string(),
        format!("use super::S;\n{}", display("std::fmt::Display", "S")),
        format!("use crate::S as T;\nuse std::fmt::Display as D;\n{}", display("D", "T")),
        format!("mod n {{\nuse std::fmt;\n{}}}\n", display("fmt::Display", "super::super::S")),
        format!("use super::*;\n{}", display("std::fmt::Display", "S")),
    ] {
        assert_eq!(of("", &other), [method.as_str()], "{other}");
    }
    // By an alias, beside the type, in the other module and in a body.
    for (lib, other) in [
        (format!("type B = S;\ntype C = B;\n{}", display("std::fmt::Display", "C")), String::new()),
        ("type B = S;\n".to_string(), display("std::fmt::Display", "super::B")),
        (String::new(), format!("type B = super::S;\n{}", display("std::fmt::Display", "B"))),
        (format!("type B = S;\nconst _: () = {{\n{}}};\n", display("std::fmt::Display", "B")), String::new()),
    ] {
        assert_eq!(of(&lib, &other), [method.as_str()], "{lib}{other}");
    }
    for alias in
        ["type B = u8;", "type B = B;", "#[cfg(target_os = \"none\")]\ntype B = S;\n#[cfg(not(target_os = \"none\"))]\ntype B = u8;"]
    {
        assert_eq!(of(&format!("{alias}\n"), &display("std::fmt::Display", "super::B")), Vec::<String>::new(), "{alias}");
    }
    // Another trait of the name, another type, and what isn't sure.
    for other in [
        display("crate::Display", "crate::S"),
        format!("struct S;\n{}", display("std::fmt::Display", "S")),
        format!("mod n {{ pub struct S; }}\n{}", display("std::fmt::Display", "n::S")),
        format!("#[a::macro_of_another_crate]\n{DISPLAY}"),
        format!("#[cfg(target_feature = \"avx\")]\n{DISPLAY}"),
        format!("#[cfg(target_os = \"none\")]\n{DISPLAY}"),
        "impl !std::fmt::Display for crate::S {}\n".to_string(),
    ] {
        assert_eq!(of("trait Display {}\n", &other), Vec::<String>::new(), "{other}");
    }
    // In a body, where another type may have the name.
    let own = display("std::fmt::Display", "S");
    assert_eq!(of(&format!("const _: () = {{\n{own}}};\n"), ""), [method.as_str()]);
    assert_eq!(of(&format!("fn f() {{ if true {{\n{own}}} }}\n"), ""), [method.as_str()]);
    assert_eq!(of(&format!("fn f() {{ struct S;\n{own}}}\n"), ""), Vec::<String>::new());
    assert_eq!(of(&format!("fn f() {{\n#[cfg(target_os = \"none\")]\n{own}}}\n"), ""), Vec::<String>::new());
    // rustc leaves a `#[test]` function out of the build without `cfg(test)`, and so the `Display` in it.
    let in_a_test = |test: &str| format!("{test}\nfn t() {{ if true {{\n{own}}} }}\n");
    for (test, without, with) in [
        ("", 1, 1),
        ("#[test]", 0, 1),
        ("#[test]\n#[ignore]", 0, 1),
        ("#[cfg_attr(unix, test)]", 0, 1),
        ("#[cfg_attr(all(), ignore)]", 1, 1),
    ] {
        for (allowed_in, want) in [("test", without), ("not(test)", with)] {
            let allow = format!("#![cfg_attr({allowed_in}, allow(clippy::inherent_to_string_shadow_display))]\n");
            // The outline of a file with an `unsafe fn` has what is in bodies too.
            for more in ["", "pub unsafe fn raw() {}\n"] {
                let lib = format!("{allow}{more}{TO_STRING}{}", in_a_test(test));
                let found = in_crate(&[("src/lib.rs", &lib)], Lint::InherentToStringShadowDisplay).len();
                assert_eq!(found, want, "{test}: allowed with {allowed_in}: {more}");
            }
        }
        assert_eq!(of(&in_a_test(test), ""), [method.as_str()], "{test}");
    }
    // All of it in the test: it is there, or none of it is.
    let whole = format!("#[test]\nfn t() {{\n{TO_STRING}const _: () = {{\n{own}}};\n}}\n");
    assert_eq!(places(Lint::InherentToString, &whole).len(), 0);
    assert_eq!(places(Lint::InherentToStringShadowDisplay, &whole).len(), 1);
    // One in each build is one finding.
    let (here, there) = (format!("#[cfg(test)]\n{own}"), format!("#[cfg(not(test))]\n{DISPLAY}"));
    assert_eq!(of(&here, &there), [method.as_str()]);
    // Whether the parameters are those that `Display` is for isn't known.
    let generic = "mod m;\npub struct G<T>(T);\nimpl G<u8> {\n    pub fn to_string(&self) -> String { String::new() }\n}\n";
    let other = DISPLAY.replace("crate::S", "crate::G<u16>");
    assert_eq!(in_crate(&[("src/lib.rs", generic), ("src/m.rs", &other)], Lint::InherentToStringShadowDisplay).len(), 0);
}

#[test]
fn a_to_string_in_an_impl_for_an_alias_is_the_type_s() {
    let of = |aliases: &str, on: &str, other: &str| {
        let lib = format!("mod m;\n{aliases}\n{}", TO_STRING.replace("impl S", &format!("impl {on}")));
        [Lint::InherentToString, Lint::InherentToStringShadowDisplay]
            .map(|lint| in_crate(&[("src/lib.rs", &lib), ("src/m.rs", other)], lint).len())
    };
    for (aliases, on) in [("type B = S;", "B"), ("type C = B; type B = (S);", "(C)")] {
        assert_eq!(of(aliases, on, ""), [1, 0], "{aliases}");
        assert_eq!(of(aliases, on, DISPLAY), [0, 1], "{aliases}");
    }
    // The crate has the alias wherever it has the `impl`, or rustc refuses it.
    assert_eq!(of("#[cfg(target_feature = \"avx\")] type B = S;", "B", ""), [1, 0]);
    assert_eq!(of("type B = m::T;", "B", "pub struct T;"), [1, 0]);
    // An alias with parameters, one in a circle, and one whose name is something else in the other build.
    for aliases in [
        "type B<T = u8> = m::T<T>;",
        "type B = B;",
        "#[cfg(target_feature = \"avx\")] type B = S;\n#[cfg(not(target_feature = \"avx\"))] use m::T as B;",
        "#[cfg(target_feature = \"avx\")] type B = S;\n#[cfg(not(target_feature = \"avx\"))] type B = m::T;",
    ] {
        let other = if aliases.contains("T<T>") { "pub struct T<U>(pub U);" } else { "pub struct T;" };
        assert_eq!(of(aliases, "B", other), [0, 0], "{aliases}");
    }
    let body = format!("fn f() {{\ntype B = S;\n{}}}\n", TO_STRING.replace("impl S", "impl B"));
    let said = |lint, text: &str| found(lint, text).into_iter().map(|(.., message)| message).collect::<Vec<_>>();
    assert_eq!(said(Lint::InherentToString, &body), ["implementation of inherent method `to_string(&self) -> String` for type `f::S`"]);
}

#[test]
fn a_to_string_of_a_type_whose_name_is_an_import_in_the_other_build_is_found() {
    for other in ["use m::T as S;", "use std::string::String as S;", "type S = m::T;"] {
        let lib = |display: &str| {
            let own = TO_STRING.replace("pub struct S;", "#[cfg(test)]\npub struct S;").replace("impl S", "#[cfg(test)]\nimpl S");
            format!("mod m;\n#[cfg(not(test))]\n{other}\n{own}{display}")
        };
        let of = |lint, display: &str, m: &str| {
            in_crate(&[("src/lib.rs", &lib(display)), ("src/m.rs", &format!("#[derive(Display)]\npub struct T;\n{m}"))], lint).len()
        };
        let there = format!("#[cfg(test)]\n{DISPLAY}");
        assert_eq!(of(Lint::InherentToString, "", ""), 1, "{other}");
        assert_eq!(of(Lint::InherentToStringShadowDisplay, "", ""), 0, "{other}");
        assert_eq!(of(Lint::InherentToString, "", &there), 0, "{other}");
        assert_eq!(of(Lint::InherentToStringShadowDisplay, "", &there), 1, "{other}");
        // This one is for what the other build has.
        let elsewhere = there.replace("cfg(test)", "cfg(not(test))");
        assert_eq!(of(Lint::InherentToString, "", &elsewhere), 1, "{other}");
        assert_eq!(of(Lint::InherentToStringShadowDisplay, "", &elsewhere), 0, "{other}");
    }
}

#[test]
fn a_macro_s_call_takes_the_finding_away_in_the_builds_that_have_it() {
    let rules = "macro_rules! d { ($t:ty) => { impl std::fmt::Display for $t {} }; }\n";
    let of = |call: &str| {
        let lib = format!("{rules}mod m;\n{TO_STRING}");
        in_crate(&[("src/lib.rs", &lib), ("src/m.rs", &format!("use crate::S;\n{call}\n"))], Lint::InherentToString).len()
    };
    for (cfg, want) in [
        ("all()", 0),
        ("target_os = \"none\"", 1),
        ("feature = \"off\"", 1),
        ("test", 1),
        ("not(test)", 1),
        ("target_feature = \"avx\"", 0),
    ] {
        assert_eq!(of(&format!("#[cfg({cfg})]\nd!(S);")), want, "{cfg}: an item");
        assert_eq!(of(&format!("#[cfg({cfg})]\nmod n {{ use crate::S;\nd!(S); }}")), want, "{cfg}: in a module");
        assert_eq!(of(&format!("fn f() {{\n#[cfg({cfg})]\nd!(S);\n}}")), want, "{cfg}: in a body");
        assert_eq!(of(&format!("#[cfg({cfg})]\nfn f() {{ let _ = d!(S); }}")), want, "{cfg}: around the body");
        assert_eq!(of(&format!("fn f() {{\nlet _ = S;\n#[cfg({cfg})]\ninclude!(\"a.in\");\n}}")), want, "{cfg}: an `include!`");
    }
    assert_eq!(of("#[cfg(test)]\nd!(S);\n#[cfg(not(test))]\nd!(S);"), 0);
    // A macro may keep it.
    assert_eq!(of("#[a::b]\n#[cfg(target_os = \"none\")]\nd!(S);"), 0);
}

#[test]
fn what_a_test_function_has_takes_the_finding_away_in_the_build_with_tests_alone() {
    let rules = "macro_rules! d { ($t:ty) => { impl std::fmt::Display for $t {} }; }\n";
    let from = "impl<T> From<T> for S { fn from(_: T) -> S { S } }";
    for (test, without, with) in [
        ("", 0, 0),
        ("#[test]", 1, 0),
        ("#[test]\n#[ignore]", 1, 0),
        ("#[cfg_attr(all(), test)]", 1, 0),
        ("#[cfg_attr(all(), cfg_attr(all(), test))]", 1, 0),
        // These give no `#[test]` to the build without tests, or may not.
        ("#[cfg_attr(any(), test)]", 0, 0),
        ("#[cfg_attr(test, test)]", 0, 0),
        ("#[cfg_attr(target_feature = \"avx\", test)]", 0, 0),
        ("#[cfg_attr(all(), ignore)]", 0, 0),
    ] {
        for (allowed_in, want) in [("test", without), ("not(test)", with)] {
            let of = |lint: Lint, lib: &str| {
                let allow = format!("#![cfg_attr({allowed_in}, allow({}))]\n", lint.name());
                // The outline of a file with an `unsafe fn` has what is in bodies too.
                let [found, with_unsafe] =
                    ["", "pub unsafe fn raw() {}\n"].map(|more| in_crate(&[("src/lib.rs", &format!("{allow}{more}{lib}"))], lint).len());
                assert_eq!(found, with_unsafe, "{test}: allowed with {allowed_in}: {lib}");
                found
            };
            let said = format!("{test}: allowed with {allowed_in}");
            let to_string =
                |body: &str| of(Lint::InherentToString, &format!("{rules}{TO_STRING}{test}\nfn t() {{ if true {{\n{body}}} }}\n"));
            assert_eq!(to_string(DISPLAY), want, "{said}: an `impl`");
            assert_eq!(to_string("d!(crate::S);\n"), want, "{said}: a macro's call");
            assert_eq!(to_string("include!(\"a.in\");\n"), want, "{said}: an `include!`");
            let into = of(Lint::FromOverInto, &format!("{INTO}{test}\nfn t() {{ {from} }}\n"));
            assert_eq!(into, want, "{said}: a `From`");
        }
    }
}

#[test]
fn a_method_in_a_test_function_is_not_in_the_build_without_tests() {
    let rules = "macro_rules! d { ($t:ty) => { impl std::fmt::Display for $t {} }; }\n";
    let method = "struct S;\nimpl S { pub fn to_string(&self) -> String { String::new() } }\n";
    for test in ["#[test]", "#[cfg_attr(all(), test)]", "#[cfg_attr(all(), cfg_attr(all(), test))]"] {
        let lib = format!("{rules}{test}\nfn t() {{\n{method}d!(S);\n}}\n");
        assert_eq!(in_crate(&[("src/lib.rs", &lib)], Lint::InherentToString).len(), 0, "{test}");
    }
}

#[test]
fn names_that_the_file_does_not_settle_are_silent() {
    // A glob may give another `Hash` to the derive, or another `u8`.
    let hash = |uses: &str| {
        places(Lint::DerivedHashWithManualEq, &format!("{uses}\n#[derive(Hash)]\nstruct A;\nimpl PartialEq for A {{}}\n")).len()
    };
    assert_eq!([hash("use std::fmt::*;"), hash("use other::*;"), hash("use other::Hash;"), hash("use std::hash::Hash;")], [1, 0, 0, 1]);
    // Nor is a glob's `Hash` the derive's when the trait is named in full.
    let full = "use other::*;\n#[derive(Hash)]\nstruct A;\nimpl ::std::cmp::PartialEq for A {}\n";
    assert_eq!(places(Lint::DerivedHashWithManualEq, full), []);
    assert_eq!(places(Lint::DerivedHashWithManualEq, &full.replace("other", "std::fmt")), [(2, 10)]);
    let new = |ty: &str| {
        places(
            Lint::NewRetNoSelf,
            &format!("use other::Thing;\nstruct A;\ntype B = A;\nimpl A {{\n    fn new() -> {ty} {{ loop {{}} }}\n}}\n"),
        )
        .len()
    };
    assert_eq!([new("Thing"), new("B"), new("Vec<Thing>"), new("Vec<A>"), new("fn() -> u8"), new("other::Thing")], [0; 6]);
    let named = |ty: &str| {
        places(Lint::SelfNamedConstructors, &format!("use other::Thing;\nstruct A;\nimpl A {{\n    fn a() -> {ty} {{ g() }}\n}}\n")).len()
    };
    // `Thing` may be an alias of `<T as Trait>::Item`.
    assert_eq!([named("Box<A>"), named("Thing<A>"), named("Option<Thing>")], [1, 0, 0]);
    assert_eq!([new("Vec<u8>"), new("&'static str"), new("!"), new("()")], [1; 4]);
    // Another `String` than std's, and an attribute that may be a macro.
    let text = TO_STRING.replace("pub struct S;", "use other::String;\npub struct S;");
    assert_eq!(in_crate(&[("src/lib.rs", &text)], Lint::InherentToString).len(), 0);
    for attribute in ["#[derive(Display)]", "#[display]", "#[derive(Debug, strum::AsRefStr)]"] {
        let text = format!("{attribute}\n{TO_STRING}");
        assert_eq!(in_crate(&[("src/lib.rs", &text)], Lint::InherentToString).len(), 0, "{attribute}");
    }
}

#[test]
fn an_impl_for_another_name_of_the_type_may_be_for_it() {
    let of = |other: &str| in_crate(&[("src/lib.rs", &format!("mod m;\n{TO_STRING}")), ("src/m.rs", other)], Lint::InherentToString).len();
    let display = |ty: &str| DISPLAY.replace("crate::S", ty);
    assert_eq!(of(&format!("struct Other;\n{}", display("Other"))), 1);
    assert_eq!(of(&format!("struct Third;\ntype Other = Third;\n{}", display("Other"))), 1);
    assert_eq!(of(&format!("type Other = Third;\nuse crate::S as Third;\n{}", display("Other"))), 0);
    assert_eq!(of(&format!("type Other = crate::S;\n{}", display("Other"))), 0);
    assert_eq!(of(&format!("use crate::S as Other;\n{}", display("Other"))), 0);
}

#[test]
fn a_type_in_a_body_is_settled_by_the_body() {
    let of = |more: &str| {
        let text =
            format!("fn f() {{\n    struct S;\n    impl S {{\n        fn to_string(&self) -> String {{ g() }}\n    }}\n    {more}\n}}\n");
        places(Lint::InherentToString, &text)
    };
    assert_eq!([of(""), of("m!(T);")], [vec![(4, 9)], vec![(4, 9)]]);
    assert_eq!([of("m!(S);").len(), of("impl std::fmt::Display for S {}").len()], [0, 0]);
    assert_eq!([of("const _: () = { impl std::fmt::Display for S {} };").len(), of("if a { m!(S) }").len()], [0, 0]);
}

#[test]
fn a_lifetime_that_a_type_hides_is_silent_before_2024() {
    let of = |ty: &str| {
        let text =
            format!("use std::borrow::Cow;\nuse std::future::Future;\nfn f(of: {ty}) -> impl Future<Output = ()> {{\n    async {{}}\n}}\n");
        in_crate(&[("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2021\"\n"), ("src/lib.rs", &text)], Lint::ManualAsyncFn).len()
    };
    assert_eq!([of("Vec<u8>"), of("Cow<str>"), of("Vec<&u8>"), of("other::Thing")], [1, 0, 0, 0]);
}

#[test]
fn an_into_with_more_than_its_method_is_silent() {
    let of = |more: &str| in_crate(&[("src/lib.rs", &INTO.replace("{ 0 }\n", &format!("{{ 0 }}\n{more}")))], Lint::FromOverInto).len();
    assert_eq!([of(""), of("    m!();\n"), of("    fn more() {}\n")], [1, 0, 0]);
}

#[test]
fn a_function_that_a_macro_may_rewrite_is_silent() {
    let of =
        |attribute: &str| places(Lint::MustUseUnit, &format!("#![no_std]\n#![feature(f)]\n{attribute}\n#[must_use]\nfn f() {{}}\n")).len();
    assert_eq!([of("#[inline]"), of("#[unsafe(no_mangle)]"), of("#[instrument]"), of("#[other::macro_of]")], [1, 1, 0, 0]);
    let hash = |attribute: &str| {
        places(Lint::DerivedHashWithManualEq, &format!("{attribute}\n#[derive(Hash)]\nstruct A;\nimpl PartialEq for A {{}}\n")).len()
    };
    assert_eq!([hash("#[repr(C)]"), hash("#[rustfmt::skip]"), hash("#[pin_project]")], [1, 1, 0]);
}

#[test]
fn an_impl_for_one_type_of_a_generic_one_is_silent() {
    let of =
        |head: &str| places(Lint::DerivedHashWithManualEq, &format!("struct T;\n#[derive(Hash)]\nstruct G<T>(T);\n{head} {{}}\n")).len();
    assert_eq!([of("impl<T> PartialEq for G<T>"), of("impl PartialEq for G<T>"), of("impl PartialEq for G<u8>")], [1, 0, 0]);
}

/// Each input has one thing `n` times. With four times as many, the steps grow by about four.
#[test]
fn the_steps_grow_with_the_size() {
    type Input = fn(usize) -> String;
    let inputs: [(&str, Input); 5] = [
        ("impls of Borrow", |n| {
            (0..n)
                .map(|i| format!("#[derive(Hash)] struct A{i};\nimpl Borrow<str> for A{i} {{}}\nimpl Borrow<[u8]> for A{i} {{}}\n"))
                .collect()
        }),
        ("impls of Borrow for one type", |n| format!("struct A;\n{}", "impl Borrow<str> for A {}\nimpl Borrow<[u8]> for A {}\n".repeat(n))),
        ("methods to_string", |n| {
            (0..n)
                .map(|i| format!("struct A{i};\nimpl A{i} {{ fn to_string(&self) -> String {{ g() }} }}\nimpl Display for A{i} {{}}\n"))
                .collect()
        }),
        ("constructors", |n| {
            format!("struct A;\nimpl A {{\n{}}}\n", "    fn a(b: u8) -> Self { A }\n    fn new() -> Vec<u8> { g() }\n".repeat(n))
        }),
        ("derives", |n| {
            (0..n)
                .map(|i| format!("#[derive(Hash, Ord)] struct A{i};\nimpl PartialEq for A{i} {{}}\nimpl PartialOrd for A{i} {{}}\n"))
                .collect()
        }),
    ];
    let mut config = Config::default();
    for lint in [Lint::ImplHashBorrowWithStrAndBytes, Lint::InherentToString, Lint::NewRetNoSelf, Lint::DerivedHashWithManualEq] {
        config.set(lint, Level::Warn);
    }
    for (name, input) in inputs {
        let [small, large] = [100, 400].map(|n| {
            let text = format!("use std::borrow::Borrow;\nuse std::fmt::Display;\n{}", input(n));
            steps(|| drop(lint_source(&text, &config)))
        });
        assert!(small > 0, "{name}: nothing is counted");
        assert!(large < small * 6, "{name}: {small} steps, then {large}");
    }
}

/// #146. Real clippy 1.100.1 gives neither lint where a macro of a package the crate depends on writes the `impl`.
#[test]
fn a_macro_of_another_package_may_write_the_impl() {
    let manifest = "[package]\nname = \"a\"\nedition = \"2024\"\n[dependencies]\next.path = \"ext\"\n";
    let ext_manifest = "[package]\nname = \"ext\"\nedition = \"2024\"\n";
    let writes = |what: &str| format!("#[macro_export] macro_rules! m {{ () => {{ {what} }}; }}\n");
    let display =
        "impl ::core::fmt::Display for crate::S { fn fmt(&self, _: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result { Ok(()) } }";
    let from = "impl<T: Into<u8>> From<T> for crate::S { fn from(_: T) -> Self { loop {} } }";
    let of = |lint, text: &str, call: &str, ext: &str| {
        let lib = format!("{text}{call}");
        let files = [("Cargo.toml", manifest), ("src/lib.rs", &lib), ("ext/Cargo.toml", ext_manifest), ("ext/src/lib.rs", ext)];
        in_crate(&files, lint).len()
    };
    for (lint, text, writing) in [(Lint::InherentToString, TO_STRING, display), (Lint::FromOverInto, INTO, from)] {
        assert_eq!(of(lint, text, "ext::m!();\n", &writes(writing)), 0, "{lint:?}: a macro that writes it");
        assert_eq!(of(lint, text, "ext::m!();\n", &writes("")), 1, "{lint:?}: one that doesn't");
        assert_eq!(of(lint, text, "", &writes(writing)), 1, "{lint:?}: one that isn't called");
    }
}

/// #146. An `include!` in a body may load an `impl`.
#[test]
fn an_include_in_a_body_may_write_the_impl() {
    for (lint, text, imp) in [(Lint::InherentToString, TO_STRING, DISPLAY), (Lint::FromOverInto, INTO, FROM)] {
        let lib = format!("mod m;\n{text}");
        let of = |body: &str| in_crate(&[("src/lib.rs", &lib), ("src/m.rs", body), ("src/S.in", imp)], lint).len();
        assert_eq!(of("pub fn g() { include!(\"S.in\"); }\n"), 0, "{lint:?}: in a body");
        assert_eq!(of("pub fn g() {}\n"), 1, "{lint:?}: no include");
    }
}

/// #42: a type of another module, by each way to name it. What clippy gives for more of these is asked in `tests/props/vs_clippy.rs`.
#[test]
fn a_to_string_on_a_type_of_another_module_waits_for_the_crate() {
    let method = "    pub fn to_string(&self) -> String { String::new() }\n";
    let display =
        "impl std::fmt::Display for crate::b::S { fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) } }\n";
    let of = |b: &str, head: &str, ty: &str| {
        let lib = format!("pub mod b;\n{head}impl {ty} {{\n{method}}}\n");
        let files = [("src/lib.rs", lib.as_str()), ("src/b.rs", b)];
        [Lint::InherentToString, Lint::InherentToStringShadowDisplay].map(|lint| in_crate(&files, lint).len())
    };
    let plain = "pub struct S;\n";
    for (head, ty) in
        [("", "b::S"), ("use b::S;\n", "S"), ("use b::*;\n", "S"), ("type A = b::S;\n", "A"), ("use crate::b as c;\n", "c::S")]
    {
        assert_eq!(of(plain, head, ty), [1, 0], "{head}{ty}");
        assert_eq!(of(&format!("{plain}{display}"), head, ty), [0, 1], "{head}{ty}: beside the type");
        assert_eq!(of(plain, &format!("{head}{display}"), ty), [0, 1], "{head}{ty}: beside the impl");
    }
    // A derive or another attribute may give it a `Display`, and its parameters aren't compared.
    assert_eq!(of("#[derive(Debug, Clone)]\npub struct S;\n", "", "b::S"), [1, 0]);
    assert_eq!(of("#[derive(thiserror::Error)]\npub struct S;\n", "", "b::S"), [0, 0]);
    assert_eq!(of("#[derive(thiserror::Error)]\npub struct S;\n", display, "b::S"), [0, 1]);
    assert_eq!(of("pub struct S<T>(pub T);\n", "", "b::S<u8>"), [0, 0]);
    // Two with the name in one file, of which one may be given a `Display`.
    assert_eq!(of("pub struct S;\npub mod c { #[derive(Show)] pub struct S; }\n", "", "b::S"), [0, 0]);
    // What isn't a type of the crate, or is one that a macro writes.
    assert_eq!(of("pub trait S {}\n", "", "dyn b::S"), [0, 0]);
    assert_eq!(of("macro_rules! t { () => { pub struct S; } }\nt!();\n", "", "b::S"), [0, 0]);
}

/// A glob may give another `String` than the prelude's.
#[test]
fn a_glob_that_may_give_a_string_keeps_a_to_string_from_being_a_finding() {
    let of = |g: &str, glob: &str| {
        let lib = format!("mod g;\nuse {glob};\n{TO_STRING}");
        in_crate(&[("src/lib.rs", &lib), ("src/g.rs", g)], Lint::InherentToString).len()
    };
    assert_eq!([of("", "g::*"), of("struct String;\n", "g::*"), of("pub use std::fmt::*;\n", "g::*"), of("", "std::fmt::*")], [1; 4]);
    assert_eq!([of("pub struct String;\n", "g::*"), of("pub use self::h::*;\nmod h { pub struct String; }\n", "g::*")], [0; 2]);
    // What a macro writes, or another crate has, isn't known.
    assert_eq!([of("macro_rules! t { () => { pub struct String; } }\nt!();\n", "g::*"), of("", "other::*")], [0; 2]);
    assert_eq!(of("pub use other::*;\n", "g::*"), 0);
}

/// #394: a type of the module itself with parameters, beside such a glob.
#[test]
fn a_to_string_on_a_type_with_parameters_beside_a_glob_waits_for_the_crate() {
    let display = "impl<T> std::fmt::Display for W<T> { fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) } }\n";
    let of = |root: &str, head: &str, more: &str| {
        let m = format!(
            "use super::*;\n{head}pub struct W<T>(T);\nimpl<T> W<T> {{\n    pub fn to_string(&self) -> String {{ String::new() }}\n}}\n{more}"
        );
        let files = [("src/lib.rs", format!("mod m;\n{root}")), ("src/m.rs", m)];
        let files = files.each_ref().map(|(path, text)| (*path, text.as_str()));
        [Lint::InherentToString, Lint::InherentToStringShadowDisplay].map(|lint| in_crate(&files, lint).len())
    };
    assert_eq!(of("", "", ""), [1, 0]);
    // The root gives another `String`, or the type may have a `Display`: beside it, in another module, by a derive.
    assert_eq!(of("pub struct String;\n", "", ""), [0, 0]);
    assert_eq!(of("", "", display), [0, 0]);
    assert_eq!(of(&display.replace("for W", "for m::W"), "", ""), [0, 0]);
    assert_eq!(of("", "#[derive(Show)]\n", ""), [0, 0]);
    // It is as without the glob in a build that lacks the `Display`.
    assert_eq!(of("", "", &format!("#[cfg(test)]\n{display}")), [1, 0]);
}

/// #460: clippy has a finding on each of these methods (2027-01-02), and nagz on none where only the alias or the type is under the `cfg`.
#[test]
fn a_to_string_beside_a_glob_on_what_only_some_builds_have_is_a_gap() {
    let of = |types: &str, on_impl: &str| {
        let m = format!("use super::*;\n{types}{on_impl}impl S {{\n    pub fn to_string(&self) -> String {{ String::new() }}\n}}\n");
        in_crate(&[("src/lib.rs", "mod m;\n"), ("src/m.rs", &m)], Lint::InherentToString).len()
    };
    let unix = "#[cfg(unix)]\n";
    for types in [
        "pub struct V<T>(T);\n#[cfg(unix)]\ntype S = V<u8>;\n",
        "pub struct V<T>(T);\n#[cfg(unix)]\ntype R = V<u8>;\ntype S = R;\n",
        "#[cfg(unix)]\npub struct V<T>(T);\ntype S = V<u8>;\n",
    ] {
        assert_eq!(of(types, ""), 0, "{types}");
        assert_eq!(of(types, unix), 1, "{types}");
        assert_eq!(of(&types.replace(unix, ""), ""), 1, "{types}");
    }
    let gap =
        "a type with parameters beside such a glob, where it or an alias that leads to it is under a `cfg` that the `impl` isn't under";
    assert!(Lint::InherentToString.gap().contains(gap), "{}", Lint::InherentToString.gap());
}

/// #394: each build is asked which type it has, beside a glob that may give the name `String` and the type's too.
#[test]
fn a_to_string_beside_a_glob_is_on_the_type_that_each_build_has() {
    let of = |root: &str, types: &str, params: &str| {
        let m = format!("use super::*;\n{types}impl{params} S{params} {{\n    pub fn to_string(&self) -> String {{ String::new() }}\n}}\n");
        let files = [("src/lib.rs", format!("mod m;\n{root}")), ("src/m.rs", m)];
        let files = files.each_ref().map(|(path, text)| (*path, text.as_str()));
        in_crate(&files, Lint::InherentToString).len()
    };
    // On Linux it is the root's, whose derive gives a `Display`.
    let root = "#[cfg(not(windows))]\n#[derive(Debug, thiserror::Error)]\n#[error(\"s\")]\n";
    assert_eq!(of(&format!("{root}pub struct S;\n"), "#[cfg(windows)]\npub struct S;\n", ""), 0);
    assert_eq!(of(&format!("{root}pub struct S<T>(T);\n"), "#[cfg(windows)]\npub struct S<T>(T);\n", "<T>"), 0);
    // By an alias that only another build has.
    let alias = "pub struct V<T>(T);\n#[cfg(windows)]\ntype S = V<u8>;\n";
    assert_eq!(of(&format!("{root}pub struct S;\n"), alias, ""), 0);
    assert_eq!(of("", &alias.replace("#[cfg(windows)]\n", ""), ""), 1);
    // The build with tests has one that no derive is on.
    let two = "#[cfg(test)]\npub struct S;\n#[cfg(not(test))]\n#[derive(Debug, thiserror::Error)]\n#[error(\"s\")]\npub struct S;\n";
    assert_eq!(of("", two, ""), 1);
}

#[test]
fn a_type_of_another_module_goes_by_its_path_in_the_crate() {
    let to_string = "pub fn to_string(&self) -> String { String::new() }";
    let root = format!("pub mod r#type {{ pub struct S; }}\ntype A = r#type::S;\nimpl A {{ {to_string} }}\n");
    let want = "implementation of inherent method `to_string(&self) -> String` for type `r#type::S`";
    let files = [("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n"), ("src/lib.rs", root.as_str())];
    let files = crate::files::Memory::new(files.map(|(path, text)| (path.into(), text.as_bytes().to_vec())));
    let found = crate::lint_files(&files, &Config::with_every_preview(), &mut crate::Cache::default(), 1).findings;
    let said = found.into_iter().filter(|(_, f)| f.lint == Lint::InherentToString).map(|(_, f)| f.message);
    assert_eq!(said.collect::<Vec<_>>(), [want]);
}
