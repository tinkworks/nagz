//! A limit on nesting, so that no text overflows the stack: that aborts the process, and an abort is no answer.
//!
//! The parser recurses for each level that code nests, and so do the walks over its tree. Two things are bounded, and a
//! text past either limit isn't checked, which whoever asked hears of ([`watch`]):
//!
//! - **The parse.** It runs on a stack with room for a level at each token, whatever the text is: what is no Rust can nest
//!   deeper than it looks. Before it, a scan of the bytes refuses a text that could outgrow [`MOST_STACK`]. A worker of
//!   this crate has that room for most files ([`worker`]); any other text gets a thread of its own.
//! - **The walks.** They run on their caller's stack, so a tree with more than [`MOST_NODES`] nodes in each other, or
//!   [`MOST_SCOPES`] lists of items or statements, is refused before anything walks it. `a.b().c()` and `a + b + c` make a
//!   tree as deep as they are long.

use ra_ap_parser::{LexedStr, StrStep, TopEntryPoint};
use ra_ap_syntax::{AstNode, Edition, GreenNode, NodeOrToken, Parse, SourceFile, SyntaxKind, SyntaxNode};
use rowan::{GreenNodeBuilder, GreenNodeData};
use std::cell::Cell;
use std::thread;

/// The most nodes of a tree that may be in each other. In a debug build a walk takes at most 1 KB of stack for one, with
/// every lint on (an `else if`), and a thread has 2 MiB by default.
const MOST_NODES: usize = 1_000;

/// The most lists of items or of statements that may be in each other: `mod a { mod b { .. } }`. What keeps a file's items
/// takes more of the stack for each than other walks do for a node.
const MOST_SCOPES: usize = 128;

/// The most tokens that may follow each other without a `;`, a `,` or a `}`.
const MOST_IN_A_ROW: usize = 10_000;

/// The most `(`, `[`, `{` and `<` that nothing closes, by their bytes alone, so those in strings and comments count: one of
/// 32,121 files of crates.io has 6,457, in a string. The parser's time grows with the square of them.
const MOST_OPEN: usize = 8_000;

/// The longest text that is parsed, in bytes: an `else if a {}` nests without a token that stays open. The longest of 32,121
/// files of crates.io has 7.3 MB.
const LONGEST: usize = 10_000_000;

/// More than the parser takes of the stack for a level: at most 4.7 KB in a debug build (a block in a block) and 1.7 KB
/// in a release build (an `impl Trait(..)` in another), of 40 constructs, each in itself as often as a thread of 2 MiB
/// survives (2026-12-20, Apple M3 Max, `ra_ap_syntax` 0.0.372).
const PER_LEVEL: usize = if cfg!(debug_assertions) { 8 << 10 } else { 3 << 10 };

/// The most stack for a parse. The system gives memory only to the part that is used.
const MOST_STACK: usize = 1 << 30;

/// A text this short is parsed where it is: with a level at each byte it takes 1 MiB.
const SHORT: usize = (1 << 20) / PER_LEVEL;

/// The stack of a [`worker`]: a thread for each parse made a run a third longer.
const ROOM: usize = 128 << 20;

/// What a [`worker`] keeps of its stack for who calls the parser: the walks need less than a thread has by default.
const KEPT: usize = 4 << 20;

thread_local! {
    /// How much of this thread's stack a parse may take: nothing of a thread that this crate didn't start.
    static FREE: Cell<usize> = const { Cell::new(0) };
    /// Whether a text was refused on this thread since [`watch`] began.
    static REFUSED: Cell<bool> = const { Cell::new(false) };
}

/// What `work` answers, and whether it lacks something since a text in it nests too deep.
pub(crate) fn watch<R>(work: impl FnOnce() -> R) -> (R, bool) {
    let before = REFUSED.replace(false);
    let answer = work();
    (answer, REFUSED.replace(before))
}

/// Start `work` on a thread of `scope` that has room to parse most files where it is, or, when the system has no such
/// stack to give, on a usual one.
pub(crate) fn worker<'s, R: Send + 's>(
    scope: &'s thread::Scope<'s, '_>,
    work: impl Fn() -> R + Copy + Send + 's,
) -> thread::ScopedJoinHandle<'s, R> {
    let roomy = move || {
        FREE.set(ROOM - KEPT);
        work()
    };
    thread::Builder::new().stack_size(ROOM).spawn_scoped(scope, roomy).unwrap_or_else(|_| scope.spawn(work))
}

/// The tree of a file's `text`, as edition 2024 reads it; `None` when it nests too deep.
pub(crate) fn tree(text: &str) -> Option<SourceFile> {
    tree_of(text, Edition::Edition2024)
}

/// The tree of a file's `text` in the edition `year` (2015, 2018, 2021 or 2024; a later one is read as 2024), where `gen`,
/// and before 2018 `async`, `await`, `dyn` and `try`, may be names; `None` when it nests too deep.
pub(crate) fn tree_in(text: &str, year: u16) -> Option<SourceFile> {
    tree_of(text, edition(year))
}

/// The tree of `text` without its errors, freed as soon as nothing has it. Dropping a [`Parse`] sends its tree to one thread that frees what
/// it was sent and then sleeps for 100 ms, and until then every tree that the workers made stays: on one GitHub runner the peak of 45 runs on simee
/// with 4 threads was 215 to 325 MB with that and 194 to 205 MB without (2026-12-28, `ru_maxrss`, `--preview all`).
fn tree_of(text: &str, edition: Edition) -> Option<SourceFile> {
    let green = with_room(text, &|| fits(text, green(text, edition), |green| green, drop))?;
    SourceFile::cast(SyntaxNode::new_root(green))
}

/// What [`SourceFile::parse`] makes, less the errors.
fn green(text: &str, edition: Edition) -> GreenNode {
    let lexed = LexedStr::new(edition, text);
    let parsed = TopEntryPoint::SourceFile.parse(&lexed.to_input(edition));
    let mut builder = GreenNodeBuilder::new();
    let kind = |kind: SyntaxKind| rowan::SyntaxKind(kind.into());
    lexed.intersperse_trivia(&parsed, &mut |step| match step {
        StrStep::Token { kind: of, text } => builder.token(kind(of), text),
        StrStep::Enter { kind: of } => builder.start_node(kind(of)),
        StrStep::Exit => builder.finish_node(),
        StrStep::Error { .. } => {}
    });
    builder.finish()
}

/// The parser's edition for the year of a `Cargo.toml`'s `edition`.
pub(crate) fn edition(year: u16) -> Edition {
    match year {
        ..=2015 => Edition::Edition2015,
        2016..=2018 => Edition::Edition2018,
        2019..=2021 => Edition::Edition2021,
        _ => Edition::Edition2024,
    }
}

/// Whether edition `year` parses `text` as edition 2024 does: it has none of the words that are names in one and keywords
/// in the other. What reads a file without its package (its summary, its outline) reads it as 2024.
pub(crate) fn parses_as_2024(text: &str, year: u16) -> bool {
    let words: &[&str] = if year >= 2024 {
        return true;
    } else if year >= 2018 {
        &["gen"]
    } else {
        &["gen", "async", "await", "dyn", "try"]
    };
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii();
    words.iter().all(|word| {
        text.match_indices(word).all(|(at, _)| {
            let before = at.checked_sub(1).and_then(|i| text.as_bytes().get(i)).copied().is_some_and(name);
            let after = text.as_bytes().get(at + word.len()).copied().is_some_and(name);
            before || after
        })
    })
}

/// The parse of `text`, of a macro's arguments and such; `None` when it nests too deep. A file's tree is [`tree_in`]'s.
pub(crate) fn parse(text: &str, edition: Edition) -> Option<Parse<SourceFile>> {
    with_room(text, &|| {
        let parse = SourceFile::parse(text, edition);
        let root = parse.syntax_node();
        // Dropped, a tree this deep would overflow the 2 MiB of the thread that a `Parse` sends it to: its memory is lost.
        fits(text, (parse, root), |(_, root)| root.green(), std::mem::forget).map(|(parse, _)| parse)
    })
}

/// What `parse` makes of `text`, where there is room for it; `None` when it nests too deep.
fn with_room<R: Send>(text: &str, parse: &(dyn Fn() -> Option<R> + Sync)) -> Option<R> {
    let parsed = if text.len() <= SHORT {
        parse()
    } else {
        tokens(text).and_then(|n| match n.saturating_mul(PER_LEVEL) {
            needs if needs <= FREE.get() => parse(),
            needs => with_stack(needs.clamp(2 << 20, MOST_STACK), parse),
        })
    };
    if parsed.is_none() {
        REFUSED.set(true);
    }
    parsed
}

/// What a byte is to [`tokens`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Blank,
    Other,
}

const CLASSES: [Class; 256] = {
    let mut classes = [Class::Other; 256];
    let mut byte = 0;
    while byte < classes.len() {
        let of = byte.to_le_bytes()[0];
        if of.is_ascii_alphanumeric() || of == b'_' || !of.is_ascii() {
            classes[byte] = Class::Word;
        } else if of.is_ascii_whitespace() {
            classes[byte] = Class::Blank;
        }
        byte += 1;
    }
    classes
};

/// At least as many tokens as `text` has; `None` when they may nest so deep that a parse would take too much memory.
fn tokens(text: &str) -> Option<usize> {
    if text.len() > LONGEST {
        return None;
    }
    let (mut tokens, mut row, mut open) = (0usize, 0usize, 0usize);
    // Of the byte before: whether it is in a word, and what it is.
    let (mut in_word, mut last) = (false, 0);
    for byte in text.bytes() {
        // Each file is read by this, and most of its bytes are in a word or blank: those change nothing else.
        let class = CLASSES[usize::from(byte)];
        let goes_on = class == Class::Blank || class == Class::Word && in_word;
        in_word = class == Class::Word;
        if goes_on {
            last = byte;
            continue;
        }
        match byte {
            // Of `<<`, none is open.
            b'<' if last == b'<' => open = open.saturating_sub(1),
            b'(' | b'[' | b'{' | b'<' => open += 1,
            b')' | b']' | b'}' => open = open.saturating_sub(1),
            b'>' if !matches!(last, b'-' | b'=') => open = open.saturating_sub(1),
            _ => {}
        }
        (tokens, row) = (tokens + 1, row + 1);
        if matches!(byte, b';' | b',' | b'}') {
            row = 0;
        }
        last = byte;
        if open > MOST_OPEN || row > MOST_IN_A_ROW {
            return None;
        }
    }
    Some(tokens)
}

/// What `work` answers on a thread with a stack of `size` bytes; `None` when the system has no room for one. A smaller one
/// could overflow.
fn with_stack<R: Send>(size: usize, work: &(dyn Fn() -> Option<R> + Sync)) -> Option<R> {
    thread::scope(|scope| {
        let worker = thread::Builder::new().stack_size(size).spawn_scoped(scope, work).ok()?;
        worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// `parsed`, the parse of `text`, unless the tree that `green` finds in it is too deep: `refuse` gets it then, on the stack that had room for the parse,
/// which takes more than a drop.
fn fits<P>(text: &str, parsed: P, green: impl Fn(&P) -> &GreenNodeData, refuse: impl FnOnce(P)) -> Option<P> {
    // A node takes a byte.
    if text.len() <= MOST_NODES {
        return Some(parsed);
    }
    let scopes = [SyntaxKind::ASSOC_ITEM_LIST, SyntaxKind::ITEM_LIST, SyntaxKind::STMT_LIST].map(u16::from);
    // The nodes around the next one, each with its children to come and how many scopes it is in.
    let mut around = vec![(green(&parsed).children(), 0usize)];
    let (mut deepest, mut most_scopes) = (1, 0);
    while let Some((children, within)) = around.last_mut() {
        let Some(node) = children.find_map(NodeOrToken::into_node) else {
            around.pop();
            continue;
        };
        let within = *within + usize::from(scopes.contains(&node.kind().0));
        around.push((node.children(), within));
        (deepest, most_scopes) = (deepest.max(around.len()), most_scopes.max(within));
        if deepest > MOST_NODES {
            drop(around);
            refuse(parsed);
            return None;
        }
    }
    drop(around);
    (most_scopes <= MOST_SCOPES).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`green`] is written after the parser's own `parse_text` and `build_tree`, which aren't public: a new version may change them.
    #[test]
    fn a_tree_built_here_is_the_parsers_own() {
        let whole = "//! A.\nuse a::{b, c};\nasync fn f<'a>(x: &'a str) -> u8 { g!(x, 1.0.0); if x < 1 { 'b' } else { r#gen } }\n";
        let mut texts: Vec<&str> = (0..=whole.len()).map(|end| &whole[..end]).collect();
        texts.extend([
            "\u{feff}fn f() {}",
            "#!/bin/sh\nfn f() {}",
            "---\na\n---\nfn f() {}",
            "\"",
            "/*",
            "r#\"",
            "}",
            "\0",
            "fn f() { a.0.1 }",
            "gen!{ dyn try }",
        ]);
        for text in texts {
            for edition in [2015, 2018, 2021, 2024].map(edition) {
                assert!(*SourceFile::parse(text, edition).syntax_node().green() == *green(text, edition), "{edition:?}: {text}");
            }
        }
    }
    use crate::crate_lints::lint_alone;
    use crate::modtree::{Inherited, View};
    use crate::source::{Crates, lint_syntax};
    use crate::targets::Builds;
    use crate::{Config, Level, Lint, StdNames, items_at, lint_source, summarize};
    use std::collections::BTreeMap;

    /// Whether `text` is refused, after every lint and every other walk on it, on a thread with three quarters of the stack
    /// that one has by default.
    fn refused(text: String) -> bool {
        let run = move || {
            let mut config = Config::default();
            for &lint in Lint::ALL {
                config.set(lint, Level::Warn);
            }
            let ((), too_deep) = watch(|| {
                let _ = (summarize(&text), items_at(&text, &[(1, 1)]));
                if let Some(file) = tree(&text) {
                    let view = View {
                        above: Inherited::default(),
                        builds: Builds::Both,
                        of_mod: None,
                        of_crate: 0,
                        private: true,
                        open: false,
                        hidden: false,
                        mod_rs: true,
                        host: false,
                        unsure: false,
                        elsewhere: false,
                        below: BTreeMap::new(),
                    };
                    // Some lints are for an older edition, and one is off without a threshold.
                    for edition in [2024, 2021] {
                        (config.edition, config.flow.edition, config.flow.nesting_threshold) = (edition, edition, 1);
                        let _ = lint_syntax(&text, &file, &[Crates::new(&config, vec![view.clone()], true)], &StdNames::default(), &[]);
                    }
                    let _ = lint_alone(&text, &file, &config, &Inherited::default());
                }
            });
            too_deep
        };
        thread::Builder::new().stack_size(3 << 19).spawn(run).expect("a thread").join().expect("no panic")
    }

    /// A way to nest: what is before it, what opens a level, what is in the last one, what closes a level and what is after.
    type Way = (&'static str, &'static str, &'static str, &'static str, &'static str);

    const WAYS: &[Way] = &[
        ("fn f() {", "(", "x.unwrap()", ")", "}"),
        ("fn f() {", "[", "x.unwrap()", "]", "}"),
        ("fn f() {", "{", "x.unwrap()", "}", "}"),
        ("fn f() {", "!", "x.unwrap()", "", "}"),
        ("fn f() {", "-&", "x.unwrap()", "", "}"),
        ("fn f() {", "return ", "x", "", "}"),
        ("fn f() {", "a = ", "x", "", "}"),
        ("fn f() {", "|a| ", "x", "", "}"),
        // The walk of `shadow_*` leaves out a function that binds no name twice.
        ("fn f(a: A) { let a = a; ", "[a; ", "a", "]", "}"),
        ("fn f(a: A) { let a = a; ", "if ", "a", " {}", "}"),
        ("fn f(a: A) { let a = a; ", "match a { a if |a| ", "a", " => a }", "}"),
        ("fn f() {", "match ", "x", "", "}"),
        ("fn f() {", "match {", "x", "} { _ => {} }", "}"),
        ("fn f() {", "if a { ", "x", "}", "}"),
        ("fn f() {", "if a { b } else { ", "b", "}", "}"),
        ("fn f() {", "if { ", "a", "} { b } else { b }", "}"),
        ("fn f() {", "loop { ", "", "}", "}"),
        ("fn f() {", "for i in [", "a", "] { g(i) }", "}"),
        ("fn f() {", "return { ", "()", "}", "}"),
        ("fn f() { a", ".filter(|x| x.is_some()).map(Option::unwrap)", "", "", "}"),
        ("fn f() {", "println!(\"{}\", ", "\"a\"", ")", "}"),
        ("fn f() {", "concat!(", "\"a\"", ")", "}"),
        ("fn f() { matches!(a, ", "&(", "1 | 2", ")", "); }"),
        ("fn f() { let ", "&(ref a, ", "_", ")", " = 1; }"),
        ("fn f() {", "match x { _ => ", "x", "}", "}"),
        ("fn f() {", "for i in 0..3 { ", "a[i];", "}", "}"),
        ("fn f() {", "if a {} else ", "{}", "", "}"),
        ("fn f() { a", ".b()", "", "", "}"),
        ("fn f() { a", " + a", "", "", "}"),
        ("fn f() { a", "?", "", "", "}"),
        ("fn f() { a", " as u8", "", "", "}"),
        ("fn f() {", "a(", "x", ")", "}"),
        ("fn f() { let ", "(", "a", ")", " = 1; }"),
        ("fn f() { let ", "&", "a", "", " = 1; }"),
        ("fn f() {", "vec![", "01", "]", "}"),
        ("fn f() {", "id!(", "x.unwrap()", ")", "}"),
        ("fn f() { id!(x.unwrap()", " + a", "", "", "); }"),
        ("fn f() { assert!(a == 01", " + a", "", "", "); }"),
        ("type A = ", "V<", "u", ">", ";"),
        ("type A = ", "fn() -> ", "u", "", ";"),
        ("type A = ", "impl F(", "u", ")", ";"),
        ("", "mod a {", "pub unsafe fn f() {}", "}", ""),
        ("", "fn f() { impl A { ", "pub unsafe fn f() {}", "} }", ""),
        ("fn f() { unsafe fn g() {}", "{ struct S; ", "", "}", "}"),
        ("", "trait T { fn f() { ", "unsafe impl A {}", "} }", ""),
        ("use ", "a::{", "b", "}", ";"),
        ("use a", "::a", "", "", ";"),
        ("#[cfg(", "all(", "a", ")", ")] mod a;"),
        ("#[cfg_attr(a, ", "cfg_attr(a, ", "allow(b)", ")", ")] mod a;"),
        ("", "/*", "", "*/", ""),
    ];

    fn nested(&(before, opens, inside, closes, after): &Way, times: usize) -> String {
        format!("{before}{}{inside}{}{after}", opens.repeat(times), closes.repeat(times))
    }

    #[test]
    fn no_nesting_overflows_the_stack_and_what_is_refused_is_said() {
        for way in WAYS {
            // Up to the limit, where the walks take the most, and far past it.
            let (mut fits, mut not) = (0, 1_100);
            // A macro's arguments are parsed by the lints.
            let too_deep = |text: &str| if way.0.contains('!') { refused(text.to_string()) } else { tree(text).is_none() };
            while not - fits > 1 {
                let middle = usize::midpoint(fits, not);
                if too_deep(&nested(way, middle)) { not = middle } else { fits = middle }
            }
            assert!(fits >= 60, "{way:?}: {fits} levels are no reason to refuse a file");
            let _ = refused(nested(way, fits));
            for times in [1_100, 20_000] {
                // Comments make no tree.
                assert!(refused(nested(way, times)) || way.1 == "/*", "{way:?}, {times} times");
            }
        }
    }

    /// Text that is no Rust, where the parser goes on from a `;` or a brace: a scan for what ends a level would miss it.
    #[test]
    fn what_is_no_rust_does_not_overflow_the_stack_either() {
        for unit in ["> ; *{} < break a{}", "V< S{}", "|a,b| for<'a>", "try * ~ | |a,b| &", "yield become => #[a]", "( \")\" "] {
            for before in ["fn f() { ", "type A = ", ""] {
                let _ = refused(format!("{before}{}", unit.repeat(2_000)));
            }
        }
        // The most levels that the scan lets through, each way.
        for (unit, times) in [("{;", 7_990), ("(1,", 7_990), ("if a {} else ", 20_000)] {
            let deep = format!("fn f() {{ {}", unit.repeat(times));
            assert!(tokens(&deep).is_some() && tree(&deep).is_none(), "{unit}");
        }
    }

    #[test]
    fn code_that_is_long_and_not_deep_is_not_refused() {
        let table = format!("const A: &[(&str, u8)] = &[\n{}];\n", "    (\"a ( [ {\", 1 << 2),\n".repeat(1_500));
        assert!(!refused(format!("{table}{}", "fn f() { g(a, |b| b + 1); }\n".repeat(2_000))));
    }

    #[test]
    #[should_panic(expected = "nests too deep")]
    fn a_text_that_is_refused_has_no_clean_answer() {
        let _ = lint_source(&"fn f() {".repeat(2_000), &Config::default());
    }

    #[test]
    fn a_refusal_is_heard_by_the_innermost_watch() {
        let deep = "fn f() {".repeat(2_000);
        let (inner, outer) = watch(|| watch(|| tree(&deep).is_none()));
        assert_eq!((inner, outer), ((true, true), false));
        assert_eq!(watch(|| tree("fn f() {}").is_some()), (true, false));
    }
}
