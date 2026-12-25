use crate::crate_lints::tests::found as in_crate;
use crate::work::steps;
use crate::{Cache, Config, Lint, Memory, lint_files, lint_source};
use std::path::PathBuf;

const LINT: Lint = Lint::MacroMetavarsInUnsafe;
const M: &str = "#[macro_export]\nmacro_rules! m {\n    ($x:expr) => { unsafe { f($x) } };\n}\n";
const CALL: &str = "pub fn g() { let _ = m!(1); }\n";

fn lines(files: &[(&str, &str)]) -> Vec<String> {
    in_crate(files, LINT)
}

fn marks(text: &str) -> Vec<String> {
    let mark = format!("//~ {}", LINT.name());
    text.lines().zip(1..).filter(|(l, _)| l.ends_with(&mark)).map(|(_, n)| format!("src/lib.rs:{n}")).collect()
}

/// `scripts/scoreboard.py fixtures` checks the marks against real clippy.
#[test]
fn a_fixture_s_marks_are_what_nagz_finds() {
    let text = include_str!("../../fixtures/seeded/macro_metavars_in_unsafe.rs.txt");
    assert_eq!(lines(&[("src/lib.rs", text)]), marks(text));
    let private = include_str!("../../fixtures/seeded/macro_metavars_in_unsafe_private.rs.txt");
    let options = include_str!("../../fixtures/seeded/macro_metavars_in_unsafe_private.clippy.toml");
    assert_eq!(lines(&[("src/lib.rs", private), ("clippy.toml", options)]), marks(private));
}

#[test]
fn the_message_and_the_place_are_clippy_s() {
    let mut config = Config::with_every_preview();
    config.check_cfg_off = true;
    let found = lint_source(&format!("{M}{CALL}"), &config);
    let ours: Vec<_> = found.iter().filter(|f| f.lint == LINT).map(|f| (f.line, f.column, f.message.as_str())).collect();
    assert_eq!(ours, [(3, 20, "this macro expands metavariables in an unsafe block")]);
}

#[test]
fn a_call_in_another_file_makes_the_finding() {
    let lib = format!("{M}mod a;\n");
    assert_eq!(lines(&[("src/lib.rs", &lib), ("src/a.rs", CALL)]), ["src/lib.rs:3"]);
    assert_eq!(lines(&[("src/lib.rs", &lib), ("src/a.rs", "")]), [""; 0]);
    // The level is the call's, by the module that it is in.
    let allowed = lib.replace("mod a;", "#[allow(clippy::macro_metavars_in_unsafe)]\nmod a;");
    assert_eq!(lines(&[("src/lib.rs", &allowed), ("src/a.rs", CALL)]), [""; 0]);
    // A call that is in no build here doesn't have the level of the first one.
    let off = format!("{M}#[cfg(any())]\nmod a;\npub fn h() {{ let _ = m!(1); }}\n");
    assert_eq!(lines(&[("src/lib.rs", &off), ("src/a.rs", CALL)]), ["src/lib.rs:3"]);
    // A test's call is one too, in the build that has it.
    assert_eq!(lines(&[("src/lib.rs", &format!("{M}#[cfg(test)]\nmod a;\n")), ("src/a.rs", CALL)]), ["src/lib.rs:3"]);
}

#[test]
fn a_file_that_changes_changes_the_answer_of_another() {
    let run = |a: &str, cache: &mut Cache| {
        let files =
            [("Cargo.toml", "[package]\nname = \"a\"\nedition = \"2024\"\n"), ("src/lib.rs", &format!("{M}mod a;\n")), ("src/a.rs", a)];
        let files = Memory::new(files.map(|(p, t)| (PathBuf::from(p), t.as_bytes().to_vec())));
        lint_files(&files, &Config::with_every_preview(), cache, 1).findings.iter().filter(|(_, f)| f.lint == LINT).count()
    };
    let mut cache = Cache::default();
    assert_eq!([run(CALL, &mut cache), run("", &mut cache), run(CALL, &mut cache)], [1, 0, 1]);
}

#[test]
fn a_name_that_may_be_another_macro_s_has_no_finding() {
    for other in [
        "mod b { macro_rules! m { ($x:expr) => { $x }; } }\n",
        "use other::m;\n",
        "use other::{n, m};\n",
        "use crate::n as m;\n",
        "pub macro m($x:expr) { $x }\n",
    ] {
        assert_eq!(lines(&[("src/lib.rs", &format!("{M}{other}{CALL}"))]), [""; 0], "{other}");
    }
    for own in ["pub use m;\n", "use crate::m;\n", "mod b { use super::m; }\n", "use other::n;\n"] {
        assert_eq!(lines(&[("src/lib.rs", &format!("{M}{own}{CALL}"))]), ["src/lib.rs:3"], "{own}");
    }
    assert_eq!(lines(&[("src/lib.rs", &format!("{M}pub fn g() {{ let _ = other::m!(1); }}\n"))]), [""; 0]);
}

/// What `Lint::gap` lists: no finding, where clippy may have one, and never one that clippy hasn't.
#[test]
fn what_is_not_known_has_no_finding() {
    let of = |matches: &str, writes: &str, call: &str| {
        let text = format!("#[macro_export]\nmacro_rules! m {{ ({matches}) => {{ {writes} }}; }}\npub fn g() {{ {call} }}\n");
        lines(&[("src/lib.rs", &text)]).len()
    };
    assert_eq!(of("$x:expr", "unsafe { f($x) }", "let _ = m!(1);"), 1);
    for (matches, writes, call) in [
        // Another macro may put it anywhere.
        ("$x:expr", "{ id!($x); unsafe { f($x) } }", "let _ = m!(1);"),
        ("$x:expr", "unsafe { id!($x) }", "let _ = m!(1);"),
        ("$x:expr", "{ async { $x }; unsafe { f($x) } }", "let _ = m!(1);"),
        ("$x:expr", "{ let _: id!($x) = 1; unsafe { f($x) } }", "let _ = m!(1);"),
        // rustc takes it for a generic argument.
        ("$x:expr", "unsafe { _mm_srli_epi64(a, $x) }", "let _ = m!(1);"),
        ("$x:expr", "unsafe { vshrq_n_u32(a, $x) }", "let _ = m!(1);"),
        ("$x:expr", "unsafe { f($x) }", "let _ = m!(h()?);"),
        ("$x:expr", "unsafe { f($x) }", "let _ = m!(vec![1]);"),
        ("$x:expr", "unsafe { f($x) }", "id!(m!(1));"),
        ("$x:expr", "unsafe { f($x) }", "assert!(m!(1) == 1);"),
        ("$x:expr", "unsafe { #[cfg(windows)] f($x) }", "let _ = m!(1);"),
        ("$x:expr", "#[allow(clippy::all)] unsafe { f($x) }", "let _ = m!(1);"),
        ("$(#[$m:meta])* $x:expr", "unsafe { f($x) }", "let _ = m!(#[cfg(any())] 1);"),
        ("$i:item $x:expr", "{ $i unsafe { f($x) } }", "let _ = m!(fn h() {} 1);"),
        ("$($x:expr),*", "unsafe { f(${count($x)}, $($x),*) }", "let _ = m!(1);"),
        // No Rust, or no call that a rule matches.
        ("$x:expr", "unsafe { f($x }", "let _ = m!(1);"),
        ("$x:expr", "unsafe { f($x) }", "let _ = m!(1 +);"),
        ("$x:expr", "unsafe { f($x) }", "let _ = m!(1, 2);"),
        ("$x:expr", "unsafe { f($y) }", "let _ = m!(1);"),
        ("$x", "unsafe { f($x) }", "let _ = m!(1);"),
        ("$($x:expr)", "unsafe { f($x) }", "let _ = m!(1);"),
        ("$x:expr", "unsafe { f($($x)*) }", "let _ = m!(1);"),
    ] {
        assert_eq!(of(matches, writes, call), 0, "({matches}) => {{ {writes} }}, {call}");
    }
}

/// Each is a body of its own, so what is in it is outside of the `unsafe` block, and a constant that is the argument alone is no part of
/// what the macro writes. As clippy 1.100.1 has it on each.
#[test]
fn a_constant_in_a_type_is_outside_of_the_block() {
    for of in [
        "let _a: [u8; N] = a;",
        "let _a = b as *const [u8; N];",
        "size_of::<[u8; N]>();",
        "let _a = [0; N];",
        "let _c = |_: [u8; N]| 1;",
        "fn q(_: [u8; N]) {}",
        "fn q() -> [u8; N] { [0; 2] }",
        "struct Q([u8; N]);",
        "type Q = [u8; N];",
        "const Q: [u8; N] = [0; 2];",
        "impl T for [u8; N] {}",
        "enum Q { A = N }",
        "unsafe extern \"C\" { fn q(_: *const [u8; N]); }",
        "unsafe extern \"C\" { static Q: [u8; N]; }",
    ] {
        for (length, found) in [("$x + 1", 0), ("{ $x }", 0), ("$x", 1)] {
            let writes = of.replace('N', length);
            let text = format!("#[macro_export]\nmacro_rules! m {{ ($x:expr) => {{{{ {writes} unsafe {{ f($x) }} }}}}; }}\n{CALL}");
            assert_eq!(lines(&[("src/lib.rs", &text)]).len(), found, "{writes}");
        }
    }
    for of in ["f::<{ $x + 1 }>();", "f::<{ $x }>();", "a.f::<{ $x + 1 }>();", "let _ = S::<{ $x + 1 }> {};"] {
        let text = format!("#[macro_export]\nmacro_rules! m {{ ($x:expr) => {{{{ {of} unsafe {{ f($x) }} }}}}; }}\n{CALL}");
        assert_eq!(lines(&[("src/lib.rs", &text)]), [""; 0], "{of}");
    }
}

#[test]
fn no_cut_of_a_macro_or_a_call_makes_it_panic() {
    let text = "#[macro_export]\nmacro_rules! m { (@a $($x:expr => $t:ty),+ $(,)?) => { unsafe { $(h::<$t>(-$x, 'é');)+ } }; ($($r:tt)*) => { unsafe { $($r)* } } }\nfn g() { m!(@a |a, b| a << 1 => Vec<Vec<u8>>, 'x' => &'static str); m!(é..=1.0); assert!(m!(1), \"{}\", 2); }\n";
    for (at, _) in text.char_indices() {
        let _ = lines(&[("src/lib.rs", &text[..at])]);
        let mut without = text.to_string();
        without.remove(at);
        let _ = lines(&[("src/lib.rs", &without)]);
    }
}

#[test]
fn the_work_grows_with_the_calls_and_the_arguments() {
    let config = Config::with_every_preview();
    let work = |text: &str| steps(|| drop(lint_source(text, &config)));
    let calls = |n: usize| format!("{M}pub fn g() {{ {} }}\n", "let _ = m!(1);\n".repeat(n));
    let given = |n: usize| {
        format!("{}pub fn g() {{ m!({}); }}\n", M.replace("$x:expr", "$($x:expr),*").replace("f($x)", "$(f($x);)*"), "1, ".repeat(n) + "1")
    };
    for text in [&calls as &dyn Fn(usize) -> String, &given] {
        let (small, large) = (work(&text(200)), work(&text(400)));
        assert!(large < small * 3, "{small} steps, then {large}");
    }
}
