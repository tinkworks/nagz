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
/// (`src/speed.rs`). Every call of a lint goes through here.
#[cfg(not(test))]
#[inline]
pub(crate) fn metered<R>(_name: &'static str, check: impl FnOnce() -> R) -> R {
    check()
}

#[cfg(test)]
pub(crate) use crate::speed::metered;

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
        let inputs: [(&str, Input); 14] = [
            ("array elements on two lines", |n| format!("const A: &[i32] = &[\n{}];\n", "    a\n    - b,\n".repeat(n))),
            ("macros on one line", |n| format!("fn f() {{ {} }}\n", "assert!(a == 01); ".repeat(n))),
            ("strings in one macro", |n| format!("fn f() {{ println!(\"\"{}); }}\n", r#", "\0331""#.repeat(n))),
            ("named arguments", |n| format!("fn f() {{ println!(\"\"{}); }}\n", ", a = b = c".repeat(n))),
            ("arguments of one call", |n| format!("fn f() {{ g({}); }}\n", "((a)), ".repeat(n))),
            ("findings in one documented item", |n| format!("{}fn f() {{ {} }}\n", "/// a\n".repeat(n), "g((a)); ".repeat(n))),
            ("loops beside macros in one function", |n| {
                format!("fn f() {{ {} }}\n", "macro_rules! q { () => {} } for i in 0..3 { q!(); println!(\"{}\", a[i]); } ".repeat(n))
            }),
            ("doc comments with a tab", |n| format!("{}fn f() {{}}\n", "/// a\tb\n".repeat(n))),
            ("items on one line under a comment of four slashes", |n| format!("//// c\n{}\n", "fn f() {} ".repeat(n))),
            ("attributes of one item", |n| format!("{}fn f() {{}}\n", "#[allow(dead_code)]\n#[inline]\n".repeat(n))),
            ("footnotes in one doc", |n| format!("{}fn f() {{}}\n", "/// a[^1]\n".repeat(n))),
            ("code blocks in one doc", |n| format!("{}fn f() {{}}\n", "/// ```\n/// fn main() {{}}\n/// ```\n".repeat(n))),
            ("a cfg in a cfg", |n| format!("#[cfg({}unix{})]\nfn f() {{}}\n", "all(".repeat(n), ")".repeat(n))),
            ("invisible characters in one macro", |n| format!("fn f() {{ println!(\"\"{}); }}\n", ", \"\u{200B}\"".repeat(n))),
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
}
