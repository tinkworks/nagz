//! `cognitive_complexity` (clippy's `cognitive_complexity.rs`). clippy counts on the HIR, after macros are expanded:
//! this counts what is written, and of the macros those of std, by what each of them expands to ([`std_macro`]).
//!
//! The score of a function is 1, and 1 for each `if`, `while` and `for` (a loop's condition and iteration are an `if` and a
//! `match` of two arms there), `.await`, `?` (a `match` of two arms), `match` of two arms or more, and arm with a guard.
//! A `return` (and a `?`, which returns) takes from it: all of them when the function's body has the type `Result`, half
//! of them otherwise, and one that follows a `return` with no expression between isn't counted. A closure is another
//! function, and so is an `async` block, which clippy doesn't report; a nested item is not part of the function.

use super::Sink;
use crate::source::own_attrs;
use crate::syntax::arguments::{self, OwnMacros, StdNames};
use crate::work::{counted, step};
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode, TextSize, WalkEvent};
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

/// The names that the package's other files give to macros of std's: this has the one file.
static NO_NAMES: StdNames =
    StdNames { open: std::collections::BTreeSet::new(), by_attribute: std::collections::BTreeSet::new(), exported: false };

/// How deep a macro's arguments are in those of another macro, at most.
const DEEPEST: usize = 8;

thread_local! {
    /// The macros that the last file looked at has, which each of its functions needs.
    static OWN: RefCell<Option<(SyntaxNode, Rc<OwnMacros<'static>>)>> = const { RefCell::new(None) };
}

/// What the `use`s of a file say of the names of macros: two answers, found once for each file.
#[derive(Clone, Copy)]
struct Imports {
    /// A `use` or `extern crate` names `pretty_assertions` or `assert_matches`, whose `assert_eq!` and the like expand to code that
    /// isn't std's. (The other lints take them for std's: their arguments are the same.)
    other_crate: bool,
    /// A `use` brings `ready` from `std::task`.
    ready: bool,
}

thread_local! {
    /// The imports of the last file looked at.
    static IMPORTS: RefCell<Option<(SyntaxNode, Imports)>> = const { RefCell::new(None) };
}

fn imports(node: &SyntaxNode) -> Imports {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    IMPORTS.with(|cell| {
        let mut cell = cell.borrow_mut();
        match cell.as_ref() {
            Some((file, answer)) if *file == root => *answer,
            _ => {
                let mut answer = Imports { other_crate: false, ready: false };
                for n in counted(root.descendants()).filter(|n| matches!(n.kind(), SyntaxKind::USE | SyntaxKind::EXTERN_CRATE)) {
                    let text = n.text().to_string().replace(char::is_whitespace, "");
                    answer.other_crate |= text.contains("pretty_assertions") || text.contains("assert_matches");
                    answer.ready |= text.contains("task::ready") || (text.contains("task::{") && text.contains("ready"));
                }
                *cell = Some((root, answer));
                answer
            }
        }
    })
}

fn own_macros(node: &SyntaxNode) -> Rc<OwnMacros<'static>> {
    let root = node.ancestors().last().unwrap_or_else(|| node.clone());
    OWN.with(|cell| {
        let mut cell = cell.borrow_mut();
        match cell.as_ref() {
            Some((file, own)) if *file == root => Rc::clone(own),
            _ => {
                let own = Rc::new(OwnMacros::new(&root, &NO_NAMES));
                *cell = Some((root, Rc::clone(&own)));
                own
            }
        }
    })
}

/// Run the lint on a function `node`.
pub(super) fn check_fn(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(f) = ast::Fn::cast(node.clone()) else { return };
    let (Some(body), Some(name)) = (f.body(), f.name()) else { return };
    let kind = body_type(f.ret_type(), &body, false);
    let mut run = Run::new(node);
    run.score(body.syntax(), kind, name.syntax().text_range().start(), node);
    run.finish(config, sink);
}

/// Run the lint on a closure `node`.
pub(super) fn check_closure(node: &SyntaxNode, config: &Config, sink: &mut Sink<'_>) {
    let Some(closure) = ast::ClosureExpr::cast(node.clone()) else { return };
    let Some(start) = closure.param_list().map(|p| p.syntax().text_range().start()) else { return };
    let mut run = Run::new(node);
    run.closure(&closure, start, node);
    run.finish(config, sink);
}

/// What the type of a function's body is, as far as the code says: the body of a function that returns a `Result` has that
/// type, when it ends in an expression.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Body {
    Result,
    Other,
    /// A path that may be a `Result` by another name.
    Unknown,
}

fn body_type(ret: Option<ast::RetType>, body: &ast::BlockExpr, is_closure: bool) -> Body {
    // A block that ends in a statement has the type of what it ends in: `()` or `!`, not the function's.
    if body.stmt_list().is_some_and(|l| l.tail_expr().is_none()) {
        return Body::Other;
    }
    match ret.and_then(|r| r.ty()) {
        Some(ty) => type_kind(&ty),
        // A closure's type is what the code around it makes of it.
        None if is_closure => Body::Unknown,
        None => Body::Other,
    }
}

fn type_kind(ty: &ast::Type) -> Body {
    match ty {
        ast::Type::ParenType(p) => p.ty().map_or(Body::Unknown, |t| type_kind(&t)),
        ast::Type::PathType(p) => {
            let Some(segment) = p.path().and_then(|p| p.segment()) else { return Body::Unknown };
            let Some(name) = segment.name_ref() else { return Body::Unknown };
            match name.text() {
                "Result" => Body::Result,
                "Option" | "Vec" | "String" | "Box" | "Rc" | "Arc" | "Cow" | "bool" | "char" | "str" | "u8" | "u16" | "u32" | "u64"
                | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "f32" | "f64" | "HashMap" | "HashSet"
                | "BTreeMap" | "BTreeSet" | "Ordering" | "PathBuf" | "Duration" | "Poll" => Body::Other,
                _ => Body::Unknown,
            }
        }
        ast::Type::InferType(_) | ast::Type::MacroType(_) | ast::Type::ForType(_) => Body::Unknown,
        _ => Body::Other,
    }
}

/// What one walk over a body counted.
#[derive(Default, Clone, Copy)]
struct Counts {
    cc: u64,
    returns: u64,
    /// Calls of macros that this can't see into.
    unknown: u64,
    /// Something in it is for some builds only.
    cfg: bool,
}

impl Counts {
    /// The score of a body of that type: what `return`s take from it.
    fn adjusted(self, kind: Body) -> u64 {
        let adjust = if kind == Body::Result { self.returns } else { self.returns / 2 };
        if self.cc >= adjust { self.cc - adjust } else { self.cc }
    }
}

/// A function or closure to say something of, when the numbers say it.
struct Found {
    /// Where clippy points, and the node whose attributes set the level.
    start: TextSize,
    at: SyntaxNode,
    /// The score in each way it could be counted, and the macros that may add or take.
    scores: Vec<(u64, u64)>,
}

struct Run {
    own: OnceCell<Rc<OwnMacros<'static>>>,
    from: SyntaxNode,
    found: Vec<Found>,
    /// Where each level of macro arguments is, to put a place in them in the file: where the arguments start in the
    /// text around, and how many characters this puts before them.
    maps: Vec<(TextSize, TextSize)>,
    /// The call, in the file, whose arguments the walk is in.
    call: Option<SyntaxNode>,
    /// Is what is for some builds only counted?
    cfg: bool,
}

impl Run {
    fn new(from: &SyntaxNode) -> Run {
        Run { own: OnceCell::new(), from: from.clone(), found: Vec::new(), maps: Vec::new(), call: None, cfg: true }
    }

    fn own(&self) -> &OwnMacros<'static> {
        self.own.get_or_init(|| own_macros(&self.from))
    }

    /// Count the body `root`, in each way it could be, and keep what is found.
    fn score(&mut self, root: &SyntaxNode, kind: Body, start: TextSize, at: &SyntaxNode) {
        let outer = self.cfg;
        self.cfg = true;
        let first = self.walk(root);
        let mut counts = vec![first];
        if first.cfg {
            self.cfg = false;
            counts.push(self.walk(root));
        }
        self.cfg = outer;
        let kinds: &[Body] = if kind == Body::Unknown { &[Body::Result, Body::Other] } else { &[kind] };
        // The first is what is said: the walk of all of the code, and a `Result` where it could be one.
        let scores = counts.iter().flat_map(|c| kinds.iter().map(|&k| (c.adjusted(k), c.unknown))).collect();
        self.found.push(Found { start, at: at.clone(), scores });
    }

    fn closure(&mut self, closure: &ast::ClosureExpr, start: TextSize, at: &SyntaxNode) {
        // An `async` closure's body is the closure inside it, which has the code.
        let Some(body) = closure.body().filter(|_| closure.async_token().is_none()) else {
            self.found.push(Found { start, at: at.clone(), scores: vec![(1, 0)] });
            return;
        };
        let block = ast::BlockExpr::cast(body.syntax().clone());
        let kind = block.map_or(Body::Unknown, |b| body_type(closure.ret_type(), &b, true));
        self.score(body.syntax(), kind, start, at);
    }

    /// The walk over `root` and what is in it, in the order the code has it, which is the order of clippy's visit.
    fn walk(&mut self, root: &SyntaxNode) -> Counts {
        let mut counts = Counts { cc: 1, ..Counts::default() };
        // The last thing visited was a `return`.
        let mut after_return = false;
        let mut events = root.preorder();
        while let Some(event) = events.next() {
            let WalkEvent::Enter(node) = event else { continue };
            step(1);
            let kind = node.kind();
            if is_not_walked(&node) {
                after_return &= kind != SyntaxKind::BLOCK_EXPR;
                events.skip_subtree();
                continue;
            }
            match gate(&node) {
                Gate::Always => {}
                Gate::Never => {
                    events.skip_subtree();
                    continue;
                }
                Gate::Sometimes => {
                    counts.cfg = true;
                    if !self.cfg {
                        events.skip_subtree();
                        continue;
                    }
                }
            }
            match kind {
                SyntaxKind::CLOSURE_EXPR => {
                    after_return = false;
                    events.skip_subtree();
                    // One in a macro's arguments isn't a node of the file.
                    if self.cfg
                        && !self.maps.is_empty()
                        && let Some(closure) = ast::ClosureExpr::cast(node.clone())
                        && let Some(start) = closure.param_list().map(|p| self.in_file(p.syntax().text_range().start()))
                        && let Some(call) = self.call.clone()
                    {
                        self.closure(&closure, start, &call);
                    }
                }
                SyntaxKind::MACRO_CALL => {
                    after_return = false;
                    events.skip_subtree();
                    self.macro_call(&node, &mut counts);
                }
                SyntaxKind::RETURN_EXPR => {
                    if !after_return {
                        counts.returns += 1;
                    }
                    after_return = true;
                }
                _ => {
                    // What is an expression of the HIR, which has no parentheses.
                    if kind != SyntaxKind::PAREN_EXPR && ast::Expr::can_cast(kind) {
                        after_return = false;
                    }
                    match kind {
                        SyntaxKind::IF_EXPR | SyntaxKind::WHILE_EXPR | SyntaxKind::FOR_EXPR | SyntaxKind::AWAIT_EXPR => counts.cc += 1,
                        SyntaxKind::TRY_EXPR => {
                            counts.cc += 1;
                            counts.returns += 1;
                        }
                        SyntaxKind::MATCH_EXPR => {
                            let arms = ast::MatchExpr::cast(node).and_then(|m| m.match_arm_list()).map(|l| l.arms().collect::<Vec<_>>());
                            let mut arms = arms.unwrap_or_default();
                            // An arm that some builds don't have.
                            arms.retain(|a| match gate(a.syntax()) {
                                Gate::Always => true,
                                Gate::Never => false,
                                Gate::Sometimes => {
                                    counts.cfg = true;
                                    self.cfg
                                }
                            });
                            counts.cc += u64::from(arms.len() > 1) + arms.iter().filter(|a| a.guard().is_some()).count() as u64;
                        }
                        _ => {}
                    }
                }
            }
        }
        counts
    }

    /// A place in the text of the arguments that the walk is in, in the file.
    fn in_file(&self, mut at: TextSize) -> TextSize {
        for &(opens, before) in self.maps.iter().rev() {
            at = opens + TextSize::from(1) + at.checked_sub(before).unwrap_or_default();
        }
        at
    }

    /// What the call `node` of a macro adds.
    fn macro_call(&mut self, node: &SyntaxNode, counts: &mut Counts) {
        let Some(call) = ast::MacroCall::cast(node.clone()) else { return };
        let Some((name, tree)) = arguments::name_and_tree(node) else {
            counts.unknown += 1;
            return;
        };
        let name = name.text().strip_prefix("r#").unwrap_or(name.text()).to_string();
        let Some(known) = std_macro(&call, &name, self.own()) else {
            counts.unknown += 1;
            return;
        };
        counts.cc += known.adds;
        counts.returns += known.returns;
        if !known.walks || !needs_walk(&tree) {
            return;
        }
        let Some(values) = arguments::values(&call, self.own()) else {
            counts.unknown += 1;
            return;
        };
        if self.maps.len() >= DEEPEST {
            counts.unknown += 1;
            return;
        }
        let Some(first) = values.nodes.first() else { return };
        let root = first.ancestors().last().unwrap_or_else(|| first.clone());
        let after = if name == "matches" { 6 } else { 2 };
        let inside = tree.text_range().len().checked_sub(TextSize::from(2)).unwrap_or_default();
        let before = root.text_range().end().checked_sub(inside + TextSize::from(after)).unwrap_or_default();
        self.maps.push((tree.text_range().start(), before));
        let outermost = self.call.is_none();
        if outermost {
            self.call = Some(node.clone());
        }
        for arg in &values.nodes {
            // What a macro that takes an array or a pattern parses is a file: its function has the code.
            let body = if arg.kind() == SyntaxKind::SOURCE_FILE {
                arg.descendants().find_map(ast::Fn::cast).and_then(|f| f.body()).map(|b| b.syntax().clone())
            } else {
                Some(arg.clone())
            };
            if let Some(body) = body {
                let inner = self.walk(&body);
                counts.cc += inner.cc - 1;
                counts.returns += inner.returns;
                counts.unknown += inner.unknown;
                counts.cfg |= inner.cfg;
            }
        }
        if outermost {
            self.call = None;
        }
        self.maps.pop();
    }

    /// Say what was found, when it is more than the threshold however it is counted.
    fn finish(self, config: &Config, sink: &mut Sink<'_>) {
        for found in self.found {
            let limit = limit_at(&found.at).unwrap_or(config.cognitive_complexity_threshold);
            // A macro that this can't see into may take one from the score (a `return` where the function returns a `Result`)
            // or add any number: only what is over the threshold with those taken is said.
            if found.scores.iter().any(|&(cc, unknown)| cc.saturating_sub(unknown) <= limit) {
                continue;
            }
            if has_attribute_macro(&found.at) {
                continue;
            }
            let cc = found.scores.first().map_or(0, |s| s.0);
            sink(
                Lint::CognitiveComplexity,
                &found.at,
                found.start,
                format!("the function has a cognitive complexity of ({cc}/{limit})").into(),
            );
        }
    }
}

/// Is `node` something that clippy doesn't count as part of the function it is in?
fn is_not_walked(node: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let kind = node.kind();
    match kind {
        K::MACRO_CALL | K::CLOSURE_EXPR => false,
        K::ATTR | K::TOKEN_TREE | K::GENERIC_ARG_LIST | K::CONST_ARG => true,
        K::BLOCK_EXPR => ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.async_token().is_some() || b.const_token().is_some()),
        _ => ast::Item::can_cast(kind) || ast::Pat::can_cast(kind) || ast::Type::can_cast(kind),
    }
}

/// Which builds have `node`, by its `#[cfg(..)]`s.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Gate {
    Always,
    Never,
    /// Some builds, as far as the code says.
    Sometimes,
}

fn gate(node: &SyntaxNode) -> Gate {
    if node.first_child().is_none_or(|c| c.kind() != SyntaxKind::ATTR) {
        return Gate::Always;
    }
    let mut out = Gate::Always;
    for attr in own_attrs(node) {
        let Some(predicate) = attr.strip_prefix("cfg(").and_then(|a| a.strip_suffix(')')) else { continue };
        match crate::cfg::known(predicate) {
            Some(true) => {}
            Some(false) => return Gate::Never,
            None => out = Gate::Sometimes,
        }
    }
    out
}

/// What a macro of std adds to the score.
struct Known {
    adds: u64,
    returns: u64,
    /// Its arguments may have what the walk counts.
    walks: bool,
}

/// What the call of the macro `name` adds when it is std's, which it is as far as its path and the file say.
fn std_macro(call: &ast::MacroCall, name: &str, own: &OwnMacros<'_>) -> Option<Known> {
    let of_task = || {
        let path = call.path()?;
        let qualifier = path.qualifier().map(|q| q.to_string().replace(' ', ""));
        match qualifier.as_deref().map(|q| q.trim_start_matches("::")) {
            Some("std::task" | "core::task") => Some(true),
            Some(_) => None,
            None => Some(!own.defines(call) && imports(call.syntax()).ready),
        }
    };
    if name == "ready" {
        return of_task()?.then_some(Known { adds: 1, returns: 1, walks: true });
    }
    if !arguments::is_std(call, own) {
        return None;
    }
    let by_name_alone = call.path().is_some_and(|p| p.qualifier().is_none());
    if by_name_alone && (name.contains("assert") || name == "matches") && imports(call.syntax()).other_crate {
        return None;
    }
    let (adds, walks) = match name {
        // `if !cond { panic!(..) }`, and `match (&a, &b) { (l, r) => if !(*l == *r) { .. } }`; and `matches!`:
        // `match e { p if g => true, _ => false }`, two arms, with the guard that the walk of the arms counts.
        "assert" | "assert_eq" | "assert_ne" | "matches" => (1, true),
        // The same behind an `if cfg!(debug_assertions)`.
        "debug_assert" | "debug_assert_eq" | "debug_assert_ne" => (2, true),
        "dbg" | "eprint" | "eprintln" | "format" | "format_args" | "panic" | "print" | "println" | "todo" | "unimplemented"
        | "unreachable" | "vec" | "write" | "writeln" => (0, true),
        "column" | "compile_error" | "concat" | "env" | "file" | "include_bytes" | "include_str" | "line" | "module_path"
        | "option_env" | "stringify" | "thread_local" | "cfg" => (0, false),
        _ => return None,
    };
    Some(Known { adds, returns: 0, walks })
}

/// Can what is in a macro's arguments have anything that the walk counts, or a macro? It may say yes for nothing.
fn needs_walk(tree: &SyntaxNode) -> bool {
    use SyntaxKind as K;
    let tokens = counted(tree.descendants_with_tokens()).filter_map(NodeOrToken::into_token);
    tokens.into_iter().any(|t| {
        matches!(
            t.kind(),
            K::IF_KW | K::MATCH_KW | K::WHILE_KW | K::FOR_KW | K::RETURN_KW | K::QUESTION | K::AWAIT_KW | K::PIPE | K::PIPE2 | K::BANG
        )
    })
}

/// The threshold that a `#[clippy::cognitive_complexity = ".."]` on `node` or what is around it sets.
fn limit_at(node: &SyntaxNode) -> Option<u64> {
    counted(node.ancestors()).find_map(|n| {
        own_attrs(&n).filter_map(|a| a.strip_prefix("clippy::cognitive_complexity=\"")?.strip_suffix('"')?.parse().ok()).last()
    })
}

/// Does an attribute on `node` or what is around it write the function: is it a macro that this can't see into?
pub(super) fn has_attribute_macro(node: &SyntaxNode) -> bool {
    // What a file starts with (`#![..]`) is the crate's or the module's own, and no macro rewrites a function by it.
    counted(node.ancestors()).filter(|n| n.kind() != SyntaxKind::SOURCE_FILE).any(|n| own_attrs(&n).any(|a| is_attribute_macro(&a)))
}

/// Is the attribute `text`, as [`crate::modtree::attr_text`] gives it, one that rustc or clippy reads, and leaves the code as it is?
fn is_attribute_macro(text: &str) -> bool {
    if let Some((_, inner)) = crate::source::cfg_attr(text) {
        return inner.into_iter().any(is_attribute_macro);
    }
    if let Some(inner) = text.strip_prefix("unsafe(").and_then(|t| t.strip_suffix(')')) {
        return is_attribute_macro(inner);
    }
    let path = text.split(['(', '=']).next().unwrap_or_default();
    if path.starts_with("clippy::") || path.starts_with("rustfmt::") || path.starts_with("diagnostic::") || path.starts_with("rustc_") {
        return false;
    }
    !matches!(
        path,
        "allow"
            | "automatically_derived"
            | "cfg"
            | "cold"
            | "crate_name"
            | "crate_type"
            | "deny"
            | "debugger_visualizer"
            | "deprecated"
            | "derive"
            | "doc"
            | "expect"
            | "export_name"
            | "feature"
            | "forbid"
            | "global_allocator"
            | "ignore"
            | "inline"
            | "link_name"
            | "link_section"
            | "macro_export"
            | "macro_use"
            | "naked"
            | "no_builtins"
            | "no_core"
            | "no_implicit_prelude"
            | "must_use"
            | "no_main"
            | "no_mangle"
            | "no_std"
            | "non_exhaustive"
            | "panic_handler"
            | "path"
            | "proc_macro"
            | "proc_macro_attribute"
            | "proc_macro_derive"
            | "recursion_limit"
            | "repr"
            | "should_panic"
            | "target_feature"
            | "test"
            | "used"
            | "windows_subsystem"
            | "track_caller"
            | "type_length_limit"
            | "warn"
    )
}
