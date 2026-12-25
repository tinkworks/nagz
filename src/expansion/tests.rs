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

/// clippy takes the attribute that a definition and a call write together for a proc macro's.
#[test]
fn an_attribute_with_a_given_name_is_no_allow_attribute() {
    let lints = [Lint::AllowAttributes, Lint::AllowAttributesWithoutReason];
    let given = "macro_rules! m { ($(#[$m:meta])* $n:ident) => { $(#[$m])* fn $n() {} }; }\nm!(#[allow(unused)] a);\n";
    assert_eq!(found(&lints, given), []);
    let own = "macro_rules! m { ($n:ident) => { #[allow(unused)] fn $n() {} }; }\nm!(a);\n";
    assert_eq!(found(&lints, own), [(lints[1], 1, 34), (lints[0], 1, 36)]);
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
