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
