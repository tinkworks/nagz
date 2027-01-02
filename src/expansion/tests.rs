use crate::lints::Within;
use crate::{Config, Level, Lint, lint_source};
use std::time::{Duration, Instant};

/// Where `lints`, all at warn, are found in `text`: the lint, the line and the column.
fn found(lints: &[Lint], text: &str) -> Vec<(Lint, u32, u32)> {
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, if lints.contains(&lint) { Level::Warn } else { Level::Allow });
    }
    lint_source(text, &config).into_iter().map(|f| (f.lint, f.line, f.column)).collect()
}

/// The lines with a number that starts with a 0.
fn zeros(text: &str) -> Vec<u32> {
    found(&[Lint::ZeroPrefixedLiteral], text).into_iter().map(|(_, line, _)| line).collect()
}

#[test]
fn what_a_definition_writes_is_found_there_once() {
    let rules = "macro_rules! m {\n    ($n:ident) => { const $n: u8 = 01; };\n}\n";
    assert_eq!(zeros(rules), [0; 0]);
    let lint = Lint::ZeroPrefixedLiteral;
    assert_eq!(found(&[lint], &format!("{rules}m!(A);\n")), [(lint, 2, 36)]);
    assert_eq!(found(&[lint], &format!("{rules}m!(A);\nm!(B);\n")), [(lint, 2, 36)]);
}

#[test]
fn what_a_call_gives_is_found_in_the_call() {
    let rules = "macro_rules! m { ($($e:expr),+) => { $(let _ = $e + 1;)+ }; }\n";
    // The `ü`s are one column each.
    let text = format!("{rules}fn f() {{\n    m!(\"üü\", (02), 3 + 04);\n}}\n");
    let lint = Lint::ZeroPrefixedLiteral;
    assert_eq!(found(&[lint], &text), [(lint, 3, 15), (lint, 3, 24)]);
}

/// Through two definitions, a place is still the one in the file.
#[test]
fn a_call_in_what_a_macro_writes_is_expanded() {
    let rules = "macro_rules! a { ($($t:tt)*) => { b! { 1, $($t)* } }; }\nmacro_rules! b { ($x:expr, $i:item) => { const B: u8 = $x + 05; $i }; }\n";
    assert_eq!(zeros(&format!("{rules}a! {{\n    const A: u8 = 06; }}\n")), [2, 4]);
}

#[test]
fn a_lint_that_clippy_keeps_from_definitions_is_only_in_arguments() {
    let lint = Lint::UnreadableLiteral;
    let rules = "macro_rules! m {\n    ($e:expr) => { fn f() -> u32 { 1234567 + $e } };\n}\n";
    assert_eq!(found(&[lint], &format!("{rules}m!(7654321);\n")), [(lint, 4, 4)]);
}

/// clippy has nothing of `$a == $b || $a < $b`, whose ends are a call's and whose middle is the definition's.
#[test]
fn what_the_two_write_together_from_an_argument_on_is_left_alone() {
    let lint = Lint::DoubleComparisons;
    let own = "macro_rules! m { () => { fn f(a: u8, b: u8) -> bool { a == b || a < b } }; }\nm!();\n";
    assert_eq!(found(&[lint], own).len(), 1);
    let both = "macro_rules! m { ($a:expr, $b:expr) => { $a == $b || $a < $b }; }\nfn f(a: u8, b: u8) -> bool { m!(a, b) }\n";
    assert_eq!(found(&[lint], both), []);
}

#[test]
fn a_call_is_of_the_last_definition_before_it_in_scope() {
    let two = "macro_rules! m { () => { const A: u8 = 01; }; }\nmacro_rules! m { () => { const B: u8 = 02; }; }\n";
    assert_eq!(zeros(&format!("{two}m!();\n")), [2]);
    let inner = "macro_rules! m { () => { const A: u8 = 01; }; }\nmod a {\n    macro_rules! m { () => { const B: u8 = 02; }; }\n}\nm!();\n";
    assert_eq!(zeros(inner), [1]);
    assert_eq!(zeros("m!();\nmacro_rules! m { () => { const A: u8 = 01; }; }\n"), [0; 0]);
}

/// Of these, another macro may have the name, or some build has another definition.
#[test]
fn a_call_that_may_be_of_another_macro_is_left_alone() {
    let rules = "macro_rules! m { () => { const A: u8 = 01; }; }\n";
    for (before, call) in [
        ("use other::m;\n", "m!();"),
        ("", "other::m!();"),
        ("wrap! { macro_rules! m { () => {}; } }\n", "m!();"),
        ("#[cfg(unix)]\nmacro_rules! m { () => {}; }\n", "m!();"),
        ("#[cfg(unix)]\n", "m!();"),
    ] {
        let text = format!("{before}{rules}{call}\n");
        assert_eq!(zeros(&text), [0; 0], "{text}");
    }
}

/// A doc comment in a call is a `#[$m:meta]`, and a part of the call that a rule can't say isn't guessed.
#[test]
fn rules_are_matched_as_rustc_does() {
    for (rules, call, lines) in [
        ("($(#[$m:meta])* $n:ident) => { $(#[$m])* const $n: u8 = 01; };", "/// A doc.\n#[inline] A", &[1][..]),
        ("(#[doc = $d:expr] $n:ident) => { const $n: u8 = 01; };", "/// A doc.\nA", &[]),
        ("(@a $n:ident) => { const $n: u8 = 01; }; ($n:ident) => { const $n: u8 = 2; };", "A", &[]),
        // The first rule wants one at least.
        ("($(#$t:tt)+) => { const A: u8 = 01; }; ($n:ident) => { const $n: u8 = 1; };", "A", &[]),
        ("($n:ident) => { const $n: u8 = ${count($n)} + 01; };", "A", &[]),
        ("($n:literal) => { const A: [u8; $n] = [01; $n]; };", "3", &[1]),
        ("($n:expr) => { struct S; impl A<$n> { const B: u8 = 01; } };", "3", &[1]),
        ("($p:pat) => { fn f(a: u8) -> u8 { match a { $p => 01, _ => 2 } } };", "1 | 2", &[1]),
        ("($p:pat_param | $q:pat_param) => { fn f(a: u8) -> u8 { match a { $p => 01, $q => 2, _ => 3 } } };", "1 | 2", &[1]),
        // Not what it takes to be items.
        ("() => { 01 };", "", &[]),
    ] {
        let text = format!("macro_rules! m {{ {rules} }}\nm! {{ {call} }}\n");
        assert_eq!(zeros(&text), lines, "{text}");
    }
}

/// Calls and rounds that differ in types of numbers alone count for one; tokens that are given one by one aren't rounds.
#[test]
fn types_of_numbers_are_told_from_nothing_else() {
    let rules = "macro_rules! m {\n    ($($t:ty)*) => { $(impl T for $t { const A: u8 = 01; })* };\n}\n";
    for calls in ["m!(u8 u16);", "m!(u8); m!(u16);", "m!(u8 S); m!(S);"] {
        assert_eq!(zeros(&format!("{rules}{calls}\n")), [2], "{calls}");
    }
    let same = "macro_rules! m { ($($t:tt)*) => { $($t)* }; }\nm! {\n    fn f(a: u8, b: u16) -> u32 { 01 }\n    const B: u8 = 02; }\n";
    assert_eq!(zeros(same), [3, 4]);
    // What the second call gives, and the levels there, aren't the first one's.
    let given = "macro_rules! m { ($t:ty, $e:expr) => { const _: $t = $e; }; }\nm!(u8, 01);\nm!(u16, 01);\n";
    assert_eq!(zeros(given), [2, 3]);
    let allowed = "#[allow(clippy::zero_prefixed_literal)]\nmod a { m!(u8); }\nm!(u16);\n";
    assert_eq!(zeros(&format!("{rules}{allowed}")), [2]);
}

/// The levels at the call and those in what it writes, and an `impl`'s functions with its head around them.
#[test]
fn the_levels_are_those_of_the_call_and_of_what_it_writes() {
    let rules = "macro_rules! m {\n    ($n:ident) => {\n        fn $n() -> u8 { 01 }\n        #[allow(clippy::zero_prefixed_literal)]\n        fn b() -> u8 { 02 }\n    };\n}\n";
    assert_eq!(zeros(&format!("{rules}m!(a);\n")), [3]);
    assert_eq!(zeros(&format!("{rules}impl S {{ m!(a); }}\n")), [3]);
    assert_eq!(zeros(&format!("{rules}#[allow(clippy::zero_prefixed_literal)]\nmod c {{ m!(a); }}\n")), [0; 0]);
}

/// clippy takes the attribute that a definition and a call write together for a proc macro's, and says nothing of an
/// `#[allow]` that the definition writes.
#[test]
fn an_attribute_with_a_given_name_is_no_allow_attribute() {
    let lints = [Lint::AllowAttributes, Lint::AllowAttributesWithoutReason];
    let given = "macro_rules! m { ($(#[$m:meta])* $n:ident) => { $(#[$m])* fn $n() {} }; }\nm!(#[allow(unused)] a);\n";
    assert_eq!(found(&lints, given), []);
    let own = "macro_rules! m { ($n:ident) => { #[allow(unused)] fn $n() {} }; }\nm!(a);\n";
    assert_eq!(found(&lints, own), [(lints[1], 1, 34)]);
    let handed_on = "macro_rules! m { ($($t:tt)*) => { $($t)* }; }\nm!(#[allow(unused)] fn a() {});\n";
    assert_eq!(found(&lints, handed_on), [(lints[1], 2, 4), (lints[0], 2, 6)]);
}

/// A macro that calls itself without an end, once or twice each time, and one that writes ever more.
#[test]
fn macros_that_do_not_end_are_given_up() {
    for rules in [
        "() => { m!(); };",
        "() => { m!(); m!(); m!(); };",
        "($($t:tt)*) => { m!($($t)* $($t)*); };",
        "($($t:tt)*) => { m!($($t)* $($t)*); m!($($t)* 1); };",
    ] {
        let text = format!("macro_rules! m {{ {rules} }}\nfn f() {{ m!(a b c); m!(); }}\n");
        let start = Instant::now();
        assert_eq!(zeros(&text), [0; 0]);
        assert!(start.elapsed() < Duration::from_secs(20), "{rules}: {:?}", start.elapsed());
    }
}

#[test]
fn no_cut_of_a_definition_or_a_call_makes_it_panic() {
    let text = "macro_rules! m { ($(#[$a:meta])* $v:vis $n:ident, $e:expr; $($i:item)*) => { $(#[$a])* $v fn $n() { let é = $e; o!(é, $e) } $($i)* }; }\nmacro_rules! o { ($a:ident, $b:expr) => { $b + 01 }; }\nm! { /// é\n#[allow(unused)] pub(self) f, 02 + \"é\".len(); fn g() {} struct S; }\n";
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, Level::Warn);
    }
    assert!(lint_source(text, &config).len() > 3);
    for (end, _) in text.char_indices() {
        let _ = lint_source(&text[..end], &config);
        let _ = lint_source(&text[end..], &config);
        let _ = lint_source(&format!("{}{}", &text[..end], text[end..].chars().skip(1).collect::<String>()), &config);
    }
}

/// Where a lint points before its node, it is there; the parentheses that a definition has around an argument aren't.
#[test]
fn a_place_before_a_node_is_kept_and_parentheses_are_not() {
    let same = "macro_rules! m { ($($t:tt)*) => { $($t)* }; }\n";
    let lint = Lint::MatchSingleBinding;
    let at = |text: &str| found(&[lint], &format!("{same}{text}\n")).into_iter().map(|(_, _, column)| column).collect::<Vec<_>>();
    let (plain, given) = ("fn f(x: u8) { let a = match x { y => y + 1 }; }", "m! { fn f(x: u8) { let a = match x { y => y + 1 }; } }");
    assert_eq!(at(given), at(plain).into_iter().map(|c| c + 5).collect::<Vec<_>>());
    assert_eq!(at(given).len(), 1);
    let lint = Lint::DoubleComparisons;
    let parens = "macro_rules! m { ($e:expr) => { ($e) }; }\nfn f(a: u8, b: u8) -> bool { m!(a == b || a < b) }\n";
    assert_eq!(found(&[lint], parens), [(lint, 2, 33)]);
}

/// clippy says nothing of a `print!` that the definition puts right in something of its own.
#[test]
fn a_call_of_std_s_macro_is_found_where_the_definition_leaves_it_alone() {
    let lint = Lint::PrintStdout;
    for (rules, count) in [
        ("($e:expr) => { $e };", 1),
        ("($e:expr) => { ($e) };", 1),
        ("($s:stmt) => { $s; };", 1),
        ("($e:expr) => { drop($e) };", 0),
        ("($e:expr) => { $e.unwrap() };", 0),
        ("($e:expr) => { { $e } };", 0),
        ("($n:ident $($t:tt)*) => { $n $($t)* };", 0),
    ] {
        let text = format!("macro_rules! m {{ {rules} }}\nfn f() {{ m!(println!(\"a\")); }}\n");
        assert_eq!(found(&[lint], &text).len(), count, "{text}");
    }
}

/// `--fix` edits by the places of a suggestion, and those of an expansion aren't the file's.
#[test]
fn nothing_is_suggested_for_what_a_macro_writes() {
    let code = "#[allow(unused)] fn f() -> u8 { let _ = r#\"a\"#; return 01; }";
    let mut config = Config::default();
    for &lint in Lint::ALL {
        config.set(lint, Level::Warn);
    }
    let suggested = |text: &str| lint_source(text, &config).iter().filter(|f| f.suggestion.is_some()).count();
    assert!(suggested(code) >= 3);
    let written = format!("macro_rules! m {{ () => {{ {code} }}; }}\nm!();\n");
    assert!(lint_source(&written, &config).len() >= 3);
    assert_eq!(suggested(&written), 0);
}

/// Whether `lint` has `count` findings in each text: what clippy 1.100.1 has there.
fn counts(lint: Lint, cases: &[(&str, usize)]) {
    for (text, count) in cases {
        assert_eq!(found(&[lint], text).len(), *count, "{text}");
    }
}

/// What comes after the call isn't in what it writes, so only the last statement of a function that is given whole is one.
#[test]
fn a_return_is_needless_only_in_a_function_that_the_call_gives() {
    counts(
        Lint::NeedlessReturn,
        &[
            ("macro_rules! a { ($($t:tt)*) => { $($t)* }; }\nfn f(c: bool) -> u8 { if c { a!{ return 1; } } 2 }\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { $($t)* }; }\nfn f() -> u8 { loop { a!(return 1;); } }\n", 0),
            ("macro_rules! a { ($b:block) => { $b }; }\nfn f() -> u8 { loop { a!({ return 1; }); } }\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { fn f() -> u8 { $($t)* } }; }\na!(return 1;);\n", 0),
            ("macro_rules! a { ($b:block) => { fn f() -> u8 $b }; }\na!({ return 1; });\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { $($t)* }; }\na!{ fn f() -> u8 { return 1; } }\n", 1),
            // A closure and an `async` block are bodies too.
            ("macro_rules! a { ($e:expr) => { $e }; }\nfn f() { let _x = a!(|| { return 1; }); }\n", 1),
            ("macro_rules! a { ($e:expr) => { $e }; }\nfn f() { let _x = a!(async { return 1; }); }\n", 1),
            ("macro_rules! a { ($($t:tt)*) => { || { $($t)* } }; }\nfn f() { let _x = a!(return 1;); }\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { async { $($t)* } }; }\nfn f() { let _x = a!(return 1;); }\n", 0),
            ("macro_rules! a { ($b:block) => { async move $b }; }\nfn f() { let _x = a!({ return 1; }); }\n", 0),
        ],
    );
}

#[test]
fn an_item_after_statements_is_found_in_a_block_of_the_same_writer() {
    counts(
        Lint::ItemsAfterStatements,
        &[
            ("macro_rules! a { ($x:ident) => { let $x = 1; use std::fmt::Write as _; let _ = $x; }; }\nfn f() { a!(q); }\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { { $($t)* } }; }\nfn f() { a!{ let _x = 1; fn g() {} g(); } }\n", 0),
            ("macro_rules! a { ($i:item) => { { let _x = 1; $i } }; }\nfn f() { a!(fn g() {}); }\n", 0),
            ("macro_rules! a { ($i:item) => { fn f() { let _x = 1; $i fn h() {} } }; }\na!(fn g() {});\n", 0),
            ("macro_rules! a { ($i:item) => { fn f() { let _x = 1; fn h() {} $i } }; }\na!(fn g() {});\n", 1),
            ("macro_rules! a { ($($t:tt)*) => { $($t)* }; }\nfn f() { a!{ let _x = 1; fn g() {} g(); } }\n", 1),
            ("macro_rules! a { ($n:ident) => { fn f() { let _x = 1; fn $n() {} } }; }\na!(g);\n", 1),
            // clippy has these at the `$v`, which isn't followed.
            ("macro_rules! a { ($v:vis $n:ident) => { fn f() { let _x = 1; $v fn $n() {} } }; }\na!(g);\n", 0),
            ("macro_rules! a { ($v:vis $n:ident) => { fn f() { let _x = 1; $v fn $n() {} } }; }\na!(pub g);\n", 0),
        ],
    );
}

/// A `#[macro_use] mod` after a definition may give its name to another one.
#[test]
fn a_call_after_a_macro_use_module_that_may_define_it_is_left_alone() {
    let rules = "macro_rules! m { () => { const A: u8 = 01; }; }\n";
    let other = "macro_rules! m { () => { const A: u8 = 2; }; }";
    for (between, lines) in [
        (format!("#[macro_use] mod a {{ {other} }}"), &[][..]),
        (format!("#[macro_use] mod a {{ #[macro_use] mod c {{ {other} }} }}"), &[]),
        (format!("mod a {{ #![macro_use] {other} }}"), &[]),
        ("#[macro_use] mod b;".to_string(), &[]),
        ("#[cfg_attr(unix, macro_use)] mod b;".to_string(), &[]),
        ("#[macro_use] mod a { wrap!(); }".to_string(), &[]),
        // These give it none, or not here.
        ("#[macro_use] mod a { macro_rules! n { () => {}; } fn f() { n!(); } }".to_string(), &[1]),
        (format!("mod a {{ #[macro_use] mod c {{ {other} }} }}"), &[1]),
        ("mod b;".to_string(), &[1]),
    ] {
        let text = format!("{rules}{between}\nm!();\n");
        assert_eq!(zeros(&text), lines, "{text}");
    }
}

/// Of an item or a field that a `$v` or a `$name` begins, rustc's place is in the definition, and that isn't followed.
#[test]
fn what_a_name_or_a_visibility_begins_is_not_placed_in_the_call() {
    counts(
        Lint::PartialPubFields,
        &[
            ("macro_rules! a { ($(pub $n:ident),*; $($m:ident),*) => { struct S { $(pub $n: u8,)* $($m: u8,)* } }; }\na!(pub q; w);\n", 0),
            ("macro_rules! a { ($t:ty) => { struct S(pub $t, $t); }; }\na!(u8);\n", 0),
            ("macro_rules! a { ($($t:tt)*) => { struct S { $($t)* } }; }\na!(pub q: u8, w: u8);\n", 1),
            ("macro_rules! a { ($n:ident) => { struct S { $n: u8, pub q: u8 } }; }\na!(w);\n", 1),
        ],
    );
    let through =
        "macro_rules! b { ($($t:tt)*) => { $($t)* }; }\nmacro_rules! a { ($v:vis fn) => { b!{ $v unsafe trait T {} } }; }\na!(fn);\n";
    counts(
        Lint::UnsafeCode,
        &[
            ("macro_rules! a { ($v:vis fn) => { $v unsafe trait T {} }; }\na!(pub fn);\n", 0),
            ("macro_rules! a { ($v:vis fn) => { $v unsafe trait T {} }; }\na!(fn);\n", 0),
            (through, 0),
            ("macro_rules! a { () => { pub unsafe trait T {} }; }\na!();\n", 1),
        ],
    );
    let of = |params: &str| format!("fn f({params}) {{}}");
    let all = of("a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8");
    let named = format!("macro_rules! a {{ ($n:ident) => {{ {} }}; }}\na!(x);\n", all.replacen("fn f", "fn $n", 1));
    let given = format!("macro_rules! a {{ ($i:item) => {{ $i }}; }}\na!({all});\n");
    counts(Lint::TooManyArguments, &[(&named, 0), (&given, 1)]);
}

/// clippy looks at the type of a field only when the call gives the whole field (1.100.1, 2026-12-30).
#[test]
fn a_type_that_a_definition_makes_a_field_of_is_not_looked_at() {
    let part = "Vec<Vec<Box<(u32, u32, u32, Vec<Vec<u8>>)>>>";
    let ty = format!("Vec<({part}, {part}, {part}, {part})>");
    let cases = [
        (format!("macro_rules! a {{ ($t:ty) => {{ struct S {{ a: $t }} }}; }}\na!({ty});\n"), 0),
        (format!("macro_rules! a {{ ($t:ty) => {{ struct S($t); }}; }}\na!({ty});\n"), 0),
        (format!("macro_rules! a {{ ($t:ty) => {{ struct S(u8, pub $t); }}; }}\na!({ty});\n"), 0),
        (format!("macro_rules! a {{ ($($t:tt)*) => {{ struct S {{ $($t)* }} }}; }}\na!(a: {ty});\n"), 1),
        (format!("macro_rules! a {{ ($($t:tt)*) => {{ $($t)* }}; }}\na!(struct S({ty}););\n"), 1),
        (format!("macro_rules! a {{ ($t:ty) => {{ fn f(_: $t) {{}} }}; }}\na!({ty});\n"), 1),
    ];
    counts(Lint::TypeComplexity, &cases.each_ref().map(|(text, count)| (text.as_str(), *count)));
}

/// Where a rule asks for a type by its name, two calls or rounds that differ in it aren't the same.
#[test]
fn types_of_numbers_are_told_apart_where_a_rule_does() {
    let rules = "macro_rules! b {\n    (u8) => {};\n    (u16) => { const _: u16 = 02; };\n}\n";
    for more in [
        "b!(u8); b!(u16);",
        "macro_rules! a { ($t:tt) => { b!($t); }; } a!(u8); a!(u16);",
        "macro_rules! a { ($($t:tt)*) => { $(b!{$t} const _: () = {};)* }; } a!(u8 u16);",
    ] {
        assert_eq!(zeros(&format!("{rules}{more}\n")), [3], "{more}");
    }
}

/// rustc has the parentheses that a call gives as a part of the value, and not those that the definition writes around it.
#[test]
fn the_parentheses_of_a_call_are_a_part_of_its_value() {
    let lint = Lint::AsConversions;
    let rules = "macro_rules! a { ($e:expr) => { let _ = $e; }; }\nmacro_rules! b { ($e:expr) => { let _ = ($e); }; }\n";
    let text = format!("{rules}fn f(n: u32) {{\n    a!((n as u8));\n    a!(((n as u8)));\n    b!(n as u8);\n    b!((n as u8));\n}}\n");
    assert_eq!(found(&[lint], &text), [(lint, 4, 8), (lint, 5, 8), (lint, 6, 8), (lint, 7, 8)]);
}

/// The first time that a `$t:tt` puts a token somewhere, rustc has it where the call does, and after that at the `$t`. In `$($t)*` it always has it there.
#[test]
fn a_token_that_is_put_twice_is_found_once() {
    let lint = Lint::LossyFloatLiteral;
    let rules = "macro_rules! a { ($t:tt) => { let _ = $t; let _ = $t; }; }\nmacro_rules! b { ($t:tt) => { c!($t); }; }\n\
                 macro_rules! c { ($t:tt) => { let _ = $t; }; }\nmacro_rules! d { ($($t:tt)*) => { e!($($t)*); }; }\n\
                 macro_rules! e { ($($t:tt)*) => { $(let _ = $t;)* }; }\n";
    let at = |call: &str| found(&[lint], &format!("{rules}fn f() {{\n    {call}\n}}\n"));
    assert_eq!(at("a!(33554441.0_f32);"), [(lint, 7, 8)]);
    assert_eq!(at("b!(33554441.0_f32);"), []);
    assert_eq!(at("c!(33554441.0_f32);"), [(lint, 7, 8)]);
    assert_eq!(at("d!(33554441.0_f32);"), [(lint, 7, 8)]);
}

/// `integer_division` is about one of the two, whichever is called first.
#[test]
fn floats_and_integers_are_told_apart() {
    let lint = Lint::IntegerDivision;
    let rules = "macro_rules! a {\n    ($t:ty) => { const _: $t = (4 as $t) / (2 as $t); };\n}\n";
    for calls in ["a!(f32); a!(u32);", "a!(u32); a!(f32);", "a!(u8); a!(u32);"] {
        assert_eq!(found(&[lint], &format!("{rules}{calls}\n")), [(lint, 2, 32)], "{calls}");
    }
}

/// `16777217.0` is lost in an `f32` alone, whichever is called first.
#[test]
fn types_of_floats_are_told_apart() {
    let lint = Lint::LossyFloatLiteral;
    let rules = "macro_rules! a { ($t:ty) => { const _: $t = 16777217.0; }; }\n";
    for calls in ["a!(f64); a!(f32);", "a!(f32); a!(f64);"] {
        assert_eq!(found(&[lint], &format!("{rules}{calls}\n")), [(lint, 1, 45)], "{calls}");
    }
}

/// In the arguments of `debug_assert_eq!`, where an expansion has only tokens.
#[test]
fn a_value_that_a_definition_goes_on_with_is_left_alone_in_arguments() {
    let lint = Lint::IntegerDivision;
    let rules = "macro_rules! a {\n    ($n:expr) => { fn f(b: u32) { debug_assert_eq!(b, $n / 8); } };\n}\n";
    for value in ["256", "9", "(9)", "id(9)"] {
        assert_eq!(found(&[lint], &format!("{rules}a!({value});\n")), [], "{value}");
    }
    let given = "macro_rules! a {\n    ($($n:tt)*) => { fn f(b: u32) { debug_assert_eq!(b, $($n)*); } };\n}\n";
    assert_eq!(found(&[lint], &format!("{given}a!(256 / 8);\n")), [(lint, 4, 4)]);
}

/// A finding on what the call gives alone, whatever operator of the definition's is after it.
#[test]
fn a_whole_value_in_arguments_is_found_before_an_operator() {
    for (lint, value, after) in [
        (Lint::ApproxConstant, "3.14159", "- x < 0.1"),
        (Lint::ApproxConstant, "3.14159", "== x"),
        (Lint::ZeroPrefixedLiteral, "012", "== x"),
        (Lint::ZeroPrefixedLiteral, "012", "as u8 == x"),
        (Lint::IntPlusOne, "a + 1 <= b", "&& x"),
        (Lint::AlmostCompleteRange, "'a'..'z'", "== x"),
        (Lint::OptionEnvUnwrap, "option_env!(\"A\").unwrap()", "== x"),
        (Lint::DbgMacro, "dbg!(a)", "== 1"),
        (Lint::DoubleComparisons, "a == b || a < b", "|| x"),
        (Lint::DoubleComparisons, "a <= b && a >= b", "&& x"),
        (Lint::DoubleComparisons, "a == b || a < b", ", \"{x}\""),
        (Lint::DoubleComparisons, "(a == b || a < b)", "|| x"),
        (Lint::VerboseBitMask, "a & 15 == 0", "&& x"),
        (Lint::VerboseBitMask, "(a & 15) == 0", "&& x"),
        (Lint::VerboseBitMask, "(a & 15 == 0)", "&& x"),
    ] {
        let text = format!("macro_rules! m {{ ($e:expr) => {{ assert!($e {after}) }}; }}\nfn f() {{\n    m!({value});\n}}\n");
        assert_eq!(found(&[lint], &text), [(lint, 3, 8)], "{value} {after}");
    }
    // An operator that is in a call's arguments isn't the value's own.
    for (value, after) in [("a", "+ 1 <= b"), ("id(a <= c)", "+ 1 <= b")] {
        let text = format!("macro_rules! m {{ ($e:expr) => {{ assert!($e {after}) }}; }}\nfn f() {{\n    m!({value});\n}}\n");
        assert_eq!(found(&[Lint::IntPlusOne], &text), [], "{value} {after}");
    }
    // Each call that hands the value on puts parentheses around it.
    let rules = "macro_rules! a { ($e:expr) => { b!($e) }; }\nmacro_rules! b { ($e:expr) => { assert!($e && x) }; }\n";
    let handed = format!("{rules}fn f() {{\n    a!(a <= b && a >= b);\n}}\n");
    assert_eq!(found(&[Lint::DoubleComparisons], &handed), [(Lint::DoubleComparisons, 4, 8)]);
    // Nor is one that the definition has: clippy has nothing of the first ones, and the others at the `$e`.
    for (lint, value, after) in [
        (Lint::DoubleComparisons, "a == b", "|| a < b"),
        (Lint::DoubleComparisons, "(a == b)", "|| a < b"),
        (Lint::DoubleComparisons, "a == b || a", "< b"),
        (Lint::VerboseBitMask, "a & 15", "== 0"),
        (Lint::VerboseBitMask, "(a & 15)", "== 0"),
        (Lint::VerboseBitMask, "b & a", "& 15 == 0"),
    ] {
        let text = format!("macro_rules! m {{ ($e:expr) => {{ assert!($e {after}) }}; }}\nfn f() {{\n    m!({value});\n}}\n");
        assert_eq!(found(&[lint], &text), [], "{value} {after}");
    }
    // Nor is an operator in the value that of a finding on the definition's own expression, which starts with the value: clippy has nothing of the
    // first three, and the others at the `$e`.
    for (lint, value, after) in [
        (Lint::DoubleComparisons, "p || q", "== $x || $e < $x"),
        (Lint::DoubleComparisons, "(p || q)", "== $x || $e < $x"),
        (Lint::DoubleComparisons, "p && q", "<= $x && $e >= $x"),
        (Lint::IntPlusOne, "(a <= c) as u8", "+ 1 <= $x"),
        (Lint::VerboseBitMask, "(a == b) as u8", "& 15 == 0"),
    ] {
        let rules = format!("macro_rules! m {{ ($e:expr, $x:expr) => {{ assert!($e {after}) }}; }}\n");
        assert_eq!(found(&[lint], &format!("{rules}fn f() {{\n    m!({value}, x);\n}}\n")), [], "{value} {after}");
    }
    // The definition has the call of `dbg!` here, whatever gives it the name.
    let named = "macro_rules! m { ($n:ident) => { assert!($n!(a) == 1) }; }\nfn f() {\n    m!(dbg);\n}\n";
    assert_eq!(found(&[Lint::DbgMacro], named), []);
    let pattern = "macro_rules! m { ($p:pat) => { assert!(matches!(x, $p | (2, _))) }; }\nfn f() {\n    m!((1, _));\n}\n";
    assert_eq!(found(&[Lint::UnnestedOrPatterns], pattern), []);
}

/// The function around a call may read a collection that the call makes.
#[test]
fn what_a_call_makes_may_be_read_after_it() {
    let lint = Lint::CollectionIsNeverRead;
    let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    let of = |text: &str| found(&[lint], &format!("{rules}{text}\n"));
    assert_eq!(of("fn f() -> usize { m! { let mut a = Vec::new(); a.push(1); } a.len() }"), []);
    assert_eq!(of("m! { fn f() { let mut a = Vec::new(); a.push(1); } }"), [(lint, 2, 15)]);
}

/// The call is in a constant, which what it writes doesn't show.
#[test]
fn a_call_in_a_constant_has_no_finding_that_needs_code_at_run_time() {
    let rules = "macro_rules! m { ($e:expr) => { $e } }\n";
    for (lint, value) in [
        (Lint::CheckedConversions, "5 <= i32::MAX as u32"),
        (Lint::IfThenSomeElseNone, "if B { Some(1) } else { None }"),
        (Lint::EquatableIfLet, "if let Some(1) = C { 1 } else { 2 }"),
    ] {
        let column = if lint == Lint::EquatableIfLet { 21 } else { 18 };
        let of = |before: &str, after: &str| found(&[lint], &format!("{rules}{before}m!({value}){after}\n"));
        assert_eq!(of("const A: T = ", ";"), [], "{value}");
        assert_eq!(of("const fn f() -> T { ", " }"), [], "{value}");
        assert_eq!(of("fn f() -> T { ", " }"), [(lint, 2, column)], "{value}");
        // In what another call writes, which is in the constant or has it.
        let plain = "macro_rules! plain { ($($t:tt)*) => { $($t)* } }\n";
        let of = |before: &str, after: &str| found(&[lint], &format!("{rules}{plain}{before}m!({value}){after}\n"));
        assert_eq!(of("plain! { const A: T = ", "; }"), [], "{value}");
        assert_eq!(of("plain! { const fn f() -> T { ", " } }"), [], "{value}");
        assert_eq!(of("plain! { plain! { const fn f() -> T { ", " } } }"), [], "{value}");
        assert_eq!(of("const fn f() -> T { plain!(", ") }"), [], "{value}");
        assert_eq!(of("plain! { fn f() -> T { ", " } }"), [(lint, 3, column + 9)], "{value}");
    }
}

/// A name that the lint takes for std's is the file's own, which is around the call and not in what it writes.
#[test]
fn a_name_of_the_file_s_own_is_not_std_s_in_what_a_macro_writes() {
    let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    for (lint, code, own, at) in [
        (Lint::SingleOptionMap, "fn f(a: Option<u8>) -> Option<u8> { a.map(|b| b) }", "struct Option<T>(T);", "fn f"),
        (Lint::OptionOption, "fn f(a: Option<Option<u8>>) {}", "struct Option<T>(T);", "Option"),
        (Lint::IfThenSomeElseNone, "fn f(a: bool) -> T { if a { Some(1) } else { None } }", "use a::{None, Some};", "if"),
        (Lint::LegacyNumericConstants, "fn f() -> u32 { std::u32::MAX }", "mod std {}", "std"),
        (Lint::CollectionIsNeverRead, "fn f() { let mut a = Vec::new(); a.push(1); }", "use heapless::Vec;", "let"),
        (Lint::CollectionIsNeverRead, "fn f() { let mut a = String::new(); a.push('b'); }", "use heapless::String;", "let"),
        (Lint::ReadZeroByteVec, "fn f(r: &mut R) { let mut a = Vec::new(); r.read(&mut a); }", "use heapless::Vec;", "r.read"),
        (Lint::StringAdd, "fn f(s: String) { let t = s + \"b\"; }", "use bumpalo::collections::String;", "s + "),
        (Lint::StringAdd, "fn f(s: String) { let t = s + \"b\"; }", "struct String;", "s + "),
        (Lint::StringAddAssign, "fn f(mut s: String) { s = s + \"b\"; }", "use bumpalo::collections::String;", "s = "),
        (Lint::LetUnderscoreUntyped, "fn f() { let _ = later(); }", "async fn later() {}", "let"),
        (Lint::NonSnakeCase, "fn f(a: u8) { let Camel = a; }", "struct Camel;", "Camel"),
    ] {
        let column = 6 + u32::try_from(code.find(at).expect("the code has it")).expect("a short text");
        assert_eq!(found(&[lint], &format!("{rules}m! {{ {code} }}\n{own}\n")), [], "{code}");
        assert_eq!(found(&[lint], &format!("{rules}m! {{ {code} }}\n")), [(lint, 2, column)], "{code}");
    }
    // Something beside the call, such as a glob, may give the name of a constant to a pattern that can fail.
    assert_eq!(found(&[Lint::NonSnakeCase], &format!("{rules}m! {{ fn f(a: T) {{ if let Some(Camel) = a {{}} }} }}\n")), []);
}

/// Clippy says nothing of a `<$t>::min_value()`, which a definition and its call write together.
#[test]
fn a_path_of_two_writers_is_left_alone() {
    let lint = Lint::LegacyNumericConstants;
    let rules =
        "macro_rules! m { ($t:ty) => { fn f() { <$t>::min_value(); } } }\nmacro_rules! n { () => { fn g() { u8::min_value(); } } }\n";
    assert_eq!(found(&[lint], &format!("{rules}m!(u8);\nn!();\n")), [(lint, 2, 35)]);
    // Clippy has this one in the definition, which `--types` says.
    let unwraps = "macro_rules! m { ($e:expr) => { fn f() { $e.unwrap(); } } }\nm!(writeln!(std::io::stderr(), \"a\"));\n";
    assert_eq!(found(&[Lint::ExplicitWrite], unwraps), []);
}

/// Clippy has a literal that a `CStr::from_ptr` is given at that call, which is outside of the macro's.
#[test]
fn a_literal_for_a_from_ptr_around_the_call_is_left_alone() {
    let lint = Lint::ManualCStrLiterals;
    let rules = "macro_rules! m { ($e:expr) => { $e } }\n";
    let of = |code: &str| found(&[lint], &format!("{rules}fn f() {{ {code}; }}\n"));
    assert_eq!(of("CStr::from_ptr(m!(b\"a\\0\".as_ptr().cast()))"), []);
    assert_eq!(of("CStr::from_ptr(m!(b\"a\\0\".as_ptr()).cast())"), []);
    assert_eq!(of("g(m!(b\"a\\0\".as_ptr().cast()))"), [(lint, 2, 15)]);
    // In what another call writes.
    let plain = "macro_rules! plain { ($($t:tt)*) => { $($t)* } }\n";
    let of = |code: &str| found(&[lint], &format!("{rules}{plain}plain! {{ fn f() {{ {code}; }} }}\n"));
    assert_eq!(of("CStr::from_ptr(m!(b\"a\\0\".as_ptr().cast()))"), []);
    assert_eq!(of("CStr::from_ptr(plain!(m!(b\"a\\0\".as_ptr().cast())))"), []);
    assert_eq!(of("g(m!(b\"a\\0\".as_ptr().cast()))"), [(lint, 3, 24)]);
}

/// In what a macro writes, a method or a loop looks the same whatever is around the call: that is asked where the call is.
#[test]
fn what_is_around_a_call_takes_a_finding_away() {
    let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    for (lint, code, before, after, at) in [
        (Lint::AbsolutePaths, "fn f() { std::mem::drop(1); }", "", "mod std { pub mod mem { pub fn drop(a: u8) {} } }", "std"),
        (Lint::StdInsteadOfCore, "fn f() { std::mem::drop(1); }", "", "mod std { pub mod mem { pub fn drop(a: u8) {} } }", "std"),
        (Lint::BoxCollection, "fn f(a: Box<Vec<u8>>) {}", "impl T for S {", "}", "Box"),
        (Lint::BoxCollection, "fn f(a: Box<Vec<u8>>) {}", "", "struct Vec<T>(T);", "Box"),
        (Lint::RcBuffer, "fn f(a: std::rc::Rc<String>) {}", "impl T for S {", "}", "std"),
        (Lint::RcMutex, "fn f(a: std::rc::Rc<std::sync::Mutex<u8>>) {}", "impl T for S {", "}", "std"),
        (Lint::Exit, "fn f() { std::process::exit(1); }", "impl S {", "}", "std"),
        (Lint::Exit, "fn f() { std::process::exit(1); }", "", "mod std {}", "std"),
        (Lint::InfiniteLoop, "fn f() { loop { g(); } }", "", "fn g() -> ! { panic!() }", "loop"),
        (Lint::InfiniteLoop, "fn f() { loop { g(); } }", "", "use std::process::abort as g;", "loop"),
        (Lint::InfiniteLoop, "fn f() { loop { id!(g()); } }", "", "fn g() -> ! { panic!() }", ""),
        (Lint::OnlyUsedInRecursion, "fn f(a: u8, b: u8) { if a > 0 { f(a - 1, b) } }", "impl S {", "}", "b: u8"),
        (Lint::ShadowUnrelated, "fn f() { let a = 1; let a = 2; }", "", "const a: u8 = 1;", "a = 2"),
        (Lint::UseDebug, "println!(\"{:?}\", 1);", "impl Debug for S { fn fmt(&self) {", "} }", ""),
    ] {
        let written = |before: &str, after: &str| found(&[lint], &format!("{rules}{before} m! {{ {code} }} {after}\n"));
        assert_eq!(written(before, after), [], "{code}");
        if !at.is_empty() {
            let column = 7 + u32::try_from(code.find(at).expect("the code has it")).expect("a short text");
            assert_eq!(written("", ""), [(lint, 2, column)], "{code}");
        }
        // In what another call writes, too.
        let plain = format!("{rules}macro_rules! n {{ ($($t:tt)*) => {{ $($t)* }} }}\n");
        assert_eq!(found(&[lint], &format!("{plain}{before} m! {{ n! {{ {code} }} }} {after}\n")), [], "{code}");
    }
}

/// These go by the names and the ways out of a function, so nothing is said where the call doesn't give all of it.
#[test]
fn a_lint_on_a_whole_function_says_nothing_of_a_part() {
    for (lint, start, rest) in [
        (Lint::ShadowUnrelated, "let a = 1;", "let a = 2;"),
        (Lint::ShadowSame, "let a = 1;", "let a = a;"),
        (Lint::ShadowReuse, "let a = 1;", "let a = a + 1;"),
    ] {
        let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\nmacro_rules! f { ($($t:tt)*) => { fn f() { $($t)* } } }\n";
        let of = |code: &str| found(&[lint], &format!("{rules}{code}\n")).len();
        assert_eq!(of(&format!("m! {{ fn f() {{ {start} {rest} }} }}")), 1, "{rest}");
        assert_eq!(of(&format!("f! {{ {start} {rest} }}")), 0, "{rest}");
        assert_eq!(of(&format!("fn f() {{ m! {{ {start} {rest} }} }}")), 0, "{rest}");
    }
}

/// #42: whether a loop may go on for good is said by the function or the closure around it, which may be around the call, or the definition's. Clippy 1.100.1
/// says the same of each (2027-01-01).
#[test]
fn a_loop_that_a_call_gives_goes_by_the_function_around_the_call() {
    let lint = Lint::InfiniteLoop;
    let rules = "macro_rules! id { ($e:expr) => { $e } } macro_rules! tt { ($($t:tt)*) => { $($t)* } } \
                 macro_rules! closes { ($e:expr) => { || $e } } macro_rules! never { ($e:expr) => { || -> ! { $e } } } \
                 macro_rules! own { ($e:expr) => { loop { $e } } } macro_rules! body { ($b:block) => { loop $b } } \
                 macro_rules! block { ($l:tt $b:block) => { $l $b } } macro_rules! spawns { ($e:expr) => { async { $e } } }\n";
    for (code, is_found) in [
        ("fn f() { id!(loop { g(); }) }", true),
        ("fn f() -> ! { id!(loop { g(); }) }", false),
        ("fn f() { id!(id!(loop { g(); })) }", true),
        ("fn f() -> ! { id!(id!(loop { g(); })) }", false),
        ("fn f() -> ! { let a = || { id!(loop { g(); }) }; b() }", true),
        ("fn f() -> ! { id!(|| id!(loop { g(); })); b() }", true),
        ("fn f() { let a = || -> ! { id!(loop { g(); }) }; }", false),
        ("fn f() -> ! { closes!(loop { g(); }); b() }", true),
        ("fn f() { never!(loop { g(); }); }", false),
        ("fn f() { let a = async { id!(loop { g(); }) }; }", false),
        ("async fn f() { async { id!(loop { g(); }) }.await; }", true),
        ("fn f() { spawns!(loop { g(); }); }", false),
        ("fn f() { tt! { println!(\"{:?}\", loop { g(); }); } }", true),
        ("fn f() -> ! { tt! { println!(\"{:?}\", loop { g(); }); } b() }", false),
        ("impl S { fn f(&self) { tt! { loop { g(); } } } }", true),
        ("const C: u8 = id!(loop { g(); });", false),
        ("fn f() { id!(loop { return; }) }", false),
        ("fn f() { id!(loop { ends(); }) } fn ends() -> ! { b() }", false),
        // Clippy says nothing of a loop that a definition has a part in.
        ("fn f() { own!(g()) }", false),
        ("fn f() { body!({ g(); }) }", false),
        ("fn f() { block!(loop { g(); }) }", false),
    ] {
        let want = is_found.then(|| (lint, 2, 1 + u32::try_from(code.find("loop").expect("a loop")).expect("a short text")));
        assert_eq!(found(&[lint], &format!("{rules}{code}\n")), want.into_iter().collect::<Vec<_>>(), "{code}");
    }
}

/// Clippy looks for some lints only where another is allowed, in what a macro writes as in a file.
#[test]
fn a_lint_that_another_comes_before_is_found_where_that_is_allowed() {
    let rules = "macro_rules! m { () => { fn f(mut a: String) { a = a + \"b\"; r#\"c\"#; \"e\u{301}\"; } } }\nm!();\n";
    for (lint, other) in [
        (Lint::StringAdd, Lint::StringAddAssign),
        (Lint::NeedlessRawStringHashes, Lint::NeedlessRawStrings),
        (Lint::UnicodeNotNfc, Lint::NonAsciiLiteral),
    ] {
        assert_eq!(found(&[lint], rules).len(), 1, "{lint:?}");
        assert!(found(&[lint, other], rules).iter().all(|(found, ..)| *found == other), "{lint:?}");
    }
    // The `+` is the call's, among the tokens that the definition gives `println!`.
    let given = "macro_rules! m { ($t:tt) => { fn f(a: String) { println!(\"{}\", a $t \"b\"); } } }\nm!(+);\n";
    assert_eq!(found(&[Lint::StringAdd], given), []);
}

/// `allow-print-in-tests` is for `println!` and its kin and not for `write!`, whatever the macro that writes the call is named.
#[test]
fn a_test_may_print_for_debug_by_the_macro_that_prints() {
    let lines = |allowed: bool, name: &str, code: &str| {
        let mut config = Config::default();
        config.set(Lint::UseDebug, Level::Warn);
        config.allow_print_in_tests = allowed;
        let text = format!("macro_rules! {name} {{ ($($t:tt)*) => {{ $($t)* }} }}\n#[test]\nfn f() {{ {name}! {{ {code} }} }}\n");
        let found = lint_source(&text, &config).into_iter().filter(|f| f.lint == Lint::UseDebug);
        found.map(|f| f.line).collect::<Vec<_>>()
    };
    let (prints, writes) = ("println!(\"{:?}\", 1);", "write!(w, \"{:?}\", 1);");
    for name in ["plain", "write_all"] {
        assert_eq!(lines(false, name, prints), [3], "{name}");
        assert_eq!(lines(false, name, writes), [3], "{name}");
        assert_eq!(lines(true, name, prints), [] as [u32; 0], "{name}");
        assert_eq!(lines(true, name, writes), [3], "{name}");
    }
}

/// #42: what a macro writes is test code by the attributes that are there, and not as the definition has the word `test` in one. Clippy 1.100.1 says
/// the same of each (2027-01-01); `tests/props/vs_clippy.rs` asks it of more lints.
#[test]
fn what_a_macro_writes_is_test_code_by_what_is_around_it_there() {
    let count = |text: &str| {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, if matches!(lint, Lint::DbgMacro | Lint::ImplTraitInParams) { Level::Warn } else { Level::Allow });
        }
        config.allow_dbg_in_tests = true;
        let found = lint_source(text, &config);
        [Lint::DbgMacro, Lint::ImplTraitInParams].map(|lint| found.iter().filter(|f| f.lint == lint).count())
    };
    let item = "pub fn f(a: impl T) { dbg!(1); }";
    for (around, want) in [
        (["", ""], [1, 1]),
        (["#[cfg(not(test))] ", ""], [1, 1]),
        (["#[test] fn t() {} ", ""], [1, 1]),
        // The attribute of the function itself is none that clippy asks of its parameters.
        (["#[cfg(test)] ", ""], [0, 1]),
        (["#[cfg(test)] mod m { ", " }"], [0, 0]),
        (["#[test] fn t() { ", " }"], [0, 0]),
    ] {
        let written = format!("{}{item}{}", around[0], around[1]);
        assert_eq!(count(&format!("macro_rules! m {{ () => {{ {written} }} }}\nm!();\n")), want, "{written}");
        assert_eq!(count(&format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\nm! {{ {written} }}\n")), want, "{written}");
        // By a call in what another one writes.
        let inner = format!("macro_rules! n {{ () => {{ {item} }} }}\n");
        let nested = format!("{inner}macro_rules! m {{ () => {{ {}n!();{} }} }}\nm!();\n", around[0], around[1]);
        // One on a call is gone with it.
        let want = if around[0] == "#[cfg(test)] " { [1, 1] } else { want };
        assert_eq!(count(&nested), want, "{nested}");
    }
    assert_eq!(count(&format!("macro_rules! m {{ () => {{ {item} }} }}\n#[cfg(test)]\nm!();\n")), [1, 1]);
    assert_eq!(count(&format!("macro_rules! m {{ () => {{ {item} }} }}\n#[cfg(test)]\nmod a {{ m!(); }}\n")), [0, 0]);
    // The function that a call is in is around what it writes (#384).
    let gives = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    assert_eq!(count(&format!("{gives}#[cfg(test)]\nfn g() {{ m! {{ {item} }} }}\n")), [0, 0]);
    // So is the module that a call is given, and a build that alone has the parameter says nothing of it.
    let part = "pub fn f(#[cfg(test)] a: impl T) {}";
    for (around, want) in [(["", ""], 1), (["#[cfg(test)] ", ""], 1), (["#[cfg(test)] mod m { ", " }"], 0)] {
        let [open, close] = around;
        assert_eq!(count(&format!("{gives}m! {{ {open}{part}{close} }}\n")), [0, want], "{around:?}");
        let printed = format!("{gives}m! {{ fn g() {{ println!(\"{{}}\", {{ {open}{part}{close} 1 }}); }} }}\n");
        assert_eq!(count(&printed), [0, want], "{around:?}");
    }
    // What a call that isn't expanded makes of its arguments isn't known: only code for tests may have a macro that makes a test.
    for (around, want) in [("all(test, unix)", 0), ("unix", 1)] {
        for call in ["quickcheck! { fn p(a: $t) -> bool { dbg!(a); true } }", "n! { quickcheck! { fn p(a: $t) { dbg!(a); } } }"] {
            let rules = "macro_rules! n { ($($t:tt)*) => { $($t)* } }\n";
            let text = format!("{rules}#[cfg({around})]\nmod a {{\nmacro_rules! m {{ ($t:ty) => {{ {call} }} }}\nm!(u8);\n}}\n");
            assert_eq!(count(&text), [want, 0], "{text}");
        }
    }
    // One that is expanded shows it.
    let plain = "macro_rules! n { ($($t:tt)*) => { $($t)* } }\nmacro_rules! m { () => { n! { fn p() { dbg!(1); } } } }\n";
    assert_eq!(count(&format!("{plain}#[cfg(all(test, unix))]\nmod a {{ m!(); }}\n")), [1, 0]);
    // Of two calls that differ in the type of an integer alone, one may be test code and the other not.
    let typed = "macro_rules! n { ($t:ty) => { { let a: $t = 1; dbg!(1); } } }\n";
    let both = ["#[cfg(test)] { n!(u8); }", "#[cfg(test)] n!(u16);"];
    for (first, second) in [(both[0], both[1]), (both[1], both[0])] {
        assert_eq!(count(&format!("{typed}macro_rules! m {{ () => {{ fn f() {{ {first} {second} }} }} }}\nm!();\n")), [1, 0], "{first}");
    }
    assert_eq!(count("fn f() {\n#[cfg(test)]\ndbg!(1);\n#[cfg(test)]\n{ dbg!(1); }\n}"), [1, 0]);
}

/// Clippy reads the docs of a definition where they are written. Those that a call has a part in it reads another way, and nothing is said of them.
#[test]
fn docs_are_looked_at_where_the_definition_alone_has_them() {
    let docs = |rules: &str, call: &str| {
        let text = format!("macro_rules! m {{ ($(#[$m:meta])* $n:ident) => {{ {rules} }} }}\n{call}\n");
        found(&[Lint::DocMarkdown], &text).into_iter().map(|(_, line, _)| line).collect::<Vec<_>>()
    };
    let own = "$(#[$m])*\n/// Of foo_bar.\npub struct $n;";
    assert_eq!(docs(own, "m!(A);"), [2]);
    assert_eq!(docs(own, "m!(A); m!(B);"), [2]);
    assert_eq!(docs(own, "m!(#[derive(Debug)] A);"), [2]);
    assert_eq!(docs(own, "m!(#[allow(clippy::doc_markdown)] A);"), [0; 0]);
    assert_eq!(docs(own, "m!(#[doc = \"More.\"] A);"), [0; 0]);
    assert_eq!(docs(own, "m!(\n/// Of baz_qux.\nA);"), [0; 0]);
    assert_eq!(docs("/// Of foo_bar.\n#[doc = stringify!($n)]\npub struct $n;", "m!(A);"), [0; 0]);
    assert_eq!(docs("pub mod a {\n//! Of foo_bar.\n}", "m!(A);"), [2]);
    assert_eq!(docs("$(#[$m])* pub struct $n;", "m!(\n/// Of foo_bar.\nA);"), [0; 0]);
}

/// What a macro writes has no comments, so that one is looked for where the `unsafe` is written.
#[test]
fn a_safety_comment_counts_in_a_definition_and_in_a_call() {
    let lint = Lint::UndocumentedUnsafeBlocks;
    let lines = |text: &str| found(&[lint], text).into_iter().map(|(_, line, _)| line).collect::<Vec<_>>();
    let defined = |body: &str| lines(&format!("macro_rules! m {{ ($n:ident) => {{\n{body}\n}} }}\n// SAFETY: at the call.\nm!(a);\n"));
    assert_eq!(defined("fn $n() { unsafe { g() } }"), [2]);
    assert_eq!(defined("fn $n() {\n// SAFETY: a\nunsafe { g() } }"), [0; 0]);
    assert_eq!(defined("fn $n() {\n// SAFETY: a\nlet b = 1 + unsafe { g() }; }"), [0; 0]);
    assert_eq!(defined("fn $n() { unsafe {\n// SAFETY: a\ng() } }"), [0; 0]);
    assert_eq!(defined("fn $n() {\n// SAFETY: a\nh();\nunsafe { g() } }"), [5]);
    assert_eq!(defined("struct $n;\nunsafe impl Send for $n {}"), [3]);
    assert_eq!(defined("struct $n;\n// SAFETY: a\nunsafe impl Send for $n {}"), [0; 0]);
    let given = |call: &str| lines(&format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\nfn f() {{\n{call}\n}}\n"));
    assert_eq!(given("m!(unsafe { g() });"), [3]);
    assert_eq!(given("// SAFETY: a\nm!(unsafe { g() });"), [0; 0]);
    assert_eq!(given("m!(\n// SAFETY: a\nunsafe { g() });"), [0; 0]);
    // A `;` or a `}` of the statement that the `unsafe` is in doesn't end it, and one of the statement before does.
    let explained = [
        "let b: [u8; 4] = unsafe { g() };",
        "let b = [unsafe { g() }, unsafe { g() }];",
        "let b = S { c: 1 }.d(unsafe { g() });",
        "let b = c(|| { d(); 1 }, unsafe { g() });",
        "let b: [u8; 4] =\nunsafe { g() };",
        "let S { c }: S =\nunsafe { g() };",
        "let S { c }: ::a::S =\nunsafe { g() };",
        "let b = [\nunsafe { g() },\nunsafe { g() },\n];",
        "let b = S { c: 1 }\n.d(unsafe { g() });",
        "let b = c(\n|| { d(); 1 },\nunsafe { g() },\n);",
    ];
    for code in explained {
        assert_eq!(given(&format!("m! {{\n// SAFETY: a\n{code}\n}}")), [0; 0], "{code}");
        assert_eq!(defined(&format!("fn $n() {{\n// SAFETY: a\n{code}\n}}")), [0; 0], "{code}");
    }
    for before in ["let b: [u8; 4] = c;", "if b { c(); }", "S { c: 1 }.d();"] {
        assert_eq!(defined(&format!("fn $n() {{\n// SAFETY: a\n{before}\nunsafe {{ g() }}\n}}")), [5], "{before}");
    }
    // A path that starts with `::` starts a statement, and its first `:` isn't that of a type.
    let path = "// SAFETY: a\nif b { c(); }\n::h(unsafe { g() });";
    assert_eq!(defined(&format!("fn $n() {{\n{path}\n}}")), [5]);
    assert_eq!(given(&format!("m! {{\n{path}\n}}")), [6]);
    let repeated = "fn f() {\n// SAFETY: a\n$($n();)*\nunsafe { g() }\n}";
    assert_eq!(lines(&format!("macro_rules! m {{ ($($n:ident)*) => {{\n{repeated}\n}} }}\nm!(a b);\n")), [5]);
    assert_eq!(given("m!(\n// SAFETY: a\nh();\nunsafe { g() });"), [6]);
}

/// A name that a definition has isn't the same name in a call.
#[test]
fn a_read_and_a_write_that_two_have_a_part_in_are_left_alone() {
    let lint = Lint::MixedReadWriteInExpression;
    let of = |body: &str| {
        found(&[lint], &format!("macro_rules! m {{ ($e:expr) => {{\n{{ let mut x = 0; {body} }}\n}} }}\nfn f(x: u8) {{ m!(x); }}\n"))
    };
    assert_eq!(of("let a = { x = 1; 1 } + x; $e").len(), 1);
    assert_eq!(of("let a = { x = 1; 1 } + $e; a"), []);
}

/// These are of the call: a name that the file has may be another thing than std's, and what is after the call may use a variable.
#[test]
fn what_the_call_leaves_open_is_left_alone() {
    let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    let count = |lint, code: &str| found(&[lint], &format!("{rules}{code}\n")).len();
    let which = "m! { fn f(a: std::cmp::Ordering) -> u8 { match a { std::cmp::Ordering::Less => 1, _ => 2 } } }";
    assert_eq!(count(Lint::WildcardEnumMatchArm, which), 1);
    assert_eq!(count(Lint::WildcardEnumMatchArm, &format!("{which}\nmod std {{}}")), 0);
    let turn = "struct S(u8);\nm! { impl Into<S> for u8 { fn into(self) -> S { S(self) } } }";
    assert_eq!(count(Lint::FromOverInto, turn), 1);
    assert_eq!(count(Lint::FromOverInto, &format!("{turn}\ntrait Into<T> {{ fn into(self) -> T; }}")), 0);
    let peeks = "let a = b.iter().peekable();";
    assert_eq!(count(Lint::UnusedPeekable, &format!("m! {{ fn f(b: Vec<u8>) {{ {peeks} for c in a {{}} }} }}")), 1);
    assert_eq!(count(Lint::UnusedPeekable, &format!("fn f(b: Vec<u8>) {{ m! {{ {peeks} }} for c in a {{}} }}")), 0);
}

/// What a definition and a call write together: a type with a name that the call gives, a path that it gives a statement, and the like.
#[test]
fn what_two_write_together_is_left_to_clippy() {
    let count = |lint, rules: &str, call: &str| found(&[lint], &format!("macro_rules! m {{ {rules} }}\n{call}\n")).len();
    let fields = "{ part_one: u8, part_two: u8, part_three: u8 }";
    assert_eq!(count(Lint::StructFieldNames, &format!("($t:ty) => {{ struct S {fields} }}"), "m!(u8);"), 1);
    assert_eq!(count(Lint::StructFieldNames, &format!("($n:ident) => {{ struct $n {fields} }}"), "m!(S);"), 0);
    let variants = "{ RedColor, BlueColor, GreenColor }";
    assert_eq!(count(Lint::EnumVariantNames, &format!("() => {{ enum E {variants} }}"), "m!();"), 1);
    assert_eq!(count(Lint::EnumVariantNames, &format!("($n:ident) => {{ enum $n {variants} }}"), "m!(E);"), 0);
    assert_eq!(count(Lint::EnumVariantNames, "($v:ident) => { enum E { RedColor, $v, GreenColor } }", "m!(BlueColor);"), 0);
    let error = "pub struct Error; impl std::error::Error for Error {}";
    assert_eq!(count(Lint::ErrorImplError, &format!("() => {{ {error} }}"), "m!();"), 1);
    assert_eq!(count(Lint::ErrorImplError, &format!("() => {{ {error} }}"), "mod std {} m!();"), 0);
    assert_eq!(count(Lint::TupleArrayConversions, "() => { fn f(a: (u8, u8)) { let b = [a.0, a.1]; } }", "m!();"), 1);
    assert_eq!(count(Lint::TupleArrayConversions, "($i:tt) => { fn f(a: [u8; 2]) { let b = (a[0], a[$i]); } }", "m!(1);"), 0);
    assert_eq!(count(Lint::PathStatements, "($a:ident) => { fn f(b: u8) { b; } }", "m!(c);"), 1);
    assert_eq!(count(Lint::PathStatements, "($e:expr) => { fn f() { $e; } }", "const A: u8 = 1; m!(A);"), 0);
    assert_eq!(count(Lint::UselessConcat, "() => { fn f() { let a = concat!(\"a\"); } }", "m!();"), 1);
    assert_eq!(count(Lint::UselessConcat, "($a:literal) => { fn f() { let a = concat!($a); } }", "m!(\"a\");"), 0);
    let compares = |rules: &str, call| {
        count(Lint::FloatCmpConst, &format!("{rules} => {{ const A: f32 = 1.5; fn f(b: f32) -> bool {{ {call} }} }}"), "m!(1.0);")
    };
    assert_eq!(compares("($e:expr)", "b == A"), 1);
    assert_eq!(compares("($e:expr)", "b + $e == A"), 0);
}

/// The parentheses that keep a `$e` in one piece are nobody's, and a definition's own around it aren't the call's.
#[test]
fn double_parentheses_are_those_of_the_call() {
    let of =
        |code: &str| found(&[Lint::DoubleParens], &format!("macro_rules! m {{ ($e:expr) => {{ g(($e)) }} }}\nfn f(a: u8) {{ {code} }}\n"));
    assert_eq!(of("m!(a);"), []);
    assert_eq!(of("m!((a));"), []);
    assert_eq!(of("m!(((a)));").len(), 1);
}

/// `unused_unit` starts with the space before the arrow, as the call has it.
#[test]
fn the_space_before_an_arrow_is_that_of_the_call() {
    let of = |code: &str| found(&[Lint::UnusedUnit], &format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\nm! {{ {code} }}\n"));
    let at = |line, column| vec![(Lint::UnusedUnit, line, column)];
    assert_eq!(of("fn f() -> () {}"), at(2, 12));
    assert_eq!(of("fn f()-> () {}"), at(2, 12));
    assert_eq!(of("fn f() // a\n  -> () {}"), at(2, 17));
    assert_eq!(of("fn f() /* a */ -> () {}"), at(2, 20));
    // The value of a block that the call is the end of isn't there to see.
    assert_eq!(found(&[Lint::UnusedUnit], "macro_rules! m { ($($t:tt)*) => { $($t)* } }\nfn f() { m! { () }; }\n"), []);
}

/// What comes after a call may use what the call names.
#[test]
fn a_name_that_is_used_after_the_call_is_left_alone() {
    let rules = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    for (lint, code) in [
        (Lint::AssertionsOnResultStates, "let r: Result<u8, u8> = g(); assert!(r.is_ok());"),
        (Lint::NeedlessRangeLoop, "for i in 0..v.len() { g(v[i]); }"),
    ] {
        assert_eq!(found(&[lint], &format!("{rules}m! {{ fn f(v: Vec<u8>) {{ {code} }} }}\n")).len(), 1, "{code}");
        assert_eq!(found(&[lint], &format!("{rules}fn f(v: Vec<u8>) {{ m! {{ {code} }} }}\n")), [], "{code}");
    }
}

/// The jump of a macro that the loop calls is in no text of the expansion (#396).
#[test]
fn a_loop_that_a_macro_may_jump_out_of_is_left_alone() {
    let rules = "macro_rules! stop { () => { break }; }\nmacro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    let of = |iterable: &str, body: &str| {
        let text = format!("{rules}m! {{ fn f(a: u8) {{ for x in {iterable} {{ {body} }} }} }}\n");
        found(&[Lint::SingleElementLoop], &text).len()
    };
    assert_eq!(of("&[a]", "g(x); println!(\"{x}\");"), 1);
    assert_eq!(of("&[a]", "if x > 1 { stop!(); }"), 0);
    // One of another file, which isn't known here.
    assert_eq!(of("&[a]", "if x > 1 { crate::other!(); }"), 0);
    assert_eq!(of("&[a]", "vec![stop!()];"), 0);
    // The finding is on the array.
    assert_eq!(of("&[0..a]", "g(x);"), 1);
    assert_eq!(of("&[0..a]", "stop!();"), 0);
    // A jump in a closure isn't the loop's.
    assert_eq!(of("&[a]", "g(|| loop { stop!() });"), 1);
}

/// A call that gives its tokens one by one leaves out the comments between them (#396).
#[test]
fn a_comment_before_an_else_is_read_in_the_file() {
    let of = |code: &str| {
        let text = format!("macro_rules! m {{ ($($t:tt)*) => {{ $($t)* }} }}\nfn f(a: bool) {{ m! {{ {code} }} }}\n");
        found(&[Lint::NeedlessElse], &text).len()
    };
    assert_eq!(of("if a { g() } else {}"), 1);
    assert_eq!(of("/* a */ if a { g(1 / 2) } else {} // b\n"), 1);
    assert_eq!(of("if a { g() } /* why */ else {}"), 0);
    assert_eq!(of("if a { g() } else /* why */ {}"), 0);
    assert_eq!(of("if a { g() } // why\n else {}"), 0);
    assert_eq!(of("if a { g() } else { /* why */ }"), 0);
    assert_eq!(of("{ if a { g() } /* why */ else {} }"), 0);
}

/// How many findings of `lint` a file has with `all!`, which writes what it is given, and `value!`, which takes an expression. The answers in the tests
/// that use it are clippy 1.100.1's (2027-01-01), but for a call after the test module and a glob, where nagz can't tell.
fn beside(lint: Lint, code: &str) -> usize {
    let rules = "macro_rules! all { ($($t:tt)*) => { $($t)* } }\nmacro_rules! value { ($e:expr) => { $e } }\n";
    found(&[lint], &format!("{rules}{code}\n")).len()
}

/// What follows a test module counts, whether the call or the file has it.
#[test]
fn the_items_around_a_call_say_whether_a_test_module_is_last() {
    let of = |before: &str, after: &str| {
        beside(Lint::ItemsAfterTestModule, &format!("{before}\nall! {{ #[cfg(test)] mod tests {{}} fn a() {{}} }}\n{after}"))
    };
    assert_eq!(of("fn b() {}", "fn c() {}"), 1);
    // What a derive writes doesn't count, since clippy 1.101.0.
    assert_eq!(of("", "#[derive(Debug)] struct C;"), 1);
    for after in ["mod c {}", "all! { fn c() {} }", "#[test] fn c() {}"] {
        assert_eq!(of("", after), 0, "{after}");
    }
    assert_eq!(of("#[cfg(test)] mod first {}", ""), 0);
    // In a module of its own there is nothing else.
    assert_eq!(beside(Lint::ItemsAfterTestModule, "all! { mod m { #[cfg(test)] mod tests {} fn a() {} } } mod c {}"), 1);
    let written = "macro_rules! m { ($($i:item)*) => { $($i)* fn b() {} } }\nm! { #[cfg(test)] mod tests {} fn a() {} }";
    assert_eq!(beside(Lint::ItemsAfterTestModule, written), 0);
}

/// What an outer macro's definition writes around a call counts as what the inner one's does, and what the outer call gives is the file's.
#[test]
fn a_call_in_what_another_writes_is_judged_by_who_wrote_what_is_around_it() {
    let rules = "macro_rules! and_more { ($($i:item)*) => { all! { $($i)* } fn more() {} } }
macro_rules! twice { ($($i:item)*) => { and_more! { $($i)* } } }
macro_rules! in_a_module { ($($i:item)*) => { mod a { all! { $($i)* } } } }";
    let of = |lint: Lint, code: &str| beside(lint, &format!("{rules}\n{code}"));
    let tests = "#[cfg(test)] mod tests {} fn after() {}";
    for (code, count) in [
        (format!("and_more! {{ {tests} }}"), 0),
        (format!("twice! {{ {tests} }}"), 0),
        (format!("all! {{ all! {{ {tests} }} fn more() {{}} }}"), 1),
        (format!("in_a_module! {{ {tests} }}"), 1),
        // In a module of its own there is nothing else.
        (format!("and_more! {{ mod m {{ {tests} }} }}"), 1),
    ] {
        assert_eq!(of(Lint::ItemsAfterTestModule, &code), count, "{code}");
    }
    for (code, count) in [
        ("in_a_module! { use core; }", 0),
        ("in_a_module! { mod m { use core; } }", 0),
        ("all! { in_a_module! { use core; } }", 0),
        ("all! { all! { use core; } }", 1),
        ("all! { mod b { all! { use core; } } }", 1),
    ] {
        assert_eq!(of(Lint::SingleComponentPathImports, code), count, "{code}");
    }
}

/// What is after a module that a definition writes around the call isn't after what is in the module (#403).
#[test]
fn a_definition_s_module_between_a_test_module_and_an_item_keeps_them_apart() {
    let rules = "macro_rules! in_a_module { ($($i:item)*) => { mod a { all! { $($i)* } } } }
macro_rules! both { ($($i:item)*) => { in_a_module! { $($i)* } fn more() {} } }
macro_rules! and_a_module { ($($i:item)*) => { in_a_module! { $($i)* } mod z {} } }
macro_rules! after_a_first { ($($i:item)*) => { #[cfg(test)] mod first {} in_a_module! { $($i)* } } }
macro_rules! in_both { ($($i:item)*) => { mod a { all! { $($i)* } fn more() {} } } }
macro_rules! deep { ($($i:item)*) => { mod b { in_a_module! { $($i)* } fn more() {} } fn more() {} } }
macro_rules! in_both_deep { ($($i:item)*) => { mod b { in_both! { $($i)* } } } }";
    let tests = "#[cfg(test)] mod tests {} fn after() {}";
    for (code, count) in [
        (format!("both! {{ {tests} }}"), 1),
        (format!("and_a_module! {{ {tests} }}"), 1),
        (format!("after_a_first! {{ {tests} }}"), 1),
        (format!("deep! {{ {tests} }}"), 1),
        (format!("in_a_module! {{ {tests} }} mod q {{}}"), 1),
        (format!("all! {{ in_a_module! {{ {tests} }} mod q {{}} }}"), 1),
        (format!("in_both! {{ {tests} }}"), 0),
        (format!("in_both_deep! {{ {tests} }}"), 0),
        (format!("all! {{ all! {{ {tests} }} mod q {{}} }}"), 0),
    ] {
        assert_eq!(beside(Lint::ItemsAfterTestModule, &format!("{rules}\n{code}")), count, "{code}");
    }
}

/// rustc has the finding at the first in the file of the test module and the items after it, in whatever order a definition puts them (#403).
#[test]
fn an_item_that_a_definition_moves_after_a_test_module_has_the_finding() {
    let rules = "macro_rules! items { ($($i:item)*) => { $($i)* } }
macro_rules! first_last { ($first:item $($i:item)*) => { $($i)* $first } }
macro_rules! in_a_module { ($($i:item)*) => { mod a { items! { $($i)* } } } }\n";
    let at = |code: &str| {
        let text = format!("{rules}{code}\n");
        let found = found(&[Lint::ItemsAfterTestModule], &text);
        found.iter().map(|&(_, line, column)| (line - 3, column)).collect::<Vec<_>>()
    };
    let tests = "#[cfg(test)]\nmod tests {}";
    assert_eq!(at(&format!("first_last! {{\nfn moved() {{}}\n{tests}\n}}")), [(2, 1)]);
    assert_eq!(at(&format!("first_last! {{\n/// Docs.\n#[inline]\npub fn moved() {{}}\n{tests}\nfn after() {{}}\n}}")), [(4, 1)]);
    // An import is at what it names.
    assert_eq!(at(&format!("first_last! {{\npub\nuse std::fmt;\n{tests}\n}}")), [(3, 5)]);
    // One that the build with tests doesn't have isn't there.
    assert_eq!(at(&format!("first_last! {{\n#[cfg(not(test))]\nfn moved() {{}}\n{tests}\nfn after() {{}}\n}}")), [(5, 1)]);
    // The item is beside a call that gives the test module.
    assert_eq!(at(&format!("first_last! {{\nfn moved() {{}}\nitems! {{\n{tests}\nfn after() {{}}\n}}\n}}")), [(2, 1)]);
    assert_eq!(at(&format!("first_last! {{\nfn moved() {{}}\nin_a_module! {{\n{tests}\nfn after() {{}}\n}}\n}}")), [(5, 1)]);
    assert_eq!(at(&format!("items! {{\nfn before() {{}}\n{tests}\nfn after() {{}}\n}}")), [(4, 1)]);
}

/// An import that the file needs, one in a `pub` module and one in a module of the definition's are no findings.
#[test]
fn an_import_is_judged_in_its_module() {
    let of = |code: &str| beside(Lint::SingleComponentPathImports, code);
    assert_eq!(of("all! { use core; }"), 1);
    assert_eq!(of("mod a { all! { use core; } } mod b { use self::core::fmt; }"), 1);
    assert_eq!(of("all! { use core; } fn f() -> u8 { self::core::primitive::u8::MAX }"), 0);
    assert_eq!(of("all! { use core; } use self::core::fmt;"), 0);
    assert_eq!(of("all! { use core; fn f() -> u8 { self::core::primitive::u8::MAX } }"), 0);
    assert_eq!(of("pub mod a { mod b { all! { use core; } } }"), 0);
    assert_eq!(of("macro_rules! m { ($($t:tt)*) => { mod a { $($t)* } } }\nm! { use core; }"), 0);
    assert_eq!(of("macro_rules! m { ($($t:tt)*) => { mod a { $($t)* } } }\nm! { mod b { use core; } }"), 0);
}

/// Those that are put around a `$e` to keep it in one are nobody's, and a `;` after the call makes its value a statement.
#[test]
fn parentheses_are_those_that_the_call_has() {
    let of = |code: &str| beside(Lint::UnusedParens, &format!("fn f(a: u8) -> u8 {{ {code} }}"));
    assert_eq!(of("value!((a + 1))"), 1);
    assert_eq!(of("value!(a + 1)"), 0);
    assert_eq!(of("value!({ a })"), 0);
    assert_eq!(of("value!((a + 1)); a"), 0);
    assert_eq!(of("all! { let b = 1; (a + b) }; a"), 0);
    assert_eq!(of("all! { let b = 1; (a + b) }"), 1);
    assert_eq!(of("all! { if (a > 1) {} } a"), 1);
    let braces = |code: &str| beside(Lint::UnusedBraces, &format!("fn f(a: u8) {{ {code} }}"));
    assert_eq!(braces("all!({ a });"), 0);
}

/// A trait of the file may have the name of one of std's.
#[test]
fn a_trait_of_the_file_is_not_std_s() {
    let of = |code: &str| beside(Lint::MissingTraitMethods, &format!("struct S;\n{code}"));
    let equal = "all! { impl PartialEq for S { fn eq(&self, _: &S) -> bool { true } } }";
    assert_eq!(of(equal), 1);
    assert_eq!(of(&format!("trait PartialEq {{ fn eq(&self, _: &S) -> bool; }}\n{equal}")), 0);
    assert_eq!(of("all! { impl Eq for S {} }"), 1);
    assert_eq!(of("use other::*;\nall! { impl Eq for S {} }"), 0);
    assert_eq!(of("all! { trait T { fn a() {} } impl T for S {} }"), 1);
}

/// What is before a call may assert the length, so only a function that is all of the call's has findings.
#[test]
fn a_function_that_the_call_gives_is_read_by_itself() {
    let sum = "v[0] + v[1] + v[2]";
    let indices = |code: &str| beside(Lint::MissingAssertsForIndexing, code);
    assert_eq!(indices(&format!("all! {{ fn f(v: &[u8]) -> u8 {{ {sum} }} }}")), 1);
    assert_eq!(indices(&format!("all! {{ fn f(v: &[u8]) -> u8 {{ assert!(v.len() > 2); {sum} }} }}")), 0);
    assert_eq!(indices(&format!("fn f(v: &[u8]) -> u8 {{ assert!(v.len() > 2); value!({sum}) }}")), 0);
    let text = |code: &str| beside(Lint::LiteralStringWithFormattingArgs, code);
    assert_eq!(text("all! { fn f(y: u8) -> &'static str { \"{y}\" } }"), 1);
    assert_eq!(text("all! { fn f(z: u8) -> &'static str { \"{y}\" } }"), 0);
}

/// The lines, the gaps and the comments in what a call gives whole are those of the file.
#[test]
fn the_layout_of_what_a_call_gives_is_the_file_s() {
    let body = "    let _ = 1;\n\n    // a\n".repeat(101);
    assert_eq!(beside(Lint::TooManyLines, &format!("all! {{ fn f() {{\n{body}}} }}")), 1);
    assert_eq!(beside(Lint::TooManyLines, &format!("all! {{ fn f() {{\n{}}} }}", &body[..body.len() / 2])), 0);
    let items = "macro_rules! items { ($($i:item)*) => { $($i)* } }\n";
    assert_eq!(beside(Lint::EmptyLineAfterOuterAttr, &format!("{items}items! {{ #[inline]\n\nfn f() {{}} }}")), 1);
    assert_eq!(beside(Lint::EmptyLineAfterOuterAttr, &format!("{items}items! {{ #[inline]\nfn f() {{}} }}")), 0);
    assert_eq!(beside(Lint::FourForwardSlashes, "all! { mod m {\n//// a\nfn f() {}\n} }"), 1);
    assert_eq!(beside(Lint::SuspiciousElseFormatting, "all! { fn f(a: bool) { if a {} else\n\nif a {} } }"), 1);
    assert_eq!(beside(Lint::SuspiciousElseFormatting, "all! { fn f(a: bool) { if a {} else if a {} } }"), 0);
}

#[test]
fn an_attribute_that_does_nothing_on_a_use_is_found_where_clippy_has_it() {
    let lint = Lint::UselessAttribute;
    let given = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
    assert_eq!(found(&[lint], &format!("{given}m! {{\n    #[allow(foo)]\n    use std::io;\n}}\n")), [(lint, 3, 5)]);
    // The line that has the attribute starts with the call.
    assert_eq!(found(&[lint], &format!("{given}mod a {{ m! {{ #[allow(foo)] use std::io; }} }}\n")), [(lint, 2, 1)]);
    assert_eq!(found(&[lint], &format!("{given}m! {{ #[allow(unused)] use std::io; }}\n")), []);
    // Of the definition's it is the end of the attribute, where another is between that and the call.
    let alone = "macro_rules! m { () => {\n    #[allow(foo)]\n    use std::io;\n} }\n";
    assert_eq!(found(&[lint], &format!("{alone}m!();\n")), []);
    assert_eq!(found(&[lint], &format!("{alone}#[derive(Debug)]\nstruct A;\nm!();\n")), [(lint, 2, 18)]);
    // `#` and the brackets are the definition's, whatever is in them.
    let in_brackets = "macro_rules! m { ($m:meta) => { #[$m] use std::io; } }\n";
    assert_eq!(found(&[lint], &format!("{in_brackets}m!(allow(foo));\n")), []);
}

/// A lint that is off by default is looked for in what a macro writes where an attribute turns it on: on the file, around the call, on what the
/// definition writes, or on the call of another macro in that.
#[test]
fn a_lint_that_only_an_attribute_turns_on_is_found_in_what_a_macro_writes() {
    let lint = Lint::MinIdentChars;
    let on = "#[warn(clippy::min_ident_chars)]";
    let item = "pub fn aa(q: u8) -> u8 { q }";
    for (text, count) in [
        (format!("macro_rules! mm {{ () => {{ {item} }}; }}\nmm!();\n"), 0),
        (format!("#![warn(clippy::min_ident_chars)]\nmacro_rules! mm {{ () => {{ {item} }}; }}\nmm!();\n"), 1),
        (format!("macro_rules! mm {{ () => {{ {item} }}; }}\n{on}\nmod bb {{ mm!(); }}\n"), 1),
        (format!("macro_rules! mm {{ () => {{ {on} {item} }}; }}\nmm!();\n"), 1),
        (format!("macro_rules! ii {{ () => {{ {item} }}; }}\nmacro_rules! oo {{ () => {{ {on} mod cc {{ ii!(); }} }}; }}\noo!();\n"), 1),
    ] {
        let found = lint_source(&text, &Config::default());
        let of_the_macro =
            found.iter().filter(|f| f.lint == lint && text.lines().nth(f.line as usize - 1).is_some_and(|l| l.contains(item)));
        assert_eq!(of_the_macro.count(), count, "{text}");
    }
}

/// These lints are run on what a macro writes, so their [`Lint::gap`] says that they miss only the macros that nagz can't expand (#367).
#[test]
fn a_gap_is_of_the_macros_that_are_not_expanded() {
    for lint in [
        Lint::DebugAssertWithMutCall,
        Lint::ElidableLifetimeNames,
        Lint::LetUnderscoreUntyped,
        Lint::NeedlessLifetimes,
        Lint::OptionOption,
        Lint::SemicolonInsideBlock,
        Lint::SemicolonOutsideBlock,
        Lint::ZeroPtr,
    ] {
        assert_ne!(lint.within(), Within::Nothing, "{}", lint.name());
        assert!(lint.gap().contains("a macro that nagz can't expand writes or gets"), "{}: {}", lint.name(), lint.gap());
    }
}
