//! `print_stdout` and `print_stderr`: a call of one of std's printing macros, which clippy ports (1.100.1) as `write/mod.rs`.

use crate::Lint;

/// The lint and message for the macro `name`, if it is one of std's that print.
pub(crate) fn of(name: &str) -> Option<(Lint, &'static str)> {
    Some(match name {
        "print" => (Lint::PrintStdout, "use of `print!`"),
        "println" => (Lint::PrintStdout, "use of `println!`"),
        "eprint" => (Lint::PrintStderr, "use of `eprint!`"),
        "eprintln" => (Lint::PrintStderr, "use of `eprintln!`"),
        _ => return None,
    })
}

/// Does the macro `name` put its arguments in the code as they are written? Only std's are known to: another macro may
/// drop a call, or give it other spans, and then clippy doesn't see it as a call of the macro itself (the handlers of
/// tokio's `select!` are one).
pub(crate) fn keeps_arguments(name: &str) -> bool {
    matches!(
        name,
        "assert"
            | "assert_eq"
            | "assert_matches"
            | "assert_ne"
            | "dbg"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_matches"
            | "debug_assert_ne"
            | "eprint"
            | "eprintln"
            | "format"
            | "format_args"
            | "matches"
            | "panic"
            | "print"
            | "println"
            | "todo"
            | "try"
            | "unimplemented"
            | "unreachable"
            | "vec"
            | "write"
            | "writeln"
    )
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};

    fn at(config: &Config, text: &str) -> Vec<(Lint, u32)> {
        lint_source(text, config).iter().map(|f| (f.lint, f.column)).collect()
    }

    fn both() -> Config {
        let mut config = Config::default();
        config.set(Lint::PrintStdout, Level::Warn);
        config.set(Lint::PrintStderr, Level::Warn);
        for lint in [Lint::DeadCode, Lint::UnusedImports, Lint::UnusedMacros] {
            config.set(lint, Level::Allow);
        }
        config
    }

    #[test]
    fn a_std_macro_under_another_name_is_still_std_s() {
        let text = "use std::println as say;\nuse core::{eprint as warn};\nfn f() { say!(); warn!(); }";
        assert_eq!(at(&both(), text), [(Lint::PrintStdout, 10), (Lint::PrintStderr, 18)]);
        // Another crate's macro of the name, and a rename of something else.
        assert_eq!(at(&both(), "use mine::println as say;\nfn f() { say!(); }"), []);
        assert_eq!(at(&both(), "use std::io as say;\nfn f() { say!(); }"), []);
        // Another crate's macros by a glob may have the name.
        assert_eq!(at(&both(), "use std::println as p;\nuse other::*;\nfn f() { p!(); }"), []);
        assert_eq!(at(&both(), "use std::println as p;\nuse std::fmt::*;\nfn f() { p!(); }").len(), 1);
        // Where something else in the file has the name, it is not known which is called.
        let text = "mod a { use std::println as p; }\nmod b { macro_rules! p { () => {}; } fn f() { p!(); } }";
        assert_eq!(at(&both(), text), []);
        let text = "use std::format as p;\n#[cfg(any())]\nuse std::println as p;\nfn f() { p!(); }";
        assert_eq!(at(&both(), text), []);
    }

    #[test]
    fn a_comment_of_a_line_may_be_in_a_rename() {
        assert_eq!(at(&both(), "use std::println // c\n  as p;\nfn f() { p!(); }"), [(Lint::PrintStdout, 10)]);
    }

    /// What is found is what clippy 1.100.1 finds (2026-12-25).
    #[test]
    fn a_macro_of_std_under_another_name_is_still_std_s() {
        let lints = |text: &str| at(&both(), text).into_iter().map(|(lint, _)| lint).collect::<Vec<_>>();
        for uses in ["use std as s;", "use ::std as s;", "use core as s;", "use std::{self as s, fmt};", "use {std as s, core::fmt as q};"]
        {
            assert_eq!(at(&both(), &format!("{uses}\nfn f() {{ s::println!(); }}")), [(Lint::PrintStdout, 10)], "{uses}");
        }
        assert_eq!(lints("fn f() { use std as s; { s::eprint!(); } }"), [Lint::PrintStderr]);
        assert_eq!(lints("use std as s;\nmod m { use super::*; fn f() { s::print!(); } }"), [Lint::PrintStdout]);
        // Another module or crate, a module of std's, and a nearer name: most of these don't compile, and none is taken for std's.
        for text in [
            "mod m { use std as s; }\nfn f() { s::println!(); }",
            "use std as s;\nmod m { fn f() { s::println!(); } }",
            "use mine as s;\nfn f() { s::println!(); }",
            "use mine::{self as s};\nfn f() { s::println!(); }",
            "use mine::std as s;\nfn f() { s::println!(); }",
            "use std::fmt as s;\nfn f() { s::println!(); }",
            "use std as s;\nfn f() { s::io::println!(); }",
            "use std as s;\nfn f() { use mine as s; s::println!(); }",
            // One of the two is there, which isn't looked at.
            "#[cfg(a)]\nuse std as s;\n#[cfg(b)]\nuse mine as s;\nfn f() { s::println!(); }",
        ] {
            assert_eq!(lints(text), [], "{text}");
        }
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::DbgMacro, Level::Warn);
        config.set(Lint::Todo, Level::Warn);
        assert_eq!(at(&config, "use std as s;\nfn f() { s::dbg!(); s::todo!(); }"), [(Lint::DbgMacro, 10), (Lint::Todo, 21)]);
    }

    #[test]
    fn each_macro_is_its_lint_s() {
        let text = "fn f() { print!(); println!(); eprint!(); eprintln!(); }";
        assert_eq!(at(&both(), text), [(Lint::PrintStdout, 10), (Lint::PrintStdout, 20), (Lint::PrintStderr, 32), (Lint::PrintStderr, 43)]);
    }

    #[test]
    fn allow_print_in_tests_silences_both_in_test_code() {
        let text = "#[test]\nfn t() { println!(); eprintln!(); }\nfn f() { println!(); }\n#[cfg(test)]\nmod m { fn g() { println!(); } }\n";
        let mut config = both();
        assert_eq!(at(&config, text).len(), 4);
        config.apply_clippy_toml("allow-print-in-tests = true").expect("valid");
        assert_eq!(at(&config, text), [(Lint::PrintStdout, 10)]);
    }

    #[test]
    fn a_macro_of_the_file_s_own_is_not_std_s() {
        let text = "macro_rules! println { () => {} }\nfn f() { println!(); eprintln!(); }\n";
        assert_eq!(at(&both(), text), [(Lint::PrintStderr, 22)]);
        assert_eq!(at(&both(), "fn f() { my::println!(); id!(my::println!()); }"), []);
        // Nor a call in the arguments of a macro that may do what it likes with them, with std's around it or not.
        assert_eq!(at(&both(), "fn f() { id!(println!()); assert!({ id!{ println!() }; true }); }"), []);
        assert_eq!(at(&both(), "fn f() { assert!({ println!(); true }); }"), [(Lint::PrintStdout, 20)]);
    }
}
