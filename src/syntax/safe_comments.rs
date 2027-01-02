//! `unnecessary_safety_comment` of clippy's `restriction` group: a `// SAFETY:` comment above code with nothing `unsafe` in it.
//!
//! Ported from `undocumented_unsafe_blocks.rs` in clippy (rust-clippy at `rust-1.100.0`), which has `undocumented_unsafe_blocks` too: what counts as a
//! comment above something is the same for both ([`super::blocks::unsafe_comments`]).

use super::arguments::{OwnMacros, is_known_std};
use super::blocks::unsafe_comments::{Floor, Text, after_previous_item, floor_in_a_file, is_attribute};
use super::constructs::is_checked;
use super::idioms::peel_parens;
use super::scan::{file_number, is_the_root, wanted};
use super::{Place, Sink, bare};
use crate::config::Loaded;
use crate::source::head_start;
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode};
use ra_ap_syntax::{GreenNode, NodeOrToken, SyntaxKind, SyntaxNode, TextRange, TextSize};
use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::UnnecessarySafetyComment];

const LINT: Lint = Lint::UnnecessarySafetyComment;

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(kind, K::EXPR_STMT | K::LET_STMT | K::STMT_LIST | K::AWAIT_EXPR | K::FOR_EXPR | K::WHILE_EXPR) || described(kind).is_some()
}

/// What clippy calls an item of the kind `kind`.
fn described(kind: SyntaxKind) -> Option<&'static str> {
    use SyntaxKind as K;
    Some(match kind {
        K::CONST => "constant",
        K::ENUM => "enum",
        K::EXTERN_BLOCK => "foreign module",
        K::EXTERN_CRATE => "extern crate",
        K::FN => "function",
        K::IMPL => "impl",
        K::MACRO_DEF | K::MACRO_RULES => "macro",
        K::MODULE => "module",
        K::STATIC => "static",
        K::STRUCT => "struct",
        K::TRAIT => "trait",
        K::TYPE_ALIAS => "type alias",
        K::UNION => "union",
        K::USE => "import",
        _ => return None,
    })
}

/// Run the lint on `node`. Not in the arguments of a macro, where the text above isn't the file's.
pub(super) fn check(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !wants(node.kind()) || !wanted(LINT) || outside.is_some() || own.is_within() {
        return;
    }
    // Most files have no such comment, and most code is under none.
    let lines = lines_below_one(node);
    if lines.0.is_empty() {
        return;
    }
    let found = match node.kind() {
        SyntaxKind::AWAIT_EXPR | SyntaxKind::FOR_EXPR | SyntaxKind::WHILE_EXPR => written_anew(node, config, own, &lines),
        _ => above(node, config, own, &lines),
    };
    if let Some((at, start, what)) = found
        && is_checked(&at, config, outside)
    {
        sink(LINT, &at, start, format!("{what} has unnecessary safety comment").into());
    }
}

/// The statement, the expression that ends a block, or the item that `node` is or has, where it starts and what clippy calls it, if it is under a safety
/// comment that it has no need of.
fn above(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, lines: &Lines) -> Option<(SyntaxNode, TextSize, &'static str)> {
    let (at, what) = match node.kind() {
        SyntaxKind::EXPR_STMT | SyntaxKind::LET_STMT => (node.clone(), "statement"),
        SyntaxKind::STMT_LIST => {
            let tail = ast::StmtList::cast(node.clone())?.tail_expr().filter(|t| is_seen_as_a_tail(t, config))?;
            (tail.syntax().clone(), "expression")
        }
        kind => (node.clone(), described(kind)?),
    };
    let start = head_start(&at);
    let line = lines.line_of(start)?;
    let is_item = ast::Item::can_cast(at.kind());
    let floor = match what {
        _ if is_item => floor_of(&at, config),
        "expression" if is_a_for(&at) => Some(FIRST_LINE),
        _ => block_floor(&at),
    }?;
    if !has_comment_above(&at, config, line, &floor) {
        return None;
    }
    let is_safe = if is_item { is_a_safe_item(&at, own) } else { !is_in_an_unsafe_block(&at) && is_safe_code(&at, own) };
    is_safe.then_some((at, start, what))
}

/// [`above`] for the `for`, the `while` or the `.await` that `node` is. The compiler writes each as blocks with statements of their own, all at the place of the
/// keyword, in which clippy finds nothing `unsafe`, whatever the code has. It looks above them as far as the first line of the first file that it has loaded
/// ([`is_first`]).
fn written_anew(node: &SyntaxNode, config: &Config, own: &OwnMacros<'_>, lines: &Lines) -> Option<(SyntaxNode, TextSize, &'static str)> {
    if !is_first(config) {
        return None;
    }
    let start = match ast::AwaitExpr::cast(node.clone()) {
        Some(this) => this.await_token()?.text_range().start(),
        None => head_start(node),
    };
    let line = lines.line_of(start)?;
    if is_in_an_unsafe_block(node) || !has_comment_above(node, config, line, &FIRST_LINE) {
        return None;
    }
    // What it is the whole of may have a finding there.
    let has_one = node.parent().and_then(|p| above(&p, config, own, lines)).is_some_and(|(_, at, _)| at == start);
    (!has_one).then(|| (node.clone(), start, "statement"))
}

/// What is above is looked for from the second line of the file.
const FIRST_LINE: Floor = Floor::At(TextSize::new(0));

/// Is the file the first that clippy has loaded: the root of a crate, with no `clippy.toml`?
fn is_first(config: &Config) -> bool {
    is_the_root() && config.loaded == Loaded::Nothing
}

/// Is there a safety comment right above the line that starts at `line`, below `floor`? `node` is in the file.
fn has_comment_above(node: &SyntaxNode, config: &Config, line: TextSize, floor: &Floor) -> bool {
    let Some(root) = node.ancestors().last() else { return false };
    Text { root, accept_attributes: config.accept_comment_above_attributes }.has_comment_above(line, floor)
}

/// Does clippy look above `tail`, the last expression of a block? The compiler writes a `for` and a range anew, with no place that clippy can find the text of: it
/// takes the first file that it has loaded for that of a `for`, and so finds one there alone ([`is_first`]).
fn is_seen_as_a_tail(tail: &ast::Expr, config: &Config) -> bool {
    match peel_parens(tail.clone()) {
        Some(ast::Expr::RangeExpr(_)) | None => false,
        Some(ast::Expr::ForExpr(_)) => is_first(config),
        Some(_) => true,
    }
}

/// Is the expression `node` a `for`, in parentheses or not?
fn is_a_for(node: &SyntaxNode) -> bool {
    ast::Expr::cast(node.clone()).and_then(peel_parens).is_some_and(|e| matches!(e, ast::Expr::ForExpr(_)))
}

/// The lines of a file that a safety comment may be right above, in their order: where each starts and ends.
#[derive(Default)]
struct Lines(Vec<TextRange>);

impl Lines {
    /// Where the line starts that `at` is on, if it is one of them.
    fn line_of(&self, at: TextSize) -> Option<TextSize> {
        let line = self.0.get(self.0.partition_point(|l| l.end() <= at))?;
        line.contains(at).then(|| line.start())
    }

    /// Those of the file `root`: below each such comment the first line that has something but another comment or an attribute. [`Text`] says whether it is
    /// above that line for sure.
    fn of(root: &SyntaxNode) -> Lines {
        let ends = ends_of_comments(root.green());
        if ends.is_empty() {
            return Lines::default();
        }
        // The text is made only of a file that has one.
        let text = root.text().to_string();
        let mut out: Vec<TextRange> = Vec::new();
        for end in ends {
            // What is after the comment on its line isn't above anything.
            let Some(below) = text[end..].find('\n').map(|at| end + at + 1) else { break };
            // The comment before this one may be above the same.
            if out.last().is_some_and(|l| usize::from(l.start()) >= below) {
                continue;
            }
            let mut start = below;
            for line in text[below..].split_inclusive('\n') {
                step(1);
                let trimmed = line.trim();
                if !(trimmed.is_empty() || trimmed.starts_with("//") || is_attribute(trimmed)) {
                    let place = TextSize::try_from(start).unwrap_or_default();
                    out.push(TextRange::at(place, TextSize::of(line)));
                    break;
                }
                start += line.len();
            }
        }
        Lines(out)
    }
}

/// Where the comments of the tree `root` end that have a `SAFETY:` in them, in bytes. It reads the green tree and makes no node.
fn ends_of_comments(root: &<GreenNode as Deref>::Target) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut stack = vec![root.children()];
    while let Some(children) = stack.last_mut() {
        match children.next() {
            Some(NodeOrToken::Node(inner)) => stack.push(inner.children()),
            Some(NodeOrToken::Token(token)) => {
                at += token.text().len();
                // A doc comment has tokens of another kind.
                let is_a_comment = token.text().starts_with("//") || token.text().starts_with("/*");
                if is_a_comment && token.text().as_bytes().windows(7).any(|w| w.eq_ignore_ascii_case(b"SAFETY:")) {
                    out.push(at);
                }
            }
            None => _ = stack.pop(),
        }
    }
    out
}

/// [`Lines::of`] the file that `node` is in, read once.
fn lines_below_one(node: &SyntaxNode) -> Rc<Lines> {
    thread_local! {
        static LAST: RefCell<Option<(u64, Rc<Lines>)>> = const { RefCell::new(None) };
    }
    let file = file_number();
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((known, lines)) = last.as_ref()
            && *known == file
        {
            return Rc::clone(lines);
        }
        let lines = Rc::new(node.ancestors().last().map_or_default(|root| Lines::of(&root)));
        *last = Some((file, Rc::clone(&lines)));
        lines
    })
}

/// Where the text starts that a comment above the item `item` is in. `None` for one of a trait or an `impl`, which clippy doesn't look at, and where
/// [`floor_in_a_file`] has none.
fn floor_of(item: &SyntaxNode, config: &Config) -> Option<Floor> {
    let parent = item.parent()?;
    match parent.kind() {
        SyntaxKind::SOURCE_FILE => floor_in_a_file(item, config),
        SyntaxKind::ITEM_LIST => Some(after_previous_item(item, &parent, config)),
        SyntaxKind::STMT_LIST => block_floor(item),
        _ => None,
    }
}

/// The start of the block that `node` is directly in.
fn block_floor(node: &SyntaxNode) -> Option<Floor> {
    let block = node.parent().filter(|l| l.kind() == SyntaxKind::STMT_LIST)?.parent()?;
    Some(Floor::At(head_start(&block)))
}

/// Is `node` in an `unsafe` block, however far out that is?
fn is_in_an_unsafe_block(node: &SyntaxNode) -> bool {
    counted(node.ancestors().skip(1)).filter_map(ast::BlockExpr::cast).any(|b| b.unsafe_token().is_some())
}

/// Has the item `item` nothing that a safety comment is for: is it no `impl` of an `unsafe` trait, no `impl` without a trait, and no constant that is an `unsafe`
/// block?
fn is_a_safe_item(item: &SyntaxNode, own: &OwnMacros<'_>) -> bool {
    let value = match item.kind() {
        SyntaxKind::IMPL => {
            return ast::Impl::cast(item.clone()).is_some_and(|i| i.for_token().is_some() && i.unsafe_token().is_none());
        }
        SyntaxKind::CONST => ast::Const::cast(item.clone()).and_then(|c| c.body()),
        SyntaxKind::STATIC => ast::Static::cast(item.clone()).and_then(|s| s.body()),
        _ => return true,
    };
    match value.and_then(peel_parens) {
        Some(ast::Expr::BlockExpr(block)) => block.unsafe_token().is_none(),
        Some(ast::Expr::MacroExpr(call)) => call.macro_call().is_some_and(|call| is_known_std(&call, own)),
        Some(_) => true,
        None => false,
    }
}

/// Is there no `unsafe` block in the statement or the expression `node`, where clippy looks for one: not in another block, which has statements of its own? What a
/// macro that isn't known writes may be one.
fn is_safe_code(node: &SyntaxNode, own: &OwnMacros<'_>) -> bool {
    use SyntaxKind as K;
    let first = match node.kind() {
        K::EXPR_STMT => ast::ExprStmt::cast(node.clone()).and_then(|s| s.expr()),
        K::LET_STMT => ast::LetStmt::cast(node.clone()).and_then(|s| s.initializer()),
        _ => ast::Expr::cast(node.clone()),
    };
    // A statement that is a macro's call as a whole is one of its expansion.
    let Some(first) = first.filter(|e| node.kind() == K::LET_STMT || !matches!(e, ast::Expr::MacroExpr(_))) else { return false };
    let mut stack = vec![first.syntax().clone()];
    while let Some(at) = stack.pop() {
        step(1);
        match at.kind() {
            K::BLOCK_EXPR => {
                if ast::BlockExpr::cast(at).is_some_and(|b| b.unsafe_token().is_some()) {
                    return false;
                }
            }
            K::MACRO_CALL => {
                if !ast::MacroCall::cast(at).is_some_and(|call| writes_nothing_unsafe(&call, own)) {
                    return false;
                }
            }
            // The body of a `loop` is no block of its own to clippy.
            K::LOOP_EXPR => {
                let body = at.children().find(|n| n.kind() == K::BLOCK_EXPR);
                stack.extend(body.into_iter().flat_map(|b| b.children()).flat_map(|list| list.children()));
            }
            kind if kind == K::ATTR || ast::Item::can_cast(kind) || ast::Pat::can_cast(kind) || ast::Type::can_cast(kind) => {}
            _ => stack.extend(at.children()),
        }
    }
    true
}

/// Is `call` of a macro of std's, with no `unsafe` in its arguments and no other macro that may write one?
fn writes_nothing_unsafe(call: &ast::MacroCall, own: &OwnMacros<'_>) -> bool {
    if !is_known_std(call, own) {
        return false;
    }
    let name = call.path().and_then(|p| p.segment()?.name_ref());
    // Clippy finds nothing in their arguments: those are in a block that the macro writes.
    if name.is_some_and(|n| matches!(bare(n.text()), "format" | "format_args")) {
        return true;
    }
    let Some(tree) = call.token_tree() else { return false };
    let mut last = [SyntaxKind::EOF; 2];
    for token in counted(tree.syntax().descendants_with_tokens()).filter_map(NodeOrToken::into_token).filter(|t| !t.kind().is_trivia()) {
        let kind = token.kind();
        let opens = matches!(kind, SyntaxKind::L_BRACK | SyntaxKind::L_CURLY | SyntaxKind::L_PAREN);
        if kind == SyntaxKind::UNSAFE_KW || (opens && last == [SyntaxKind::IDENT, SyntaxKind::BANG]) {
            return false;
        }
        last = [last[1], kind];
    }
    true
}

/// What the lint gets wrong ([`Lint::gap`]).
pub(crate) const GAP: &str = "the first item of a file that a `mod` loads has no finding, as clippy gives it none, and neither has one of a file that nagz doesn't see loaded; the body of an `async` function, whose `{` clippy has \
     a finding on in the root of a crate without a `clippy.toml`, is no statement here; a statement \
     with the call of a macro in it that isn't std's, or that has `unsafe` or another macro's call in its arguments, is left alone, as the macro may write an `unsafe` block; so is code that a macro writes or that is in a macro's \
     arguments, and code under a `cfg` that nagz can't tell to be on here; a macro's call that writes no item is taken for the one before the next, and so is an item that one build alone has";

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places};
    use crate::Lint;
    use crate::work::steps;
    use crate::{Config, Level, lint_source};

    const LINT: Lint = Lint::UnnecessarySafetyComment;

    // The answers in these tests are clippy 1.100.1's (2026-12-31).

    /// Is there a finding on the statement `text`, with a safety comment above it and a `clippy.toml`?
    fn is_found(text: &str) -> bool {
        let mut config = Config::default();
        config.set(LINT, Level::Warn);
        // Without one the root of a crate has findings on what rustc writes anew.
        config.apply_clippy_toml("\n").expect("a valid file");
        lint_source(&format!("fn f() {{\n    // SAFETY: a\n    {text}\n    g();\n}}\n"), &config).iter().any(|f| f.lint == LINT)
    }

    #[test]
    fn a_statement_with_nothing_unsafe_is_found() {
        for text in [
            "let a = 1;",
            "a = 1;",
            "a += 1;",
            "(a, b) = (1, 2);",
            "_ = g();",
            "g(1);",
            "let a = b.map(|x| {\n        unsafe { x }\n    });",
            "let a = { 1 };",
            "{\n        unsafe { g() };\n    }",
            "if a {\n        unsafe { g() };\n    }",
            "while a {\n        unsafe { g() };\n    }",
            "for a in b {\n        unsafe { g() };\n    }",
            "let a = match b { 1 => { unsafe { g() } } _ => 2 };",
            "let Some(a) = b else {\n        unsafe { g() };\n        return;\n    };",
            "let a = async { unsafe { g() } };",
            "let a = const { 1 };",
            "let a = vec![1];",
            "let a = format!(\"{}\", unsafe { g() });",
            "let a = || 1;",
        ] {
            assert!(is_found(text), "{text}");
        }
        for text in [
            "let a = unsafe { 1 };",
            "let a;",
            "unsafe { g() };",
            "g(unsafe { 1 });",
            "a += unsafe { 1 };",
            "(a, b) = (unsafe { 1 }, 2);",
            "_ = unsafe { g() };",
            "let a = b.map(|x| unsafe { x });",
            "if unsafe { a } {}",
            "loop {\n        unsafe { g() };\n        break;\n    }",
            "while unsafe { a } {}",
            "for a in unsafe { b } {}",
            "let a = match b { 1 => unsafe { g() }, _ => 2 };",
            "println!(\"a\");",
            "let a = vec![unsafe { 1 }];",
            "let a = vec![m!(1)];",
            "let a = m!(1);",
        ] {
            assert!(!is_found(text), "{text}");
        }
    }

    #[test]
    fn an_item_is_found_by_its_kind() {
        let of = |item: &str| found(LINT, &format!("struct S;\n// SAFETY: a\n{item}\n")).into_iter().map(|(.., m)| m).next();
        for (item, what) in [
            ("struct A;", "struct"),
            ("use a::b;", "import"),
            ("const A: u8 = 1 + unsafe { 1 };", "constant"),
            ("static A: u8 = 1;", "static"),
            ("impl A for B {}", "impl"),
            ("unsafe fn f() {}", "function"),
            ("mod m {}", "module"),
            ("unsafe extern \"C\" {}", "foreign module"),
            ("macro_rules! m { () => {} }", "macro"),
            ("type A = u8;", "type alias"),
            ("trait A {}", "trait"),
        ] {
            assert_eq!(of(item), Some(format!("{what} has unnecessary safety comment")), "{item}");
        }
        for item in ["impl A {}", "unsafe impl A for B {}", "const A: u8 = (unsafe { 1 });", "static A: u8 = unsafe { 1 };", "m!();"] {
            assert_eq!(of(item), None, "{item}");
        }
    }

    #[test]
    fn the_comment_is_above_in_the_same_scope() {
        assert_eq!(places(LINT, "struct A; // SAFETY: a\nstruct B;\n"), []);
        assert_eq!(places(LINT, "fn f() {\n    g(); // SAFETY: a\n    g();\n}\n"), [(3, 5)]);
        assert_eq!(places(LINT, "mod a { // SAFETY: a\n    struct B;\n}\n"), []);
        assert_eq!(places(LINT, "mod a {\n    // SAFETY: a\n    struct B;\n}\n"), [(3, 5)]);
        assert_eq!(places(LINT, "fn f() -> u8 {\n    // SAFETY: a\n    g()\n}\n"), [(3, 5)]);
        assert_eq!(places(LINT, "fn f() -> u8 {\n    // SAFETY: a\n    m!()\n}\n"), []);
        assert_eq!(places(LINT, "fn f() {\n    // SAFETY: a\n    0..1\n}\n"), []);
        // In docs too, but not in their code.
        assert_eq!(places(LINT, "/// A.\n///\n/// Safety: a\npub fn f() {}\n"), [(4, 1)]);
        assert_eq!(places(LINT, "struct A;\n/** SAFETY: a */\npub fn f() {}\n"), [(3, 1)]);
        assert_eq!(places(LINT, "/// ```\n/// // SAFETY: a\n/// ```\npub fn f() {}\n"), []);
        // An attribute between them is passed over, and so is another comment.
        assert_eq!(places(LINT, "struct A;\n// SAFETY: a\n\n// b\n#[inline]\npub fn f() {}\n"), [(6, 1)]);
        assert_eq!(places(LINT, "struct A;\n// SAFETY: a\n/* b */\npub fn f() {}\n"), []);
        // In an `unsafe` block nothing but an item.
        assert_eq!(
            places(LINT, "fn f() {\n    unsafe {\n        // SAFETY: a\n        g();\n        // SAFETY: a\n        struct A;\n    }\n}\n"),
            [(6, 9)]
        );
        // Not in a trait or an `impl`.
        assert_eq!(places(LINT, "impl A {\n    // SAFETY: a\n    fn f() {}\n}\n"), []);
    }

    #[test]
    fn a_for_that_ends_a_block_and_the_first_item_are_found_in_the_root_alone() {
        use crate::{Cache, Memory, lint_files};
        use std::path::PathBuf;
        let text = "// SAFETY: a\nfn f() {\n    // SAFETY: a\n    for _ in 0..1 {}\n}\nfn g() {\n    // SAFETY: a\n    for _ in 0..1 {}\n    g();\n}\n";
        let files = Memory::new([
            (PathBuf::from("Cargo.toml"), b"[package]\nname = \"x\"\nedition = \"2024\"\n".to_vec()),
            (PathBuf::from("src/lib.rs"), format!("#![warn(clippy::unnecessary_safety_comment)]\n{text}mod m;\n").into_bytes()),
            (PathBuf::from("src/m.rs"), text.into()),
        ]);
        let config = Config::with_every_preview();
        let of = |file: &str| {
            let run = lint_files(&files, &config, &mut Cache::default(), 1);
            let found = run.findings.iter().filter(|(path, f)| path.ends_with(file) && f.lint == LINT);
            found.map(|(_, f)| f.line).collect::<Vec<_>>()
        };
        assert_eq!((of("lib.rs"), of("m.rs")), (vec![3, 5, 9], vec![8]));
    }

    // The answers in the next two are clippy 1.100.1's (2027-01-01).

    #[test]
    fn what_rustc_writes_anew_is_found_in_a_root_without_a_clippy_toml() {
        for text in [
            "while unsafe { a() } {}",
            "while let Some(_) = unsafe { a() } {}",
            "for _ in unsafe { a() } {}",
            "let b = 'a: while false {};",
            "let b = unsafe { a() }.await;",
            "unsafe { a() }.await;",
        ] {
            let text = format!("async fn f() {{\n    // SAFETY: a\n    {text}\n    g();\n}}\n");
            // A `let` has one as a whole too.
            let plain = usize::from(text.contains("'a: while"));
            assert_eq!(places(LINT, &text).len(), 1 + plain, "{text}");
            for toml in ["", "# a\n"] {
                let mut config = Config::default();
                config.set(LINT, Level::Warn);
                config.apply_clippy_toml(toml).expect("a valid file");
                assert_eq!(lint_source(&text, &config).iter().filter(|f| f.lint == LINT).count(), plain, "{toml}{text}");
            }
        }
        let of = |body: &str| places(LINT, &format!("fn f() {{\n{body}\n}}\n"));
        // At the keyword, and once.
        assert_eq!(of("    let b = g()\n        // SAFETY: a\n        .await;"), [(4, 10)]);
        assert_eq!(of("    // SAFETY: a\n    while a {}\n    g();"), [(3, 5)]);
        assert_eq!(of("    // SAFETY: a\n    for _ in a {}"), [(3, 5)]);
        // Not in an `unsafe` block, and a `loop` is one that the code has.
        assert_eq!(of("    unsafe {\n        // SAFETY: a\n        while a() {}\n    }"), []);
        assert_eq!(of("    // SAFETY: a\n    loop { unsafe { g() }; }"), []);
        // From the second line of the file, past the block that it is in.
        assert_eq!(places(LINT, "fn f() { // SAFETY: a\n    for _ in 0..1 {}\n}\n"), []);
        assert_eq!(places(LINT, "\nfn f() { // SAFETY: a\n    for _ in 0..1 {}\n}\n"), [(3, 5)]);
    }

    #[test]
    fn an_empty_clippy_toml_hides_the_first_item_and_any_a_for_that_ends_a_block() {
        let text = "\n// SAFETY: a\nfn f() {\n    // SAFETY: a\n    for _ in 0..1 {}\n}\n// SAFETY: a\nfn g() {}\n";
        for (toml, want) in [(None, vec![3, 5, 8]), (Some(""), vec![8]), (Some("# a\n"), vec![3, 8])] {
            let mut config = Config::default();
            config.set(LINT, Level::Warn);
            if let Some(toml) = toml {
                config.apply_clippy_toml(toml).expect("a valid file");
            }
            let found = lint_source(text, &config).into_iter().filter(|f| f.lint == LINT).map(|f| f.line);
            assert_eq!(found.collect::<Vec<_>>(), want, "{toml:?}");
        }
    }

    #[test]
    fn the_steps_grow_with_the_size() {
        type Input = fn(usize) -> String;
        let mut config = Config::default();
        config.set(LINT, Level::Warn);
        let inputs: [(&str, Input); 5] = [
            ("loops with a comment", |n| format!("fn f() {{\n{}}}\n", "    // SAFETY: a\n    while unsafe { g() } {}\n".repeat(n))),
            ("statements with a comment", |n| format!("fn f() {{\n{}}}\n", "    // SAFETY: a\n    g();\n".repeat(n))),
            ("statements without one", |n| format!("fn f() {{\n{}}}\n", "    g();\n".repeat(n))),
            ("statements on one line", |n| format!("fn f() {{\n    // SAFETY: a\n    {}\n}}\n", "g(); ".repeat(n))),
            ("items", |n| "// SAFETY: a\nstruct A;\n".repeat(n)),
        ];
        for (name, input) in inputs {
            let [small, large] = [100, 400].map(|n| {
                let text = input(n);
                steps(|| drop(lint_source(&text, &config)))
            });
            assert!(small > 0 && large < small * 6, "{name}: {small} steps, then {large}");
        }
    }
}
