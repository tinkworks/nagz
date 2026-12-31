use super::super::tests::places;
use crate::{Config, Level, Lint, lint_source};

fn indices(text: &str) -> Vec<(u32, u32)> {
    places(Lint::IndexingSlicing, text)
}

fn slices(text: &str) -> usize {
    places(Lint::StringSlice, text).len()
}

fn expects(text: &str) -> usize {
    places(Lint::ExpectUsed, text).len()
}

fn in_result(text: &str) -> Vec<(u32, u32)> {
    places(Lint::PanicInResultFn, text)
}

/// The lines where `lint` is found with the clippy.toml `toml`.
fn lines_with(lint: Lint, toml: &str, text: &str) -> Vec<u32> {
    let mut config = Config::default();
    config.set(lint, Level::Warn);
    config.apply_clippy_toml(toml).expect("a valid clippy.toml");
    lint_source(text, &config).into_iter().filter(|f| f.lint == lint).map(|f| f.line).collect()
}

#[test]
fn an_index_starts_at_its_base() {
    assert_eq!(indices("fn f(v: &[u8]) -> u8 {\n    1 + v[0]\n}\n"), [(2, 9)]);
    assert_eq!(indices("fn f(v: &[u8]) { g(&v[1..]); }\n"), [(1, 21)]);
    assert_eq!(indices("fn f(v: &[u8]) { println!(\"{}\", v[1]); }\n"), [(1, 33)]);
}

#[test]
fn a_name_that_is_not_std_s_is_silent() {
    assert_eq!(indices("struct Vec<T>(T);\nfn f(v: Vec<u8>) -> u8 { v[0] }\n").len(), 0);
    assert_eq!(indices("use heapless::Vec;\nfn f(v: Vec<u8>) -> u8 { v[0] }\n").len(), 0);
    assert_eq!(indices("use other::HashMap;\nfn f(v: HashMap<u8, u8>) -> u8 { v[&0] }\n").len(), 0);
    assert_eq!(indices("fn f<V: Index<usize>>(v: V) { v[0]; }\n").len(), 0);
    assert_eq!(slices("struct String;\nfn f(v: String) { v[0]; }\n"), 0);
    assert_eq!(slices("use bstr::String;\nfn f(v: String) { &v[0..]; }\n"), 0);
}

#[test]
fn an_import_of_the_file_s_own_type_leaves_it_known() {
    let file = |uses: &str| {
        let own = "pub struct Reader<'a> { bytes: &'a [u8], text: &'a str }\nfn f(r: &Reader<'_>) { r.bytes[0]; &r.text[1..]; }\n";
        let text = format!("{own}mod a {{ pub mod b {{ pub struct Inner {{ v: Vec<u8> }} }} }}\nfn g(i: &Inner) {{ i.v[0]; }}\n{uses}\n");
        (indices(&text).len(), slices(&text))
    };
    assert_eq!(file(""), (2, 1));
    for own in [
        "mod tests { use super::Reader; }",
        "mod tests { use super::{Reader, a::b::Inner}; }",
        "mod tests { mod more { use super::super::Reader; } }",
        "mod tests { fn t() { use super::Reader; } }",
        "mod tests { use super::r#Reader; }",
        "use self::a::b::Inner;",
        "mod tests { use super::Reader as Other; }",
    ] {
        assert_eq!(file(own), (2, 1), "{own}");
    }
    // Another module's, or the file's parent's.
    for other in ["mod tests { use super::x::Reader; }", "use super::Reader;", "mod t { use self::Reader; }", "use other::Reader;"] {
        assert_eq!(file(other), (1, 0), "{other}");
    }
    assert_eq!(file("mod tests { use super::b::Inner; }"), (1, 1));
}

#[test]
fn a_container_of_alloc_s_is_std_s() {
    for (import, ty) in [
        ("alloc::collections::VecDeque", "VecDeque<u8>"),
        ("alloc::collections::BTreeMap", "BTreeMap<usize, u8>"),
        ("alloc::rc::Rc", "Rc<[u8]>"),
        ("alloc::sync::Arc", "Arc<Vec<u8>>"),
        ("alloc::borrow::Cow", "Cow<'_, [u8]>"),
    ] {
        assert_eq!(indices(&format!("extern crate alloc;\nuse {import};\nfn f(v: {ty}) {{ v[0]; }}\n")).len(), 1, "{ty}");
    }
    assert_eq!(slices("fn f(v: alloc::rc::Rc<str>) { &v[1..]; }\n"), 1);
}

#[test]
fn a_type_that_is_not_written_is_silent() {
    assert_eq!(indices("fn f() { let v = vec![1]; v[0]; g()[0]; }\n").len(), 0);
    assert_eq!(indices("fn f(v: &[u8]) { let v = g(); v[0]; }\n").len(), 0);
}

#[test]
fn a_range_of_an_array_past_its_end_is_another_lint_s() {
    let range = |r: &str| indices(&format!("const N: usize = 4;\nfn f(t: [u8; 4], n: usize) {{ &t[{r}]; }}\n")).len();
    for found in ["n..", "..n", "..=n", "0..n", "4..n", "n..4", "n..=3", "N..n", "n..N", "n..n", "n as usize.."] {
        assert_eq!(range(found), 1, "{found}");
    }
    for silent in ["..", "1..2", "5..n", "n..5", "n..=4", "n..M", "M..n", "N..", "..N"] {
        assert_eq!(range(silent), 0, "{silent}");
    }
}

#[test]
fn a_length_that_a_parameter_decides_is_unknown() {
    assert_eq!(indices("fn f<const N: usize>(t: [u8; N], n: usize) { &t[n..]; }\n").len(), 0);
    assert_eq!(indices("const N: usize = 4;\nfn f<const N: usize>(t: [u8; N], n: usize) { &t[n..]; }\n").len(), 0);
    assert_eq!(indices("const N: usize = size();\nfn f(t: [u8; N], n: usize) { &t[n..]; &t[1..n]; }\n").len(), 1);
}

#[test]
fn an_index_into_an_array_that_may_be_constant_is_silent() {
    let index = |i: &str| indices(&format!("const N: usize = 1;\nfn f(t: [u8; 4], n: usize) {{ t[{i}]; }}\n")).len();
    for found in ["n", "n + 1", "(n)", "n as usize", "-n", "n.min(1)", "g(1)", "n?"] {
        assert_eq!(index(found), 1, "{found}");
    }
    for silent in ["0", "N", "N + 1", "M", "Self::N", "g()", "if n > 1 { 0 } else { 1 }"] {
        assert_eq!(index(silent), 0, "{silent}");
    }
}

#[test]
fn an_option_makes_constants_silent() {
    let text = "const fn f(v: &[u8]) -> u8 { v[0] }\nconst A: u8 = { let v: &[u8] = &[1]; v[0] };\nfn g(v: &[u8]) -> u8 { v[0] }\n";
    assert_eq!(lines_with(Lint::IndexingSlicing, "", text), [1, 2, 3]);
    assert_eq!(lines_with(Lint::IndexingSlicing, "suppress-restriction-lint-in-const = true", text), [3]);
}

#[test]
fn an_expect_in_a_constant_is_an_option_s_to_find() {
    let text = "const A: u8 = Some(1).expect(\"a\");\nfn g(o: Option<u8>) -> u8 { o.expect(\"b\") }\n";
    assert_eq!(lines_with(Lint::ExpectUsed, "", text), [2]);
    assert_eq!(lines_with(Lint::ExpectUsed, "allow-expect-in-consts = false", text), [1, 2]);
}

#[test]
fn the_options_for_tests_are_each_lint_s_own() {
    let text = "#[test]\nfn t() {\n    let o: Option<&[u8]> = None;\n    o.expect(\"a\");\n    let v: &[u8] = &[];\n    v[0];\n    panic!();\n    \
                unreachable!();\n    unimplemented!();\n}\n";
    let cases = [
        (Lint::ExpectUsed, "allow-expect-in-tests", 4),
        (Lint::IndexingSlicing, "allow-indexing-slicing-in-tests", 6),
        (Lint::Panic, "allow-panic-in-tests", 7),
    ];
    for (lint, key, line) in cases {
        assert_eq!(lines_with(lint, "", text), [line], "{key}");
        assert_eq!(lines_with(lint, &format!("{key} = true"), text), [0; 0], "{key}");
        for (_, other, _) in cases.iter().filter(|c| c.1 != key) {
            assert_eq!(lines_with(lint, &format!("{other} = true"), text), [line], "{key} by {other}");
        }
    }
    assert_eq!(lines_with(Lint::Unreachable, "allow-panic-in-tests = true", text), [8]);
    assert_eq!(lines_with(Lint::Unimplemented, "allow-panic-in-tests = true", text), [9]);
}

#[test]
fn an_expect_is_judged_by_its_receiver() {
    assert_eq!(expects("fn f(o: Option<u8>, t: Token) { o.expect(t); }\n"), 1);
    assert_eq!(expects("use other::Parser;\nfn f(p: &mut Parser) { p.expect(\"name\"); }\n"), 0);
    assert_eq!(expects("struct A { p: Parser }\nimpl A { fn f(&mut self) { self.p.expect(\"name\"); } }\n"), 0);
    assert_eq!(expects("fn f(o: Option<u8>) { o.expect_err(\"a\"); }\n"), 0);
    assert_eq!(expects("fn f(o: io::Result<u8>) { o.expect_err(\"a\"); }\n"), 1);
}

#[test]
fn an_expect_of_an_unknown_receiver_needs_a_message() {
    for found in ["\"a name\"", "&format!(\"{x}\")", "concat!(\"a\", \"b\")", "(\"a\")"] {
        assert_eq!(expects(&format!("fn f() {{ g().expect({found}); }}\n")), 1, "{found}");
    }
    for silent in ["\"(\"", "Token::Name", "b'a'", "'a'", "&[1]", "\"a\", 1", ""] {
        assert_eq!(expects(&format!("fn f() {{ g().expect({silent}); }}\n")), 0, "{silent}");
    }
    assert_eq!(expects("impl A { fn f(&mut self) { self.expect(\"name\"); } }\n"), 0);
    assert_eq!(expects("fn f() { g().expect(\"name\"); }\nimpl P { fn expect(&mut self, t: &str) {} }\n"), 0);
}

#[test]
fn an_error_that_can_not_be_is_silent() {
    assert_eq!(expects("fn f(r: Result<u8, !>) { r.expect(\"a\"); }\n"), 0);
    assert_eq!(expects("fn f(r: Result<u8, std::convert::Infallible>) { r.expect(\"a\"); }\n"), 0);
    assert_eq!(expects("struct Infallible;\nfn f(r: Result<u8, Infallible>) { r.expect(\"a\"); }\n"), 1);
}

#[test]
fn a_function_that_panics_is_reported_once_at_its_start() {
    assert_eq!(in_result("#[inline]\npub fn f() -> Result<u8, u8> {\n    panic!();\n    assert!(true);\n}\n"), [(2, 1)]);
    assert_eq!(in_result("fn f() -> std::io::Result<u8> { vec![{ assert!(true); 1 }] }\n").len(), 1);
}

#[test]
fn another_result_is_silent() {
    for silent in [
        "use anyhow::Result;\nfn f() -> Result<u8> { panic!() }\n",
        "fn f() -> anyhow::Result<u8> { panic!() }\n",
        "use crate::error::Result;\nfn f() -> Result<u8> { panic!() }\n",
        "use super::*;\nfn f() -> Result<u8> { panic!() }\n",
        "enum Result<T, E> { A(T), B(E) }\nfn f() -> Result<u8, u8> { panic!() }\n",
        "fn f() -> Self::Result { panic!() }\n",
        "async fn f() -> Result<u8, u8> { panic!() }\n",
        "type A = B;\ntype B = A;\nfn f() -> A { panic!() }\n",
        "macro_rules! panic { () => {}; }\nfn f() -> Result<u8, u8> { panic!(); Ok(1) }\n",
        "fn f() -> Result<u8, u8> { my::panic!(); Ok(1) }\n",
        "fn f() -> Result<u8, u8> { println!(\"{}\", { fn g() { panic!() } 1 }); Ok(1) }\n",
        "fn f() -> Result<u8, u8> { println!(\"{}\", const { assert!(true); 1 }); Ok(1) }\n",
    ] {
        assert_eq!(in_result(silent).len(), 0, "{silent}");
    }
    assert_eq!(in_result("use super::*;\nfn f() -> Result<u8, u8> { panic!() }\n").len(), 1);
}

#[test]
fn panic_any_is_std_s() {
    let found = |text: &str| places(Lint::Panic, text).len();
    assert_eq!(found("use std::panic::panic_any as p;\nfn f() { std::panic::panic_any(1); }\n"), 1);
    assert_eq!(found("fn panic_any(_: u8) {}\nfn f() { panic_any(1); }\n"), 0);
    assert_eq!(found("use other::panic_any;\nfn f() { panic_any(1); }\n"), 0);
    assert_eq!(found("const A: u8 = { std::panic::panic_any(1) };\n"), 0);
}

#[test]
fn a_lint_that_only_an_attribute_or_a_group_turns_on_is_found() {
    let lines = |text: &str| lint_source(text, &Config::default()).into_iter().map(|f| (f.lint, f.line)).collect::<Vec<_>>();
    assert_eq!(lines("pub fn f(v: &[u8]) { v[0]; }\n"), []);
    assert_eq!(lines("#[warn(clippy::indexing_slicing)]\npub fn f(v: &[u8]) { v[0]; }\n"), [(Lint::IndexingSlicing, 2)]);
    assert_eq!(lines("#[deny(clippy::expect_used)]\npub fn f(o: Option<u8>) { vec![o.expect(\"a\")]; }\n"), [(Lint::ExpectUsed, 2)]);
    assert!(lines("#[warn(clippy::restriction)]\npub fn f(v: &[u8]) { v[0]; }\n").contains(&(Lint::IndexingSlicing, 2)));
    let mut config = Config::default();
    assert!(!config.may_report(Lint::Panic, std::iter::empty()));
    assert!(config.may_report(Lint::Panic, [&"#![warn(clippy::restriction)]".to_string()].into_iter()));
    config.allow_from_crate_root("#![warn(clippy::panic)]\n");
    assert!(config.may_report(Lint::Panic, std::iter::empty()));
}
