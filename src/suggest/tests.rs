use super::{LINTS, Suggestion};
use crate::fix::{apply, parses};
use crate::{Config, Level, Lint, lint_source};
use ra_ap_syntax::Edition;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn only(lint: Lint) -> Config {
    let mut config = Config::default();
    config.set(lint, Level::Warn);
    config
}

/// What the findings of `lint` in `text` suggest, and how many have nothing to suggest.
fn suggested(lint: Lint, text: &str, config: &Config) -> (Vec<Suggestion>, usize) {
    let found: Vec<_> = lint_source(text, config).into_iter().filter(|f| f.lint == lint).collect();
    let all = found.len();
    let suggestions: Vec<Suggestion> = found.into_iter().filter_map(|f| f.suggestion).collect();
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
        (Lint::DoubleComparisons, "let a = c && (x == y || x < y);", "let a = c && x <= y;"),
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
        (Lint::DoubleComparisons, "let a = !(x == y || x < y);"),
        (Lint::DoubleComparisons, "let a = (x == y || x < y) == z;"),
        (Lint::ManualTake, "let b = (if a { a = false; false } else { true }).then(g);"),
        (Lint::MapUnwrapOr, "let a = (Some(1).map(|x| x + 1).unwrap_or(0)) + 1;"),
        (Lint::NeedlessBorrowedReference, "let &(ref a) = x;"),
        // Not that, but a name that would be taken, and a `;` in an expression.
        (Lint::BlocksInConditions, "let res = 1; if { let q = x; q > 1 } { g(res) }"),
        (Lint::NeedlessBoolAssign, "let c = if a { x = true } else { x = false };"),
    ];
    for (lint, text) in cases {
        let text = format!("fn f() {{ {text} }}\n");
        assert_eq!(suggested(lint, &text, &only(lint)), (Vec::new(), 1), "{lint:?} in {text}");
    }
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
    assert!(applied > 900, "{applied} edits");
}

/// Apply what `lint` suggests in `text`, the fixture `path`, until nothing is left: how many edits that took.
fn fixed_to_the_end(path: &std::path::Path, text: &str, lint: Lint) -> usize {
    let (config, mut text, mut applied) = (only(lint), text.to_string(), 0);
    for round in 0.. {
        let (suggestions, _) = suggested(lint, &text, &config);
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
