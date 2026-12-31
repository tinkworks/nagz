//! Option chains and `OpenOptions`: `map_unwrap_or` and the open-options lints. Ported from clippy's source (rust-clippy at `rust-1.100.0`).
//!
//! clippy asks the compiler for the type of a receiver. The default build has no type engine, so [`ty`] reads it from what is
//! written, and where that doesn't settle it a lint is silent.

pub(super) mod facts;
mod map_unwrap_or;
mod open_options;
mod permissions;
pub(super) mod ty;
mod uses;

use super::{Place, Sink};
use crate::work::metered;
use crate::{Config, Lint};
use ra_ap_syntax::ast::AstNode;
use ra_ap_syntax::{SyntaxKind, SyntaxNode, ast};

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::METHOD_CALL_EXPR)
}

/// Run every lint of this module on `node` itself. `outside` is the macro call whose arguments `node` is in.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if node.kind() != SyntaxKind::METHOD_CALL_EXPR {
        return;
    }
    // The name of the method decides which of them has to look at the call: most calls are of none.
    let Some(name) = node.children().find_map(ast::NameRef::cast) else { return };
    match name.text() {
        "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" => metered("options", || map_unwrap_or::check(node, config, outside, sink)),
        "open" => metered("options", || open_options::check(node, outside, sink)),
        "set_readonly" => metered("options", || permissions::check(node, outside, sink)),
        _ => {}
    }
}

/// Can the identifier `name`, in a macro's arguments, be the method that a lint of this module looks for?
pub(super) fn may_matter(name: &str) -> bool {
    matches!(name, "unwrap_or" | "unwrap_or_else" | "unwrap_or_default" | "open" | "set_readonly")
}

/// Is what `arg` gives, at `node`, of a type that Rust turns into no other where another is expected? A reference may be, and what isn't known.
pub(crate) fn keeps_its_type(node: &SyntaxNode, arg: &ast::Expr) -> bool {
    use ty::Ty;
    matches!(arg, ast::Expr::Literal(_))
        || matches!(
            ty::Cx::new(node, None).expr(arg),
            Ty::Prim | Ty::Option(_) | Ty::Result(_) | Ty::Sure(_) | Ty::String | Ty::Vec(_) | Ty::Keyed(..) | Ty::Adt(_)
        )
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::MapUnwrapOr => {
            "reports only where what is written settles that the receiver of `map` is an `Option` or a `Result`: a literal `Some(..)`, `Ok(..)` or \
             `Err(..)`, a binding or a parameter with a written type or a `let` of such a value, a function or a method of the same file with a \
             written return type, a field of a struct of the same file with a written type, a `get`, `first` or `last` on a slice, a `Vec` or a map \
             of a written type, a `match` or an `if` with such a value in one branch, and the chains of `Option`'s and `Result`'s own methods \
             from those. A receiver of any other type (an iterator's `next()`, a function of another file) is missed, \
             and so is a `Copy` argument that is not a literal, and an `unwrap_or_default` where nothing written says that its value is no `bool`, \
             which clippy leaves to another lint. A function of another file that gets a `&Mutex<T>`, and whose result has a field that the \
             struct `T` has, is taken for one that gives the lock's guard: a finding too many where it gives another type with a field of \
             that name; where it can't tell that the suggestion compiles (a local the receiver used and \
             `unwrap_or` moves, a local that `unwrap_or_else`'s closure and the receiver both use and one may mutate), it is silent"
        }
        Lint::NonsensicalOpenOptions | Lint::SuspiciousOpenOptions => {
            "follows the chain from `OpenOptions::new()` and `File::options()` of std (by the file's `use`s) to `.open(..)`, as clippy does; an \
             `OpenOptions` of tokio, an alias of the type, and one that is made by another function are missed"
        }
        Lint::IneffectiveOpenOptions => {
            "reports a chain that starts at `OpenOptions::new()` or `File::options()` of std, or at a binding or a parameter of the type written \
             as `OpenOptions` or made by those; an `OpenOptions` from another function, an alias of the type and a tokio one are missed"
        }
        Lint::PermissionsSetReadonlyFalse => {
            "reports a `Permissions` that is a binding or a parameter of the written type, or comes from `.permissions()` on a `Metadata` of \
             `fs::metadata(..)`, `File::metadata()` or the like; the `Permissions` of `Path::metadata()` and of any other function are missed"
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::places;
    use crate::Lint;

    #[test]
    fn a_map_of_a_literal_option_is_found_where_the_chain_starts() {
        let src = "fn f() {\n    let a = Some(1)\n        .map(|x| x + 1)\n        .unwrap_or(0);\n}\n";
        assert_eq!(places(Lint::MapUnwrapOr, src), [(2, 13)]);
    }

    use crate::{Config, lint_source};

    fn count(lint: Lint, src: &str) -> usize {
        places(lint, src).len()
    }

    #[test]
    fn map_unwrap_or_is_silent_where_the_receiver_is_not_settled() {
        for src in [
            "fn f(v: Vec<u32>) { v.iter().map(|x| x + 1).unwrap_or(0); }",
            "fn f(v: Vec<u32>) { v.iter().next().map(|x| x + 1).unwrap_or(0); }",
            "fn f() { g().map(|x| x + 1).unwrap_or(0); }",
            "fn f(x: u32) { x.map(|x| x + 1).unwrap_or(0); }",
            "fn f(x: Foo) { x.map(|x| x + 1).unwrap_or(0); }",
            "fn f(x: Option<u32>) { x.map(|x| x + 1).unwrap_or(0, 1); }",
            "fn f(x: Option<u32>) { x.map(|x| x + 1).unwrap_or_default(1); }",
            "fn f(x: Option<u32>) { x.map(|x| x + 1, 2).unwrap_or(0); }",
            "fn f(x: Option<u32>) { x.and_then(|x| Some(x + 1)).unwrap_or(0); }",
            "struct Option<T>(T);\nfn f(x: Option<u32>) { x.map(|x| x + 1).unwrap_or(0); }",
            "macro_rules! m { () => { Some(1) } }\nfn f() { m!().map(|x| x + 1).unwrap_or(0); }",
            // An `Option` where the type is `ignore`'s, and a `Result` where it is std's.
            "use ignore::DirEntry;\nfn f(e: DirEntry) { e.file_type().map(|t| t.is_dir()).unwrap_or(false); }",
            "fn f() { let e = g(); let t = e.file_type(); t.map(|t| t.is_dir()).unwrap_or(false); }",
            "fn f(e: &Foo) -> Vec<u8> { e.file_type().map(g).unwrap_or_default() }",
        ] {
            assert_eq!(count(Lint::MapUnwrapOr, src), 0, "{src}");
        }
    }

    #[test]
    fn map_unwrap_or_is_found_where_the_receiver_is_written() {
        for src in [
            "fn f(x: Option<u32>) { x.map(|x| x + 1).unwrap_or(0); }",
            "fn f(x: &Option<u32>) { x.as_ref().map(|x| x + 1).unwrap_or(0); }",
            "fn f() { let x: Option<u32> = g(); x.map(|x| x + 1).unwrap_or_else(|| 0); }",
            "fn f() { Some(1).filter(|x| *x > 0).map(|x| x + 1).unwrap_or(0); }",
            "fn g() -> Option<u8> { None }\nfn f() { g().map(|x| x + 1).unwrap_or(0); }",
            "fn f() { Ok::<u8, ()>(1).map(|x| x + 1).unwrap_or(0); }",
            "struct S { v: Option<u8> }\nfn f(s: S) { s.v.map(|x| x + 1).unwrap_or(0); }",
            "fn f(v: Vec<u32>) { v.last().map(|x| x + 1).unwrap_or(0); }",
            "fn f(v: &[u32]) { v.get(1).map(|x| x + 1).unwrap_or(0); }",
            "use std::collections::HashMap;\nfn f(m: &HashMap<u8, u8>) { m.get(&1).map(|x| x + 1).unwrap_or(0); }",
        ] {
            assert_eq!(count(Lint::MapUnwrapOr, src), 1, "{src}");
        }
    }

    #[test]
    fn map_unwrap_or_on_a_result_is_found() {
        let src = "fn f(x: Result<u8, ()>) { x.map(|x| x + 1).unwrap_or(0); }";
        assert_eq!(count(Lint::MapUnwrapOr, src), 1);
    }

    #[test]
    fn a_map_with_a_default_is_found_where_its_value_is_no_bool() {
        for (found, src) in [
            (1, "fn f(x: Option<u32>) -> Vec<u8> { x.map(g).unwrap_or_default() }"),
            (1, "fn f(x: Result<u32, ()>) { let _: u32 = x.map(g).unwrap_or_default(); }"),
            (1, "fn f(x: Option<u32>) { x.map(|x| x as u64).unwrap_or_default(); }"),
            (1, "fn f(x: Option<u32>) { x.map(|x| -> u64 { g(x) }).unwrap_or_default(); }"),
            (1, "fn f(x: Option<u32>) { x.as_ref().map(ToString::to_string).unwrap_or_default(); }"),
            (0, "fn f(x: Option<u32>) -> bool { x.map(g).unwrap_or_default() }"),
            (0, "fn f(x: Option<u32>) { x.map(|x| x > 1).unwrap_or_default(); }"),
            // It may be a `bool`, or an alias of it.
            (0, "fn f(x: Option<u32>) { x.map(g).unwrap_or_default(); }"),
            (0, "fn f(x: Option<u32>) -> Flag { x.map(g).unwrap_or_default() }"),
            (0, "type Flag = bool;\nfn f(x: Option<u32>) -> Flag { x.map(g).unwrap_or_default() }"),
            (0, "fn f(x: Option<u32>) -> impl Copy { x.map(g).unwrap_or_default() }"),
            // Not the function's value.
            (0, "fn f(x: Option<u32>) -> u8 { x.map(g).unwrap_or_default(); 1 }"),
            (0, "fn f(x: Option<u32>) -> u8 { let g = |x: Option<u32>| { x.map(h).unwrap_or_default() }; 1 }"),
            // Another type's.
            (0, "fn f(x: Foo) -> Vec<u8> { x.map(g).unwrap_or_default() }"),
        ] {
            assert_eq!(count(Lint::MapUnwrapOr, src), found, "{src}");
        }
    }

    /// `map_or_default` is of Rust 1.98.
    #[test]
    fn a_map_with_a_default_is_silent_before_rust_1_98() {
        for (found, msrv) in [(1, "1.98.0"), (0, "1.97.0")] {
            let src = format!("#![clippy::msrv = \"{msrv}\"]\nfn f(x: Option<u32>) -> Vec<u8> {{ x.map(g).unwrap_or_default() }}");
            assert_eq!(count(Lint::MapUnwrapOr, &src), found, "{msrv}");
        }
    }

    /// What failed clippy in six repositories (#44), whose `lock` is another crate's function.
    #[test]
    fn what_a_lock_guards_is_seen_through_it() {
        let with = |lock: &str, method: &str, chain: &str| {
            format!(
                "{lock}\nuse std::collections::BTreeMap;\nuse std::sync::Mutex;\nstruct Row {{ errors: Vec<String> }}\n\
                 struct Inner {{ rows: BTreeMap<u32, Row> }}\nstruct S {{ inner: Mutex<Inner> }}\n{method}\n\
                 impl S {{ fn f(&self, id: u32) -> Vec<String> {{ {chain}.rows.get(&id).map(|r| r.errors.clone()).unwrap_or_default() }} }}\n"
            )
        };
        let own = "fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap() }";
        for (found, src) in [
            (1, with("use a::clock::lock;", "", "lock(&self.inner)")),
            (1, with("", "", "a::clock::lock(&self.inner)")),
            (1, with("", own, "lock(&self.inner)")),
            (1, with("", "", "self.inner.lock().unwrap()")),
            // A function of the file says what it gives, and nothing says what these do.
            (0, with("", "fn lock(m: &Mutex<Inner>) -> Other { Other }", "lock(&self.inner)")),
            (0, with("use a::lock;", "", "lock(&self)")),
            (0, with("use a::lock;", "", "lock(1, &self.inner)")),
            (0, with("use a::Mutex as Other;", "", "lock(&self.other)")),
        ] {
            assert_eq!(count(Lint::MapUnwrapOr, &src), found, "{src}");
        }
        // The result has a field that what is locked doesn't have.
        let other = with("use a::lock;", "", "lock(&self.inner)").replace(").rows.", ").columns.");
        assert_eq!(count(Lint::MapUnwrapOr, &other), 0);
    }

    #[test]
    fn a_branch_that_is_settled_settles_the_others() {
        for (found, src) in [
            (1, "fn f(x: u8) { let r = match x { 0 => g(), _ => Err(1) }; r.map(|x| x + 1).unwrap_or(0); }"),
            (1, "fn f(x: bool) { let r = if x { g() } else { None }; r.map(|x| x + 1).unwrap_or(0); }"),
            (1, "fn f(x: u8) { let r = { let y = x; Some(y) }; r.map(|x| x + 1).unwrap_or(0); }"),
            (0, "fn f(x: u8) { let r = match x { 0 => g(), _ => h() }; r.map(|x| x + 1).unwrap_or(0); }"),
            (0, "fn f(x: u8) { let r = async { Some(x) }; r.map(|x| x + 1).unwrap_or(0); }"),
        ] {
            assert_eq!(count(Lint::MapUnwrapOr, src), found, "{src}");
        }
    }

    #[test]
    fn map_unwrap_or_follows_the_allow_of_its_place() {
        let src = "#[allow(clippy::map_unwrap_or)]\nfn f(x: Option<u8>) { x.map(|x| x + 1).unwrap_or(0); }";
        assert_eq!(count(Lint::MapUnwrapOr, src), 0);
    }

    #[test]
    fn open_options_are_found() {
        let src = "use std::fs::OpenOptions;\nfn f() {\n    OpenOptions::new().read(true).read(true).open(\"a\");\n}\n";
        assert_eq!(places(Lint::NonsensicalOpenOptions, src), [(3, 35)]);
    }

    #[test]
    fn open_options_of_another_type_are_silent() {
        let src = "use tokio::fs::OpenOptions;\nfn f() {\n    OpenOptions::new().read(true).read(true).open(\"a\");\n}\n";
        assert_eq!(count(Lint::NonsensicalOpenOptions, src), 0);
        let own = "struct OpenOptions;\nimpl OpenOptions { fn new() -> Self { Self } fn read(self, _: bool) -> Self { self } fn open(self, _: &str) {} }\nfn f() { OpenOptions::new().read(true).read(true).open(\"a\"); }";
        assert_eq!(count(Lint::NonsensicalOpenOptions, own), 0);
    }

    #[test]
    fn a_permission_set_to_writable_is_found_and_a_foreign_one_is_not() {
        let src = "use std::fs::Permissions;\nfn f(mut p: Permissions) { p.set_readonly(false); }";
        assert_eq!(count(Lint::PermissionsSetReadonlyFalse, src), 1);
        let by_reference = "use std::fs::Permissions;\nfn f(p: &mut Permissions) { p.set_readonly(false); }";
        assert_eq!(count(Lint::PermissionsSetReadonlyFalse, by_reference), 0);
        let other = "fn f(p: &mut Mine) { p.set_readonly(false); }";
        assert_eq!(count(Lint::PermissionsSetReadonlyFalse, other), 0);
        let readonly = "use std::fs::Permissions;\nfn f(mut p: Permissions) { p.set_readonly(true); }";
        assert_eq!(count(Lint::PermissionsSetReadonlyFalse, readonly), 0);
    }

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: [(&str, Input); 4] = [
            ("calls in one function", |n| format!("fn f(o: Option<u8>) {{ {} }}\n", "o.map(|x| x + 1).unwrap_or(0); ".repeat(n))),
            ("functions that look a binding up", |n| "fn f(o: Option<u8>, a: String) { o.map(|x| x + 1).unwrap_or(0); }\n".repeat(n)),
            ("lets that name the one before", |n| {
                let lets: String = (1..n).map(|i| format!("let a{i} = a{}; ", i - 1)).collect();
                format!("fn f(a0: Option<u8>) {{ {lets} a{}.map(|x| x + 1).unwrap_or(0); }}\n", n - 1)
            }),
            ("items beside a name", |n| {
                format!("{}fn f(o: Option<u8>) {{ o.map(|x| x).unwrap_or(0); }}\n", "struct S;\nfn g() -> Option<u8> { None }\n".repeat(n))
            }),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                crate::work::steps(|| drop(lint_source(&text, &Config::default())))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
