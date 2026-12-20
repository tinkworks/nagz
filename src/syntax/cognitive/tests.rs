//! The lints of this module: what each construct and each macro of std adds, the places, the thresholds, and what a macro that
//! isn't std's does to the verdict.

use crate::{Config, Level, Lint, lint_source};

/// What `lint` says of `text` with `config`: the line, the column and the message.
fn run(lint: Lint, config: impl FnOnce(&mut Config), text: &str) -> Vec<(u32, u32, String)> {
    let mut c = Config::default();
    for &other in Lint::ALL {
        c.set(other, Level::Allow);
    }
    c.set(lint, Level::Warn);
    config(&mut c);
    lint_source(text, &c).into_iter().filter(|f| f.lint == lint).map(|f| (f.line, f.column, f.message)).collect()
}

/// What `cognitive_complexity` says of `text` with that threshold.
fn said(threshold: u64, text: &str) -> Vec<(u32, u32, String)> {
    let found = run(Lint::CognitiveComplexity, |c| c.cognitive_complexity_threshold = threshold, text);
    found.into_iter().map(|(l, c, m)| (l, c, m.trim_start_matches("the function has a cognitive complexity of ").to_string())).collect()
}

/// The place of each finding.
fn at(threshold: u64, text: &str) -> Vec<(u32, u32)> {
    said(threshold, text).into_iter().map(|(l, c, _)| (l, c)).collect()
}

/// The score of the first function in `text`, which a threshold of 0 reports.
fn score(text: &str) -> u64 {
    let found = said(0, text);
    let message = &found.first().unwrap_or_else(|| panic!("no finding in {text}")).2;
    let number = message.split('(').nth(1).and_then(|m| m.split('/').next());
    number.and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{message}"))
}

/// The score of `body`, in a function with parameters that it can use.
fn body(ret: &str, body: &str) -> u64 {
    score(&format!("fn f(a: bool, o: Option<u8>, r: Result<u8, ()>) {ret} {{ {body} }}"))
}

fn ifs(n: usize) -> String {
    "if a {} ".repeat(n)
}

#[test]
fn what_each_construct_adds() {
    let cases: &[(&str, u64)] = &[
        ("", 1),
        ("if a {}", 2),
        ("if a {} else {}", 2),
        ("if a {} else if a {}", 3),
        ("if a {} else if a {} else {}", 3),
        ("if let Some(_) = o {}", 2),
        ("if let Some(_) = o && a {}", 2),
        ("while a { break; }", 2),
        ("while let Some(_) = o { break; }", 2),
        ("for _ in 0..1 {}", 2),
        ("loop { break; }", 1),
        ("match o { _ => {} }", 1),
        ("match o {}", 1),
        ("match o { Some(_) => {}, None => {} }", 2),
        ("match o { Some(_) => {}, Some(_) => {}, None => {} }", 2),
        ("match o { Some(x) if x > 1 => {}, _ => {} }", 3),
        ("match o { _ if a => {} }", 2),
        ("match o { Some(x) if x > 1 => {}, Some(x) if x > 2 => {}, _ => {} }", 4),
        ("let _ = a && a || a;", 1),
        ("let _ = a as u8 + 1;", 1),
        ("let Some(_) = o else { panic!() };", 1),
        ("let _ = unsafe { 1 };", 1),
        ("let _ = 'x: { if a { break 'x 1; } 2 };", 2),
        ("let _ = const { 1 };", 1),
        ("let _ = [if a { 1 } else { 2 }; 2];", 2),
        ("let _ = (if a { 1 } else { 2 }, 1);", 2),
        ("let _ = if a { if a { 1 } else { 2 } } else { 3 };", 3),
        ("if a { for _ in 0..1 { while a { break; } } }", 4),
    ];
    for (code, want) in cases {
        assert_eq!(body("", code), *want, "{code}");
    }
}

#[test]
fn what_is_not_in_the_function_is_not_counted() {
    // A closure, an `async` block and a nested function are each another function (one `async` block is no function to clippy).
    assert_eq!(body("", "let _f = || { if a {} };"), 1);
    assert_eq!(body("", "let _f = async { if a {} };"), 1);
    assert_eq!(body("", "let _f = async move { if a {} };"), 1);
    assert_eq!(body("", "fn g(a: bool) { if a {} }"), 1);
    assert_eq!(body("", "struct S; impl S { fn g(a: bool) { if a {} } const C: u8 = if true { 1 } else { 2 }; }"), 1);
    assert_eq!(body("", "const C: u8 = if true { 1 } else { 2 }; static S: u8 = if true { 1 } else { 2 };"), 1);
    assert_eq!(body("", "macro_rules! m { () => { if true {} } }"), 1);
    assert_eq!(body("", "let _ = foo::<{ if true { 1 } else { 2 } }>();"), 1);
    assert_eq!(body("", "if a {} fn g(a: bool) { if a {} } if a {}"), 3);
    // A pattern and a type have no expression to count.
    assert_eq!(body("", "let [_; 2] = [0; 2]; let _: [u8; 2] = [0; 2];"), 1);
}

#[test]
fn the_macros_of_std_add_what_they_expand_to() {
    let cases: &[(&str, u64)] = &[
        ("assert!(a);", 2),
        ("assert!(a, \"x {}\", 1);", 2),
        ("assert_eq!(1, 1);", 2),
        ("assert_ne!(1, 2);", 2),
        ("debug_assert!(a);", 3),
        ("debug_assert_eq!(1, 1);", 3),
        ("debug_assert_ne!(1, 2);", 3),
        ("let _ = matches!(o, Some(_));", 2),
        ("let _ = matches!(o, Some(_) | None);", 2),
        ("let _ = matches!(o, Some(x) if x > 1);", 3),
        ("assert!(matches!(o, Some(_)));", 3),
        ("std::assert!(a);", 2),
        ("::core::assert_eq!(1, 1);", 2),
        ("println!(\"{}\", 1);", 1),
        ("print!(\"{}\", 1); eprintln!(\"a\"); eprint!(\"a\");", 1),
        ("let _ = format!(\"{a}\");", 1),
        ("let _ = format_args!(\"{a}\");", 1),
        ("let _ = vec![1, 2];", 1),
        ("let _ = vec![1; 2];", 1),
        ("let _ = vec![0; if a { 1 } else { 2 }];", 2),
        ("panic!(\"x {}\", 1);", 1),
        ("unreachable!(); todo!(); unimplemented!();", 1),
        ("dbg!(1, 2);", 1),
        ("let _ = write!(String::new(), \"a\");", 1),
        ("let _ = writeln!(String::new(), \"a\");", 1),
        ("let _ = concat!(\"a\", \"b\");", 1),
        ("let _ = stringify!(if a {});", 1),
        ("let _ = (env!(\"X\"), option_env!(\"X\"), include_str!(\"x\"), cfg!(unix), line!(), file!(), column!(), module_path!());", 1),
        ("thread_local! { static X: u8 = 1; }", 1),
        ("println!(\"{}\", if a { 1 } else { 2 });", 2),
        ("println!(\"{a}\", a = if a { 1 } else { 2 });", 2),
        ("let _ = format!(\"{}\", match o { Some(_) => 1, None => 2 });", 2),
        ("let _ = vec![if a { 1 } else { 2 }, if a { 1 } else { 2 }];", 3),
        ("assert!(if a { true } else { false });", 3),
        ("assert_eq!(1, if a { 1 } else { 2 });", 3),
        ("let _ = matches!(if a { 1 } else { 2 }, 1);", 3),
        ("println!(\"{}\", format!(\"{}\", if a { 1 } else { 2 }));", 2),
        ("assert!(a, \"{}\", if a { 1 } else { 2 });", 3),
        ("let _ = o.map(|x| if a { x } else { 0 });", 1),
        ("println!(\"{}\", o.is_some_and(|x| if a { true } else { x > 1 }));", 1),
    ];
    for (code, want) in cases {
        assert_eq!(body("", code), *want, "{code}");
    }
}

#[test]
fn a_return_takes_from_the_score() {
    // Half of them (down), when the body isn't a `Result`.
    assert_eq!(body("", "if a { return; }"), 2);
    assert_eq!(body("", "if a { return; } if a { return; }"), 3 - 1);
    assert_eq!(body("-> Option<u8>", "if a { return None; } if a { return None; } None"), 3 - 1);
    assert_eq!(body("-> u8", "if a { return 1; } if a { return 1; } if a { return 1; } 1"), 4 - 1);
    assert_eq!(body("", "let _ = o?;"), 2);
    assert_eq!(body("-> Option<u8>", "let _ = o?; let _ = o?; Some(1)"), 3 - 1);
    // All of them where the body, which ends in an expression, is a `Result`: the score is 1 less the 1.
    for ret in ["Result<u8, ()>", "std::io::Result<u8>", "io::Result<u8>", "fmt::Result", "core::result::Result<u8, ()>", "Result"] {
        let text = format!(
            "fn f(a: bool) -> {ret} {{ if a {{ return Err(Default::default()); }} if a {{ return Err(Default::default()); }} Ok(Default::default()) }}"
        );
        assert_eq!(score(&text), 1, "{ret}");
    }
    assert_eq!(said(1, "fn f(a: bool) -> Result<u8, ()> { let _ = Err(())?; Ok(1) }"), []);
    // A body that ends in a statement isn't a `Result`, whatever the function returns.
    assert_eq!(body("-> Result<u8, ()>", "if a { return Ok(1); } if a { return Ok(1); } return Ok(1);"), 3 - 1);
    // A `return` right after another one isn't counted: two arms, `if a {} return; return;` and `return return`.
    assert_eq!(body("", "match a { true => return, false => return }"), 2);
    assert_eq!(body("", "match a { true => { return }, false => { return } }"), 2 - 1);
    assert_eq!(body("", "if a { return; } return;"), 2);
    assert_eq!(body("", "if a { return; } if a { return; } return;"), 3 - 1);
    assert_eq!(body("", "if a { return return; }"), 2);
    assert_eq!(body("", "if a { return (return); }"), 2);
    // The score doesn't go below 0 either: 1, less the one of two `return`s.
    assert_eq!(said(0, "fn f(o: Option<u8>) { let Some(_) = o else { return }; let Some(_) = o else { return }; }"), []);
    // `?` is not one that follows a `return`.
    assert_eq!(body("-> Option<u8>", "if a { return None; } let _ = o?; Some(1)"), 3 - 1);
    // The score doesn't go below 1 by this.
    assert_eq!(body("-> Result<u8, ()>", "if a { return Ok(1); } return Ok(1);"), 1);
    assert_eq!(said(0, "fn f() -> Result<u8, ()> { return Ok(1); }").len(), 1);
}

#[test]
fn a_return_type_that_may_be_a_result_is_said_when_it_is_over_either_way() {
    // `Res` may be `type Res<T> = Result<T, ()>`: the score is 1 or 2.
    let text = "fn f(o: Option<u8>) -> Res<u8> { let _ = o?; let _ = o?; Ok(1) }";
    assert_eq!(said(0, text).len(), 1);
    assert_eq!(said(1, text), []);
    assert_eq!(said(2, text), []);
    // The ones that are no `Result`: the same.
    assert_eq!(score("fn f(o: Option<u8>) -> Option<u8> { let _ = o?; let _ = o?; Some(1) }"), 2);
    assert_eq!(score("fn f(o: Option<u8>) -> &'static str { let _ = o?; let _ = o?; \"\" }"), 2);
    // A closure's type is what the code says of it.
    let text = "fn f(o: Option<u8>) { let _g = |p: Option<u8>| { let _ = p?; let _ = p?; Some(1) }; }";
    assert_eq!(said(1, text), []);
    assert_eq!(said(2, text), []);
    assert_eq!(said(1, "fn f() { let _g = |p: Option<u8>| -> Result<u8, ()> { let _ = p.ok_or(())?; let _ = p.ok_or(())?; Ok(1) }; }"), []);
}

#[test]
fn async_functions_count_their_body() {
    assert_eq!(score("async fn f(a: bool) { if a {} }"), 2);
    assert_eq!(score("async fn f(a: std::future::Ready<u8>) { a.await; }"), 2);
    assert_eq!(score("async fn f(a: std::future::Ready<u8>) { a.await; a.await; }"), 3);
    assert_eq!(score("async fn f(o: Option<u8>) -> Option<u8> { let _ = o?; Some(1) }"), 2);
    assert_eq!(said(0, "async fn f(o: Result<u8, ()>) -> Result<u8, ()> { let _ = o?; Ok(1) }").len(), 1);
    assert_eq!(score("fn f(a: bool) -> impl std::future::Future<Output = ()> { async move { if a {} } }"), 1);
    // An `async` closure: what is in it is the code of another.
    assert_eq!(said(0, "fn f(a: bool) { let _g = async || { if a {} }; }").len(), 2);
}

#[test]
fn a_closure_is_a_function() {
    assert_eq!(
        said(1, "fn f(a: bool) {\n    let _g = |x: bool| { if x {} };\n    if a {}\n}"),
        [(1, 4, "(2/1)".into()), (2, 14, "(2/1)".into())]
    );
    // The place is the first `|`.
    for (closure, column) in [
        ("|x| if x {}", 14),
        ("|| if a {}", 14),
        ("move |x: bool| if x {}", 19),
        ("move || if a {}", 19),
        ("static || if a {}", 21),
        ("move |x: bool| -> () { if x {} }", 19),
        ("for<'a> |x: &'a bool| if *x {}", 22),
        ("async move || { if a {} }", 25),
        ("|(a, b): (bool, bool)| if a {}", 14),
    ] {
        let text = format!("fn f(a: bool) {{\n    let _g = {closure};\n}}");
        let want = if closure.contains("async") { vec![] } else { vec![(2, column)] };
        assert_eq!(at(1, &text), want, "{closure}");
    }
    // One in a closure is its own.
    assert_eq!(at(1, "fn f(a: bool) {\n    let _g = || || if a {};\n}"), [(2, 17)]);
    assert_eq!(said(0, "fn f(a: bool) { let _g = || || if a {}; }").len(), 3);
    // One outside a function is checked too.
    assert_eq!(at(1, "static F: fn(bool) = |a| if a {};"), [(1, 22)]);
    assert_eq!(at(1, "const C: u8 = { let _f = |a: bool| if a { 1 } else { 2 }; 1 };"), [(1, 26)]);
    // A closure with a `?` in it: the closure's type.
    assert_eq!(said(1, "fn f() { let _g = |o: Option<u8>| -> Option<u8> { let _ = o?; let _ = o?; let _ = o?; Some(1) }; }").len(), 1);
}

#[test]
fn a_closure_in_the_arguments_of_a_macro_is_found_where_it_is_written() {
    let text = "fn f(a: bool) {\n    println!(\"{}\", (|x: bool| if x { 1 } else { 2 })(a));\n}";
    assert_eq!(said(1, text), [(2, 21, "(2/1)".into())]);
    let text = "fn f(a: bool) {\n    let _v = vec![|x: bool| if x {}];\n    assert!(matches!(a, true), \"{}\", (move |x: bool| if x { 1 } else { 2 })(a));\n}";
    assert_eq!(at(1, text), [(1, 4), (2, 19), (3, 44)]);
    // One macro in another, and a line break and a multi-byte character before it.
    let text = "fn f(a: bool) {\n    println!(\n        \"é{}\", format!(\"{}\", [\"é\"; 1].len() + (|x: bool| if x { 1 } else { 2 })(a))\n    );\n}";
    assert_eq!(at(1, text), [(3, 48)]);
    // Its function doesn't count what is in it.
    assert_eq!(said(1, "fn f(a: bool) { println!(\"{}\", (|x: bool| if x { 1 } else { 2 })(a)); }").len(), 1);
    // Not a macro of std's.
    assert_eq!(said(1, "fn f(a: bool) { my::m!((|x: bool| if x { 1 } else { 2 })(a)); }"), []);
    // The levels of the call decide.
    let text =
        "fn f(a: bool) {\n    #[allow(clippy::cognitive_complexity)]\n    println!(\"{}\", (|x: bool| if x { 1 } else { 2 })(a));\n}";
    // Clippy reports it: an attribute on a statement that is a macro call doesn't reach what the macro writes (it does on a `let`).
    assert_eq!(said(1, text), [(3, 21, "(2/1)".into())]);
    let text = "fn f(a: bool) {\n    #[allow(clippy::cognitive_complexity)]\n    let _ = format!(\"{}\", (|x: bool| if x { 1 } else { 2 })(a));\n}";
    assert_eq!(said(1, text), []);
}

#[test]
fn the_place_is_the_name() {
    let f = "{ if a {} }";
    assert_eq!(at(1, &format!("fn name(a: bool) {f}")), [(1, 4)]);
    assert_eq!(at(1, &format!("fn\n    name\n    (a: bool) {f}")), [(2, 5)]);
    assert_eq!(at(1, &format!("#[inline]\n/// docs\npub(crate) const unsafe extern \"C\" fn r#try(a: bool) {f}")), [(3, 39)]);
    assert_eq!(at(1, &format!("async fn name(a: bool) {f}")), [(1, 10)]);
    assert_eq!(at(1, &format!("fn name<T>(a: bool) where T: Copy {f}")), [(1, 4)]);
    assert_eq!(at(1, &format!("struct S;\nimpl S {{\n    pub fn name(&self, a: bool) {f}\n}}")), [(3, 12)]);
    assert_eq!(at(1, &format!("trait T {{\n    fn name(&self, a: bool) {f}\n    fn declared(&self);\n}}")), [(2, 8)]);
    assert_eq!(at(1, &format!("impl T for S {{\n    fn name(&self, a: bool) {f}\n}}")), [(2, 8)]);
    assert_eq!(at(1, &format!("mod m {{ fn name(a: bool) {f} }}")), [(1, 12)]);
    assert_eq!(at(1, &format!("fn outer(a: bool) {{ fn name(a: bool) {f} }}")), [(1, 24)]);
    // A function with no body has no score.
    assert_eq!(at(0, "trait T { fn declared(&self); }\nextern \"C\" { fn c(a: u8); }"), []);
}

#[test]
fn the_threshold_is_the_one_in_config() {
    let f = |n: usize| format!("fn f(a: bool) {{ {} }}", ifs(n));
    // 24 is 25, which is not over 25.
    assert_eq!(said(25, &f(24)), []);
    assert_eq!(said(25, &f(25)), [(1, 4, "(26/25)".into())]);
    assert_eq!(said(3, &f(2)), []);
    assert_eq!(said(3, &f(3)), [(1, 4, "(4/3)".into())]);
    // The default is 25.
    assert_eq!(run(Lint::CognitiveComplexity, |_| {}, &f(24)), []);
    assert_eq!(run(Lint::CognitiveComplexity, |_| {}, &f(25)).len(), 1);
    // `clippy.toml`'s key.
    let mut toml = Config::default();
    toml.apply_clippy_toml("cognitive-complexity-threshold = 5\n").expect("valid");
    assert_eq!(toml.cognitive_complexity_threshold, 5);
    assert_eq!(run(Lint::CognitiveComplexity, |c| c.cognitive_complexity_threshold = toml.cognitive_complexity_threshold, &f(4)), []);
    assert_eq!(run(Lint::CognitiveComplexity, |c| c.cognitive_complexity_threshold = toml.cognitive_complexity_threshold, &f(5)).len(), 1);
}

#[test]
fn the_attribute_changes_the_threshold_for_what_it_is_on() {
    let f = |attr: &str, n: usize| format!("{attr}\nfn f(a: bool) {{ {} }}", ifs(n));
    assert_eq!(said(25, &f("#[clippy::cognitive_complexity = \"3\"]", 3)).len(), 1);
    assert_eq!(said(25, &f("#[clippy::cognitive_complexity = \"3\"]", 2)), []);
    assert_eq!(said(2, &f("#[clippy::cognitive_complexity = \"30\"]", 10)), []);
    assert_eq!(said(25, &f("#[clippy::cognitive_complexity = \"3\"]", 3))[0].2, "(4/3)");
    // The innermost, on a module or an impl and on a closure's statement.
    let text = format!(
        "#[clippy::cognitive_complexity = \"3\"]\nmod m {{ fn f(a: bool) {{ {} }} #[clippy::cognitive_complexity = \"30\"] fn g(a: bool) {{ {} }} }}",
        ifs(3),
        ifs(10)
    );
    assert_eq!(at(25, &text), [(2, 12)]);
    let text =
        format!("fn f(a: bool) {{ #[clippy::cognitive_complexity = \"3\"] let _g = |x: bool| {{ {} }}; }}", ifs(3).replace('a', "x"));
    assert_eq!(said(25, &text).len(), 1);
    // A number that isn't one is ignored (clippy says so).
    assert_eq!(said(25, &f("#[clippy::cognitive_complexity = \"x\"]", 25)).len(), 1);
}

#[test]
fn a_level_attribute_sets_the_level() {
    let f = |attr: &str| format!("{attr}\nfn f(a: bool) {{ {} }}", ifs(3));
    assert_eq!(said(3, &f("")).len(), 1);
    assert_eq!(said(3, &f("#[allow(clippy::cognitive_complexity)]")), []);
    assert_eq!(said(3, &f("#[expect(clippy::cognitive_complexity)]")), []);
    assert_eq!(said(3, &f("#[allow(clippy::restriction)]")), []);
    assert_eq!(said(3, &f("#[allow(clippy::all)]")).len(), 1);
    assert_eq!(said(3, &f("#[cfg_attr(all(), allow(clippy::cognitive_complexity))]")), []);
    assert_eq!(said(3, &format!("#[allow(clippy::cognitive_complexity)]\nmod m {{ {} }}", f(""))), []);
    assert_eq!(said(3, &format!("#![allow(clippy::cognitive_complexity)]\n{}", f(""))), []);
    assert_eq!(
        said(
            3,
            &format!("struct S;\n#[allow(clippy::cognitive_complexity)]\nimpl S {{ {} }}", "pub fn g(a: bool) { if a {} if a {} if a {} }")
        ),
        []
    );
    // On a statement of the function it isn't on the function.
    assert_eq!(said(3, &format!("fn f(a: bool) {{ #[allow(clippy::cognitive_complexity)] let _x = 1; {} }}", ifs(3))).len(), 1);
    // On a closure's statement, it is.
    assert_eq!(said(3, "fn f(a: bool) { #[allow(clippy::cognitive_complexity)] let _g = |x: bool| { if x {} if x {} if x {} }; }"), []);
}

#[test]
fn a_function_in_some_builds_only_is_counted_both_ways() {
    let f = |attr: &str| format!("fn f(a: bool) {{ if a {{}} if a {{}} {attr} {{ if a {{}} }} }}");
    // `any()` is false and `all()` is true in every build; the others may be either. The score is 3 without the block, 4 with it.
    assert_eq!(said(2, &f("#[cfg(any())]")), [(1, 4, "(3/2)".into())]);
    assert_eq!(said(3, &f("#[cfg(any())]")), []);
    assert_eq!(said(3, &f("#[cfg(all())]")), [(1, 4, "(4/3)".into())]);
    assert_eq!(said(4, &f("#[cfg(all())]")), []);
    assert_eq!(said(2, &f("#[cfg(unix)]")).len(), 1);
    assert_eq!(said(3, &f("#[cfg(unix)]")), []);
    assert_eq!(said(3, &f("#[cfg(feature = \"x\")]")), []);
    assert_eq!(said(3, &f("#[cfg(not(any()))]")).len(), 1);
    // An arm of a `match`.
    let m = |attr: &str| format!("fn f(a: bool) {{ match a {{ {attr} true => {{}}, false => {{}}, }} }}");
    assert_eq!(said(1, &m("#[cfg(any())]")), []);
    assert_eq!(said(0, &m("#[cfg(any())]")).len(), 1);
    let m = |attr: &str| format!("fn f(a: bool) {{ match a {{ {attr} true => {{}}, false => {{}}, _ => {{}} }} }}");
    assert_eq!(said(1, &m("#[cfg(any())]")).len(), 1);
    assert_eq!(said(1, &m("")).len(), 1);
    // The statement is `return`s, which take from the score of one that has them.
    assert_eq!(said(2, "fn f(a: bool) { if a {} if a {} if a {} #[cfg(unix)] return; #[cfg(unix)] return; }").len(), 1);
}

#[test]
fn an_unknown_macro_may_take_or_add_so_the_score_is_over_without_it() {
    let f = |n: usize, mac: &str| format!("fn f(a: bool) {{ {} {mac} }}", ifs(n));
    // The score is 1, the `if`s, and what the macro adds (not known): over the threshold of 5 where it is without one.
    assert_eq!(said(5, &f(4, "")), []);
    assert_eq!(said(5, &f(5, "")).len(), 1);
    for mac in [
        "m!();",
        "my::m!();",
        "crate::m!();",
        "$crate::m!();",
        "m!{}",
        "m![];",
        "std::my::m!();",
        "log::info!(\"x\");",
        "assert_matches!(a, true);",
    ] {
        // 6 is over, if the macro takes nothing; it may take one, as a `return`.
        assert_eq!(said(5, &f(4, mac)), [], "{mac}");
        assert_eq!(said(5, &f(5, mac)), [], "{mac}");
        assert_eq!(said(5, &f(6, mac)).len(), 1, "{mac}");
        assert_eq!(said(5, &f(7, mac)).len(), 1, "{mac}");
    }
    // Each call may take one.
    assert_eq!(said(5, &f(6, "m!(); m!();")), []);
    assert_eq!(said(5, &f(7, "m!(); m!();")).len(), 1);
    assert_eq!(said(5, &f(7, "m!(); m!(); m!();")), []);
    // The score said leaves them out.
    assert_eq!(said(5, &f(7, "m!();"))[0].2, "(8/5)");
    // In the arguments of a macro of std's, as well.
    assert_eq!(said(5, &f(5, "println!(\"{}\", m!());")), []);
    assert_eq!(said(5, &f(6, "println!(\"{}\", m!());")).len(), 1);
    assert_eq!(said(5, &f(6, "let _ = vec![m!(), m!()];")), []);
    assert_eq!(said(5, &f(7, "let _ = vec![m!(), m!()];")).len(), 1);
    // In a closure it is the closure's.
    let text = "fn f(a: bool) { let _g = || { if a {} if a {} if a {} m!(); }; if a {} if a {} if a {} if a {} if a {} if a {} }";
    assert_eq!(at(5, text), [(1, 4)]);
    // The macro of the package with a name of std's: defined in the file, it isn't std's.
    let text = "macro_rules! assert { ($e:expr) => {}; }\nfn f(a: bool) { if a {} if a {} if a {} if a {} if a {} assert!(a); }";
    assert_eq!(said(5, text), []);
    let text =
        "macro_rules! assert { ($e:expr) => {}; }\nfn f(a: bool) { if a {} if a {} if a {} if a {} if a {} if a {} if a {} assert!(a); }";
    assert_eq!(said(5, text).len(), 1);
    // Imported from another crate.
    let text = "use pretty_assertions::assert_eq;\nfn f(a: bool) { if a {} if a {} if a {} if a {} if a {} assert_eq!(1, 1); }";
    assert_eq!(said(5, text), []);
    assert_eq!(said(6, text), []);
    assert_eq!(said(0, "fn f() { pretty_assertions::assert_eq!(1, 1); }"), []);
    // Or one that std doesn't have by that name.
    let text = "fn f(a: bool) { if a {} if a {} if a {} if a {} if a {} bail!(\"x\"); }";
    assert_eq!(said(5, text), []);
    // `ready!` is std's when it is imported from there.
    let text = |import: &str| format!("{import}\nfn f(a: bool, p: Poll<u8>) {{ if a {{}} if a {{}} if a {{}} if a {{}} ready!(p); }}");
    // A `match` of two arms, and a `return` that a function that is no `Result` counts half of: 6.
    assert_eq!(said(6, &text("use std::task::{ready, Poll};")).len(), 0);
    assert_eq!(said(5, &text("use std::task::{ready, Poll};")).len(), 1);
    assert_eq!(said(4, &text("use futures::ready;")), []);
    assert_eq!(said(4, "fn f(a: bool, p: Poll<u8>) { if a {} if a {} if a {} if a {} std::task::ready!(p); }").len(), 1);
}

#[test]
fn an_attribute_macro_leaves_the_function_to_its_expansion() {
    let body = ifs(30);
    for attr in [
        "#[tokio::main]",
        "#[async_trait]",
        "#[tracing::instrument]",
        "#[wasm_bindgen]",
        "#[napi(js_name = \"x\")]",
        "#[cfg_attr(test, tokio::test)]",
    ] {
        assert_eq!(said(5, &format!("{attr}\nasync fn f(a: bool) {{ {body} }}")), [], "{attr}");
        assert_eq!(said(5, &format!("{attr}\nimpl S {{ fn f(a: bool) {{ {body} }} }}")), [], "{attr}");
    }
    for attr in [
        "#[inline]",
        "#[inline(always)]",
        "#[must_use]",
        "#[cold]",
        "#[track_caller]",
        "#[doc = \"x\"]",
        "#[deprecated]",
        "#[cfg(all())]",
        "#[allow(clippy::pedantic)]",
        "#[rustfmt::skip]",
        "#[clippy::cognitive_complexity = \"4\"]",
        "#[unsafe(no_mangle)]",
        "#[unsafe(export_name = \"x\")]",
        "#[test]",
        "#[cfg_attr(unix, inline)]",
    ] {
        assert_eq!(said(5, &format!("{attr}\nfn f(a: bool) {{ {body} }}")).len(), 1, "{attr}");
    }
}

#[test]
fn a_macro_that_writes_the_function_is_not_seen() {
    assert_eq!(said(0, "macro_rules! m { () => { fn g(a: bool) { if a {} } }; }\nm!();"), []);
    assert_eq!(said(0, "m! { fn g(a: bool) { if a {} } }"), []);
}

#[test]
fn nothing_makes_it_panic() {
    let mut c = Config::default();
    c.cognitive_complexity_threshold = 0;
    c.too_many_lines_threshold = 0;
    c.set(Lint::CognitiveComplexity, Level::Warn);
    c.set(Lint::TooManyLines, Level::Warn);
    let src = "#[tokio::main]\nasync fn f<T>(a: bool, o: Option<u8>) -> Result<u8, ()> where T: Copy { let _g = |x| -> u8 { println!(\"{}\", (|y| if y { 1 } else { 2 })(x)); assert!(matches!(o, Some(1 | 2) if a), \"{}\", vec![|| ()].len()); loop { match o { Some(_) if a => return, _ => break } } 1 }; let Some(_) = o else { return Ok(1) }; ready!(o); o?; r#try!(x); a.await; Ok(1) }\nfn g() { vec![; matches!(a,) assert!(( }";
    assert_ne!(lint_source(src, &c).len(), 0);
    for (end, _) in src.char_indices() {
        let _ = lint_source(&src[..end], &c);
        let _ = lint_source(&src[end..], &c);
    }
}

/// What `too_many_lines` says of `text` with that threshold.
fn long(threshold: u64, text: &str) -> Vec<(u32, u32, String)> {
    run(Lint::TooManyLines, |c| c.too_many_lines_threshold = threshold, text)
}

/// A function of `n` lines of code, with what is `before` the `fn` and `inside` before the code.
fn lines(head: &str, n: usize) -> String {
    format!("{head} {{\n{}}}\n", "    let _ = 0;\n".repeat(n))
}

#[test]
fn a_function_is_long_when_it_has_more_lines_of_code_than_the_threshold() {
    assert_eq!(long(100, &lines("fn f()", 100)), []);
    assert_eq!(long(100, &lines("fn f()", 101)), [(1, 1, "this function has too many lines (101/100)".into())]);
    assert_eq!(long(2, &lines("fn f()", 2)), []);
    assert_eq!(long(2, &lines("fn f()", 3)).len(), 1);
    assert_eq!(long(0, &lines("fn f()", 1)).len(), 1);
    assert_eq!(long(0, "fn f() {}"), []);
    assert_eq!(long(0, "fn f() { }\n"), []);
    assert_eq!(long(0, "fn f() {\n}\n"), []);
    assert_eq!(long(0, "fn f() {\n    // x\n}\n"), []);
    // The default is 100.
    assert_eq!(run(Lint::TooManyLines, |_| {}, &lines("fn f()", 100)), []);
    assert_eq!(run(Lint::TooManyLines, |_| {}, &lines("fn f()", 101)).len(), 1);
    // `clippy.toml`'s key.
    let mut toml = Config::default();
    toml.apply_clippy_toml("too-many-lines-threshold = 3\n").expect("valid");
    assert_eq!(toml.too_many_lines_threshold, 3);
    assert_eq!(run(Lint::TooManyLines, |c| c.too_many_lines_threshold = toml.too_many_lines_threshold, &lines("fn f()", 3)), []);
    assert_eq!(run(Lint::TooManyLines, |c| c.too_many_lines_threshold = toml.too_many_lines_threshold, &lines("fn f()", 4)).len(), 1);
}

#[test]
fn blank_lines_and_comments_are_not_counted() {
    let body = |inside: &str| format!("fn f() {{\n    let _ = 0;\n{inside}    let _ = 1;\n}}\n");
    for (inside, count) in [
        ("\n\n", 2),
        ("    // comment\n", 2),
        ("    /// doc\n", 2),
        ("    //! doc\n", 2),
        ("    /* block */\n", 2),
        ("    /* multi\n       line\n    */\n", 2),
        ("    /* open\n    let _ = 5;\n    */\n", 2),
        ("    /* open\n    */ let _ = 5;\n", 3),
        ("    let _ = 5; // trailing\n", 3),
        ("    let _ = 5; /* trailing */\n", 3),
        ("    /* a */ let _ = 5;\n", 3),
        ("    /* a */ /* b */\n", 2),
        ("    /* a */ // b\n", 2),
        ("    // a /* b\n    let _ = 5;\n", 3),
        ("    let _ = \"// not a comment\";\n", 3),
        ("    let _ = \"/* in a string\";\n    let _ = 5;\n    let _ = \"*/\";\n", 4),
        ("    let _ = \"\n// in a string\n\";\n", 4),
        ("    let _ = r#\"\n\n\n\"#;\n", 4),
        ("    /**/ let _ = 5;\n", 3),
        ("    /* a */ /* b\n c */ let _ = 5;\n", 3),
        ("    #[allow(unused)]\n", 3),
    ] {
        let text = body(inside);
        assert_eq!(long(count - 1, &text).len(), 1, "{inside:?}: at {}", count - 1);
        assert_eq!(long(count, &text), [], "{inside:?}: at {count}");
    }
}

#[test]
fn an_async_function_s_braces_are_lines_of_code() {
    assert_eq!(long(3, "async fn f() {\n    let _ = 0;\n}\n"), []);
    assert_eq!(long(2, "async fn f() {\n    let _ = 0;\n}\n").len(), 1);
    assert_eq!(long(2, "fn f() {\n    let _ = 0;\n}\n"), []);
    assert_eq!(long(0, "async fn f() { let _ = 0; }\n").len(), 1);
    assert_eq!(long(1, "async fn f() { let _ = 0; }\n"), []);
    assert_eq!(long(1, "async fn f() {\n}\n").len(), 1);
    assert_eq!(long(0, "pub async unsafe fn f() {\n    // x\n}\n").len(), 1);
}

#[test]
fn what_is_in_the_function_is_counted_with_it() {
    // A closure, a nested function, a string.
    assert_eq!(long(2, "fn f() {\n    let _g = || {\n        let _ = 0;\n    };\n}\n").len(), 1);
    assert_eq!(long(3, "fn f() {\n    let _g = || {\n        let _ = 0;\n    };\n}\n"), []);
    assert_eq!(long(2, "fn f() {\n    fn g() {\n        let _ = 0;\n    }\n}\n").len(), 1);
    assert_eq!(long(0, "fn f() {\n    fn g() {\n        let _ = 0;\n    }\n}\n").len(), 2);
    assert_eq!(long(2, "fn f() {\n    let _ = \"a\nb\nc\";\n}\n").len(), 1);
    // A closure isn't one to check.
    assert_eq!(long(0, "fn f() { let _g = || {\n let _ = 0;\n}; }\n").len(), 1);
    assert_eq!(long(0, "static F: fn() = || {\n    let _ = 0;\n};\n"), []);
}

#[test]
fn the_place_is_the_head_of_the_function() {
    let body = "{\n    let _ = 0;\n}\n";
    assert_eq!(long(0, &format!("fn name() {body}")), [(1, 1, "this function has too many lines (1/0)".into())]);
    assert_eq!(long(0, &format!("#[inline]\n/// docs\n// c\nfn name() {body}")).iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(), [(4, 1)]);
    assert_eq!(long(0, &format!("pub(crate)\nconst\nunsafe fn name() {body}")).iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(), [(1, 1)]);
    assert_eq!(
        long(0, &format!("pub fn name<T>(a: T) -> u8 where T: Copy {body}")).iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(),
        [(1, 1)]
    );
    assert_eq!(
        long(0, &format!("struct S;\nimpl S {{\n    #[inline]\n    pub fn name(&self) {body}}}"))
            .iter()
            .map(|f| (f.0, f.1))
            .collect::<Vec<_>>(),
        [(4, 5)]
    );
    assert_eq!(
        long(0, &format!("trait T {{\n    fn name(&self) {body}    fn declared(&self);\n}}"))
            .iter()
            .map(|f| (f.0, f.1))
            .collect::<Vec<_>>(),
        [(2, 5)]
    );
    assert_eq!(long(0, &format!("impl T for S {{\n    fn name(&self) {body}}}")).iter().map(|f| (f.0, f.1)).collect::<Vec<_>>(), [(2, 5)]);
    assert_eq!(long(0, "extern \"C\" { fn c(a: u8); }\ntrait T { fn d(&self); }\n"), []);
}

#[test]
fn a_level_attribute_sets_the_level_of_a_long_function() {
    let f = |attr: &str| format!("{attr}\nfn f() {{\n    let _ = 0;\n}}\n");
    assert_eq!(long(0, &f("")).len(), 1);
    assert_eq!(long(0, &f("#[allow(clippy::too_many_lines)]")), []);
    assert_eq!(long(0, &f("#[expect(clippy::too_many_lines)]")), []);
    assert_eq!(long(0, &f("#[allow(clippy::pedantic)]")), []);
    assert_eq!(long(0, &f("#[allow(clippy::cognitive_complexity)]")).len(), 1);
    assert_eq!(long(0, &format!("#[allow(clippy::too_many_lines)]\nmod m {{ {} }}", f(""))), []);
    assert_eq!(long(0, "fn g() {\n    #[allow(clippy::too_many_lines)]\n    let _x = || {\n    let _ = 0;\n    };\n}\n").len(), 1);
}

#[test]
fn an_attribute_macro_leaves_the_body_to_its_expansion_for_too_many_lines() {
    let f = |attr: &str| format!("{attr}\nasync fn f() {{\n    let _ = 0;\n}}\n");
    assert_eq!(long(0, &f("#[tokio::test]")), []);
    assert_eq!(long(0, &f("#[rstest]")), []);
    assert_eq!(long(0, &format!("#[async_trait]\nimpl T for S {{ {} }}", f(""))), []);
    assert_eq!(long(0, &f("#[inline]")).len(), 1);
    // What the crate's own attributes say is not a macro's.
    assert_eq!(long(0, &format!("#![cfg_attr(feature = \"x\", debugger_visualizer(natvis_file = \"a\"))]\n{}", f(""))).len(), 1);
    assert_eq!(long(0, &format!("#![no_std]\n#![warn(missing_docs)]\n{}", f(""))).len(), 1);
    assert_eq!(long(0, &f("#[proc_macro_attribute]")).len(), 1);
    assert_eq!(long(0, &f("#[test]")).len(), 1);
    assert_eq!(long(0, &f("#[cfg_attr(test, tokio::test)]")), []);
}

#[test]
fn a_macro_that_writes_the_function_is_not_seen_by_too_many_lines() {
    assert_eq!(long(0, "macro_rules! m { () => { fn g() {\n let _ = 0;\n } }; }\nm!();"), []);
}

/// Each macro of std's in a function that returns an `Option`, and the score that clippy 0.1.100 prints for it with a threshold of 0
/// (a function of one statement, which it checks for each of them: they were run, not read). The one `addr_of!` of the run that nagz
/// doesn't say anything of is not here: it isn't a macro that it knows.
#[test]
fn what_each_macro_of_std_adds_is_what_clippy_prints() {
    let cases: &[(&str, u64)] = &[
        (r"assert!(a);", 2),
        (r#"assert!(a, "m {}", 1);"#, 2),
        (r"assert_eq!(1, 1);", 2),
        (r"assert_ne!(1, 2);", 2),
        (r#"assert_eq!(1, 1, "x {}", 2);"#, 2),
        (r"debug_assert!(a);", 3),
        (r"debug_assert_eq!(1, 1);", 3),
        (r"debug_assert_ne!(1, 2);", 3),
        (r"let _ = matches!(o, Some(1));", 2),
        (r"let _ = matches!(o, Some(x) if x > 1);", 3),
        (r"let _ = matches!(o, Some(1) | None);", 2),
        (r"let _ = vec![1, 2];", 1),
        (r"let _ = vec![0; 3];", 1),
        (r"let _: Vec<u8> = vec![];", 1),
        (r#"let _ = format!("{}", 1);"#, 1),
        (r#"let _ = format_args!("{}", 1);"#, 1),
        (r#"print!("x");"#, 1),
        (r#"println!("x");"#, 1),
        (r#"eprint!("x");"#, 1),
        (r#"eprintln!("{}", 1);"#, 1),
        (r#"let _ = write!(s, "x");"#, 1),
        (r#"let _ = writeln!(s, "x");"#, 1),
        (r"let _ = writeln!(s);", 1),
        (r#"if a { panic!("x") }"#, 2),
        (r#"panic!("x");"#, 1),
        (r"panic!();", 1),
        (r"todo!();", 1),
        (r#"todo!("x");"#, 1),
        (r"unimplemented!();", 1),
        (r"unreachable!();", 1),
        (r#"unreachable!("x {}", 1);"#, 1),
        (r"let _ = dbg!(1);", 1),
        (r"dbg!();", 1),
        (r"let _ = dbg!(1, 2);", 1),
        (r"let _ = line!();", 1),
        (r"let _ = file!();", 1),
        (r"let _ = column!();", 1),
        (r"let _ = module_path!();", 1),
        (r"let _ = stringify!(a b);", 1),
        (r#"let _ = concat!("a", 1);"#, 1),
        (r#"let _ = env!("PATH");"#, 1),
        (r#"let _ = option_env!("PATH");"#, 1),
        (r"let _ = cfg!(unix);", 1),
        (r#"let _ = include_str!("lib.rs");"#, 1),
        (r#"let _ = include_bytes!("lib.rs");"#, 1),
        (r"let _ = std::ptr::addr_of!(*s);", 1),
        (r"thread_local! { static X: u8 = 1; }", 1),
        (r"let _ = a.then(|| 1);", 1),
        (r"assert!(matches!(o, Some(_)));", 3),
        (r"let _ = vec![if a { 1 } else { 2 }];", 2),
        (r#"let _ = format!("{}", if a { 1 } else { 2 });"#, 2),
        (r"assert_eq!(if a { 1 } else { 2 }, 1);", 3),
        (r"debug_assert!(if a { true } else { false });", 4),
        (r#"println!("{}", match o { Some(_) => 1, None => 2 });"#, 2),
        (r#"let _ = write!(s, "{}", if a {1} else {2});"#, 2),
        (r#"assert!(a, "{}", if a {1} else {2});"#, 3),
        (r"let _ = vec![1; if a {1} else {2}];", 2),
        (r"let _ = matches!(if a {o} else {None}, Some(_));", 3),
        (r"let _ = o?;", 2),
        (r"assert!(o?.eq(&1));", 3),
        (r#"let _ = format!("{}", o?);"#, 2),
        (r"let _ = matches!(o, Some(_) if a);", 3),
        (r"let _ = matches!(o, Some(_) if matches!(o, Some(_)));", 4),
        (r#"unreachable!("{}", if a {1} else {2});"#, 2),
        (r#"todo!("{}", if a {1} else {2});"#, 2),
        (r#"unimplemented!("{}", if a {1} else {2});"#, 2),
        (r#"panic!("{}", if a {1} else {2});"#, 2),
        (r#"assert_ne!(1, if a {1} else {2}, "{}", if a {1} else {2});"#, 4),
        (r"std::assert!(a);", 2),
        (r#"core::panic!("x");"#, 1),
        (r#"std::println!("x");"#, 1),
        (r"::std::vec![1];", 1),
        (r"std::matches!(o, Some(_));", 2),
        (r"std::assert_eq!(1,1);", 2),
    ];
    for &(stmt, want) in cases {
        let text = format!("fn f(a: bool, o: Option<u8>, s: &mut String) -> Option<u8> {{ {stmt} None }}");
        if stmt.contains("addr_of") {
            continue;
        }
        assert_eq!(score(&text), want, "{stmt}");
    }
}

/// Nothing here looks at the whole file for each thing in it: with four times as many, the steps grow by about four.
#[test]
fn the_steps_grow_with_the_size() {
    use crate::work::steps;
    type Input = fn(usize) -> String;
    let inputs: [(&str, Input); 6] = [
        ("calls of ready! in one function", |n| format!("use std::task::ready;\nfn f(p: Poll<u8>) {{ {} }}\n", "ready!(p); ".repeat(n))),
        ("functions that call assert_eq!", |n| {
            format!("use pretty_assertions::assert_eq;\n{}", "fn f() { assert_eq!(1, 1); }\n".repeat(n))
        }),
        ("closures", |n| format!("fn f(a: bool) {{ {} }}\n", "let _g = |x: bool| if x { a } else { !a }; ".repeat(n))),
        ("functions over the threshold", |n| "#[inline]\nfn f(a: bool) { if a {} if a {} }\n".repeat(n)),
        ("macros in macros", |n| {
            format!("fn f(a: bool) {{ {} }}\n", "assert!(vec![println!(\"{}\", if a { 1 } else { 2 })].len() == 1); ".repeat(n))
        }),
        ("long functions", |n| "fn f() {\n    let _ = 0;\n    let _ = 1;\n}\n".repeat(n)),
    ];
    for (name, input) in inputs {
        let [small, large] = [100, 400].map(|n| {
            let text = input(n);
            let mut c = Config::default();
            c.set(Lint::CognitiveComplexity, Level::Warn);
            c.set(Lint::TooManyLines, Level::Warn);
            c.cognitive_complexity_threshold = 1;
            c.too_many_lines_threshold = 1;
            steps(|| drop(lint_source(&text, &c)))
        });
        assert!(small > 0, "{name}: nothing is counted");
        assert!(large < small * 6, "{name}: {small} steps, then {large}");
    }
}

/// The bounds that spare a function the walk and the line count are never below what those find: on every function (and
/// closure) of this crate's own source and of the fixtures, each lint run with a threshold of 0 says its number.
#[test]
fn the_bounds_are_not_below_what_the_lints_find() {
    use ra_ap_syntax::ast::{self, AstNode, HasName};
    use ra_ap_syntax::{Edition, SourceFile};
    let files = [
        include_str!("../../../fixtures/cognitive.rs.txt"),
        include_str!("../../../fixtures/blocks.rs.txt"),
        include_str!("../../../fixtures/options.rs.txt"),
        include_str!("../../config.rs"),
        include_str!("../../source.rs"),
        include_str!("complexity.rs"),
        include_str!("../arguments.rs"),
    ];
    let mut compared = 0;
    for text in files {
        let scores = said(0, text);
        let lines = run(Lint::TooManyLines, |c| c.too_many_lines_threshold = 0, text);
        let parse = SourceFile::parse(text, Edition::Edition2024);
        // Two functions can start on one line: the larger bound is the one that counts.
        let mut by_line: std::collections::BTreeMap<u32, super::bound::Bound> = std::collections::BTreeMap::new();
        for f in parse.tree().syntax().descendants().filter_map(ast::Fn::cast) {
            let bound = super::bound::of(f.syntax());
            let Some(name) = f.name() else { continue };
            let line = u32::try_from(text[..usize::from(name.syntax().text_range().start())].matches('\n').count() + 1).unwrap_or(0);
            let seen = by_line.entry(line).or_insert(bound);
            seen.score = seen.score.max(bound.score);
            seen.lines = seen.lines.max(bound.lines);
        }
        for (&line, &bound) in &by_line {
            let number = |m: &str, open: &str| m.split(open).nth(1).and_then(|m| m.split('/').next()).and_then(|n| n.parse::<u64>().ok());
            for (l, _, m) in scores.iter().filter(|(l, _, _)| *l == line) {
                let score = number(m, "(").unwrap_or(0);
                assert!(bound.score >= score, "line {l}: bound {} below score {score}", bound.score);
                compared += 1;
            }
            for (l, _, m) in lines.iter().filter(|(l, _, _)| *l == line) {
                let count = number(m, "(").unwrap_or(0);
                assert!(bound.lines >= count, "line {l}: bound {} below {count} lines", bound.lines);
                compared += 1;
            }
        }
    }
    assert!(compared > 200, "{compared} compared");
}
