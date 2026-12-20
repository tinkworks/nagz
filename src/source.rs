//! One file: parse it, run every lint that isn't allowed, drop what an attribute allows.

use crate::modtree::{Inherited, attr_text};
use crate::{Config, Level, Lint, cfg, depth, tokens};
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasName};
use ra_ap_syntax::{AstNode, NodeOrToken, SourceFile, SyntaxKind, SyntaxNode, SyntaxToken, TextSize};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, LazyCell};
use std::collections::HashMap;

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
    lint_source_with(text, config, &Inherited { attrs: Vec::new(), test: in_test_file, test_code: in_test_file })
}

/// [`lint_source`] for a file that inherits `above` from the modules that declare it: their
/// `allow`s apply, and a `#[cfg(test)]` among them makes the whole file test code. The lints that need the file's
/// crate see a crate with this one file. A text whose code nests too deep to be checked has none:
/// [`Report::unchecked`](crate::Report::unchecked) is where a run says so.
#[must_use]
pub fn lint_source_with(text: &str, config: &Config, above: &Inherited) -> Vec<Finding> {
    let work = || lint_syntax(text, &depth::tree(text), config, above);
    let mut out = depth::within(text, work).unwrap_or_default();
    let crate_wide = crate::crate_lints::lint_alone(text, config, above);
    if !crate_wide.is_empty() {
        out.extend(crate_wide);
        out.sort_by_key(|f| (f.line, f.column));
    }
    out
}

/// The lints that read one file and nothing else: [`lint_source_with`] without those that need its crate. `file` is
/// `text`, parsed.
pub(crate) fn lint_syntax(text: &str, file: &SourceFile, config: &Config, above: &Inherited) -> Vec<Finding> {
    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    let macros = LazyCell::new(|| macros_making_tests(file.syntax()));
    let mut report = |lint: Lint, node: &SyntaxNode, start: TextSize, message: String, inner: &tokens::Scope| {
        let own: Vec<String> = attrs_outermost_first(node);
        let inside = || own.iter().chain(inner.attrs.iter()).map(String::as_str);
        let test = above.test || inside().any(needs_test);
        let level = config.level_at(lint, test, above.attrs.iter().map(String::as_str).chain(inside()));
        if level == Level::Allow {
            return;
        }
        let in_tests_allowed = match lint {
            Lint::UnwrapUsed => config.allow_unwrap_in_tests,
            Lint::DbgMacro => config.allow_dbg_in_tests,
            _ => false,
        };
        if in_tests_allowed && (above.test_code || inside().any(is_test_attr) || may_be_made_a_test(node, inside(), above.test, &macros)) {
            return;
        }
        if lint == Lint::UnwrapUsed && config.allow_unwrap_in_consts && inner.constant {
            return;
        }
        let (line, column) = lines.position(text, start);
        out.push(Finding { lint, level, line, column, message });
    };
    let outside = tokens::Scope::default();
    let names = tokens::Names::default();
    for node in file.syntax().descendants() {
        let mut at = |lint: Lint, node: &SyntaxNode, message: String| report(lint, node, head_start(node), message, &outside);
        match node.kind() {
            SyntaxKind::MACRO_CALL => {
                if let Some(call) = ast::MacroCall::cast(node.clone()) {
                    if let Some((lint, message)) = std_macro(&call) {
                        at(lint, &node, message.into());
                    }
                    for found in tokens::macro_arguments(&call, &names) {
                        report(found.lint, &node, found.start, found.message.into(), &found.scope);
                    }
                }
            }
            SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::CALL_EXPR | SyntaxKind::REF_EXPR | SyntaxKind::ARRAY_EXPR => {
                if let Some((lint, message)) = ast::Expr::cast(node.clone()).and_then(|e| expression(&e, None, &names)) {
                    let scope = if lint == Lint::UnwrapUsed { &tokens::Scope::outside(&node) } else { &outside };
                    report(lint, &node, tokens::expr_start(&node), message.into(), scope);
                }
            }
            SyntaxKind::CLOSURE_EXPR => {
                if let Some(c) = ast::ClosureExpr::cast(node.clone()) {
                    signature_types(c.param_list(), c.ret_type(), config, &mut at);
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
            SyntaxKind::RECORD_FIELD | SyntaxKind::TUPLE_FIELD | SyntaxKind::STATIC | SyntaxKind::CONST | SyntaxKind::LET_STMT => {
                if let Some(ty) = node.children().find_map(ast::Type::cast).filter(|_| !in_trait_impl(&node) && !in_extern_block(&node)) {
                    complexity(&ty, false, config, &mut at);
                }
            }
            _ => {}
        }
    }
    out
}

/// What `unwrap_used` or `byte_char_slices` says of `e` itself. `call` is the macro call that `e` is an argument of,
/// when it is in a tree of its own; `names` are the file's.
pub(crate) fn expression(e: &ast::Expr, call: Option<&SyntaxNode>, names: &tokens::Names) -> Option<(Lint, &'static str)> {
    match e {
        ast::Expr::MethodCallExpr(call) => {
            let no_args = call.arg_list().is_some_and(|a| a.args().next().is_none());
            let message = tokens::unwrap_message(call.name_ref()?.text())?;
            no_args.then_some((Lint::UnwrapUsed, message))
        }
        ast::Expr::CallExpr(function_call) => tokens::unwrap_by_path(function_call, call, names).map(|message| (Lint::UnwrapUsed, message)),
        _ => tokens::is_byte_char_slice(e).then_some((Lint::ByteCharSlices, tokens::BYTE_CHARS)),
    }
}

type Sink<'a> = dyn FnMut(Lint, &SyntaxNode, String) + 'a;

/// What `dbg_macro` or `todo` says of `call` itself.
pub(crate) fn std_macro(call: &ast::MacroCall) -> Option<(Lint, &'static str)> {
    let path = call.path()?;
    // `dbg!` and `std::dbg!` are std's; `my::dbg!` isn't.
    let std_path = path.qualifier().is_none_or(|q| matches!(q.to_string().as_str(), "std" | "core" | "::std" | "::core"));
    match path.segment()?.name_ref()?.text() {
        "dbg" if std_path => Some((Lint::DbgMacro, tokens::DBG)),
        "todo" if std_path => Some((Lint::Todo, tokens::TODO)),
        _ => None,
    }
}

fn fn_lints(f: &ast::Fn, config: &Config, at: &mut Sink<'_>) {
    let node = f.syntax();
    if in_extern_block(node) {
        return;
    }
    if f.unsafe_token().is_some() {
        at(Lint::UnsafeCode, node, "declaration of an `unsafe` function".into());
    }
    // The trait's signature forces an impl's: clippy reads neither its length nor its types.
    let in_trait_impl = in_trait_impl(node);
    if let Some(params) = f.param_list() {
        let count = params.params().count() + usize::from(params.self_param().is_some());
        if count > config.too_many_arguments_threshold && !in_trait_impl && f.abi().is_none() {
            let message = format!("this function has too many arguments ({count}/{})", config.too_many_arguments_threshold);
            let anchor = f.name().map_or_else(|| node.clone(), |n| n.syntax().clone());
            at(Lint::TooManyArguments, &anchor, message);
        }
    }
    if !in_trait_impl {
        // An `async fn`'s type is one the compiler wrote (`impl Future<Output = ..>`), which clippy leaves alone.
        let written = f.ret_type().filter(|_| f.async_token().is_none());
        signature_types(f.param_list(), written, config, at);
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

/// `type_complexity` on the types a function or a closure writes.
fn signature_types(params: Option<ast::ParamList>, ret: Option<ast::RetType>, config: &Config, at: &mut Sink<'_>) {
    let receiver = params.as_ref().and_then(ast::ParamList::self_param).and_then(|p| p.ty());
    for ty in receiver.into_iter().chain(params.iter().flat_map(ast::ParamList::params).filter_map(|p| p.ty())) {
        complexity(&ty, true, config, at);
    }
    if let Some(ty) = ret.and_then(|r| r.ty()) {
        complexity(&ty, false, config, at);
    }
}

/// clippy's `type_complexity`: a score that grows with the type's size and, for each level of
/// nesting, with the names in it. Types in a signature, a field, a `let`, a `static` or a `const`.
fn complexity(ty: &ast::Type, parameter: bool, config: &Config, at: &mut Sink<'_>) {
    if crate::complexity::score(ty, parameter) > config.type_complexity_threshold {
        at(Lint::TypeComplexity, ty.syntax(), "very complex type used. Consider factoring parts into `type` definitions".into());
    }
}

/// Is `node` an item of an `impl Trait for T`?
fn in_trait_impl(node: &SyntaxNode) -> bool {
    node.parent().and_then(|list| list.parent()).and_then(ast::Impl::cast).is_some_and(|i| i.trait_().is_some())
}

/// Is `node` an item of an `extern` block, which declares and doesn't define?
fn in_extern_block(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| p.kind() == SyntaxKind::EXTERN_ITEM_LIST)
}

/// May a macro make a `#[test]` of what `node`, under the attributes `attrs`, is in? One of the file's shows what it
/// does, and `test`, which says that only a test build has the file, decides for the others.
fn may_be_made_a_test<'a>(node: &SyntaxNode, mut attrs: impl Iterator<Item = &'a str>, test: bool, macros: &HashMap<String, bool>) -> bool {
    (test && attrs.any(|a| !is_builtin(a))) || item_macro(node).is_some_and(|name| macros.get(&name).copied().unwrap_or(test))
}

/// The name of the macro that `node` is a call of, when it stands where items do, so that it may make functions.
fn item_macro(node: &SyntaxNode) -> Option<String> {
    let items = [SyntaxKind::SOURCE_FILE, SyntaxKind::ITEM_LIST, SyntaxKind::MACRO_ITEMS];
    let call = ast::MacroCall::cast(node.clone()).filter(|_| node.parent().is_some_and(|p| items.contains(&p.kind())))?;
    Some(call.path()?.segment()?.name_ref()?.text().to_string())
}

/// The macros that a file defines, each with whether it makes a `#[test]` of what it is given. Not those that call
/// another macro, which may.
fn macros_making_tests(file: &SyntaxNode) -> HashMap<String, bool> {
    let mut out = HashMap::new();
    for rules in file.descendants().filter_map(ast::MacroRules::cast) {
        let (Some(name), Some(body)) = (rules.name(), rules.token_tree()) else { continue };
        let tokens = || body.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
        // In `#[test]`, `#[tokio::test]` or `#[cfg(test)]`, and not a word of the macro's own.
        let in_attribute = |t: &SyntaxToken| {
            let mut before = t.parent_ancestors().filter_map(|n| n.prev_sibling_or_token());
            before.any(|e| e.kind() == SyntaxKind::POUND)
        };
        let test = tokens().any(|t| t.text().contains("test") && in_attribute(&t));
        if test || !tokens().any(|t| t.kind() == SyntaxKind::BANG) {
            *out.entry(name.text().to_string()).or_default() |= test;
        }
    }
    out
}

/// An attribute's name, without its path, from its text as [`attr_text`] gives it.
fn attr_name(attr: &str) -> &str {
    let path = attr.split(['(', '=', '[', '{']).next().unwrap_or(attr);
    path.rsplit("::").next().unwrap_or(path)
}

/// Does the attribute make what it is on clippy's test code: `#[cfg(test)]` and nothing more in the `cfg`, `#[test]`, or
/// one named after it (`#[tokio::test]`, `#[rstest]`), which is taken to make a `#[test]`?
pub(crate) fn is_test_attr(attr: &str) -> bool {
    match attr.strip_prefix("cfg_attr(").and_then(|rest| rest.strip_suffix(')')) {
        Some(rest) => cfg::split(rest).into_iter().skip(1).any(is_test_attr),
        None => attr == "cfg(test)" || attr_name(attr).contains("test"),
    }
}

/// Does the attribute keep what it is on out of every build but a test's?
pub(crate) fn needs_test(attr: &str) -> bool {
    let cfg = attr.strip_prefix("cfg(").and_then(|rest| rest.strip_suffix(')'));
    match cfg {
        Some(of) => {
            of == "test" || (of.contains("test") && cfg::together([of]) == Some(true) && cfg::together([of, "not(test)"]) == Some(false))
        }
        None => !attr.starts_with("cfg_attr(") && is_test_attr(attr),
    }
}

/// The compiler's own attributes that code outside the standard library has, and its tools': any other is a macro's.
const BUILTIN: &[&str] = &[
    "allow",
    "automatically_derived",
    "cfg",
    "cfg_attr",
    "cold",
    "deny",
    "deprecated",
    "derive",
    "doc",
    "expect",
    "export_name",
    "feature",
    "forbid",
    "global_allocator",
    "ignore",
    "inline",
    "instruction_set",
    "link",
    "link_name",
    "link_section",
    "macro_export",
    "macro_use",
    "must_use",
    "no_mangle",
    "no_std",
    "non_exhaustive",
    "panic_handler",
    "path",
    "recursion_limit",
    "repr",
    "should_panic",
    "target_feature",
    "track_caller",
    "type_length_limit",
    "unsafe",
    "used",
    "warn",
];

fn is_builtin(attr: &str) -> bool {
    BUILTIN.contains(&attr_name(attr)) || attr.starts_with("clippy::") || attr.starts_with("rustfmt::")
}

/// The attributes of `node` itself, as [`attr_text`] gives them. With its doc comments they lead its children, so a long
/// list isn't read.
pub(crate) fn own_attrs(node: &SyntaxNode) -> impl Iterator<Item = String> + use<> {
    own_attr_nodes(node).map(|a| attr_text(&a))
}

/// [`own_attrs`], as nodes.
pub(crate) fn own_attr_nodes(node: &SyntaxNode) -> impl Iterator<Item = ast::Attr> + use<> {
    let children = ast::AnyHasAttrs::can_cast(node.kind()).then(|| node.children());
    let leading = children.into_iter().flatten().take_while(|n| matches!(n.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT));
    leading.filter_map(ast::Attr::cast)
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
    chain.iter().flat_map(own_attrs).collect()
}

/// Where a node's own text starts: after the attributes and comments that lead it, which is
/// where clippy points.
pub(crate) fn head_start(node: &SyntaxNode) -> TextSize {
    node.children_with_tokens()
        .find(|c| !matches!(c.kind(), SyntaxKind::ATTR | SyntaxKind::DOC_COMMENT | SyntaxKind::COMMENT | SyntaxKind::WHITESPACE))
        .map_or_else(|| node.text_range().start(), |c| c.text_range().start())
}

pub(crate) struct LineIndex {
    starts: Vec<u32>,
    /// The last place asked for and its column: many findings on one long line don't each count from its start.
    last: Cell<(u32, usize)>,
}

impl LineIndex {
    pub(crate) fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(u32::try_from(i + 1).unwrap_or(u32::MAX));
            }
        }
        LineIndex { starts, last: Cell::default() }
    }

    pub(crate) fn position(&self, text: &str, at: TextSize) -> (u32, u32) {
        let offset = u32::from(at);
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let (from, before) =
            Some(self.last.get()).filter(|(last, _)| (self.starts[line]..=offset).contains(last)).unwrap_or((self.starts[line], 0));
        let column = before + text.get(from as usize..offset as usize).map_or(0, |s| s.chars().count());
        self.last.set((offset, column));
        (u32::try_from(line + 1).unwrap_or(u32::MAX), u32::try_from(column + 1).unwrap_or(u32::MAX))
    }
}

/// The levels a crate root's inner attributes set for its whole crate, in order: the lint, the level, and whether
/// it holds in test code only.
pub(crate) fn crate_levels(text: &str) -> Vec<(Lint, Level, bool)> {
    depth::within(text, || inner_levels(text)).unwrap_or_default()
}

fn inner_levels(text: &str) -> Vec<(Lint, Level, bool)> {
    let file = depth::tree(text);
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
