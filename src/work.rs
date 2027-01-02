//! A count of the steps of the loops that could grow with the square of a file's size, so that a test can compare two
//! sizes without a clock. Outside the tests it is nothing.

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Add `n` steps.
#[inline]
pub(crate) fn step(n: usize) {
    #[cfg(test)]
    STEPS.set(STEPS.get() + n);
    #[cfg(not(test))]
    let _ = n;
}

/// `items`, each of which is a step.
#[inline]
pub(crate) fn counted<I: Iterator>(items: I) -> impl Iterator<Item = I::Item> {
    items.inspect(|_| step(1))
}

/// Run `check`, one lint's or that of a few that look together, so that the speed guard can say what `name` costs
/// (`src/speed.rs`). Every call of a lint goes through here, and what it finds is reported in `check` ([`found`]).
#[cfg(not(test))]
#[inline]
pub(crate) fn metered<R>(_name: &'static str, check: impl FnOnce() -> R) -> R {
    check()
}

/// `lint` has a finding, before its level is asked, so that the speed guard can say which meter was open: that of the lint, or
/// what the lint costs would count for something else.
#[cfg(not(test))]
#[inline]
pub(crate) fn found(_lint: crate::Lint) {}

#[cfg(test)]
pub(crate) use crate::speed::{found, metered};

/// Run `run` on a worker that the thread `counting` says counts, so that the speed guard can add what it counted
/// there to that thread's counts ([`carried`]): its counter is per thread.
#[cfg(not(test))]
#[inline]
pub(crate) fn carry<R>(_counting: Counting, run: impl FnOnce() -> R) -> (R, Carried) {
    (run(), Carried)
}

/// Whether this thread counts the work of the speed guard.
#[cfg(not(test))]
#[inline]
pub(crate) fn counting() -> Counting {
    Counting
}

/// What a worker counted, added here.
#[cfg(not(test))]
#[inline]
pub(crate) fn carried(_counted: Carried) {}

#[cfg(not(test))]
#[derive(Clone, Copy)]
pub(crate) struct Counting;

#[cfg(not(test))]
pub(crate) struct Carried;

#[cfg(test)]
pub(crate) use crate::speed::{carried, carry, counting};

/// The steps that `work` takes on this thread.
#[cfg(test)]
pub(crate) fn steps(work: impl FnOnce()) -> usize {
    let before = STEPS.get();
    work();
    STEPS.get() - before
}

#[cfg(test)]
mod tests {
    use super::steps;
    use crate::{Config, lint_source};

    /// Each input has one thing `n` times. With four times as many, the steps grow by about four: by sixteen if each
    /// looks at all the others.
    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let inputs: &[(&str, Input)] = &[
            ("array elements on two lines", |n| format!("const A: &[i32] = &[\n{}];\n", "    a\n    - b,\n".repeat(n))),
            ("macros on one line", |n| format!("fn f() {{ {} }}\n", "assert!(a == 01); ".repeat(n))),
            ("strings in one macro", |n| format!("fn f() {{ println!(\"\"{}); }}\n", r#", "\0331""#.repeat(n))),
            ("named arguments", |n| format!("fn f() {{ println!(\"\"{}); }}\n", ", a = b = c".repeat(n))),
            ("arguments of one call", |n| format!("fn f() {{ g({}); }}\n", "((a)), ".repeat(n))),
            ("findings in one documented item", |n| format!("{}fn f() {{ {} }}\n", "/// a\n".repeat(n), "g((a)); ".repeat(n))),
            ("loops beside macros in one function", |n| {
                format!("fn f() {{ {} }}\n", "macro_rules! q { () => {} } for i in 0..3 { q!(); println!(\"{}\", a[i]); } ".repeat(n))
            }),
            ("loops over one element that call a macro in one function", |n| {
                format!("fn f() {{ {} }}\n", "macro_rules! q { () => {} } for i in [0] { q!(); } ".repeat(n))
            }),
            ("loops over calls in functions that return unit", |n| {
                (0..n).map(|i| format!("pub fn f{i}() -> () {{ for x in g({i}) {{}} }}\n")).collect()
            }),
            ("async functions that a call each writes", |n| {
                let rule = "macro_rules! m { ($($t:tt)*) => { $($t)* } }\n";
                format!(
                    "#![warn(clippy::unused_async)]\n{rule}{}",
                    (0..n).map(|i| format!("m! {{ async fn f{i}() {{}} }}\n")).collect::<String>()
                )
            }),
            ("doc comments with a tab", |n| format!("{}fn f() {{}}\n", "/// a\tb\n".repeat(n))),
            ("items on one line under a comment of four slashes", |n| format!("//// c\n{}\n", "fn f() {} ".repeat(n))),
            ("attributes of one item", |n| format!("{}fn f() {{}}\n", "#[allow(dead_code)]\n#[inline]\n".repeat(n))),
            ("footnotes in one doc", |n| format!("{}fn f() {{}}\n", "/// a[^1]\n".repeat(n))),
            ("code blocks in one doc", |n| format!("{}fn f() {{}}\n", "/// ```\n/// fn main() {{}}\n/// ```\n".repeat(n))),
            ("a cfg in a cfg", |n| format!("#[cfg({}unix{})]\nfn f() {{}}\n", "all(".repeat(n), ")".repeat(n))),
            ("invisible characters in one macro", |n| format!("fn f() {{ println!(\"\"{}); }}\n", ", \"\u{200B}\"".repeat(n))),
            ("globs of modules, each used", |n| {
                (0..n).map(|i| format!("mod a{i} {{ pub fn f{i}() {{}} }}\nuse a{i}::*;\nfn g{i}() {{ f{i}() }}\n")).collect()
            }),
            ("globs of one module", |n| {
                format!("mod a {{ {} }}\n{}", "pub fn f() {} ".repeat(n), "use a::*;\nfn g() { h().i() }\n".repeat(n))
            }),
            ("modules with a glob of the one around them", |n| "mod a { use super::*; fn f() { b() } }\nfn c() {}\n".repeat(n)),
            ("globs beside types that they may give", |n| {
                (0..n).map(|i| format!("use a{i}::*;\nstruct S{i} {{ b: Box<T{i}> }}\n")).collect()
            }),
            ("imports of one name beside its uses", |n| "use std::vec::Vec as V;\nstruct S { b: Box<V<u8>> }\n".repeat(n)),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &Config::default())))
            });
            assert!(small > 0, "{name}: nothing is counted");
            assert!(large < small * 6, "{name}: {small} steps, then {large}");
        }
    }

    /// Seven modules or imports, each of which leads to the one before it `n` times. Twice as often is about twice the steps: if each
    /// way were followed by itself, it would be about 2 to the power of seven times as many.
    #[test]
    fn ways_that_meet_again_are_followed_once() {
        type Input = fn(usize) -> String;
        fn layers(one: impl Fn(usize) -> String) -> String {
            (1..=7).map(one).collect()
        }
        let globs = |n: usize| {
            let layer = |i: usize| format!("mod l{i} {{ {} }}\n", format!("pub use super::l{}::*; ", i - 1).repeat(n));
            format!("mod l0 {{ pub fn f() {{}} }}\n{}use l7::*;\nfn g() {{ f() }}\n", layers(layer))
        };
        let supers = |n: usize| {
            let layer = |i: usize| format!("mod l{i} {{ {}", "use super::*; ".repeat(n));
            format!("{}struct S; impl Wake for S {{}} {}", layers(layer), "}".repeat(7))
        };
        let imports = |n: usize| {
            let layer = |i: usize| format!("use n{}::a as n{i};\n", i - 1).repeat(n);
            format!("{}struct S {{ b: Box<n7> }}\n", layers(layer))
        };
        let inputs: &[(&str, Input)] = &[("globs", globs), ("globs of the module around", supers), ("imports", imports)];
        for (name, input) in inputs {
            let [small, large] = [2, 4].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &Config::default())))
            });
            assert!(large < small * 3, "{name}: {small} steps, then {large}");
        }
    }

    /// The issue's shape, `pub fn fN() -> () { for x in g(N) {} }` 8,000 times: the names of the file's `-> !` functions are
    /// found once, so the steps are about 22 for each function (measured 176,002), where each loop walking the file took 8,000 times that.
    /// With the lints of batch 12 they are 48 for each (384,003, and 768,003 for 16,000 functions: they grow with the file).
    /// With those of #61's batch 22, #103 and #43 they are 60 (480,001, and 960,001 for 16,000 functions).
    /// They are 73 since the children that a node's attributes are looked for among count too (584,001, and 1,168,001 for 16,000 functions).
    #[test]
    fn loops_in_unit_functions_do_not_walk_the_file_each() {
        let text: String = (0..8000).map(|i| format!("pub fn f{i}() -> () {{ for x in g({i}) {{}} }}\n")).collect();
        let n = steps(|| drop(lint_source(&text, &Config::default())));
        assert!(n < 8000 * 88, "{n} steps for 8000 functions");
    }
}
