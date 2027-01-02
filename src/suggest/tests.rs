use super::{Applicability, LINTS, Suggestion};
use crate::config::DisallowedPath;
use crate::fix::{apply, parses};
use crate::{Config, Level, Lint, lint_source};
use ra_ap_syntax::Edition;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn only(lint: Lint) -> Config {
    let mut config = Config::default();
    config.set(Lint::DeadCode, Level::Allow);
    config.set(lint, Level::Warn);
    config
}

/// What the findings of `lint` in `text` suggest, and how many have no edit to suggest.
fn suggested(lint: Lint, text: &str, config: &Config) -> (Vec<Suggestion>, usize) {
    let found: Vec<_> = lint_source(text, config).into_iter().filter(|f| f.lint == lint).collect();
    let all = found.len();
    let suggestions: Vec<Suggestion> = found.into_iter().filter_map(|f| f.suggestion).filter(|s| !s.edits.is_empty()).collect();
    let none = all - suggestions.len();
    (suggestions, none)
}

/// `text` after the one suggestion of `lint`, and its help.
fn fixed(lint: Lint, text: &str) -> (String, String) {
    fixed_with(lint, text, &only(lint))
}

fn fixed_with(lint: Lint, text: &str, config: &Config) -> (String, String) {
    let (suggestions, none) = suggested(lint, text, config);
    assert_eq!((suggestions.len(), none), (1, 0), "{lint:?}: one finding, with a suggestion, in {text}");
    (apply(text, &suggestions).0, suggestions[0].help.to_string())
}

/// Each was compared with what clippy 1.100.1 suggests, as every fixture is (`scripts/scoreboard.py fixtures`).
#[test]
fn an_expression_is_written_as_clippy_does() {
    let cases = [
        (Lint::BlocksInConditions, "if { a } {}", "if a {}"),
        (Lint::BlocksInConditions, "if { let q = x; q > 1 } { 1 } else { 2 }", "let res = { let q = x; q > 1 }; if res { 1 } else { 2 }"),
        (Lint::ByteCharSlices, r#"let a: &[u8] = &[b'a', b'"', b'\'', b'\n'];"#, r#"let a: &[u8] = b"a\"'\n";"#),
        (Lint::ByteCharSlices, "for a in [b'a', b'b'] {}", "for a in *b\"ab\" {}"),
        (Lint::CharsLastCmp, "let b = s.trim().chars().last().unwrap() != '\\'';", "let b = !s.trim().ends_with('\\'');"),
        (Lint::CharsNextCmp, "let b = Some(c) == \"a\".chars().next();", "let b = \"a\".starts_with(c);"),
        (Lint::CheckedConversions, "let b = (x) <= i32::MAX as u32;", "let b = i32::try_from((x)).is_ok();"),
        (Lint::CheckedConversions, "let b = y >= 0 && y <= i64::from(u32::MAX);", "let b = u32::try_from(y).is_ok();"),
        (Lint::CmpNull, "let b = std::ptr::null() != q as *const u8;", "let b = !(q as *const u8).is_null();"),
        (Lint::DbgMacro, "dbg!(); g()", " g()"),
        (Lint::DbgMacro, "let b = dbg!(/* c */ a + b,);", "let b = a + b;"),
        (Lint::DbgMacro, "let b = dbg![a, b::<u8, u8>()];", "let b = (a, b::<u8, u8>());"),
        (Lint::DefaultInsteadOfIterEmpty, "let a = std::iter::Empty::<u8>::default();", "let a = std::iter::empty::<u8>();"),
        (Lint::DoubleComparisons, "let a = c && (x == y || x < y);", "let a = c && (x <= y);"),
        (Lint::DoubleComparisons, "let a = !(x == y || x < y);", "let a = !(x <= y);"),
        (Lint::DoubleComparisons, "let a = (x == y || x < y) == z;", "let a = (x <= y) == z;"),
        (Lint::IfNotElse, "if x+1 != y { 1 } else { 2 };", "if x+1 == y { 2 } else { 1 };"),
        (Lint::IntPlusOne, "let a = u as i32 + 1 <= y  * 2;", "let a = (u as i32) < y * 2;"),
        (Lint::IntPlusOne, "let a = -1 + x >= y;", "let a = x > y;"),
        (Lint::LegacyNumericConstants, "let a = -std::f64::INFINITY;", "let a = -f64::INFINITY;"),
        (Lint::LegacyNumericConstants, "let a = <i64>::min_value();", "let a = i64::MIN;"),
        (Lint::ManualAssert, "if a && b { panic!(\"c {}\", 1); } g()", "assert!(!(a && b), \"c {}\", 1); g()"),
        (Lint::ManualAssert, "if x < 1 { /* why */ panic!(\"c\") }", "/* why */\nassert!(x >= 1, \"c\");"),
        (Lint::ManualRangePatterns, "match x { 13 | 14..16 | 15 => 1, _ => 2 }", "match x { 13..=15 => 1, _ => 2 }"),
        (Lint::ManualRangePatterns, "match x { -3 | -2 | -1..2 => 1, _ => 2 }", "match x { -3..2 => 1, _ => 2 }"),
        (Lint::ManualTake, "let b = if a { a = false; false } else { true };", "let b = !std::mem::take(&mut a);"),
        (Lint::MapUnwrapOr, "Some(1).map(|x| x + 1).unwrap_or(0);", "Some(1).map_or(0, |x| x + 1);"),
        (Lint::MapUnwrapOr, "Some(1).map(|x| x > 1).unwrap_or(false);", "Some(1).is_some_and(|x| x > 1);"),
        (Lint::MapUnwrapOr, "Some(1).map(|x| x + 1).unwrap_or_else(|| 0);", "Some(1).map_or_else(|| 0, |x| x + 1);"),
        (Lint::NeedlessBool, "let b = if x == 1 { false } else { true };", "let b = x != 1;"),
        (Lint::NeedlessBool, "let b = (if a || b { true } else { false }) && c;", "let b = (a || b) && c;"),
        (Lint::NeedlessBool, "if !a { return Ok(false); } Ok(true)", "Ok(a)"),
        (Lint::NeedlessBoolAssign, "if a {} else if b { x = false; } else { x = true; }", "if a {} else { x = !b; }"),
        (Lint::NeedlessBorrowedReference, "let &(ref a, _) = x;", "let (a, _) = x;"),
        (Lint::ToplevelRefArg, "let ref mut a: u8 = b + 1;", "let a: &mut u8 = &mut (b + 1);"),
        (Lint::ZeroPtr, "let a: *mut u8 = 0 as *mut _;", "let a: *mut u8 = std::ptr::null_mut();"),
    ];
    for (lint, before, after) in cases {
        assert_eq!(fixed(lint, &format!("fn f() {{ {before} }}\n")).0, format!("fn f() {{ {after} }}\n"), "{lint:?}");
    }
}

#[test]
fn an_item_is_written_as_clippy_does() {
    let cases = [
        (Lint::ElidableLifetimeNames, "fn f<'a, 'b, T>(x: S<'a>, y: &'b T) {}\n", "fn f<T>(x: S<'_>, y: &T) {}\n"),
        // An item in a body has an `'a` of its own.
        (
            Lint::ElidableLifetimeNames,
            "impl<'a> S<'a> { fn f() { struct T<'a>(&'a u8); } }\n",
            "impl S<'_> { fn f() { struct T<'a>(&'a u8); } }\n",
        ),
        (Lint::FourForwardSlashes, "    //// a\n//// b\n#[inline]\nfn f() {}\n", "/// a\n/// b\n#[inline]\nfn f() {}\n"),
        (Lint::InitNumberedFields, "struct S(u8, u8);\nfn f() { S { 1: a, 0: 2 } }\n", "struct S(u8, u8);\nfn f() { S(2, a) }\n"),
        (Lint::InvisibleCharacters, "fn f() { g(\"a\u{200B}\") }\n", "fn f() { g(\"a\\u{200B}\") }\n"),
        (Lint::MustUseUnit, "#[must_use]\nfn f() {}\n", "fn f() {}\n"),
        (
            Lint::NeedlessLifetimes,
            "fn f<'a, 'b, 'c>(x: &'a u8, y: &'b u8, z: &'c u8) -> &'b u8 { y }\n",
            "fn f<'b>(x: &u8, y: &'b u8, z: &u8) -> &'b u8 { y }\n",
        ),
        (Lint::NeedlessLifetimes, "impl S { fn f<'a>(&'a self) -> &'a u8 { &1 } }\n", "impl S { fn f(&self) -> &u8 { &1 } }\n"),
        (Lint::NonAsciiLiteral, "fn f() { g('\u{e9}') }\n", "fn f() { g('\\u{e9}') }\n"),
        (Lint::SingleComponentPathImports, "use a;\nfn f() {}\n", "fn f() {}\n"),
        (Lint::UnicodeNotNfc, "fn f() { g(\"e\u{301}\") }\n", "fn f() { g(\"\u{e9}\") }\n"),
        (
            Lint::UnnecessaryClippyCfg,
            "#[cfg_attr(clippy, allow(clippy::a, clippy::b))]\nfn f() {}\n",
            "#[allow(clippy::a, clippy::b)]\nfn f() {}\n",
        ),
        (Lint::UnnecessaryLiteralBound, "impl S { fn f(&self) -> &str { \"a\" } }\n", "impl S { fn f(&self) -> &'static str { \"a\" } }\n"),
        (Lint::UselessConcat, "fn f() { g(concat!(0x10)) }\n", "fn f() { g(\"16\") }\n"),
    ];
    for (lint, before, after) in cases {
        assert_eq!(fixed(lint, before).0, after, "{lint:?}");
    }
}

/// Each was compared with what clippy 1.100.1 suggests, as every fixture is (`scripts/scoreboard.py fixtures`).
#[test]
fn a_match_a_loop_and_a_call_are_written_as_clippy_does() {
    let cases = [
        (Lint::ExplicitWrite, "writeln!(std::io::stderr(), \"a {}\", b,).unwrap();", "eprintln!(\"a {}\", b);"),
        (Lint::ExplicitWrite, "(write!(std::io::stdout(), \"a\")).unwrap();", "print!(\"a\");"),
        (Lint::ExplicitWrite, "std::io::stdout().write_fmt(format_args!(\"a{}\", 1)).unwrap();", "print!(\"a{}\", 1);"),
        (Lint::InfallibleDestructuringMatch, "let a = match b { W(mut c) => { c } };", "let W(mut a) = b;"),
        (Lint::ManualCStrLiterals, "std::ffi::CStr::from_bytes_with_nul(b\"a\\0\").unwrap();", "c\"a\";"),
        (Lint::ManualCStrLiterals, "std::ffi::CStr::from_ptr(b\"a\\x00\".as_ptr().cast());", "c\"a\";"),
        (Lint::InfallibleDestructuringMatch, "let (a, d) = match b { W(c) => c };", "let W((a, d)) = b;"),
        (Lint::MatchSingleBinding, "match a { _ => g() } h()", "g(); h()"),
        (Lint::MatchSingleBinding, "match (a, b) { (a, b) => g(a, b) } h()", "g(a, b); h()"),
        (Lint::NonstandardMacroBraces, "let a = std::vec! { 1, 2 };", "let a = std::vec![ 1, 2 ];"),
        (Lint::NonstandardMacroBraces, "println! { \"a\" } g()", "println!( \"a\" ); g()"),
        (Lint::NonstandardMacroBraces, "println! { \"a\" }; g()", "println!( \"a\" ); g()"),
        (Lint::PrintLiteral, "println!(\"{} {}\", \"a\", b);", "println!(\"a {}\", b);"),
        (Lint::PrintLiteral, "println!(\"{1} {0} {2:?}\", b, '\"', c);", "println!(\"\\\" {0} {1:?}\", b, c);"),
        (Lint::PrintLiteral, "println!(\"\\u{e9}{a}{}\", r\"\\{}\", a = b);", "println!(\"\\u{e9}{a}\\\\{{}}\", a = b);"),
        (Lint::PrintLiteral, "print!(\"{:.*} {}\", 3, x, true);", "print!(\"{:.*} true\", 3, x);"),
        (Lint::PrintLiteral, "println!(\"{} {}\", \"\\u{e9}{\\n\", b);", "println!(\"\\u{e9}{{\\n {}\", b);"),
        (Lint::PrintLiteral, "print!(r\"{}\", \"\\\\\");", "print!(r\"\\\");"),
        (Lint::SingleElementLoop, "for a in &[b + c] { g(a); }", "{\nlet a = &(b + c); g(a); }"),
        (Lint::SingleElementLoop, "for a in &mut [g()] { *a += 1; }", "{\nlet a = &mut g(); *a += 1; }"),
        (Lint::SingleElementLoop, "for a | a in [b] { g(a); }", "{\nlet (a | a) = b; g(a); }"),
        (Lint::UnnestedOrPatterns, "if let S { a: 1, b } | S { a: 2, b } = c {}", "if let S { a: 1 | 2, b } = c {}"),
        (Lint::UnnestedOrPatterns, "if let (&(mut a), 1) | (&(mut a), 2) = c {}", "if let (&(mut a), 1 | 2) = c {}"),
        (Lint::UnnestedOrPatterns, "if let (&mut (mut a), 1) | (&mut (mut a), 2) = c {}", "if let (&mut (mut a), 1 | 2) = c {}"),
        (
            Lint::UnnestedOrPatterns,
            "if let Some(&(mut a @ 1)) | Some(&(mut a @ 2)) = c {}",
            "if let Some(&(mut a @ 1) | &(mut a @ 2)) = c {}",
        ),
        (
            Lint::UnnestedOrPatterns,
            "if let Some(&mut (mut a @ 1)) | Some(&mut (mut a @ 2)) = c {}",
            "if let Some(&mut (mut a @ (1 | 2))) = c {}",
        ),
        (Lint::UnnestedOrPatterns, "if let (&(a @ 1), 1) | (&(a @ 1), 2) = c {}", "if let (&a @ 1, 1 | 2) = c {}"),
        (Lint::UnnestedOrPatterns, "let (&mut A(1) | &mut A(ref x)) = c;", "let (&mut (A(1 | ref x))) = c;"),
        (Lint::UnnestedOrPatterns, "match c { | a @ (1,) | a @ (2,) => 1, _ => 2 }", "match c { a @ ((1 | 2,)) => 1, _ => 2 }"),
        (Lint::WriteLiteral, "writeln!(f, \"{}\", \"a\");", "writeln!(f, \"a\");"),
    ];
    for (lint, before, after) in cases {
        assert_eq!(fixed(lint, &format!("fn f() {{ {before} }}\n")).0, format!("fn f() {{ {after} }}\n"), "{lint:?}");
    }
}

/// `--fix` leaves these alone.
#[test]
fn a_match_that_binds_is_only_shown_as_a_let() {
    let cases = [
        ("match a { b => g(b) } h()", "let b = a;\ng(b); h()"),
        // A variable of the name that is used after it stays what it was.
        ("match a { b => g(b) } h(b)", "{\nlet b = a;\ng(b);\n} h(b)"),
        ("match a { b => g(b) } let b = 1; h(b)", "let b = a;\ng(b); let b = 1; h(b)"),
        ("match a { b => g(b) } h(|b| b)", "let b = a;\ng(b); h(|b| b)"),
        ("match a { b => g(b) } if let Some(b) = c { h(b) } else { b }", "{\nlet b = a;\ng(b);\n} if let Some(b) = c { h(b) } else { b }"),
        ("let c = match a { (b, _) => b };", "let (b, _) = a;\nlet c = b;"),
        ("c = match a { b => b };", "let b = a;\nc = b;"),
        ("h(match a { b => b });", "h({\nlet b = a;\nb\n});"),
        ("match g() { _ => h() }", "g();\nh()"),
    ];
    let lint = Lint::MatchSingleBinding;
    for (before, after) in cases {
        let text = format!("fn f() {{ {before} }}\n");
        let (all, none) = suggested(lint, &text, &only(lint));
        let [one] = all.as_slice() else { panic!("{none} findings with none in {before}") };
        assert_eq!(one.applicability, Applicability::MaybeIncorrect);
        let [edit] = one.edits.as_slice() else { panic!("one edit in {before}") };
        let new = format!("{}{}{}", &text[..edit.start as usize], edit.text, &text[edit.end as usize..]);
        assert_eq!(new, format!("fn f() {{ {after} }}\n"));
    }
}

#[test]
fn docs_are_written_as_clippy_does() {
    let cases = [
        (Lint::DocMarkdown, "/// Calls foo_bar(1), once.\nfn f() {}\n", "/// Calls `foo_bar(1)`, once.\nfn f() {}\n"),
        (Lint::DocMarkdown, "/// \u{e9} (http://a.b/c_d).\nfn f() {}\n", "/// \u{e9} (<http://a.b/c_d>).\nfn f() {}\n"),
        (Lint::DocLazyContinuation, "/// > a\n/// b\nfn f() {}\n", "/// > a\n/// > b\nfn f() {}\n"),
        (Lint::DocLazyContinuation, "/// > > a\n/// > b\nfn f() {}\n", "/// > > a\n/// > > b\nfn f() {}\n"),
        (Lint::DocCommentDoubleSpaceLinebreaks, "/// a  \n/// b  \n/// c\nfn f() {}\n", "/// a\\\n/// b\\\n/// c\nfn f() {}\n"),
        (Lint::DocCommentDoubleSpaceLinebreaks, "fn f() {\n    //! a  \n    //! b\n}\n", "fn f() {\n    //! a\\\n    //! b\n}\n"),
    ];
    for (lint, before, after) in cases {
        assert_eq!(fixed(lint, before).0, after, "{lint:?}");
    }
    let shown = |lint, text| suggested(lint, text, &only(lint)).0.remove(0);
    let lazy = shown(Lint::DocLazyContinuation, "/// - a\n/// b\nfn f() {}\n");
    assert_eq!((lazy.applicability, lazy.edits[0].text.as_str()), (Applicability::MaybeIncorrect, "  "));
    let over = shown(Lint::DocOverindentedListItems, "/// - a\n///      b\nfn f() {}\n");
    assert_eq!((over.applicability, over.help.as_ref()), (Applicability::MaybeIncorrect, "try using `  ` (2 spaces)"));
}

/// The docs of an item are read once for all of its findings, and those of the next one again.
#[test]
fn each_finding_in_docs_has_its_own_fix() {
    let (all, none) = suggested(Lint::DocMarkdown, "/// a_b and c_d\nfn f() {}\n/// e_f\nfn g() {}\n", &only(Lint::DocMarkdown));
    let new: Vec<&str> = all.iter().map(|s| s.edits[0].text.as_str()).collect();
    assert_eq!((new.as_slice(), none), (["`a_b`", "`c_d`", "`e_f`"].as_slice(), 0));
}

#[test]
fn an_item_is_moved_or_made_async_as_clippy_does() {
    let cases = [
        (
            Lint::ItemsAfterTestModule,
            "fn a() {}\n\n#[cfg(test)]\nmod tests {}\n\n// why\nfn b() {}\n",
            "fn a() {}\n\n// why\nfn b() {}\n\n#[cfg(test)]\nmod tests {}\n",
        ),
        (
            Lint::ManualAsyncFn,
            "use std::future::Future;\npub(crate) unsafe fn f(a: u8) -> impl Future<Output = u8> + Send {\n    async move {\n        a\n    }\n}\n",
            "use std::future::Future;\npub(crate) async unsafe fn f(a: u8) -> u8 {\n    a\n}\n",
        ),
        (
            Lint::ManualAsyncFn,
            "use std::future::Future;\nfn f() -> impl Future<Output = ()> { async {} }\n",
            "use std::future::Future;\nasync fn f() {}\n",
        ),
    ];
    for (lint, before, after) in cases {
        assert_eq!(fixed(lint, before).0, after, "{lint:?}");
    }
}

/// clippy.toml's `replacement`, whose help is no longer in what the finding says.
#[test]
fn a_disallowed_method_has_its_replacement() {
    let lint = Lint::DisallowedMethods;
    let mut config = only(lint);
    let entry = |replacement: Option<&str>| DisallowedPath {
        path: "std::env::var".into(),
        reason: Some("use ours: it is `ours`".into()),
        replacement: replacement.map(String::from),
        allow_invalid: false,
    };
    config.disallowed_methods = vec![entry(Some("ours::var"))];
    let text = "fn f() { g(std::env::var(\"A\")); }\n";
    let (after, help) = fixed_with(lint, text, &config);
    assert_eq!((after.as_str(), help.as_str()), ("fn f() { g(ours::var(\"A\")); }\n", "use ours: it is `ours`"));
    assert_eq!(lint_source(text, &config)[0].message, "use of a disallowed method `std::env::var`");
    config.disallowed_methods = vec![entry(None)];
    assert_eq!(suggested(lint, text, &config), (Vec::new(), 1));
}

/// Clippy writes the `replacement` over the whole path: what `T` is would go with it, and `ours()` doesn't say.
#[test]
fn a_disallowed_method_with_generic_arguments_keeps_its_help() {
    let lint = Lint::DisallowedMethods;
    let mut config = only(lint);
    let entry = |path: &str| DisallowedPath { path: path.into(), reason: None, replacement: Some("ours".into()), allow_invalid: false };
    config.disallowed_methods = ["std::mem::size_of", "std::vec::Vec::new"].map(entry).into();
    for call in ["std::mem::size_of::<T>()", "Vec::<T>::new()"] {
        let text = format!("fn f<T>() {{ g({call}); }}\n");
        assert_eq!(suggested(lint, &text, &config), (Vec::new(), 1), "{call}");
        assert!(lint_source(&text, &config)[0].message.ends_with("\n  = help: use: `ours`"), "{call}");
    }
    assert_eq!(fixed_with(lint, "fn f() { g(Vec::new()); }\n", &config).0, "fn f() { g(ours()); }\n");
}

/// Clippy's edit takes parentheses away that the code around needs, or a macro's: `!(a == b || a < b)` would be `!a <= b`.
#[test]
fn no_edit_changes_what_binds() {
    let cases = [
        (Lint::ByteCharSlices, "let a = [b'a', b'b'][0];"),
        (Lint::CharsNextCmp, "let a = (s.chars().next().unwrap() != 'a').then(g);"),
        (Lint::CmpNull, "let a = (p != std::ptr::null()).then(g);"),
        (Lint::DbgMacro, "let a = dbg!(a + b) * 2;"),
        (Lint::DbgMacro, "let a = -dbg!(a - b);"),
        (Lint::DbgMacro, "let a = dbg!(-1).abs();"),
        (Lint::ManualTake, "let b = (if a { a = false; false } else { true }).then(g);"),
        (Lint::MapUnwrapOr, "let a = (Some(1).map(|x| x + 1).unwrap_or(0)) + 1;"),
        (Lint::NeedlessBorrowedReference, "let &(ref a) = x;"),
        // Not that, but a name that would be taken, and a `;` in an expression.
        (Lint::BlocksInConditions, "let res = 1; if { let q = x; q > 1 } { g(res) }"),
        (Lint::NeedlessBoolAssign, "let c = if a { x = true } else { x = false };"),
        (Lint::MatchSingleBinding, "let a = match b { _ => c + d } * 2;"),
        (Lint::MatchSingleBinding, "let a = b && match c { _ => d || e };"),
        (Lint::MatchSingleBinding, "let a = match b { _ => (c || d) } && e;"),
        (Lint::MatchSingleBinding, "if let true = match a { _ => b || c } {}"),
        (Lint::MatchSingleBinding, "let a = 1..match b { _ => c..d };"),
        // The arm has a copy, and the edit would change `a` itself.
        (Lint::MatchSingleBinding, "match a { mut a => { a += 1; g(a) } } h(a);"),
        (Lint::MatchSingleBinding, "match (a, b) { (a, mut b) => { b += a; g(b) } } h(b);"),
        // `b` may be a reference, and `a` then something else in the variant's pattern.
        (Lint::InfallibleDestructuringMatch, "let mut a = match &b { W(c) => c };"),
        (Lint::InfallibleDestructuringMatch, "let ref a = match b { W(c) => c };"),
        (Lint::InfallibleDestructuringMatch, "let &a = match &b { W(c) => c };"),
        (Lint::InfallibleDestructuringMatch, "let (a, mut d) = match b { W(c) => c };"),
        // Clippy's isn't Rust, or a value would go.
        (Lint::InfallibleDestructuringMatch, "let mut a = match b { W(mut c) => c };"),
        (Lint::InfallibleDestructuringMatch, "let a = match b { W(c, ..) => c };"),
        (Lint::InfallibleDestructuringMatch, "let a = match b { W(&c) => c };"),
        (Lint::ManualCStrLiterals, "std::ffi::CStr::from_bytes_with_nul((b\"a\\0\")).unwrap();"),
        (Lint::ManualCStrLiterals, "std::ffi::CStr::from_bytes_with_nul(b\"a\\0b\\0\").unwrap();"),
        (Lint::NonstandardMacroBraces, "vec! { 1 }"),
        // The array has a copy, and the edit would change `b` itself.
        (Lint::SingleElementLoop, "for a in &mut [b] { *a += 1; }"),
        (Lint::SingleElementLoop, "for a in [b.c].iter_mut() { *a += 1; }"),
        // An argument that is gone moves the one that a width is.
        (Lint::PrintLiteral, "println!(\"{} {:2$}\", \"a\", b, 4);"),
        (Lint::PrintLiteral, "println!(r\"{}\", '\"');"),
        // A `{` that is an escape would open a placeholder, and a `\` that ends the line takes the space after the literal too.
        (Lint::PrintLiteral, "println!(\"{} {}\", \"\\x7b\", b);"),
        (Lint::PrintLiteral, "println!(\"{} {}\", \"{\\u{7d}\", b);"),
        (Lint::PrintLiteral, "println!(\"{} {}\", '\\x7b', b);"),
        (Lint::PrintLiteral, "println!(\"{} {}\", \"a\\\n\", b);"),
        (Lint::PrintLiteral, "println!(\"{} {}\", \"\\\\u{\", b);"),
        // rustc's printer has its own spaces in these, and clippy writes no name for the field.
        (Lint::UnnestedOrPatterns, "if let A::<u8, u8>(1) | A::<u8, u8>(2) = c {}"),
        (Lint::UnnestedOrPatterns, "if let S { a } | S { a: 1 } = c {}"),
        // Clippy drops the parentheses of a range, which isn't Rust there.
        (Lint::UnnestedOrPatterns, "if let Some(&(1..=2)) | Some(&(4..=5)) = c {}"),
        (Lint::UnnestedOrPatterns, "if let (&mut (1..=2), 1) | (&mut (1..=2), 2) = c {}"),
        (Lint::UnnestedOrPatterns, "if let [(1..), 0] | [(1..), 2] = c {}"),
        (Lint::UnnestedOrPatterns, "if let [a @ (1..), 0] | [a @ (1..), 2] = c {}"),
    ];
    for (lint, text) in cases {
        let text = format!("fn f() {{ {text} }}\n");
        assert_eq!(suggested(lint, &text, &only(lint)), (Vec::new(), 1), "{lint:?} in {text}");
    }
}

/// Clippy's edit moves the lines of a string with those around it.
#[test]
fn no_string_of_several_lines_is_moved() {
    let future =
        |body: &str| format!("use std::future::Future;\nfn f() -> impl Future<Output = u8> {{\n    async {{\n{body}\n    }}\n}}\n");
    let single = |body: &str| format!("fn f() {{\n    let a = match b {{\n        _ => g(\n{body}\n        ),\n    }};\n}}\n");
    let collapsed =
        |body: &str| format!("fn f() {{\n    if a {{\n        g();\n    }} else {{\n        if b {{\n{body}\n        }}\n    }}\n}}\n");
    for lint in [Lint::ManualAsyncFn, Lint::MatchSingleBinding, Lint::CollapsibleElseIf] {
        let text = |body: &str| match lint {
            Lint::ManualAsyncFn => future(body),
            Lint::MatchSingleBinding => single(body),
            _ => collapsed(body),
        };
        for moved in ["\"\n            b\n        \"", "br#\"\n            b\\\n            \"#", "m!(\"a\n            b\")"] {
            let text = text(&format!("            {moved}"));
            assert_eq!(suggested(lint, &text, &only(lint)), (Vec::new(), 1), "{lint:?} in {text}");
        }
        // One with nothing before its lines' text but what a `\\` takes away has the same value.
        for same in ["\"a \\\n             b\"", "\"a\\n\""] {
            let text = text(&format!("            {same}"));
            let (suggestions, none) = suggested(lint, &text, &only(lint));
            assert_eq!((suggestions.len(), none), (1, 0), "{lint:?} in {text}");
        }
    }
}

/// What is in the head of a `for` lives until the loop ends, and in a `let` until its `;`.
#[test]
fn a_loop_that_keeps_a_temporary_is_left() {
    let lint = Lint::SingleElementLoop;
    let kept = [
        "String::from(\"a\").as_str()",
        "format!(\"a\").as_str()",
        "(a + b).as_str()",
        "g(&h())",
        "g(&(a + b))",
        "g(S { a: &h() })",
        "a.lock().unwrap().b",
        "*a.lock()",
        "a.b(&m!())",
        "m!(g().as_str())",
    ];
    for element in kept {
        let text = format!("fn f() {{ for x in [{element}] {{ i(x); }} }}\n");
        assert_eq!(suggested(lint, &text, &only(lint)), (Vec::new(), 1), "{text}");
    }
    for element in ["g()", "a.b()", "a.b[0].c(&d, \"e\", 1 + 2)", "g(&a.b, *c)", "&g()", "m!(a)", "a + b"] {
        let text = format!("fn f() {{ for x in [{element}] {{ i(x); }} }}\n");
        assert_eq!(fixed(lint, &text).0, format!("fn f() {{ {{\nlet x = {element}; i(x); }} }}\n"));
    }
}

/// Before edition 2024, the temporaries of a block's last expression are dropped after its variables, which rustc refuses (E0597) when one
/// borrows the variable. Which of these it refuses is from rustc 1.100.1, with a `RefCell` in `x`.
#[test]
fn a_loop_whose_last_expression_keeps_a_temporary_is_left_before_edition_2024() {
    let lint = Lint::SingleElementLoop;
    let in_edition = |edition| {
        let mut config = only(lint);
        config.flow.edition = edition;
        config
    };
    let of = |body: &str| format!("fn f() {{ for x in [a] {{ {body} }} }}\n");
    let is_written = |body: &str, edition| {
        let text = of(body);
        assert_eq!(fixed_with(lint, &text, &in_edition(edition)).0, format!("fn f() {{ {{\nlet x = a; {body} }} }}\n"), "{edition}");
    };
    let kept = [
        "x.borrow_mut().push(1)",
        "(x.borrow_mut().push(1))",
        "*x.borrow_mut() = b",
        "x.borrow_mut()[0] = 1",
        "g(h(&x).len())",
        "g(&h(&x))",
        "n = x.borrow().len()",
        "n = h(&x) == b",
        "{ x.borrow_mut().push(1) }",
        "unsafe { x.borrow_mut().push(1) }",
        "if let Some(y) = x.borrow_mut().pop() { g(y) }",
        "match x.borrow_mut().pop() { _ => {} }",
        "let r = &x; r.borrow_mut().push(1)",
        "m!(x)",
    ];
    for body in kept {
        for edition in [2018, 2021] {
            // Before edition 2021, clippy says nothing of `[a]` by itself.
            let text = if edition < 2021 { of(body).replace("[a]", "[a].iter()") } else { of(body) };
            assert_eq!(suggested(lint, &text, &in_edition(edition)), (Vec::new(), 1), "{edition}: {text}");
        }
        is_written(body, 2024);
    }
    let dropped = [
        "x.borrow_mut().push(1);",
        "g(&x)",
        "g(h(&x))",
        "x.push(1)",
        "n += 1",
        "if t { x.borrow_mut().push(1) }",
        "if x.borrow().is_empty() { n = 1 }",
        "match n { _ => x.borrow_mut().push(1) }",
        "t = t && x.borrow().is_empty()",
        "g(|| x.borrow().len())",
        "println!(\"{:?}\", x.borrow())",
        "assert!(x.borrow().is_empty())",
    ];
    for body in dropped {
        is_written(body, 2021);
        is_written(body, 2024);
    }
}

/// Clippy writes no `;` after a call in a `macro_rules!`: `println! { "a" } g()` would be `println!( "a" ) g()`.
#[test]
fn a_call_in_braces_in_a_macro_is_only_changed_before_a_semicolon() {
    let lint = Lint::NonstandardMacroBraces;
    let of = |body: &str| format!("macro_rules! m {{ ($a:expr) => {{ {body} }} }}\n");
    for body in ["println! { \"{}\", $a } g();", "println! { \"{}\", $a }", "vec! { $a }"] {
        assert_eq!(suggested(lint, &of(body), &only(lint)), (Vec::new(), 1), "{body}");
    }
    for (before, after) in [("println! { \"{}\", $a } /* b */ ; g();", "println!( \"{}\", $a ) /* b */ ; g();"), ("vec! ($a)", "vec![$a]")]
    {
        assert_eq!(fixed(lint, &of(before)).0, of(after));
    }
}

/// Before edition 2021, `[a].into_iter()` gives a `&a`, and clippy writes `let x = a`.
#[test]
fn an_array_by_value_is_written_as_a_let_from_edition_2021() {
    let lint = Lint::SingleElementLoop;
    let in_edition = |edition| {
        let mut config = only(lint);
        config.flow.edition = edition;
        config
    };
    let text = "fn f() { for x in [a].into_iter() { g(x); } }\n";
    for edition in [2015, 2018] {
        assert_eq!(suggested(lint, text, &in_edition(edition)), (Vec::new(), 1), "{edition}");
        let by_reference = text.replace("into_iter", "iter");
        assert_eq!(fixed_with(lint, &by_reference, &in_edition(edition)).0, "fn f() { {\nlet x = &a; g(x); } }\n");
    }
    assert_eq!(fixed_with(lint, text, &in_edition(2021)).0, "fn f() { {\nlet x = a; g(x); } }\n");
}

/// Each was compared with what clippy 1.100.1 suggests, as every fixture is (`scripts/scoreboard.py fixtures`).
#[test]
fn a_suggestion_writes_what_clippy_does() {
    let cases = [
        (Lint::AllowAttributes, "#[allow(dead_code)]\nfn f() {}\n", "#[expect(dead_code)]\nfn f() {}\n"),
        (Lint::CollapsibleElseIf, "fn f() { if a { g() } else{ if b { h() } } }", "fn f() { if a { g() } else if b { h() } }"),
        (
            Lint::CollapsibleElseIf,
            "fn f() {\n    if a {\n        g();\n    } else {\n        if b {\n            h();\n        }\n    }\n}\n",
            "fn f() {\n    if a {\n        g();\n    } else if b {\n        h();\n    }\n}\n",
        ),
        (
            Lint::CollapsibleIf,
            "fn f() {\n    if a || b {\n        if c {\n            g();\n        }\n    }\n}\n",
            "fn f() {\n    if (a || b)\n        && c {\n            g();\n        }\n}\n",
        ),
        (Lint::CollapsibleIf, "fn f() { if a { (if b { g() }) } }", "fn f() { if a && b { g() } }"),
        (Lint::DeprecatedCfgAttr, "#[cfg_attr(rustfmt, rustfmt_skip)]\nfn f() {}\n", "#[rustfmt::skip]\nfn f() {}\n"),
        (Lint::DoubleParens, "fn f() { let a = ((b + 1)); }", "fn f() { let a = (b + 1); }"),
        (Lint::InlineFnWithoutBody, "trait T {\n    #[inline]\n    fn f();\n}\n", "trait T {\n    fn f();\n}\n"),
        (Lint::LetWithTypeUnderscore, "fn f() { let a : _ = 1; }", "fn f() { let a = 1; }"),
        (Lint::NeedlessArbitrarySelfType, "impl S { fn f(self: &'a mut Self) {} }", "impl S { fn f(&'a mut self) {} }"),
        (Lint::NeedlessElse, "fn f() { if a { g() } else { } }", "fn f() { if a { g() }  }"),
        (Lint::NeedlessIfs, "fn f() { if { a() } {} g() }", "fn f() { ({ a() }); g() }"),
        (Lint::NeedlessParensOnRangeLiterals, "fn f() { let a = ((0))..1; }", "fn f() { let a = 0..1; }"),
        (Lint::NeedlessRawStringHashes, "const A: &str = r##\"a\"b\"##;\n", "const A: &str = r#\"a\"b\"#;\n"),
        (Lint::NeedlessRawStrings, "const A: &[u8] = br#\"a\"#;\n", "const A: &[u8] = b\"a\";\n"),
        (Lint::NeedlessReturn, "fn f() {\n    g();\n    return;\n}\n", "fn f() {\n    g();\n}\n"),
        (Lint::NeedlessReturn, "fn f() -> u8 { if a { return 1 ; } else { 2 }; }", "fn f() -> u8 { if a { 1} else { 2 }}"),
        (Lint::NeedlessReturn, "fn f() -> u8 { return if a { 1 } else { 2 } + 1; }", "fn f() -> u8 { (if a { 1 } else { 2 } + 1)}"),
        (Lint::NeedlessReturn, "fn f() { match a { 1 => return, _ => {} } }", "fn f() { match a { 1 => (), _ => {} } }"),
        (Lint::NeedlessReturn, "fn f() { g(|| { return 1; }); h(); }", "fn f() { g(|| { 1}); h(); }"),
        (Lint::NeedlessReturn, "fn f() { g(async { return 1; }); h(); }", "fn f() { g(async { 1}); h(); }"),
        (Lint::NeedlessReturn, "fn f() { g(|| return); h(); }", "fn f() { g(|| {}); h(); }"),
        (Lint::Precedence, "fn f() { let a = 1 << 2 + 3; }", "fn f() { let a = 1 << (2 + 3); }"),
        (Lint::Precedence, "fn f() { let a = || b().c(); }", "fn f() { let a = || b().c(); }"),
        (Lint::PrecedenceBits, "fn f() { let a = x & y << 8; }", "fn f() { let a = x & (y << 8); }"),
        (Lint::PrintWithNewline, "fn f() { print!(\"a{}\\n\", 1); }", "fn f() { println!(\"a{}\", 1); }"),
        (Lint::PrintlnEmptyString, "fn f() { println!(\"\",); }", "fn f() { println!(); }"),
        (Lint::PubWithoutShorthand, "pub(in crate) fn f() {}\n", "pub(crate) fn f() {}\n"),
        (Lint::RedundantAtRestPattern, "fn f() { if let [r#in @ ..] = a {} }", "fn f() { if let r#in = a {} }"),
        (Lint::RedundantFieldNames, "fn f() { S { r#type: r#type } }", "fn f() { S { r#type } }"),
        (Lint::RedundantPattern, "fn f() { let ref mut b @ _ = a; }", "fn f() { let ref mut b = a; }"),
        (Lint::RedundantStaticLifetimes, "static A: &'static mut [u8] = b;\n", "static A: &mut [u8] = b;\n"),
        (Lint::SeparatedLiteralSuffix, "const A: u8 = 1_u8;\n", "const A: u8 = 1u8;\n"),
        (Lint::UnneededWildcardPattern, "fn f() { let (a, _, _, ..) = b; }", "fn f() { let (a, ..) = b; }"),
        (Lint::UnneededWildcardPattern, "fn f() { let (.., _, a) = b; }", "fn f() { let (.., a) = b; }"),
        (Lint::UnseparatedLiteralSuffix, "const A: u32 = 0x1fu32;\n", "const A: u32 = 0x1f_u32;\n"),
        (Lint::UnusedUnit, "fn f() -> () {}\n", "fn f() {}\n"),
        (Lint::UnusedUnit, "fn f() { return (); }\n", "fn f() { return ; }\n"),
        (Lint::WriteWithNewline, "fn f() { write!(a, \"\\n\").b(); }", "fn f() { writeln!(a).b(); }"),
        (Lint::WritelnEmptyString, "fn f() { writeln!(a , \"\").b(); }", "fn f() { writeln!(a ).b(); }"),
    ];
    for (lint, before, after) in cases {
        if before == after {
            assert_eq!(suggested(lint, before, &only(lint)), (Vec::new(), 0), "no finding in {before}");
            continue;
        }
        assert_eq!(fixed(lint, before).0, after, "{lint:?}");
    }
}

#[test]
fn the_help_is_clippys() {
    let help = |lint, text| fixed(lint, text).1;
    assert_eq!(help(Lint::NeedlessRawStrings, "const A: &CStr = cr\"a\";\n"), "use a plain C string literal instead");
    assert_eq!(help(Lint::NeedlessRawStringHashes, "const A: &str = r###\"\\\"###;\n"), "remove all the hashes around the string literal");
    assert_eq!(help(Lint::UnneededWildcardPattern, "fn f() { let (_, _, ..) = b; }"), "remove them");
    assert_eq!(help(Lint::PrintWithNewline, "fn f() { eprint!(\"a\\n\"); }"), "use `eprintln!` instead");
    let (one, _) = suggested(Lint::AllowAttributes, "#[allow(a)]\nfn f() {}\n", &only(Lint::AllowAttributes));
    assert_eq!(one[0].line(), "replace it with: `expect`");
}

/// rustc reads a line's end as `\n`, and an edit on the file has to take all of it.
#[test]
fn no_half_of_a_line_end_is_left() {
    assert_eq!(fixed(Lint::NeedlessReturn, "fn f() {\r\n    g();\r\n    return;\r\n}\r\n").0, "fn f() {\r\n    g();\r\n}\r\n");
    let text = "trait T {\r\n    #[inline]\r\n    fn f();\r\n}\r\n";
    assert_eq!(fixed(Lint::InlineFnWithoutBody, text).0, "trait T {\r\n    fn f();\r\n}\r\n");
}

/// What clippy's edit on docs and items would leave is another text, or in the wrong place.
#[test]
fn docs_and_items_that_an_edit_would_break_are_left() {
    let cases = [
        // `a\\ ` is no break.
        (Lint::DocCommentDoubleSpaceLinebreaks, "/// a   \n/// b\nfn f() {}\n"),
        // The items of a derive and of a `use` with a list aren't where the item ends.
        (Lint::ItemsAfterTestModule, "#[derive(Debug)]\nstruct A;\n#[cfg(test)]\nmod tests {}\nfn b() {}\n"),
        (Lint::ItemsAfterTestModule, "use a::{b, c};\n#[cfg(test)]\nmod tests {}\nfn b() {}\n"),
        (Lint::ItemsAfterTestModule, "#[cfg(test)]\nmod tests {}\nfn b() {}\n"),
        (Lint::ManualAsyncFn, "use std::future::Future;\nimpl T for S { fn f() -> impl Future<Output = ()> { async {} } }\n"),
    ];
    for (lint, text) in cases {
        assert_eq!(suggested(lint, text, &only(lint)), (Vec::new(), 1), "{lint:?} in {text}");
    }
}

/// The options that clippy's edit depends on, as its lint does.
#[test]
fn an_option_changes_the_edit() {
    let lint = Lint::NeedlessRawStringHashes;
    let mut config = only(lint);
    config.allow_one_hash_in_raw_strings = true;
    assert_eq!(fixed_with(lint, "const A: &str = r##\"\\\"##;\n", &config).0, "const A: &str = r#\"\\\"#;\n");
    let lint = Lint::CollapsibleElseIf;
    let mut config = only(lint);
    config.flow.commented_code = true;
    let text = "fn f() {\n    if a {\n    } else {\n        // why\n        if b {\n        }\n    }\n}\n";
    let after = "fn f() {\n    if a {\n    }\n        // why\n        else if b {\n        }\n}\n";
    assert_eq!(fixed_with(lint, text, &config).0, after);
}

/// Where the edit turns on what the file doesn't say, or clippy's isn't Rust, the finding has none.
#[test]
fn no_edit_is_a_guess() {
    let cases = [
        // What a macro or a constructor does.
        (Lint::NeedlessIfs, "fn f() { if m!(a) {} g() }"),
        (Lint::NeedlessIfs, "fn f() { if S(a) {} g() }"),
        (Lint::NeedlessReturn, "fn f() -> bool { return m!(a) == b; }"),
        // The type of the `match`.
        (Lint::NeedlessReturn, "fn f() { match a { 1 => return, _ => 2 }; }"),
        // Clippy writes `type`.
        (Lint::RedundantPattern, "fn f() { let r#type @ _ = a; }"),
        // An attribute that would go to the next item, and what `println!` adds.
        (Lint::SingleComponentPathImports, "#[cfg(a)]\nuse a;\nfn f() {}\n"),
        (Lint::UselessConcat, "fn f() { println!(concat!(\"a\")); }"),
        // Whether the characters are composed first is up to another lint's level.
        (Lint::NonAsciiLiteral, "fn f() { g(\"e\u{301}\") }"),
        // Clippy says so in a note: the comment would go too.
        (Lint::PrintlnEmptyString, "fn f() { println!(/* a */ \"\"); }"),
        // The arguments are only tokens.
        (Lint::DoubleParens, "fn f() { println!(\"{}\", ((a))); }"),
    ];
    for (lint, text) in cases {
        assert_eq!(suggested(lint, text, &only(lint)), (Vec::new(), 1), "{lint:?} in {text}");
    }
}

#[test]
fn a_field_with_generic_arguments_is_more_than_its_name() {
    assert_eq!(suggested(Lint::RedundantFieldNames, "fn f() { S { a: a::<u8> } }", &only(Lint::RedundantFieldNames)), (Vec::new(), 0));
}

/// On the fixtures of each lint: the edits leave a file that parses, and in the end no finding that one of them was for.
#[test]
fn what_is_fixed_has_no_finding_left_to_fix() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let mut jobs = Vec::new();
    for dir in [root.clone(), root.join("seeded")] {
        for entry in std::fs::read_dir(dir).expect("the fixtures") {
            let path = entry.expect("an entry").path();
            // Two of clippy's edits there aren't Rust (`r####"a""# "####` as `r#"a""# "#`).
            if !path.to_string_lossy().ends_with(".rs.txt") || path.ends_with("needless_raw_string_hashes.rs.txt") {
                continue;
            }
            let original = std::fs::read_to_string(&path).expect("a fixture");
            // Where the lint is marked: most of what fires elsewhere is the same again.
            let marked = LINTS.iter().filter(|lint| original.contains(&format!("//~ {}", lint.name())));
            jobs.extend(marked.map(|&lint| (path.clone(), original.clone(), lint)));
        }
    }
    let next = AtomicUsize::new(0);
    let worker = || {
        std::iter::from_fn(|| jobs.get(next.fetch_add(1, Relaxed)))
            .map(|(path, text, lint)| fixed_to_the_end(path, text, *lint))
            .sum::<usize>()
    };
    let applied: usize = std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        workers.into_iter().map(|w| w.join().expect("a worker")).sum()
    });
    assert!(applied > 1100, "{applied} edits");
}

/// Apply what `lint` suggests in `text`, the fixture `path`, until nothing is left: how many edits that took.
fn fixed_to_the_end(path: &std::path::Path, text: &str, lint: Lint) -> usize {
    let (config, mut text, mut applied) = (only(lint), text.to_string(), 0);
    for round in 0.. {
        let (mut suggestions, _) = suggested(lint, &text, &config);
        suggestions.retain(|s| s.applicability == Applicability::MachineApplicable);
        let (after, count) = apply(&text, &suggestions);
        if count == 0 {
            break;
        }
        applied += count;
        assert!(parses(&after, Edition::Edition2024), "{}: {lint:?} leaves what doesn't parse", path.display());
        assert!(round < 8, "{}: {lint:?} is never done", path.display());
        text = after;
    }
    applied
}

/// Each was compared with what clippy 1.100.1 suggests, as every fixture is (`scripts/scoreboard.py fixtures`). `--fix` leaves them alone.
#[test]
fn what_clippy_only_shows_is_what_it_does() {
    let cases = [
        (Lint::AlmostCompleteRange, "fn f() { let a = 'a'..('z'); }", "fn f() { let a = 'a'..=('z'); }"),
        (Lint::AlmostCompleteRange, "fn f() { assert!(matches!(a, 'a'..'z')); }", "fn f() { assert!(matches!(a, 'a'..='z')); }"),
        (Lint::BorrowedBox, "fn f(x: &'a Box<(dyn A + Send)>) {}", "fn f(x: &'a (dyn A + Send)) {}"),
        (Lint::BorrowedBox, "fn f(x: &'_ (Box<impl A>)) {}", "fn f(x: &impl A) {}"),
        (Lint::DocNestedRefdefs, "/// - [a]: http://x\nfn f() {}\n", "/// - [a][]: http://x\nfn f() {}\n"),
        (Lint::DocSuspiciousFootnotes, "/// a[^1]\nfn f() {}\n", "/// a[^1]\n///\n/// [^1]: <!-- description -->\nfn f() {}\n"),
        (Lint::DocSuspiciousFootnotes, "/** a[^1] */\nfn f() {}\n", "/** a[^1] */\n/** [^1]: <!-- description --> */\nfn f() {}\n"),
        (Lint::ExtraUnusedTypeParameters, "fn f<'b: 'a, T: A, U>(u: U) { g() }", "fn f<'b: 'a, U>(u: U) { g() }"),
        (Lint::ExtraUnusedTypeParameters, "fn f<U, S, T: Clone,>(u: U) { g() }", "fn f<U,>(u: U) { g() }"),
        (Lint::ExtraUnusedTypeParameters, "fn f<S, T>() { g() }", "fn f() { g() }"),
        (Lint::InconsistentDigitGrouping, "const A: f64 = 1_23_4_E1_0;", "const A: f64 = 1_234_E10;"),
        (Lint::LargeDigitGroups, "const A: u64 = 1_23456u64;", "const A: u64 = 123_456_u64;"),
        (
            Lint::ManualNonExhaustive,
            "mod m {\n    pub struct S;\n}\n\tpub struct S(pub u8, ());",
            "mod m {\n    pub struct S;\n}\n\t#[non_exhaustive]\n\tpub struct S(pub u8, ());",
        ),
        (Lint::MistypedLiteralSuffixes, "const A: u8 = 0x1_64;", "const A: u8 = 0x0001_i64;"),
        (Lint::MistypedLiteralSuffixes, "const A: u8 = 2147483648_32;", "const A: u8 = 2_147_483_648_u32;"),
        (Lint::NonMinimalCfg, "#[cfg(any(a = \"b\" , ))]\nfn f() {}\n", "#[cfg(a = \"b\")]\nfn f() {}\n"),
        (Lint::OnlyUsedInRecursion, "fn f(r#type: u8) { f(r#type) }", "fn f(_type: u8) { f(r#type) }"),
        (Lint::RefOptionRef, "fn f(x: &'a (Option<(&u8)>)) {}", "fn f(x: Option<&u8>) {}"),
        (
            Lint::ReserveAfterInitialization,
            "fn f() { let mut v: Vec<u8> = vec![]; v.reserve(1); v.reserve(a + 2); g() }",
            "fn f() { let mut v: Vec<u8> = Vec::with_capacity(a + 2); g() }",
        ),
        (
            Lint::ShouldPanicWithoutExpect,
            "#[test]\n#[should_panic]\nfn f() {}\n",
            "#[test]\n#[should_panic(expected = /* panic message */)]\nfn f() {}\n",
        ),
        (Lint::SomeFilter, "fn f() { let a = Some(b).filter(|_| { !c }); }", "fn f() { let a = (!c).then_some(b); }"),
        (Lint::SomeFilter, "fn f() { let a = Some(b).filter(|_| { /* d */ c }); }", "fn f() { let a = { /* d */ c }.then_some(b); }"),
        (Lint::SuspiciousDocComments, "///! a\n/// b\n/**! c */\nfn f() {}\n", "//! a\n/// b\n/*! c */\nfn f() {}\n"),
        (
            Lint::SuspiciousOpenOptions,
            "use std::fs::OpenOptions;\nfn f() { OpenOptions::new().create(true).write(true).open(a); }",
            "use std::fs::OpenOptions;\nfn f() { OpenOptions::new().create(true).truncate(true).write(true).open(a); }",
        ),
        (Lint::TabsInDocComments, "/// a\t\tb\nfn f() {}\n", "/// a        b\nfn f() {}\n"),
        (Lint::UnnecessarySelfImports, "use a::{b::{self as c}, d};", "use a::{b as c, d};"),
        (Lint::UnreadableLiteral, "const A: u64 = 0x1234567;", "const A: u64 = 0x0123_4567;"),
        (
            Lint::UnusedAsyncTraitImpl,
            "impl T for S { async  fn f(&self) -> u8 { 1 } }",
            "impl T for S { fn f(&self) -> impl Future<Output = u8> { std::future::ready(1) } }",
        ),
        (Lint::UnusualByteGroupings, "const A: u8 = 0b1_0000_000;", "const A: u8 = 0b1000_0000;"),
        (Lint::UpperCaseAcronyms, "struct r#HTTP;", "struct Http;"),
        (Lint::UselessAttribute, "#[allow(a)] // b\nuse c;\nfn f() {}\n", "#![allow(a)] // b\nuse c;\nfn f() {}\n"),
        (Lint::VerboseBitMask, "fn f() { let a = (-b & 0b111) == 0; }", "fn f() { let a = (-b).trailing_zeros() >= 3; }"),
    ];
    for (lint, before, after) in cases {
        let (all, none) = suggested(lint, before, &only(lint));
        let [one] = all.as_slice() else { panic!("{lint:?}: {} findings and {none} with nothing in {before}", all.len()) };
        assert_ne!(one.applicability, Applicability::MachineApplicable, "{lint:?}");
        assert_eq!(apply(before, &all).0, after, "{lint:?}");
    }
}

/// The text after each of the suggestions for the one finding.
fn each_way(lint: Lint, text: &str, config: &Config) -> Vec<(String, String)> {
    let (all, none) = suggested(lint, text, config);
    assert_eq!((all.len(), none), (1, 0), "{lint:?}: one finding, with a suggestion, in {text}");
    all[0].all().map(|s| (s.help.to_string(), apply(text, std::slice::from_ref(s)).0)).collect()
}

#[test]
fn a_finding_has_each_of_clippys_suggestions() {
    let of = |lint, text: &str| each_way(lint, text, &only(lint)).into_iter().map(|(_, text)| text).collect::<Vec<_>>();
    assert_eq!(of(Lint::ZeroPrefixedLiteral, "const A: i64 = 0_17_i64;"), ["const A: i64 = 17_i64;", "const A: i64 = 0o17_i64;"]);
    // No octal digit.
    assert_eq!(of(Lint::ZeroPrefixedLiteral, "const A: u8 = 09;"), ["const A: u8 = 9;"]);
    assert_eq!(of(Lint::OctalEscapes, r#"const A: &str = "\0334";"#), [r#"const A: &str = "\x1b4";"#, r#"const A: &str = "\x00334";"#]);
    assert_eq!(
        of(Lint::NoMangleWithRustAbi, "#[unsafe(no_mangle)]\npub unsafe fn f() {}\n"),
        ["#[unsafe(no_mangle)]\npub unsafe extern \"C\" fn f() {}\n", "#[unsafe(no_mangle)]\npub unsafe extern \"Rust\" fn f() {}\n"]
    );
    let assigned = each_way(Lint::MisrefactoredAssignOp, "fn f() { a -= a - b; }", &only(Lint::MisrefactoredAssignOp));
    assert_eq!(assigned[0].0, "did you mean `a = a - b` or `a = a - (a - b)`? Consider replacing it with");
    assert_eq!((assigned[0].1.as_str(), assigned[1].1.as_str()), ("fn f() { a -= b; }", "fn f() { a = a - (a - b); }"));
}

/// clippy goes to the outermost `if`, or to the first `while` around.
#[test]
fn a_scrutinee_in_a_block_is_bound_before_the_statement() {
    let lint = Lint::BlockScrutinee;
    let mut config = only(lint);
    config.flow.edition = 2021;
    let of = |text: &str| each_way(lint, text, &config);
    let found = of("fn f() {\n    match { a.b() } { _ => 1 }\n}\n");
    assert_eq!(found[0].1, "fn f() {\n    match a.b() { _ => 1 }\n}\n");
    assert_eq!(found[1].1, "fn f() {\n    let res = a.b();\n    match res { _ => 1 }\n}\n");
    let found = of("fn f() {\n    if a {\n        if let Some(b) = { c } {}\n    }\n}\n");
    assert_eq!(found[1].1, "fn f() {\n    let res = c;\n    if a {\n        if let Some(b) = res {}\n    }\n}\n");
    let found = of("fn f() { while a { if let Some(b) = { c } {} } }");
    assert_eq!(found[0].0, "to drop temporaries after the surrounding `while let`, remove the block");
}

#[test]
fn empty_lines_go_or_say_what_they_are_for() {
    let docs = Lint::EmptyLineAfterDocComments;
    let of = |lint, text: &str| each_way(lint, text, &only(lint));
    let found = of(docs, "mod m {\n    /// a\n\n    /// b\n    fn f() {}\n}\n");
    let texts: Vec<&str> = found.iter().map(|(_, text)| text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "mod m {\n    /// a\n    /// b\n    fn f() {}\n}\n",
            "mod m {\n    //! a\n\n    /// b\n    fn f() {}\n}\n",
            "mod m {\n    /// a\n    ///\n    /// b\n    fn f() {}\n}\n",
        ]
    );
    let found = of(docs, "fn g() {}\n/** a */\n\n// struct A;\n\nstruct r#B;\n");
    assert_eq!(found[0].0, "if the empty lines are unintentional, remove them");
    assert_eq!(
        found[1],
        (
            "if the doc comment should not document struct `B` then comment it out".to_string(),
            "fn g() {}\n/* a */\n\n// struct A;\n\nstruct r#B;\n".to_string(),
        )
    );
    let attrs = Lint::EmptyLineAfterOuterAttr;
    let found = of(attrs, "mod m {\n    #[allow(a)]\n    #[inline]\n\n    fn f() {}\n}\n");
    assert_eq!(found[1].1, "mod m {\n    #![allow(a)]\n    #[inline]\n\n    fn f() {}\n}\n");
    // Whether an item before it is there is up to the build, and whether the file is a whole crate isn't said.
    for text in ["mod m {\n#[cfg(unix)]\nfn g() {}\n#[allow(a)]\n\nfn f() {}\n}\n", "#[allow(a)]\n\nfn f() {}\n"] {
        assert_eq!(suggested(attrs, text, &only(attrs)), (Vec::new(), 1), "{text}");
    }
}

#[test]
fn what_is_only_shown_is_no_guess_either() {
    let cases = [
        // Clippy has the edit in the comment.
        (Lint::NoMangleWithRustAbi, "#[unsafe(no_mangle)]\nfn /* a fn */ f() {}\n"),
        // A where-clause would be left with nothing to bound.
        (Lint::ExtraUnusedTypeParameters, "fn f<T>() where T: Clone { g() }"),
        // Each `return` has an edit, also one that a macro makes.
        (Lint::UnusedAsyncTraitImpl, "impl T for S { async fn f(&self) -> u8 { if a { return 2; } 1 } }"),
        (Lint::SomeFilter, "fn f() { let a = Some(vec![1]).filter(|_| b); }"),
    ];
    for (lint, text) in cases {
        let (found, _) = suggested(lint, text, &only(lint));
        assert_eq!(found, Vec::new(), "{lint:?} in {text}");
    }
}

/// What the findings of `lint` in `text` say in a help without an edit, one after the other.
fn helps(lint: Lint, text: &str, config: &Config) -> Vec<String> {
    let of = |s: Suggestion| {
        let alone = s.edits.is_empty().then(|| s.help.to_string());
        s.before.iter().map(ToString::to_string).chain(alone).collect::<Vec<_>>()
    };
    let found = lint_source(text, config).into_iter().filter(|f| f.lint == lint);
    found.filter_map(|f| f.suggestion).flat_map(of).collect()
}

/// Each was compared with what clippy 1.100.1 says.
#[test]
fn a_help_without_an_edit_is_clippys() {
    let raw = "use a normal string literal instead of a raw one to escape the character";
    let cases: &[(Lint, &str, &[&str])] = &[
        (Lint::BoxCollection, "fn f(a: Box<Vec<u8>>) {}", &["`Vec<..>` is already on the heap, `Box<Vec<..>>` makes an extra allocation"]),
        (
            Lint::DecimalBitwiseOperands,
            "fn f() { let a = b & 1_00u32; }",
            &["use binary (0b110_0100_u32), hex (0x0064_u32), or octal (0o144_u32) notation for better readability"],
        ),
        (Lint::DocMarkdown, "/// a ` b\nfn f() {}\n", &["a backtick may be missing a pair"]),
        (Lint::DocMarkdown, "/// a_b\nfn f() {}\n", &[]),
        (
            Lint::EnumVariantNames,
            "enum E { FooAlpha, FooBeta, FooGamma }",
            &["remove the prefixes and use full paths to the variants instead of glob imports"],
        ),
        // The name of the enum, of which clippy says nothing more.
        (Lint::EnumVariantNames, "enum A { AB, C }", &[]),
        (Lint::ExtraUnusedTypeParameters, "fn f<T>() where T: Clone { g() }", &["consider removing the parameter"]),
        (Lint::ExtraUnusedTypeParameters, "fn f<T, U>() where T: Clone { g() }", &["consider removing the parameters"]),
        (Lint::FourForwardSlashes, "//// a\r b\nfn f() {}\n", &["make this a doc comment by removing one `/`"]),
        (Lint::IndexingSlicing, "fn f(v: &[u8]) { let a = &v[..=n]; }", &["consider using `.get(..n)`or `.get_mut(..n)` instead"]),
        (Lint::InvisibleCharacters, "fn f() { g(r\"a\u{200B}\") }", &[raw]),
        (Lint::NonAsciiLiteral, "fn f() { g(r#\"\u{e9}\"#) }", &[raw]),
        (Lint::NonAsciiLiteral, "fn f() { g(\"\u{e9}\") }", &[]),
        (Lint::LegacyNumericConstants, "use std::u32;", &["remove this import"]),
        (Lint::LegacyNumericConstants, "use std::u32::MAX as _;", &["remove this import"]),
        (
            Lint::LegacyNumericConstants,
            "use std::{f32::{NAN as N}};",
            &["remove this import and use the associated constant `f32::NAN` from the primitive type instead"],
        ),
        (
            Lint::LegacyNumericConstants,
            "use core::i8::*;",
            &["remove this import and use associated constants `i8::<CONST>` from the primitive type instead"],
        ),
        (Lint::MixedCaseHexLiterals, "const A: u8 = 0xA_bu8;", &["consider using `0xa_b_u8` or `0xA_B_u8`"]),
        (Lint::MustUseUnit, "/// a\n#[must_use]\nfn f() {}\n", &["remove `must_use`"]),
        // Whether a macro leaves the other one there isn't known.
        (Lint::MustUseUnit, "#[must_use]\n#[a::b]\nfn f() {}\n", &[]),
        (
            Lint::OptionOption,
            "fn f(a: Option<Option<(u8)>>) {}",
            &["consider using `Option<(u8)>`, or a custom enum if you need to distinguish all 3 cases"],
        ),
        (Lint::PartialPubFields, "struct S(u8, pub (crate::T));", &["consider using private field here"]),
        (Lint::PartialPubFields, "struct S(pub u8, pub(crate) u8);", &["consider using public field here"]),
        (Lint::PartialPubFields, "struct S(pub u8, pub(in a::b) u8);", &["consider using public field here"]),
        (Lint::SingleComponentPathImports, "use {a, b::c};", &["remove this import"]),
        (
            Lint::SuspiciousUnaryOpFormatting,
            "fn f() { let a = b &&! c; }",
            &["put a space between `&&` and `!` and remove the space after `!`"],
        ),
        // Only the last has it.
        (Lint::UnneededFieldPattern, "fn f() { let a::r#S { b: _, c: 1, d, e: _ } = g; }", &["try with `S { c: 1, d, .. }`"]),
        (Lint::UnneededFieldPattern, "fn f() { let a::S { b: _ } = g; }", &["try with `S { .. }` instead"]),
    ];
    for (lint, text, want) in cases {
        assert_eq!(helps(*lint, text, &only(*lint)), *want, "{lint:?} in {text}");
        assert!(lint.suggests(), "{lint:?}");
    }
}

#[test]
fn every_lint_with_help_alone_is_in_one_list() {
    let (alone, with_edits) = (super::helps::ALONE, LINTS);
    assert!(alone.is_sorted_by_key(|lint| lint.name()) && alone.iter().all(|lint| !with_edits.contains(lint)));
}

#[test]
fn an_unwrap_is_told_of_expect_only_where_that_is_allowed() {
    let text = "fn f(a: Option<u8>) { a.unwrap(); }\nfn g(a: Result<u8, u8>) { a.unwrap_err(); }\n#[warn(clippy::expect_used)]\nfn h(a: Option<u8>) { a.unwrap(); }\n";
    let mut config = only(Lint::UnwrapUsed);
    let help = |suffix| format!("consider using `expect{suffix}()` to provide a better panic message");
    assert_eq!(helps(Lint::UnwrapUsed, text, &config), [help(""), help("_err")]);
    config.set(Lint::ExpectUsed, Level::Warn);
    assert_eq!(helps(Lint::UnwrapUsed, text, &config), [""; 0]);
}

#[test]
fn an_empty_loop_has_no_help_where_the_crate_may_have_no_std() {
    let mut config = only(Lint::EmptyLoop);
    let text = "fn f() { loop {} }";
    assert_eq!(helps(Lint::EmptyLoop, text, &config).len(), 1);
    config.allow_from_crate_root("#![cfg_attr(not(test), no_std)]\n");
    assert_eq!(helps(Lint::EmptyLoop, text, &config), [""; 0]);
}

#[test]
fn the_lines_of_a_finding_have_each_help_once() {
    let lines = |lint, text: &str| {
        let found = lint_source(text, &only(lint)).into_iter().filter(|f| f.lint == lint);
        found.filter_map(|f| f.suggestion).flat_map(|s| s.lines().collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    // Clippy gives this edit to tools alone, as the help says the same.
    let breaks = "/// a  \n/// b\nfn f() {}\n";
    assert_eq!(lines(Lint::DocCommentDoubleSpaceLinebreaks, breaks), ["replace this double space with a backslash: `\\`"]);
    let quote = "/// > a\n/// b\nfn f() {}\n";
    assert_eq!(
        lines(Lint::DocLazyContinuation, quote),
        ["if this not intended to be a quote at all, escape it with `\\>`", "add markers to start of line: `>`"]
    );
    let two = lines(
        Lint::PermissionsSetReadonlyFalse,
        "fn f() { let mut p = std::fs::metadata(a).unwrap().permissions(); p.set_readonly(false); }",
    );
    assert!(two[0].contains("see\n          https://"), "{two:?}");
}

/// Each was compared with what clippy 1.100.1 suggests.
#[test]
fn an_into_is_written_the_other_way_round_as_clippy_does() {
    let cases = [
        (
            "impl Into<u8> for S { fn into(mut self) -> u8 { self.0 += 1; self.0 } }",
            "impl From<S> for u8 { fn from(mut val: S) -> Self { val.0 += 1; val.0 } }",
        ),
        (
            "impl std::convert::Into<()> for S { fn into(self: Self) { let Self(a) = self; } }",
            "impl std::convert::From<S> for () { fn from(val: S) { let S(a) = val; } }",
        ),
        (
            "impl Into<String> for S { fn into(self) -> String { format!(\"{self}{self:?}{}\", self.0) } }",
            "impl From<S> for String { fn from(val: S) -> Self { format!(\"{val}{val:?}{}\", val.0) } }",
        ),
        (
            "impl Into<u8> for G<u8> { fn into(self) -> u8 { let a: Vec<Self> = Vec::<Self>::new(); fn f(val: u8) {} 1 } }",
            "impl From<G<u8>> for u8 { fn from(val: G<u8>) -> Self { let a: Vec<G<u8>> = Vec::<G<u8>>::new(); fn f(val: u8) {} 1 } }",
        ),
    ];
    for (before, after) in cases {
        let types = "struct S(u8);\nstruct G<T>(T);\n";
        assert_eq!(fixed(Lint::FromOverInto, &format!("{types}{before}\n")).0, format!("{types}{after}\n"));
    }
}

#[test]
fn an_into_has_no_edit_where_clippy_has_none_or_it_would_mean_something_else() {
    let edits = |text: &str| {
        let text = format!("struct S(u8);\nstruct G<T>(T);\nstruct T1;\n{text}\n");
        let mut found: Vec<_> =
            lint_source(&text, &only(Lint::FromOverInto)).into_iter().filter(|f| f.lint == Lint::FromOverInto).collect();
        assert_eq!(found.len(), 1, "{text}");
        found.remove(0).suggestion.map(|s| (s.edits.len(), s.lines().last().unwrap_or_default()))
    };
    // Clippy has the help alone.
    let alone = |ty: &str| Some((0, format!("replace the `Into` implementation with `From<{ty}>`")));
    assert_eq!(edits("impl Into<u8> for S { fn into(self) -> u8 { let val = 1; val } }"), alone("S"));
    assert_eq!(edits("impl Into<Vec<Self>> for S { fn into(self) -> Vec<Self> { vec![self] } }"), alone("S"));
    assert_eq!(edits("impl Into<T1> for &str { fn into(self) -> T1 { let a: Self = self; T1 } }"), alone("&str"));
    let none = [
        // A macro may do anything with it, or not have it once.
        "impl Into<u8> for S { fn into(self) -> u8 { m!(self) } }",
        "impl Into<u8> for S { fn into(self) -> u8 { println!(\"{}\", stringify!(self)); 1 } }",
        "impl Into<u8> for S { fn into(self) -> u8 { println!(\"{:self$}\", 1); 1 } }",
        "impl Into<u8> for S { fn into(self) -> u8 { println!(\"{val}\", val = 1); 1 } }",
        "impl Into<u8> for S { fn into(self) -> u8 { println!(\"{}\", \"{self}\"); 1 } }",
        // Clippy leaves what a build lacks as it is.
        "impl Into<u8> for S { fn into(self) -> u8 { #[cfg(a)] { return self.0; } 1 } }",
        // `G<u8>(a)` isn't Rust.
        "impl Into<u8> for G<u8> { fn into(self) -> u8 { let Self(a) = self; a } }",
        // No crate may have `impl<T> From<G<T>> for T`.
        "impl<T> Into<T> for G<T> { fn into(self) -> T { self.0 } }",
        "impl<'a, T> Into<&'a T> for G<&'a T> { fn into(self) -> &'a T { self.0 } }",
        "impl<T> Into<Box<T>> for G<Box<T>> { fn into(self) -> Box<T> { self.0 } }",
        // `Self` would be the other type.
        "impl Into<u8> for S where Self: Sized { fn into(self) -> u8 { 1 } }",
        "impl<T: PartialEq<Self>> Into<u8> for G<T> { fn into(self) -> u8 { 1 } }",
        // The `self` of a path is the module, and `val::f` is nothing.
        "fn f() -> u8 { 1 }\nimpl Into<u8> for S { fn into(self) -> u8 { self::f() } }",
        "fn f() -> u8 { 1 }\nimpl Into<u8> for S { fn into(self) -> u8 { println!(\"{}\", self::f()); 1 } }",
        "impl Into<u8> for S { fn into(self) -> u8 { let a: self :: S = self; 1 } }",
        // Another `From`.
        "trait From<T> {}\nimpl Into<u8> for S { fn into(self) -> u8 { 1 } }",
        // A type that isn't told.
        "impl Into<T1> for (u8, a::B) { fn into(self) -> T1 { T1 } }",
    ];
    for text in none {
        assert_eq!(edits(text), None, "{text}");
    }
}

#[test]
fn an_into_for_a_foreign_type_has_a_word_on_the_orphan_rules() {
    let told = |text: &str| helps(Lint::FromOverInto, &format!("struct S(u8);\nstruct T1;\n{text}\n"), &only(Lint::FromOverInto));
    let of = |target: &str| told(&format!("impl Into<{target}> for S {{ fn into(self) -> {target} {{ g() }} }}"));
    for foreign in ["u8", "&'static str", "Vec<T1>", "(T1, T1)"] {
        assert!(of(foreign).iter().any(|help| help.starts_with("`impl From<Local> for Foreign` is allowed")), "{foreign}");
    }
    // Where another file has the type, nothing says whether it is of the crate, but for a path from its root.
    for other in ["T1", "&'static T1", "crate::T1", "a::B"] {
        assert_eq!(of(other), [""; 0], "{other}");
    }
}

#[test]
fn a_to_string_is_told_of_display() {
    let method = "pub fn to_string(&self) -> String { String::new() }";
    let text = format!("mod m {{ struct S<'a, T = u8>(&'a T);\nimpl S<'_> {{ {method} }} }}\n");
    let help = "implement trait `Display` for type `m::S<'_>` instead";
    assert_eq!(helps(Lint::InherentToString, &text, &only(Lint::InherentToString)), [help]);
    let text = format!("struct S;\nimpl S {{ {method} }}\nimpl std::fmt::Display for S {{}}\n");
    let help = "remove the inherent method from type `S`";
    assert_eq!(helps(Lint::InherentToStringShadowDisplay, &text, &only(Lint::InherentToStringShadowDisplay)), [help]);
}
