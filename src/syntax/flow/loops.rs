//! `empty_loop` and `single_element_loop`.

use super::super::restrictions::{has_attributes, is_statement_left_out};
use super::{OneBuild, Sink, bare, is_empty_block, peel_parens};
use crate::gated::{Call, Candidate, Via, When};
use crate::outline::before_lines;
use crate::source::head_start;
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasLoopBody, HasName, RangeItem};
use ra_ap_syntax::{AstNode, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize, WalkEvent};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// In which builds here, the one without `cfg(test)` and the one with it, is there nothing in `body`?
fn is_empty_in(body: &ast::BlockExpr, config: &Config) -> [bool; 2] {
    if is_empty_block(body) {
        return [true; 2];
    }
    let Some(list) = body.stmt_list() else { return [false; 2] };
    let there = || counted(list.syntax().children()).filter(|n| !matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    // Nearly every loop has something that no `cfg` is on.
    if there().any(|n| !has_attributes(&n) && !is_a_semicolon(&n)) {
        return [false; 2];
    }
    [false, true].map(|test| there().all(|n| is_a_semicolon(&n) || is_statement_left_out(&n, config, test)))
}

/// Is `node` a statement of nothing but a `;`?
fn is_a_semicolon(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::EXPR_STMT && node.first_child().is_none()
}

/// `loop {}`, but not in a `#[panic_handler]`, where it is what the function is for.
pub(super) fn empty_loop(node: &SyntaxNode, config: &Config, one_build: &OneBuild, sink: &mut Sink<'_>) {
    let Some(body) = ast::LoopExpr::cast(node.clone()).and_then(|l| l.loop_body()) else { return };
    let builds = is_empty_in(&body, config);
    if builds == [false; 2] {
        return;
    }
    let function = node.ancestors().find_map(ast::Fn::cast);
    // Also one that a `cfg_attr` gives, whose condition isn't evaluated.
    let is_handler = |a: ast::Attr| match a.simple_name().as_deref() {
        Some("panic_handler") => true,
        Some("cfg_attr") => a
            .syntax()
            .descendants_with_tokens()
            .filter_map(NodeOrToken::into_token)
            .any(|t| t.kind() == SyntaxKind::IDENT && t.text() == "panic_handler"),
        _ => false,
    };
    if function.is_some_and(|f| f.attrs().any(is_handler)) {
        return;
    }
    let said = || (Lint::EmptyLoop, node.clone(), head_start(node), "empty `loop {}` wastes CPU cycles".into());
    one_build.report(builds.map(|is_empty| is_empty.then(said)), sink);
}

/// The one element of `&[x]`, `&mut [x]`, `[x].iter()`, `[x].iter_mut()`, `[x].into_iter()` and, from edition 2021,
/// `[x]`.
fn single_element(iterable: ast::Expr, edition: u16) -> Option<ast::Expr> {
    let one = |e: ast::Expr| match peel_parens(e) {
        ast::Expr::ArrayExpr(array) => {
            let ast::ArrayExprKind::ElementList(elements) = array.kind() else { return None };
            let mut elements = elements;
            let (Some(only), None) = (elements.next(), elements.next()) else { return None };
            Some(only)
        }
        _ => None,
    };
    match peel_parens(iterable) {
        ast::Expr::RefExpr(r) => one(r.expr()?),
        ast::Expr::MethodCallExpr(call) => {
            let name = call.name_ref()?;
            let no_arguments = call.arg_list()?.args().next().is_none();
            if no_arguments && matches!(bare(name.text()), "iter" | "iter_mut" | "into_iter") { one(call.receiver()?) } else { None }
        }
        array @ ast::Expr::ArrayExpr(_) if edition >= 2021 => one(array),
        _ => None,
    }
}

/// The finding of the loop `node`, as far as its file says: the node it is at, and what it says.
fn single_element_finding(node: &SyntaxNode, edition: u16) -> Option<(SyntaxNode, Cow<'static, str>)> {
    let for_loop = ast::ForExpr::cast(node.clone())?;
    let (iterable, body) = (for_loop.iterable()?, for_loop.loop_body()?);
    let element = single_element(iterable.clone(), edition)?;
    // The block has something in it, and nothing in it jumps.
    if is_empty_block(&body) || Jumps::of(body.syntax()).in_body(body.syntax()) {
        return None;
    }
    // A range that has a start is what was meant to be the iterable.
    let ast::Expr::RangeExpr(range) = peel_parens(element.clone()) else {
        return Some((node.clone(), "for loop over a single element".into()));
    };
    if range.start().is_some() {
        let pattern = for_loop.pat().map_or_else(String::new, |p| p.syntax().text().to_string());
        let pattern = if matches!(for_loop.pat(), Some(ast::Pat::OrPat(_))) { format!("({pattern})") } else { pattern };
        let message = format!("this loops only once with `{pattern}` being `{}`", element.syntax().text());
        Some((iterable.syntax().clone(), message.into()))
    } else {
        Some((node.clone(), "for loop over a single element".into()))
    }
}

pub(super) fn single_element_loop(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    if let Some((at, message)) = single_element_finding(node, config.flow.edition) {
        sink(Lint::SingleElementLoop, &at, head_start(&at), message);
    }
}

/// The findings of `single_element_loop` in `item` whose loop calls a macro: the crate's pass takes one back when the macro, which
/// may be in another file, may jump. The edition isn't known here, so there may be some that are no finding.
pub(crate) fn candidates(item: &SyntaxNode, out: &mut Vec<Candidate>) {
    for node in counted(item.descendants()).filter(|n| n.kind() == SyntaxKind::FOR_EXPR) {
        let Some((at, message)) = single_element_finding(&node, 2021) else { continue };
        let Some(body) = ast::ForExpr::cast(node).and_then(|f| f.loop_body()) else { continue };
        let calls = Jumps::of(body.syntax()).calls_in(body.syntax());
        if calls.is_empty() {
            continue;
        }
        out.push(Candidate {
            lint: Lint::SingleElementLoop,
            start: head_start(&at),
            node: at,
            message: message.into(),
            when: When::Always,
            via: Via::Jumps(calls),
            traits: Vec::new(),
            hides: Vec::new(),
            asks: None,
            unbuilt: None,
            spare: true,
        });
    }
}

/// Does the loop that a finding of `single_element_loop` at `node` is about, which is the loop or its iterable, call a macro that isn't std's?
pub(crate) fn calls_a_macro(node: &SyntaxNode) -> bool {
    let body = node.ancestors().find_map(ast::ForExpr::cast).and_then(|f| f.loop_body());
    body.is_some_and(|body| !Jumps::of(body.syntax()).calls_in(body.syntax()).is_empty())
}

/// Where `text` may have a `for` over one element: the `[` of `for x in &mut [a]`. A scan that may say yes for nothing.
pub(crate) fn over_one(text: &str) -> impl Iterator<Item = usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices('[').map(|(at, _)| at).filter(move |&at| {
        let mut before = &text[..at];
        loop {
            let above = before.trim_end_matches([' ', '\t', '(', '&']);
            let above = if above.ends_with('\n') { before_lines(above) } else { above };
            let above = above.strip_suffix("mut").filter(|b| b.ends_with([' ', '&'])).unwrap_or(above);
            if above.len() == before.len() {
                break;
            }
            before = above;
        }
        (before.ends_with("*/") || before.strip_suffix("in").is_some_and(|b| !b.ends_with(is_word))) && may_hold_one(&text[at + 1..])
    })
}

/// How far into an array [`may_hold_one`] looks.
const MOST_LOOKED_AT: usize = 1 << 10;

/// May the array whose text after its `[` is `text` have one element? Yes for one that is long, or that has what this doesn't read: a
/// comment, a character, a raw string, and beside its elements generics or a closure.
fn may_hold_one(text: &str) -> bool {
    let (mut depth, mut before, mut in_string) = (0usize, b' ', false);
    for (at, byte) in counted(text.bytes().enumerate().take(MOST_LOOKED_AT)) {
        let last = std::mem::replace(&mut before, byte);
        if in_string {
            in_string = byte != b'"' || last == b'\\';
            if last == b'\\' {
                // What is escaped escapes nothing.
                before = b' ';
            }
            continue;
        }
        match byte {
            b'"' if matches!(last, b'r' | b'#') => return true,
            b'"' => in_string = true,
            b'\'' | b'/' => return true,
            b'(' | b'[' | b'{' => depth += 1,
            b'<' | b'|' | b')' | b']' | b'}' if depth == 0 => return true,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return false,
            b',' if depth == 0 => return text[at + 1..].trim_start().starts_with([']', '/']),
            _ => {}
        }
    }
    true
}

/// The macros of std, which don't jump out of the code that calls them.
const STD_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "cfg",
    "column",
    "compile_error",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "env",
    "eprint",
    "eprintln",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "matches",
    "option_env",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Where a file jumps: each word that is a [`jump`], and each call of a macro that the file defines with one in it, with
/// where the closure, `async` or `const` block or item around it starts. Read once for the file, since the loops in one another each ask.
struct Jumps {
    /// In the order of the file.
    at: Vec<(TextSize, Option<TextSize>)>,
    /// The calls of macros that aren't std's, in the same way.
    calls: Vec<((TextSize, Option<TextSize>), Call)>,
}

thread_local! {
    static LAST: RefCell<Option<(SyntaxNode, Rc<Jumps>)>> = const { RefCell::new(None) };
}

impl Jumps {
    fn of(node: &SyntaxNode) -> Rc<Jumps> {
        let root = node.ancestors().last().unwrap_or_else(|| node.clone());
        LAST.with(|last| {
            if let Some((r, jumps)) = last.borrow().as_ref()
                && *r == root
            {
                return Rc::clone(jumps);
            }
            let jumps = Rc::new(Jumps::read(&root));
            *last.borrow_mut() = Some((root, Rc::clone(&jumps)));
            jumps
        })
    }

    fn read(root: &SyntaxNode) -> Jumps {
        let (mut at, mut calls) = (Vec::new(), Vec::new());
        // The macros of the file, and whether they write a jump.
        let mut macros: HashMap<String, bool> = HashMap::new();
        for rules in counted(root.descendants()).filter_map(ast::MacroRules::cast) {
            let Some(name) = rules.name() else { continue };
            let jumps = rules.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token).any(|t| jump(&t));
            *macros.entry(bare(name.text()).to_string()).or_default() |= jumps;
        }
        // The start of each closure, `async` or `const` block and item that is being walked.
        let mut around: Vec<TextSize> = Vec::new();
        let mut closures: Vec<bool> = Vec::new();
        for event in counted(root.preorder_with_tokens()) {
            match event {
                WalkEvent::Enter(NodeOrToken::Node(n)) => {
                    let opens = n.kind() == SyntaxKind::CLOSURE_EXPR
                        || (ast::Item::can_cast(n.kind()) && n.kind() != SyntaxKind::MACRO_CALL)
                        || ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some());
                    closures.push(opens);
                    if opens {
                        around.push(n.text_range().start());
                    }
                    // A call of a macro that the file defines: do the words of its definition jump?
                    if n.kind() == SyntaxKind::MACRO_CALL && calls_one_that_jumps(&n, &macros) {
                        at.push((n.text_range().start(), around.last().copied()));
                    }
                }
                WalkEvent::Leave(NodeOrToken::Node(_)) => {
                    if closures.pop() == Some(true) {
                        around.pop();
                    }
                }
                WalkEvent::Enter(NodeOrToken::Token(t)) => {
                    if jump(&t) {
                        at.push((t.text_range().start(), around.last().copied()));
                    }
                    if let Some(call) = called(&t, &macros) {
                        calls.push(((t.text_range().start(), around.last().copied()), call));
                    }
                }
                WalkEvent::Leave(NodeOrToken::Token(_)) => {}
            }
        }
        Jumps { at, calls }
    }

    /// Is there one in `body`, in no closure, `async` or `const` block or item of it?
    fn in_body(&self, body: &SyntaxNode) -> bool {
        those_in(&self.at, |at| *at, body).next().is_some()
    }

    /// The macros that are called there, each once.
    fn calls_in(&self, body: &SyntaxNode) -> Vec<Call> {
        let calls: BTreeSet<&Call> = those_in(&self.calls, |(at, _)| *at, body).map(|(_, call)| call).collect();
        calls.into_iter().cloned().collect()
    }
}

/// Those of `all`, in the order of the file, that are in `body` and in no closure, `async` or `const` block or item of it. `at` says
/// where one is, and where what is around it starts.
fn those_in<'a, T>(all: &'a [T], at: impl Fn(&T) -> (TextSize, Option<TextSize>) + 'a, body: &SyntaxNode) -> impl Iterator<Item = &'a T> {
    let range = body.text_range();
    let first = all.partition_point(|x| at(x).0 < range.start());
    counted(all[first..].iter())
        .map(move |x| (x, at(x)))
        .take_while(move |(_, (p, _))| *p < range.end())
        .filter_map(move |(x, (_, around))| around.is_none_or(|a| a < range.start()).then_some(x))
}

/// The macro that is called where `token` is its `!`, in the tokens of another call too, unless it is one of std's. `macros` are the file's.
fn called(token: &SyntaxToken, macros: &HashMap<String, bool>) -> Option<Call> {
    if token.kind() != SyntaxKind::BANG {
        return None;
    }
    let written = |t: &SyntaxToken| !t.kind().is_trivia();
    let mut after = std::iter::successors(token.next_token(), SyntaxToken::next_token);
    let mut before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token).filter(written);
    if !matches!(after.find(written)?.kind(), SyntaxKind::L_PAREN | SyntaxKind::L_BRACK | SyntaxKind::L_CURLY) {
        return None;
    }
    let name = before.next().filter(|t| t.kind() == SyntaxKind::IDENT)?;
    let name = bare(name.text());
    // In the tokens of a call a `::` may be two.
    let by_path = before.next().is_some_and(|t| t.text().ends_with(':'));
    let mut of_std = || before.find(|t| t.kind() != SyntaxKind::COLON).is_some_and(|t| matches!(t.text(), "std" | "core" | "alloc"));
    if STD_MACROS.contains(&name) && (!by_path || of_std()) {
        return None;
    }
    Some(Call { name: name.to_string(), own: !by_path && macros.contains_key(name) })
}

/// Is `token` a `break` or a `continue`, or the word of what the compiler writes with a `break` before clippy looks: a `for`, a
/// `while` or an `.await`? A `loop` is none.
fn jump(token: &SyntaxToken) -> bool {
    match token.kind() {
        SyntaxKind::BREAK_KW | SyntaxKind::CONTINUE_KW | SyntaxKind::WHILE_KW | SyntaxKind::AWAIT_KW => true,
        // Not the one of `impl A for B` or `for<'a> fn(&'a u8)`. In the tokens of a macro, only a loop's has an `in` after it
        // and before the next `for`.
        SyntaxKind::FOR_KW => match token.parent().map(|p| p.kind()) {
            Some(SyntaxKind::FOR_EXPR) => true,
            Some(SyntaxKind::TOKEN_TREE) => {
                counted(std::iter::successors(token.next_sibling_or_token(), SyntaxElement::next_sibling_or_token))
                    .map(|t| t.kind())
                    .find(|k| matches!(k, SyntaxKind::FOR_KW | SyntaxKind::IN_KW))
                    == Some(SyntaxKind::IN_KW)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Is `call` one of a macro of the file, which isn't one of std's, whose definition has a jump among its tokens?
fn calls_one_that_jumps(call: &SyntaxNode, macros: &HashMap<String, bool>) -> bool {
    let Some(path) = ast::MacroCall::cast(call.clone()).and_then(|c| c.path()) else { return false };
    let Some(name) = path.segment().and_then(|s| s.name_ref()) else { return false };
    let name = name.text();
    path.qualifier().is_none() && !STD_MACROS.contains(&bare(name)) && macros.get(bare(name)) == Some(&true)
}

#[cfg(test)]
mod tests {
    use super::over_one;

    #[test]
    fn a_loop_over_one_element_is_seen_in_the_text() {
        for text in [
            "in [a]",
            "in[a]",
            "in &[a]",
            "in &mut [a]",
            "in & mut\n    ([a])",
            "in (&([a]))",
            "in // c\n [a]",
            "in /* c */ [a]",
            "in [f(a, b)]",
            "in [a, ]",
            "in [a, /* b */]",
            "in [f::<A, B>()]",
            "in [|a, b| a]",
            r#"in ["a], \", b\\", ]"#,
            r#"in [r"\", ]"#,
        ] {
            assert_eq!(over_one(&format!("for x {text}.iter() {{}}")).count(), 1, "{text}");
        }
        for text in [
            "let a = [1];",
            "#[inline]",
            "f(&mut [1])",
            "x.min[0]",
            "b_in [1]",
            "for x in a[0] {}",
            "for x in [a, b] {}",
            "for x in [f(a, b), c] {}",
            "for x in [a; 3] {}",
            r#"for x in ["a", "b"] {}"#,
            r#"for x in [("]", 1), ("\\", 2)] {}"#,
        ] {
            assert_eq!(over_one(text).count(), 0, "{text}");
        }
    }
}
