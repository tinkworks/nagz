//! One file: parse it, run every lint that isn't allowed, drop what an attribute allows.

use crate::modtree::{Inherited, attr_text};
use crate::{Config, Level, Lint};
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, AstToken, Edition, SourceFile, SyntaxKind, SyntaxNode, TextSize};
use serde::{Deserialize, Serialize};
use std::cell::Cell;

/// One thing a lint found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub lint: Lint,
    pub level: Level,
    /// 1-based.
    pub line: u32,
    /// 1-based, in characters.
    pub column: u32,
    pub message: String,
}

/// Lint `text`, the contents of a Rust file in `edition` 2024. Findings are in source order.
#[must_use]
pub fn lint_source(text: &str, config: &Config) -> Vec<Finding> {
    lint_source_in(text, config, false)
}

/// [`lint_source`], where `in_test_file` says the whole file is compiled only for tests.
#[must_use]
pub fn lint_source_in(text: &str, config: &Config, in_test_file: bool) -> Vec<Finding> {
    lint_source_with(text, config, &Inherited { attrs: Vec::new(), test: in_test_file })
}

/// [`lint_source`] for a file that inherits `above` from the modules that declare it: their
/// `allow`s apply, and a `#[cfg(test)]` among them makes the whole file test code.
#[must_use]
pub fn lint_source_with(text: &str, config: &Config, above: &Inherited) -> Vec<Finding> {
    let in_test_file = above.test;
    let parse = SourceFile::parse(text, Edition::Edition2024);
    let file = parse.tree();
    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    // Where the next finding is, when it isn't its node's head: a call inside a macro's arguments, which the parse
    // keeps as tokens, is reported at the macro call's levels but at its own place.
    let place: Cell<Option<TextSize>> = Cell::new(None);
    let mut at = |lint: Lint, node: &SyntaxNode, message: String| {
        let start = place.take().unwrap_or_else(|| head_start(node));
        let test = in_test_file || in_test_code(node);
        let own: Vec<String> = attrs_outermost_first(node);
        let level = config.level_at(lint, test, above.attrs.iter().chain(own.iter()).map(String::as_str));
        let in_tests_allowed = match lint {
            Lint::UnwrapUsed => config.allow_unwrap_in_tests,
            Lint::DbgMacro => config.allow_dbg_in_tests,
            _ => false,
        };
        if level == Level::Allow || (test && in_tests_allowed) {
            return;
        }
        let (line, column) = lines.position(text, start);
        out.push(Finding { lint, level, line, column, message });
    };
    for node in file.syntax().descendants() {
        match node.kind() {
            SyntaxKind::MACRO_CALL => {
                if let Some(call) = ast::MacroCall::cast(node.clone()) {
                    macro_lints(&call, &mut at);
                    for offset in macro_unwraps(&call) {
                        place.set(Some(offset));
                        at(Lint::UnwrapUsed, &node, "used `unwrap()` on an `Option` or a `Result` value".into());
                    }
                }
            }
            SyntaxKind::METHOD_CALL_EXPR => {
                if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
                    let unwrap = call.name_ref().is_some_and(|n| n.text() == "unwrap");
                    let no_args = call.arg_list().is_some_and(|a| a.args().next().is_none());
                    if unwrap && no_args {
                        at(Lint::UnwrapUsed, &node, "used `unwrap()` on an `Option` or a `Result` value".into());
                    }
                }
            }
            SyntaxKind::FN => {
                if let Some(f) = ast::Fn::cast(node.clone()) {
                    fn_lints(&f, config, &mut at);
                }
            }
            SyntaxKind::IF_EXPR => {
                if let Some(i) = ast::IfExpr::cast(node.clone()) {
                    crate::needless::needless_bool_if(&i, &mut at);
                }
            }
            SyntaxKind::STMT_LIST => {
                if let Some(list) = ast::StmtList::cast(node.clone()) {
                    crate::needless::needless_bool_guard(&list, &mut at);
                }
            }
            SyntaxKind::FOR_EXPR => {
                if let Some(f) = ast::ForExpr::cast(node.clone()) {
                    crate::needless::needless_range_loop(&f, &mut at);
                }
            }
            SyntaxKind::BLOCK_EXPR => {
                if ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.unsafe_token().is_some()) {
                    at(Lint::UnsafeCode, &node, "usage of an `unsafe` block".into());
                }
            }
            SyntaxKind::IMPL => {
                if ast::Impl::cast(node.clone()).is_some_and(|i| i.unsafe_token().is_some()) {
                    at(Lint::UnsafeCode, &node, "implementation of an `unsafe` trait".into());
                }
            }
            SyntaxKind::TRAIT => {
                if ast::Trait::cast(node.clone()).is_some_and(|t| t.unsafe_token().is_some()) {
                    at(Lint::UnsafeCode, &node, "declaration of an `unsafe` trait".into());
                }
            }
            SyntaxKind::RECORD_EXPR_FIELD => {
                if let Some(f) = ast::RecordExprField::cast(node.clone()) {
                    redundant_field(&f, &node, &mut at);
                }
            }
            SyntaxKind::RECORD_FIELD | SyntaxKind::STATIC | SyntaxKind::CONST | SyntaxKind::LET_STMT => {
                if let Some(ty) = node.children().find_map(ast::Type::cast) {
                    complexity(&ty, config, &mut at);
                }
            }
            _ => {}
        }
    }
    out
}

type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, String) + 'a;

/// std's macros whose arguments are expressions (after a format string, a writer or a condition), so clippy sees
/// a call in them expanded. Another macro's tokens may be anything, so they stay unread.
const EXPR_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "panic",
    "print",
    "println",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// What wraps a macro's arguments so they parse as a call's: `fn f() { f(<args>); }`.
const WRAP: &str = "fn __nagz() { __nagz(";

/// Where each `.unwrap()` inside the arguments of `call`, one of [`EXPR_MACROS`], starts: its receiver, as for one
/// outside a macro. The arguments are parsed as a call's, and so are those of such a macro among them.
fn macro_unwraps(call: &ast::MacroCall) -> Vec<TextSize> {
    let Some(tree) = call.token_tree() else { return Vec::new() };
    let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| n.text().to_string());
    let std_path =
        call.path().and_then(|p| p.qualifier()).is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
    if !std_path || !name.is_some_and(|n| EXPR_MACROS.contains(&n.as_str())) {
        return Vec::new();
    }
    let text = tree.syntax().text().to_string();
    // The delimiters: `(`, `[` or `{` and their closers, one byte each.
    let Some(inner) = text.get(1..text.len().saturating_sub(1)) else { return Vec::new() };
    let start = u32::from(tree.syntax().text_range().start()) + 1;
    unwraps_in(inner, start)
}

/// [`macro_unwraps`] on `inner`, a macro's arguments that start at `start` in the file.
fn unwraps_in(inner: &str, start: u32) -> Vec<TextSize> {
    let wrapped = format!("{WRAP}{inner}); }}");
    let parsed = SourceFile::parse(&wrapped, Edition::Edition2024).tree();
    let shift =
        |at: TextSize| u32::from(at).checked_sub(u32::from(TextSize::of(WRAP))).and_then(|o| start.checked_add(o)).map(TextSize::from);
    let mut found = Vec::new();
    for node in parsed.syntax().descendants() {
        if let Some(m) = ast::MethodCallExpr::cast(node.clone()) {
            let unwrap = m.name_ref().is_some_and(|n| n.text() == "unwrap");
            if unwrap && m.arg_list().is_some_and(|a| a.args().next().is_none()) {
                found.extend(shift(head_start(&node)));
            }
        } else if let Some(nested) = ast::MacroCall::cast(node) {
            found.extend(macro_unwraps(&nested).into_iter().filter_map(&shift));
        }
    }
    found
}

fn macro_lints(call: &ast::MacroCall, at: &mut Sink<'_>) {
    let Some(path) = call.path() else { return };
    let node = call.syntax();
    // `dbg!` and `std::dbg!` are std's; `my::dbg!` isn't.
    let std_path = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
    let name = path.segment().and_then(|s| s.name_ref()).map(|n| n.text().to_string());
    if !std_path {
        return;
    }
    match name.as_deref() {
        Some("dbg") => at(Lint::DbgMacro, node, "the `dbg!` macro is intended as a debugging tool".into()),
        Some("todo") => at(Lint::Todo, node, "`todo` should not be present in production code".into()),
        _ => {}
    }
}

fn fn_lints(f: &ast::Fn, config: &Config, at: &mut Sink<'_>) {
    let node = f.syntax();
    if node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST) {
        return;
    }
    if f.unsafe_token().is_some() {
        at(Lint::UnsafeCode, node, "declaration of an `unsafe` function".into());
    }
    let in_trait_impl = node
        .ancestors()
        .skip(1)
        .find_map(ast::Impl::cast)
        .is_some_and(|i| i.trait_().is_some() && node.parent().and_then(|p| p.parent()).is_some_and(|g| g == *i.syntax()));
    if let Some(params) = f.param_list() {
        let count = params.params().count() + usize::from(params.self_param().is_some());
        if count > config.too_many_arguments_threshold && !in_trait_impl && f.abi().is_none() {
            let message = format!("this function has too many arguments ({count}/{})", config.too_many_arguments_threshold);
            let anchor = f.name().map_or_else(|| node.clone(), |n| n.syntax().clone());
            at(Lint::TooManyArguments, &anchor, message);
        }
        for p in params.params() {
            if let Some(ty) = p.ty() {
                complexity(&ty, config, at);
            }
        }
    }
    if let Some(ty) = f.ret_type().and_then(|r| r.ty()) {
        complexity(&ty, config, at);
    }
    if let Some(stmts) = f.body().and_then(|b| b.stmt_list()) {
        needless_return_in(&stmts, at);
    }
}

/// `return x;` as the last statement, or `return x` as the tail, of a function's body, or in the
/// tail position of an `if`/`else`, `match` arm or block there.
fn needless_return_in(list: &ast::StmtList, at: &mut Sink<'_>) {
    if let Some(tail) = list.tail_expr() {
        needless_return_expr(&tail, at);
        return;
    }
    let Some(last) = list.statements().last() else { return };
    // clippy skips a block whose last statement is followed by a `#[cfg]`: with that cfg off, the
    // statement before is the last one. nagz sees every cfg at once, so a last statement under a
    // `cfg` is that case for some build, and a `return` with attributes is skipped anyway (below).
    let attrs_of = match &last {
        ast::Stmt::ExprStmt(s) => s.expr().and_then(|e| ast::AnyHasAttrs::cast(e.syntax().clone())),
        other => ast::AnyHasAttrs::cast(other.syntax().clone()),
    };
    if attrs_of.is_some_and(|s| s.attrs().any(|a| attr_text(&a).starts_with("cfg("))) {
        return;
    }
    if let ast::Stmt::ExprStmt(s) = last
        && let Some(e) = s.expr()
    {
        needless_return_expr(&e, at);
    }
}

fn needless_return_expr(e: &ast::Expr, at: &mut Sink<'_>) {
    match e {
        // A `return` with attributes is how code puts `#[cfg]` or `#[allow]` on a final
        // expression: clippy accepts it (clippy#9361), save an `expect` of this lint.
        ast::Expr::ReturnExpr(r) if has_attrs(r) => {}
        ast::Expr::ReturnExpr(r) => {
            at(Lint::NeedlessReturn, r.syntax(), "unneeded `return` statement".into());
        }
        ast::Expr::IfExpr(i) => {
            for block in [
                i.then_branch(),
                match i.else_branch() {
                    Some(ast::ElseBranch::Block(b)) => Some(b),
                    _ => None,
                },
            ]
            .into_iter()
            .flatten()
            {
                if let Some(list) = block.stmt_list() {
                    needless_return_in(&list, at);
                }
            }
            if let Some(ast::ElseBranch::IfExpr(inner)) = i.else_branch() {
                needless_return_expr(&ast::Expr::IfExpr(inner), at);
            }
        }
        ast::Expr::MatchExpr(m) => {
            for arm in m.match_arm_list().into_iter().flat_map(|l| l.arms()) {
                if let Some(e) = arm.expr() {
                    needless_return_expr(&e, at);
                }
            }
        }
        ast::Expr::BlockExpr(b) if b.label().is_none() && b.unsafe_token().is_none() && b.const_token().is_none() => {
            if let Some(list) = b.stmt_list() {
                needless_return_in(&list, at);
            }
        }
        _ => {}
    }
}

/// Attributes on a `return` (a statement's attributes are its expression's).
fn has_attrs(r: &ast::ReturnExpr) -> bool {
    r.attrs().any(|a| !attr_text(&a).starts_with("expect("))
}

fn redundant_field(f: &ast::RecordExprField, node: &SyntaxNode, at: &mut Sink<'_>) {
    // `a: a` has a colon; the shorthand `a` is a field with no `name_ref` of its own.
    let (Some(name), Some(ast::Expr::PathExpr(value))) = (f.name_ref(), f.expr()) else { return };
    let Some(path) = value.path() else { return };
    let plain = path.qualifier().is_none() && path.segment().and_then(|s| s.name_ref()).is_some_and(|n| n.text() == name.text());
    let has_colon = f.colon_token().is_some();
    if plain && has_colon {
        at(Lint::RedundantFieldNames, node, format!("redundant field names in struct initialization: `{name}`"));
    }
}

/// clippy's `type_complexity`: a score that grows with the type's size and, for each level of
/// nesting, with the names in it. Types in a signature, a field, a `let`, a `static` or a `const`.
fn complexity(ty: &ast::Type, config: &Config, at: &mut Sink<'_>) {
    let score = score(ty.syntax(), 1, false);
    if score > config.type_complexity_threshold {
        at(Lint::TypeComplexity, ty.syntax(), "very complex type used. Consider factoring parts into `type` definitions".into());
    }
}

fn score(node: &SyntaxNode, nest: u64, direct_bound: bool) -> u64 {
    let mut total = 0;
    let mut next = nest;
    match node.kind() {
        SyntaxKind::INFER_TYPE | SyntaxKind::PTR_TYPE | SyntaxKind::REF_TYPE => total += 1,
        // A trait bound's own path is no type in rustc's tree; its arguments are.
        SyntaxKind::PATH_TYPE if direct_bound => {}
        SyntaxKind::PATH_TYPE | SyntaxKind::SLICE_TYPE | SyntaxKind::TUPLE_TYPE | SyntaxKind::ARRAY_TYPE => {
            total += 10 * nest;
            next += 1;
        }
        SyntaxKind::FN_PTR_TYPE => {
            let rust_abi = ast::FnPtrType::cast(node.clone())
                .is_none_or(|f| f.abi().is_none_or(|a| a.abi_string().is_none_or(|s| s.text() == "\"Rust\"")));
            if rust_abi {
                total += 50 * nest;
                next += 1;
            }
        }
        SyntaxKind::DYN_TRAIT_TYPE => {
            if node.descendants().any(|n| n.kind() == SyntaxKind::FOR_BINDER) {
                total += 50 * nest;
                next += 1;
            } else {
                total += 20 * nest;
            }
        }
        _ => {}
    }
    let is_bound = node.kind() == SyntaxKind::TYPE_BOUND;
    total + node.children().map(|child| score(&child, next, is_bound)).sum::<u64>()
}

/// Is `node` in code that only a test build compiles: under `#[cfg(test)]` or `#[test]`?
fn in_test_code(node: &SyntaxNode) -> bool {
    node.ancestors()
        .any(|n| ast::AnyHasAttrs::cast(n).is_some_and(|item| item.attrs().any(|a| matches!(attr_text(&a).as_str(), "test" | "cfg(test)"))))
}

/// The lints an `allow` or `expect` names: `(a, b)` gives `a` and `b`, and the reason is dropped.
fn named_lints(args: &str) -> impl Iterator<Item = &str> {
    args.trim_start_matches('(').trim_end_matches(')').split(',').filter(|w| !w.is_empty() && !w.starts_with("reason"))
}

/// The level an attribute's text, as [`attr_text`] gives it, sets for `lint`, by its name or by a group's:
/// `allow` and `expect` allow, `warn`, `deny` and `forbid` set theirs. A `cfg_attr(test, ..)` counts in test code,
/// where it applies; the last of several levels in it wins.
pub(crate) fn text_level(text: &str, lint: Lint, test: bool) -> Option<Level> {
    let text = match text.strip_prefix("cfg_attr(test,") {
        Some(rest) if test => rest.strip_suffix(')').unwrap_or(rest),
        Some(_) => return None,
        None => text,
    };
    let mut found = None;
    for part in split_top(text) {
        for (word, level) in
            [("allow", Level::Allow), ("expect", Level::Allow), ("warn", Level::Warn), ("deny", Level::Deny), ("forbid", Level::Forbid)]
        {
            if let Some(args) = part.strip_prefix(word)
                && args.starts_with('(')
                && named_lints(args).any(|w| w == lint.name() || lint.groups().contains(&w))
            {
                found = Some(level);
            }
        }
    }
    found
}

/// `a(x),b(y)` as `a(x)` and `b(y)`: the commas outside parentheses.
fn split_top(text: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0usize, 0, Vec::new());
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// The attributes on `node` and its ancestors, outermost first and in source order within an item, as
/// [`attr_text`] gives them.
fn attrs_outermost_first(node: &SyntaxNode) -> Vec<String> {
    let mut chain: Vec<SyntaxNode> = node.ancestors().collect();
    chain.reverse();
    chain
        .iter()
        .filter_map(|n| ast::AnyHasAttrs::cast(n.clone()))
        .flat_map(|item| item.attrs().map(|a| attr_text(&a)).collect::<Vec<_>>())
        .collect()
}

/// Where a node's own text starts: after the attributes and comments that lead it, which is
/// where clippy points.
fn head_start(node: &SyntaxNode) -> TextSize {
    node.children_with_tokens()
        .find(|c| !matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::COMMENT | SyntaxKind::WHITESPACE))
        .map_or_else(|| node.text_range().start(), |c| c.text_range().start())
}

struct LineIndex {
    starts: Vec<u32>,
}

impl LineIndex {
    fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(u32::try_from(i + 1).unwrap_or(u32::MAX));
            }
        }
        LineIndex { starts }
    }

    fn position(&self, text: &str, at: TextSize) -> (u32, u32) {
        let offset = u32::from(at);
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line] as usize;
        let column = text.get(start..offset as usize).map_or(0, |s| s.chars().count());
        (u32::try_from(line + 1).unwrap_or(u32::MAX), u32::try_from(column + 1).unwrap_or(u32::MAX))
    }
}

/// The levels a crate root's inner attributes set for its whole crate, in order: the lint, the level, and whether
/// it holds in test code only.
pub(crate) fn crate_levels(text: &str) -> Vec<(Lint, Level, bool)> {
    let file = SourceFile::parse(text, Edition::Edition2024).tree();
    let mut out = Vec::new();
    for attr in file.attrs() {
        let text = attr_text(&attr);
        for &lint in Lint::ALL {
            if let Some(level) = text_level(&text, lint, false) {
                out.push((lint, level, false));
            } else if let Some(level) = text_level(&text, lint, true) {
                out.push((lint, level, true));
            }
        }
    }
    out
}

#[cfg(test)]
mod cfg_return_tests {
    use super::*;

    fn returns(text: &str) -> usize {
        lint_source(text, &Config::default()).iter().filter(|f| f.lint == Lint::NeedlessReturn).count()
    }

    #[test]
    fn a_return_per_cfg_is_not_needless() {
        // simee's hostfs.rs shape: clippy sees one of the two, with its attribute, and skips it.
        assert_eq!(returns("fn f() -> u8 {\n    #[cfg(unix)]\n    return 1;\n    #[cfg(not(unix))]\n    return 2;\n}\n"), 0);
        assert_eq!(returns("fn f() -> u8 {\n    #[cfg(unix)]\n    return 1;\n}\n"), 0);
    }

    #[test]
    fn a_last_statement_under_a_cfg_skips_the_block() {
        assert_eq!(returns("fn f() -> u8 {\n    return 1;\n    #[cfg(windows)]\n    g();\n}\n"), 0);
    }

    #[test]
    fn a_plain_return_and_one_with_an_expect_of_the_lint_are_still_needless() {
        assert_eq!(returns("fn f() -> u8 {\n    return 1;\n}\n"), 1);
        let mut c = Config::default();
        c.set(Lint::NeedlessReturn, Level::Warn);
        // The expect is fulfilled by the finding, which it then allows: no output, as in clippy.
        let expect = "fn f() -> u8 {\n    #[expect(clippy::needless_return)]\n    return 1;\n}\n";
        assert_eq!(lint_source(expect, &c), []);
    }
}
