//! What a macro call's arguments show.
//!
//! The parser keeps a macro's arguments as tokens, and clippy sees them expanded: `assert_eq!(x.unwrap(), 1)` is an
//! `unwrap` at the place it is written. So the arguments are parsed as a macro usually takes them, a call's arguments or
//! else a function's body, and the lints that look at one expression run on that tree. The tree gives what tokens alone
//! can't: where an expression starts, what is a pattern, and which attributes are above a place.

use crate::Lint;
use crate::modtree::attr_text;
use crate::nesting;
use crate::returns;
use crate::source::{self, head_start};
use crate::syntax::scan::wanted;
use crate::work::metered;
use ra_ap_syntax::ast::{self, HasArgList, HasAttrs, HasGenericArgs, HasGenericParams, HasName};
use ra_ap_syntax::{AstNode, Direction, Edition, NodeOrToken, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken, TextSize, WalkEvent};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What `unwrap_used` or `expect_used` says of a call of `method`, for the methods they cover.
pub(crate) fn unwrap_message(method: &str) -> Option<(Lint, &'static str)> {
    match method {
        "unwrap" => Some((Lint::UnwrapUsed, "used `unwrap()` on an `Option` or a `Result` value")),
        "unwrap_err" => Some((Lint::UnwrapUsed, "used `unwrap_err()` on a `Result` value")),
        "expect" => Some((Lint::ExpectUsed, "used `expect()` on an `Option` or a `Result` value")),
        "expect_err" => Some((Lint::ExpectUsed, "used `expect_err()` on a `Result` value")),
        _ => None,
    }
}

pub(crate) const DBG: &str = "the `dbg!` macro is intended as a debugging tool";
pub(crate) const TODO: &str = "`todo` should not be present in production code";
pub(crate) const PANIC: &str = "`panic` should not be present in production code";
pub(crate) const UNIMPLEMENTED: &str = "`unimplemented` should not be present in production code";
pub(crate) const UNREACHABLE: &str = "usage of the `unreachable!` macro";
pub(crate) const BYTE_CHARS: &str = "can be more succinctly written as a byte str";

/// `Option::unwrap(x)`, `<Result<u8, u8>>::unwrap_err(x)` and `(Option::unwrap)(x)`: the method called by its path, or
/// by that of an alias of the file. `outer` is the macro call that the tree of `call` is the arguments of, if it is.
pub(crate) fn unwrap_by_path(call: &ast::CallExpr, outer: Option<&SyntaxNode>, names: &Names) -> Option<(Lint, &'static str)> {
    let ast::Expr::PathExpr(function) = inside_parens(call.expr()?)? else { return None };
    let path = function.path()?;
    let method = path.segment()?.name_ref()?;
    let message = unwrap_message(method.text())?;
    call.arg_list()?.args().next()?;
    let of = path.qualifier()?;
    let of = match of.segment()?.type_anchor() {
        // `<Option<u8>>`, and not `<Option<u8> as Trait>`.
        Some(anchor) if anchor.as_token().is_none() => match anchor.syntax().children().find_map(ast::Type::cast)? {
            ast::Type::PathType(ty) => ty.path()?,
            _ => return None,
        },
        _ => of,
    };
    let err = matches!(method.text(), "unwrap_err" | "expect_err");
    let known = if is_option_or_result(&of) { can_panic(&of, err) } else { is_alias(of, call.syntax(), outer, err, names) };
    known.then_some(message)
}

fn is_option_or_result(path: &ast::Path) -> bool {
    path.segment().and_then(|s| s.name_ref()).is_some_and(|n| matches!(n.text(), "Option" | "Result"))
}

/// May the `Option` or `Result` that `path` is hold what the method panics at? Clippy is silent where it can't: a
/// `Result` whose error, or for `unwrap_err` whose value, has a type without values.
fn can_panic(path: &ast::Path, err: bool) -> bool {
    !type_arguments(path).nth(usize::from(!err)).is_some_and(|t| is_never(&t))
}

/// How many aliases of aliases are followed.
const MOST_ALIASES: usize = 8;

/// Is `path`, read at `from`, an alias that the file gives `Option` or `Result`? `err` says the error is unwrapped.
fn is_alias(mut path: ast::Path, from: &SyntaxNode, outer: Option<&SyntaxNode>, err: bool, names: &Names) -> bool {
    let mut from = from.clone();
    for _ in 0..MOST_ALIASES {
        let Some(name) = single_name(&path) else { return false };
        // Which of the alias's types it is for isn't looked at.
        if type_arguments(&path).any(|t| is_never(&t)) {
            return false;
        }
        let found = names.in_scope(&from, outer, name.text(), SyntaxKind::TYPE_ALIAS);
        let aliases: Vec<ast::TypeAlias> = found.into_iter().filter_map(ast::TypeAlias::cast).collect();
        // One for each `cfg`, perhaps: they must all say the same.
        let mut types = aliases.iter().map(|a| match a.ty() {
            Some(ast::Type::PathType(ty)) => ty.path(),
            _ => None,
        });
        let Some(Some(next)) = types.next() else { return false };
        if is_option_or_result(&next) {
            let panics = |p: &ast::Path| is_option_or_result(p) && can_panic(p, err);
            return panics(&next) && types.all(|p| p.as_ref().is_some_and(panics));
        }
        if aliases.len() > 1 {
            return false;
        }
        from = aliases[0].syntax().clone();
        path = next;
    }
    false
}

/// The name that is all of `path`, generic arguments aside.
fn single_name(path: &ast::Path) -> Option<ast::NameRef> {
    let segment = path.segment().filter(|s| path.qualifier().is_none() && s.coloncolon_token().is_none())?;
    segment.name_ref()
}

/// The types among the generic arguments of `path`'s last name.
fn type_arguments(path: &ast::Path) -> impl Iterator<Item = ast::Type> {
    let list = path.segment().and_then(|s| s.generic_arg_list());
    list.into_iter().flat_map(|l| l.generic_args()).filter_map(|a| match a {
        ast::GenericArg::TypeArg(t) => t.ty(),
        _ => None,
    })
}

/// Is `ty` one that has no values: `!` or `Infallible`?
fn is_never(ty: &ast::Type) -> bool {
    match ty {
        ast::Type::NeverType(_) => true,
        ast::Type::PathType(ty) => ty.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == "Infallible"),
        _ => false,
    }
}

/// The names in each scope of a file and of its macros' arguments, each scope read once.
pub(crate) struct Names {
    /// The edition that the file is parsed in, a year.
    year: u16,
    scopes: RefCell<HashMap<SyntaxNode, Rc<Inside>>>,
}

/// The items of a block, a module or a file.
#[derive(Default)]
struct Inside {
    /// By name: the items with it, and each `use` that has it in it.
    named: HashMap<String, Vec<SyntaxNode>>,
    /// It has a `use super::*`.
    sees_parent: bool,
}

impl Inside {
    fn of(scope: &SyntaxNode) -> Inside {
        let mut out = Inside::default();
        for item in scope.children().filter_map(ast::Item::cast) {
            let mut add = |name: &str| out.named.entry(name.to_string()).or_default().push(item.syntax().clone());
            if let ast::Item::Use(u) = &item {
                for tree in u.syntax().descendants().filter_map(ast::UseTree::cast) {
                    if let Some(rename) = tree.rename() {
                        rename.name().iter().for_each(|n| add(n.text()));
                    } else {
                        tree.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).iter().for_each(|n| add(n.text()));
                    }
                }
                out.sees_parent |= u.use_tree().is_some_and(|t| t.syntax().text() == "super::*");
            } else {
                item.syntax().children().find_map(ast::Name::cast).iter().for_each(|n| add(n.text()));
            }
        }
        out
    }
}

/// Does the `use` at `node` have the `name` for `std` or `core` itself, and for nothing else?
fn renames_std(node: &SyntaxNode, name: &str) -> bool {
    let of_std = |tree: &ast::UseTree| {
        let is_std = |path: &ast::Path| matches!(path.to_string().trim_start_matches("::"), "std" | "core");
        let path = tree.path()?;
        // `use std::{self as s}`.
        let around = tree.syntax().parent().and_then(|list| list.parent()).and_then(ast::UseTree::cast).and_then(|t| t.path());
        Some(match around {
            Some(around) => path.syntax().text() == "self" && is_std(&around),
            None => is_std(&path),
        })
    };
    let named = |tree: &ast::UseTree| match tree.rename() {
        Some(rename) => rename.name().is_some_and(|n| n.text() == name),
        None => tree.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).is_some_and(|n| n.text() == name),
    };
    node.descendants().filter_map(ast::UseTree::cast).filter(named).all(|tree| tree.rename().is_some() && of_std(&tree) == Some(true))
}

impl Names {
    pub(crate) fn new(year: u16) -> Names {
        Names { year, scopes: RefCell::default() }
    }

    fn inside(&self, scope: &SyntaxNode) -> Rc<Inside> {
        self.scopes.borrow_mut().entry(scope.clone()).or_insert_with(|| Rc::new(Inside::of(scope))).clone()
    }

    /// Is `path`, in the file, one name that a `use` gives to `std` or `core` there?
    pub(crate) fn is_std_renamed(&self, path: &ast::Path) -> bool {
        let Some(name) = single_name(path) else { return false };
        let uses = self.in_scope(path.syntax(), None, name.text(), SyntaxKind::USE);
        !uses.is_empty() && uses.iter().all(|u| renames_std(u, name.text()))
    }

    /// The items that `name` is at `from`, when all that the file calls that there are of `kind`: none when something
    /// else has the name, such as an import or a generic parameter, or nothing in sight has. `outer` is the macro call
    /// that the tree of `from` is the arguments of, if it is.
    fn in_scope(&self, from: &SyntaxNode, outer: Option<&SyntaxNode>, name: &str, kind: SyntaxKind) -> Vec<SyntaxNode> {
        let of_the_file = from.ancestors().last().is_some_and(|root| outer.is_some_and(|o| o.ancestors().last() == Some(root)));
        let outer = outer.filter(|_| !of_the_file);
        for scope in from.ancestors() {
            // The function around a macro's arguments isn't the file's.
            if outer.is_some() && scope.kind() == SyntaxKind::SOURCE_FILE {
                break;
            }
            if !matches!(scope.kind(), SyntaxKind::STMT_LIST | SyntaxKind::ITEM_LIST | SyntaxKind::SOURCE_FILE) {
                let generics = ast::AnyHasGenericParams::cast(scope).and_then(|s| s.generic_param_list());
                let mut params = generics.iter().flat_map(ast::GenericParamList::generic_params);
                if params.any(|p| p.syntax().children().find_map(ast::Name::cast).is_some_and(|n| n.text() == name)) {
                    return Vec::new();
                }
                continue;
            }
            let inside = self.inside(&scope);
            if let Some(found) = inside.named.get(name) {
                return if found.iter().all(|item| item.kind() == kind) { found.clone() } else { Vec::new() };
            }
            // A module doesn't see what is around it without `use super::*`.
            if scope.kind() == SyntaxKind::ITEM_LIST && !inside.sees_parent {
                return Vec::new();
            }
        }
        outer.map_or_else(Vec::new, |call| self.in_scope(call, None, name, kind))
    }
}

/// Macros whose tokens never become the code they look like: they turn into text, or into tokens for another macro.
fn keeps_tokens(name: &str) -> bool {
    matches!(name, "quote" | "quote_spanned" | "parse_quote" | "parse_quote_spanned" | "stringify" | "macro_rules")
}

/// Macros of an expression, a pattern with its guard, and perhaps a message.
fn takes_a_pattern(name: &str) -> bool {
    matches!(name, "matches" | "assert_matches" | "debug_assert_matches")
}

/// Macros that make a function of a `static`'s value, so it is no constant.
fn runs_a_static(name: &str) -> bool {
    matches!(name, "thread_local" | "lazy_static")
}

/// Macros that take a reference to each argument (std's comparing and formatting ones, and the usual loggers), where
/// clippy leaves an array that is a whole argument alone: the reference is the macro's.
const BORROWS_ARGUMENTS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "bail",
    "debug",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "error",
    "format",
    "format_args",
    "info",
    "log",
    "panic",
    "print",
    "println",
    "todo",
    "trace",
    "unimplemented",
    "unreachable",
    "warn",
    "write",
    "writeln",
];

/// Does the macro `name` hand on each value that it is given as one of its own expressions, as those of std's and the usual loggers do?
/// clippy's `panic_in_result_fn` then finds no `assert!` or the like that is the whole of one: `vec![assert!(a)]`, but not
/// `vec![{ assert!(a); 1 }]`. It does find a `dbg!`, a `todo!` or a `panic!` there.
fn hands_on_values(name: &str) -> bool {
    BORROWS_ARGUMENTS.contains(&name) || takes_a_pattern(name) || matches!(name, "dbg" | "try" | "vec")
}

/// Does the macro `name` hand on the items that it is given as they are? Clippy is silent on a function that a macro writes with a
/// `$body:block` in it, as libc's `f!` does, and a call doesn't show which it is.
fn hands_on_items(name: &str) -> bool {
    name == "cfg_if"
}

/// What is around a place inside a macro's arguments, within the macro call.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    /// The attributes above it, outermost first, as [`attr_text`] gives them.
    pub(crate) attrs: Rc<Vec<String>>,
    /// A constant is computed there ([`const_context`]).
    pub(crate) constant: bool,
    /// What makes it one is in the arguments, so the macro may read it in its own way.
    pub(crate) written: bool,
    /// The finding is on an attribute that a `cfg_attr` gives: a build that its last predicate leaves out has no such attribute.
    pub(crate) given: bool,
    /// Whether clippy takes the place for test code by what is around it in what a macro writes, or in the arguments of one of std's, where all of that
    /// is known. What the macro may make of it isn't asked then, but for `unexpanded`.
    pub(crate) in_tests: Option<bool>,
    /// The macros whose calls, in what another macro writes, have the finding in their arguments and aren't expanded there: what they make of it isn't
    /// shown.
    pub(crate) unexpanded: Vec<String>,
    /// The finding is only one where the build with `cfg(test)` that clippy makes here is known to have the place.
    pub(crate) sure: bool,
    /// The finding is only one where clippy has this lint, which found something at the same place, at allow.
    pub(crate) shadow: Option<Lint>,
    /// The finding is in the head of the file, on its own attributes or docs: how many of its `#![..]`s are above it.
    pub(crate) head: Option<usize>,
    /// The levels are those of the crate itself: clippy looks at the attributes of a crate before it goes into it.
    pub(crate) of_crate: bool,
    /// The finding is on an attribute of the file itself, and has the levels of what loads the file.
    pub(crate) of_what_loads: bool,
    /// The macro call that has the finding, where the levels are asked at another: the call in the file that writes it.
    pub(crate) by: Option<SyntaxNode>,
    /// Where the node of a finding in the arguments of a macro of std's ends, in the text that has the call.
    pub(crate) end: Option<TextSize>,
    /// The finding is only one where clippy has this lint at allow.
    #[cfg(feature = "types")]
    pub(crate) allowing: Option<crate::config::Aside>,
}

impl Scope {
    /// The scope of `node`, which is in no macro's arguments.
    pub(crate) fn outside(node: &SyntaxNode) -> Scope {
        Scope { constant: in_const_context(node), ..Scope::default() }
    }
}

/// A finding in a macro's arguments.
pub(crate) struct Found {
    pub(crate) lint: Lint,
    /// Where clippy points.
    pub(crate) start: TextSize,
    pub(crate) message: &'static str,
    pub(crate) scope: Scope,
}

/// The findings in the arguments of `call`, in source order; `names` are its file's.
pub(crate) fn macro_arguments(call: &ast::MacroCall, names: &Names) -> Vec<Found> {
    findings_in(call, names, is_candidate, Finder { of: finding, returns: true })
}

/// What a lint says of a node, and where. The other node is the macro call in the file.
type OfNode = fn(&SyntaxNode, &SyntaxNode, &Names) -> Option<(Lint, TextSize, &'static str)>;

/// What is looked for in the arguments.
#[derive(Clone, Copy)]
struct Finder {
    of: OfNode,
    /// Whether `needless_return` looks at the functions, closures and `async` blocks there.
    returns: bool,
}

/// What `finder` finds in the arguments of `call`, in source order. They are parsed when one of their tokens is a
/// `candidate`.
fn findings_in(call: &ast::MacroCall, names: &Names, candidate: impl Fn(&SyntaxToken) -> bool, finder: Finder) -> Vec<Found> {
    let mut out = Vec::new();
    let Some(tree) = call.token_tree() else { return out };
    let name = call.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map_or_default(|n| n.text().to_string());
    if keeps_tokens(&name) {
        return out;
    }
    let tokens = tree.syntax().descendants_with_tokens().filter_map(NodeOrToken::into_token);
    let candidates: Vec<TextSize> = tokens.filter(candidate).map(|t| t.text_range().start()).collect();
    // Most calls have nothing to find, and their arguments aren't parsed.
    if candidates.is_empty() {
        return out;
    }
    let scope = Scope::outside(call.syntax());
    // A list, and no recursion: each call's arguments are parsed by themselves.
    let mut todo = vec![(Apart { group: tree.syntax().clone(), name }, scope)];
    while let Some((Apart { group, name }, scope)) = todo.pop() {
        let range = group.text_range();
        let next = candidates.partition_point(|&at| at < range.start());
        if candidates.get(next).is_some_and(|&at| at < range.end()) {
            Arguments::of(&group, name).lint((call.syntax(), names, finder), &scope, &mut out, &mut todo);
        }
    }
    out.sort_by_key(|f| f.start);
    out
}

/// Does the macro call `call` have a `panic!` or an assertion of std's in its arguments, in code of the function around it?
/// `own` says whether a macro's name, called at a place, is that of one of the file's own.
pub(crate) fn panics_in_arguments(call: &ast::MacroCall, names: &Names, own: impl Fn(&str, TextSize) -> bool) -> bool {
    let may_be = |t: &SyntaxToken| t.kind() == SyntaxKind::IDENT && panics(t.text()).is_some();
    findings_in(call, names, may_be, Finder { of: panic_or_assertion, returns: false })
        .iter()
        .any(|f| !f.scope.constant && !own(f.message, f.start))
}

/// `name` when it is that of a macro that `panic_in_result_fn` looks for.
pub(crate) fn panics(name: &str) -> Option<&'static str> {
    ["assert", "assert_eq", "assert_ne", "panic"].into_iter().find(|n| *n == name)
}

/// [`finding`] for [`panics_in_arguments`], with the macro's name as the message.
fn panic_or_assertion(node: &SyntaxNode, _: &SyntaxNode, _: &Names) -> Option<(Lint, TextSize, &'static str)> {
    let path = ast::MacroCall::cast(node.clone())?.path()?;
    let name = panics(path.segment()?.name_ref()?.text()).filter(|_| source::is_std_path(&path))?;
    // The first function is the one around the arguments, and one in it isn't the function around the call.
    let own = node.ancestors().filter(|n| n.kind() == SyntaxKind::FN).count() < 2;
    own.then(|| (Lint::PanicInResultFn, head_start(node), name))
}

/// Does the macro call `call` have a `panic!` of std's or an `unwrap()` in its arguments, in code of the function around it? `own` says whether a name, called
/// at a place, is that of something of the file's own.
pub(crate) fn failures_in_arguments(call: &ast::MacroCall, names: &Names, own: impl Fn(&str, TextSize) -> bool) -> bool {
    let may_be = |t: &SyntaxToken| t.kind() == SyntaxKind::IDENT && matches!(t.text(), "panic" | "unwrap");
    findings_in(call, names, may_be, Finder { of: failure, returns: false }).iter().any(|f| !f.scope.constant && !own(f.message, f.start))
}

/// [`finding`] for [`failures_in_arguments`], with the name as the message.
fn failure(node: &SyntaxNode, _: &SyntaxNode, _: &Names) -> Option<(Lint, TextSize, &'static str)> {
    let name = if let Some(call) = ast::MethodCallExpr::cast(node.clone()) {
        let is_unwrap = call.name_ref()?.text() == "unwrap" && call.arg_list()?.args().next().is_none();
        // Clippy leaves alone what a macro gives.
        let is_made = matches!(inside_parens(call.receiver()?)?, ast::Expr::MacroExpr(_));
        (is_unwrap && !is_made).then_some("unwrap")?
    } else {
        let path = ast::MacroCall::cast(node.clone())?.path()?;
        (path.segment()?.name_ref()?.text() == "panic" && source::is_std_path(&path)).then_some("panic")?
    };
    let is_apart = |n: &SyntaxNode| {
        n.kind() == SyntaxKind::CLOSURE_EXPR
            || ast::BlockExpr::cast(n.clone()).is_some_and(|b| b.async_token().is_some() || b.gen_token().is_some())
    };
    // The first function is the one around the arguments.
    let own = node.ancestors().filter(|n| n.kind() == SyntaxKind::FN).count() < 2 && !node.ancestors().any(|n| is_apart(&n));
    own.then(|| (Lint::FallibleImplFrom, head_start(node), name))
}

/// Has the macro call `call` in its arguments what the docs of the function around it have to say something of: a `panic!` or an assertion of std's, or an
/// `unwrap()` or `expect("..")`, a closure's and an `async` block's too? `own` is as in [`failures_in_arguments`].
pub(crate) fn documented_panics(call: &ast::MacroCall, names: &Names, own: impl Fn(&str, TextSize) -> bool) -> bool {
    let is_one = |name: &str| matches!(name, "expect" | "unwrap") || panics(name).is_some();
    let may_be = |t: &SyntaxToken| t.kind() == SyntaxKind::IDENT && is_one(t.text());
    findings_in(call, names, may_be, Finder { of: documented, returns: false })
        .iter()
        .any(|f| !f.scope.constant && !own(f.message, f.start))
}

/// [`finding`] for [`documented_panics`], with the name as the message.
fn documented(node: &SyntaxNode, outer: &SyntaxNode, names: &Names) -> Option<(Lint, TextSize, &'static str)> {
    let Some(call) = ast::MethodCallExpr::cast(node.clone()) else { return panic_or_assertion(node, outer, names) };
    // Clippy leaves alone what a macro gives.
    let is_made = |e: ast::Expr| matches!(inside_parens(e), Some(ast::Expr::MacroExpr(_)) | None);
    let argument = call.arg_list()?.args().next();
    let name = match call.name_ref()?.text() {
        "unwrap" if argument.is_none() => "unwrap",
        "expect" if !argument.is_none_or(is_made) && crate::syntax::panics::expects(&call, Some(outer)) => "expect",
        _ => return None,
    };
    // The first function is the one around the arguments.
    let own = node.ancestors().filter(|n| n.kind() == SyntaxKind::FN).count() < 2;
    (own && !is_made(call.receiver()?)).then(|| (Lint::MissingPanicsDoc, head_start(node), name))
}

/// Can `token` be part of a finding?
fn is_candidate(token: &SyntaxToken) -> bool {
    match token.kind() {
        SyntaxKind::BYTE | SyntaxKind::RETURN_KW => true,
        SyntaxKind::IDENT => match token.text() {
            "dbg" | "todo" => true,
            "panic" => wanted(Lint::Panic),
            "unimplemented" => wanted(Lint::Unimplemented),
            "unreachable" => wanted(Lint::Unreachable),
            method => unwrap_message(method).is_some_and(|(lint, _)| wanted(lint)),
        },
        _ => false,
    }
}

/// How many groups deep one parse goes: the parser recurses, so a deeper group gets its own.
const MAX_DEPTH: usize = 100;

/// What goes before arguments parsed as a call's, and as a function's body.
const AS_CALL: &str = "fn f() { f(";
const AS_BODY: &str = "fn f() { ";

/// A group of tokens to parse on its own: the arguments of the macro `name`, or of none when that is empty.
struct Apart {
    group: SyntaxNode,
    name: String,
}

/// One macro call's arguments as text to parse. The arguments of the macro calls among them are left out, each kept
/// apart, so a token is parsed for one macro only.
#[derive(Default)]
struct Arguments {
    name: String,
    text: String,
    /// Which parts of `text` are the file's, in order: where each starts and ends in `text`, and starts in the file.
    parts: Vec<(usize, usize, usize)>,
    /// Arguments left out, by where their opening delimiter is in `text`.
    nested: Vec<(usize, Apart)>,
    /// A `;` outside every group: no call's arguments.
    statements: bool,
    /// Commas outside every group and every `::<..>`, for a macro that takes a pattern.
    commas: usize,
    /// A `static ref`, whose value isn't a constant.
    static_ref: bool,
    /// A `gen` that the file's edition has as a keyword, 2024: nothing stable, so it is read as a name.
    gen_name: bool,
    /// The attributes, by where they start.
    attrs: Vec<Attribute>,
    /// The innermost attribute above what is being added.
    above: Option<usize>,
}

/// An outer attribute among a macro's arguments and what it is on, by the tokens alone: the arguments may be no Rust,
/// as in `#[test] name => { .. }`, where the parser's tree doesn't say.
struct Attribute {
    /// As [`attr_text`] gives it.
    text: String,
    /// Where it starts and where what it is on ends, in the text.
    start: usize,
    end: usize,
    /// Where what it is on may end already: after a `{ .. }`, where an operator may also start what comes next.
    doubt: usize,
    /// The one above it.
    above: Option<usize>,
}

/// What is read of one entry of a group: from one `,` or `;` to the next, or to the end of a `{ .. }`.
#[derive(Default)]
struct Entry {
    /// The first attribute on it.
    attr: Option<usize>,
    /// Whether something came after its attributes.
    begun: bool,
    /// In its `fn`, where a comma is between generic parameters or in a `where`.
    function: bool,
    /// It is an item, which its `{ .. }` ends.
    item: bool,
    /// After its `:`, and how many `<` are open there.
    typed: bool,
    angles: usize,
    /// Where it may have ended, in the text ([`Attribute::doubt`]).
    doubt: Option<usize>,
}

impl Entry {
    /// Read the group `inner`, which ends at `end` in the text, and say whether the entry ends with it.
    fn group(&mut self, inner: &SyntaxNode, end: usize) -> bool {
        let begun = std::mem::replace(&mut self.begun, true);
        if inner.first_token().is_none_or(|t| t.kind() != SyntaxKind::L_CURLY) {
            return false;
        }
        // `S { .. } => x`, `if a { .. } else { .. }`; and in cfg_if's `#[cfg(a)] { .. } else { .. }` the block alone.
        let goes_on = |t: &SyntaxToken| match t.kind() {
            SyntaxKind::DOT | SyntaxKind::QUESTION | SyntaxKind::EQ | SyntaxKind::ELSE_KW | SyntaxKind::AS_KW => true,
            // `a => { 1 } + 2`, by the first character. After a statement's block or an arm's it may start the next one,
            // which only the tree can say: see `doubt`.
            SyntaxKind::PLUS
            | SyntaxKind::MINUS
            | SyntaxKind::STAR
            | SyntaxKind::SLASH
            | SyntaxKind::PERCENT
            | SyntaxKind::CARET
            | SyntaxKind::AMP
            | SyntaxKind::PIPE
            | SyntaxKind::L_ANGLE
            | SyntaxKind::R_ANGLE => !self.item,
            SyntaxKind::BANG => !self.item && t.next_token().is_some_and(|n| n.kind() == SyntaxKind::EQ),
            _ => false,
        };
        let next =
            std::iter::successors(inner.next_sibling_or_token(), SyntaxElement::next_sibling_or_token).find(|e| !e.kind().is_trivia());
        let Some(next) = next.and_then(NodeOrToken::into_token).filter(|t| begun && goes_on(t)) else { return true };
        // `..=1 => x` is an arm, and no statement or arm starts with the others.
        let sure = match next.kind() {
            SyntaxKind::QUESTION | SyntaxKind::EQ | SyntaxKind::ELSE_KW | SyntaxKind::AS_KW => true,
            SyntaxKind::DOT => next.next_token().is_none_or(|n| n.kind() != SyntaxKind::DOT),
            _ => false,
        };
        if !sure {
            self.doubt.get_or_insert(end);
        }
        false
    }

    /// Read a token that comes after `last`, and say whether the entry ends with it.
    fn token(&mut self, kind: SyntaxKind, last: Option<SyntaxKind>) -> bool {
        self.begun = true;
        match kind {
            SyntaxKind::SEMICOLON => return true,
            SyntaxKind::COMMA => return !self.function && self.angles == 0,
            SyntaxKind::FN_KW if !self.typed => (self.function, self.item) = (true, true),
            SyntaxKind::ENUM_KW | SyntaxKind::IMPL_KW | SyntaxKind::MOD_KW | SyntaxKind::STRUCT_KW | SyntaxKind::TRAIT_KW => {
                self.item |= !self.typed;
            }
            SyntaxKind::COLON => self.typed = true,
            SyntaxKind::EQ if self.angles == 0 => self.typed = false,
            SyntaxKind::L_ANGLE if self.typed => self.angles += 1,
            SyntaxKind::R_ANGLE if !matches!(last, Some(SyntaxKind::MINUS | SyntaxKind::EQ)) => self.angles = self.angles.saturating_sub(1),
            _ => {}
        }
        false
    }
}

impl Arguments {
    fn of(group: &SyntaxNode, name: String) -> Arguments {
        let mut args = Arguments { name, ..Arguments::default() };
        let pattern = takes_a_pattern(&args.name);
        if pattern {
            // A call, since clippy counts parentheses around an expression as its own.
            args.text.push_str("match f(");
        }
        args.gather(group, 0);
        if pattern {
            args.text.push_str(match args.commas {
                0 => "\n) {}",
                1 => "\n => {} }",
                _ => "",
            });
        }
        args
    }

    /// Add a token's text, at `at` in the file.
    fn push(&mut self, text: &str, at: TextSize) {
        let (start, at) = (self.text.len(), usize::from(at));
        self.text.push_str(text);
        match self.parts.last_mut() {
            Some((from, to, file)) if *to == start && *file + (start - *from) == at => *to = self.text.len(),
            _ => self.parts.push((start, self.text.len(), at)),
        }
    }

    /// Add what is in `group`, `depth` groups below the macro's own. The delimiters of a group always match after this,
    /// whatever the file's do: one that closes nothing is left out, and a missing one is added.
    fn gather(&mut self, group: &SyntaxNode, depth: usize) {
        // The last tokens and groups before the current one, nearest first.
        let mut before: [Option<SyntaxToken>; 3] = [None, None, None];
        let mut angles = 0usize;
        let (above, mut entry) = (self.above, Entry::default());
        let borrows = depth == 0 && BORROWS_ARGUMENTS.contains(&self.name.as_str());
        for element in group.children_with_tokens() {
            let token = match element {
                NodeOrToken::Node(inner) => {
                    let attribute = entry.attr.is_some() && before[0].as_ref().is_some_and(|t| t.kind() == SyntaxKind::POUND);
                    self.group(&inner, depth + 1, &before);
                    before = [inner.first_token(), None, None];
                    if attribute {
                        entry.begun = false;
                    } else if entry.group(&inner, self.text.len()) {
                        self.end(&mut entry, above);
                    }
                    continue;
                }
                NodeOrToken::Token(token) => token,
            };
            let kind = token.kind();
            let last = before[0].as_ref().map(SyntaxToken::kind);
            // A logger's `target: "a", x = ?y`: without the `target:` and the `?`, which no call has, it is a call's
            // arguments.
            if borrows && !kind.is_trivia() {
                let first = matches!(last, None | Some(SyntaxKind::COMMA));
                if (first
                    && (is_label(&token) || (kind == SyntaxKind::COLON && beside(&token, Direction::Prev).is_some_and(|t| is_label(&t)))))
                    || ((first || last == Some(SyntaxKind::EQ)) && matches!(kind, SyntaxKind::QUESTION | SyntaxKind::PERCENT))
                {
                    continue;
                }
            }
            match kind {
                SyntaxKind::WHITESPACE | SyntaxKind::COMMENT => {
                    self.push(token.text(), token.text_range().start());
                    continue;
                }
                kind if closer(kind).is_some() || is_closer(kind) => continue,
                SyntaxKind::POUND => {
                    if let Some(text) = attribute_after(&token) {
                        entry.attr.get_or_insert(self.attrs.len());
                        let start = self.text.len();
                        self.attrs.push(Attribute {
                            text,
                            start,
                            end: usize::MAX,
                            doubt: usize::MAX,
                            above: self.above.replace(self.attrs.len()),
                        });
                    }
                }
                SyntaxKind::REF_KW if last == Some(SyntaxKind::STATIC_KW) => {
                    self.static_ref = true;
                    continue;
                }
                SyntaxKind::GEN_KW => self.gen_name = true,
                SyntaxKind::L_ANGLE if angles > 0 || last == Some(SyntaxKind::COLON) || last == Some(SyntaxKind::COLON2) => angles += 1,
                SyntaxKind::R_ANGLE if last != Some(SyntaxKind::MINUS) => angles = angles.saturating_sub(1),
                _ => {}
            }
            match kind {
                SyntaxKind::COMMA if depth == 0 && angles == 0 && takes_a_pattern(&self.name) => {
                    self.commas += 1;
                    self.text.push_str(match self.commas {
                        1 => ") { ",
                        2 => " => {} } ",
                        _ => ", ",
                    });
                }
                // `vec![x; n]` takes two values.
                SyntaxKind::SEMICOLON if depth == 0 && self.name == "vec" => self.push(",", token.text_range().start()),
                _ => {
                    self.statements |= depth == 0 && kind == SyntaxKind::SEMICOLON;
                    self.push(token.text(), token.text_range().start());
                }
            }
            if kind != SyntaxKind::POUND && entry.token(kind, last) {
                self.end(&mut entry, above);
            }
            let [first, second, _] = before;
            before = [Some(token), first, second];
        }
        self.end(&mut entry, above);
    }

    /// End an entry here, and with it what its attributes are on; `above` is the attribute above the group it is in.
    fn end(&mut self, entry: &mut Entry, above: Option<usize>) {
        if let Some(first) = entry.attr {
            let end = self.text.len();
            let doubt = entry.doubt.unwrap_or(end);
            self.attrs[first..].iter_mut().for_each(|a| (a.end, a.doubt) = (a.end.min(end), a.doubt.min(doubt)));
            self.above = above;
        }
        *entry = Entry::default();
    }

    /// Add the group `inner`, or only its delimiters when its contents are a macro's arguments, after the tokens `before`.
    fn group(&mut self, inner: &SyntaxNode, depth: usize, before: &[Option<SyntaxToken>; 3]) {
        let open = inner.first_child_or_token().and_then(NodeOrToken::into_token);
        let Some((open, close)) = open.and_then(|t| closer(t.kind()).map(|close| (t, close))) else { return };
        let is = |i: usize, kind: SyntaxKind| before[i].as_ref().is_some_and(|t| t.kind() == kind);
        let at = self.text.len();
        self.push(open.text(), open.text_range().start());
        // `name!(..)`, and `macro_rules! name {..}`.
        let called = if is(0, SyntaxKind::BANG) && is(1, SyntaxKind::IDENT) {
            before[1].as_ref()
        } else if is(0, SyntaxKind::IDENT) && is(1, SyntaxKind::BANG) {
            before[2].as_ref().filter(|t| t.text() == "macro_rules")
        } else {
            None
        };
        if let Some(name) = called {
            if !keeps_tokens(name.text()) {
                self.nested.push((at, Apart { group: inner.clone(), name: name.text().to_string() }));
            }
        } else if depth > MAX_DEPTH || (is(0, SyntaxKind::IDENT) && is(1, SyntaxKind::FN_KW) && has_in(inner)) {
            // `fn f(x in 0..9)`, as proptest writes it, parses as no function, and its attributes would be lost.
            self.nested.push((at, Apart { group: inner.clone(), name: String::new() }));
        } else {
            self.gather(inner, depth);
        }
        match inner.last_child_or_token().filter(|e| is_closer(e.kind())) {
            Some(end) => self.push(close, end.text_range().start()),
            // After a comment, perhaps.
            None => self.text.extend(["\n", close]),
        }
    }

    /// Where `at` in `text` is in the file; for what was added, what follows it.
    fn in_file(&self, at: usize) -> Option<TextSize> {
        let next = self.parts.partition_point(|&(_, end, _)| end <= at);
        let &(start, _, file) = self.parts.get(next)?;
        u32::try_from(file + at.saturating_sub(start)).ok().map(TextSize::from)
    }

    /// The arguments' tree in the file's edition, `year`. The parser gives one for any text, and one with errors still has the expressions it could make
    /// out. `None` when they nest too deep.
    fn parse(&self, year: u16) -> Option<Tree> {
        let edition = if self.gen_name { Edition::Edition2021 } else { nesting::edition(year) };
        let parse = |text: String| {
            let parse = nesting::parse(&text, edition)?;
            let mut errors: Vec<TextSize> = parse.errors().iter().map(|e| e.range().start()).collect();
            errors.sort_unstable();
            Some((parse.syntax_node(), errors))
        };
        if !self.statements && !takes_a_pattern(&self.name) {
            let (root, errors) = parse(format!("{AS_CALL}{}\n); }}", self.text))?;
            if errors.is_empty() {
                return Some(Tree { root, shift: AS_CALL.len(), parsed: Parsed::Call, errors, known: OnceCell::new() });
            }
        }
        let (root, errors) = parse(format!("{AS_BODY}{}\n}}", self.text))?;
        let parsed = if errors.is_empty() { Parsed::Body } else { Parsed::WithErrors };
        Some(Tree { root, shift: AS_BODY.len(), parsed, errors, known: OnceCell::new() })
    }

    /// The scope at `at` in the text, where the tree has the nodes `scopes` with scopes of their own around it: the
    /// innermost one's, and the attributes there that the tree doesn't have above it.
    fn scope_at(&self, at: usize, tree: &Tree, scopes: &[(SyntaxNode, Scope)], outer: &Scope) -> Scope {
        let shift = tree.shift;
        let mut scope = scopes.last().map_or(outer, |(_, s)| s).clone();
        let innermost = self.attrs.partition_point(|a| a.start <= at).checked_sub(1);
        let above = std::iter::successors(innermost, |&i| self.attrs[i].above).map(|i| &self.attrs[i]).filter(|a| at < a.end);
        let mut missed: Vec<(usize, String)> = above.map(|a| (a.start, a.text.clone())).collect();
        if missed.is_empty() {
            return scope;
        }
        let in_tree = scopes.iter().flat_map(|(node, _)| source::own_attr_nodes(node));
        let mut attrs: Vec<(usize, String)> =
            in_tree.map(|a| (usize::from(a.syntax().text_range().start()).saturating_sub(shift), attr_text(&a))).collect();
        missed.retain(|(start, _)| !attrs.iter().any(|(known, _)| known == start));
        // Where the tokens leave it open and the tree doesn't, the tree is right that it isn't above.
        missed.retain(|(start, _)| {
            let i = self.attrs.partition_point(|a| a.start < *start);
            at < self.attrs[i].doubt || !tree.knows(&self.attrs, i)
        });
        if !missed.is_empty() {
            attrs.append(&mut missed);
            attrs.sort_by_key(|(start, _)| *start);
            scope.attrs = Rc::new(outer.attrs.iter().cloned().chain(attrs.into_iter().map(|(_, text)| text)).collect());
        }
        scope
    }

    /// Add the findings here to `out`, and the arguments that were left out, each with its scope, to `todo`. `call` is the
    /// macro call in the file, with the file's names.
    fn lint(
        mut self,
        (call, names, finder): (&SyntaxNode, &Names, Finder),
        outer: &Scope,
        out: &mut Vec<Found>,
        todo: &mut Vec<(Apart, Scope)>,
    ) {
        let Some(tree) = self.parse(names.year) else { return };
        let (shift, parsed) = (tree.shift, tree.parsed);
        let mut scopes: Vec<(SyntaxNode, Scope)> = Vec::new();
        // Of the bodies that the walk is in, the `return`s that aren't needed and that it hasn't come to.
        let mut returns: HashSet<SyntaxNode> = HashSet::new();
        let mut nested = std::mem::take(&mut self.nested).into_iter().peekable();
        for event in tree.root.preorder_with_tokens() {
            let node = match event {
                WalkEvent::Enter(NodeOrToken::Node(node)) => node,
                WalkEvent::Enter(NodeOrToken::Token(token)) => {
                    let at = usize::from(token.text_range().start());
                    if let Some((open, inner)) = nested.next_if(|(open, _)| open + shift == at) {
                        todo.push((inner, self.scope_at(open, &tree, &scopes, outer)));
                    }
                    continue;
                }
                WalkEvent::Leave(NodeOrToken::Node(node)) => {
                    scopes.pop_if(|(of, _)| *of == node);
                    continue;
                }
                WalkEvent::Leave(NodeOrToken::Token(_)) => continue,
            };
            // The function around the arguments isn't the file's.
            if node.kind() == SyntaxKind::FN && node.text_range().start() == TextSize::from(0) {
                continue;
            }
            let scope = scopes.last().map_or(outer, |(_, s)| s);
            if let Some(scope) = self.scope_of(&node, scope) {
                scopes.push((node.clone(), scope));
            }
            let is_body = returns::is_a_body(&node) || (node.kind() == SyntaxKind::FN && hands_on_items(&self.name));
            if finder.returns && is_body && tree.is_sound(&node) {
                metered("needless_return", || returns::in_any_body(&node, &mut |_, at, _| _ = returns.insert(at.clone())));
            }
            let found = if returns.remove(&node) {
                Some((Lint::NeedlessReturn, head_start(&node), returns::MESSAGE))
            } else {
                (finder.of)(&node, call, names)
            };
            let Some((lint, start, message)) = found else { continue };
            let borrows = BORROWS_ARGUMENTS.contains(&self.name.as_str());
            let skipped = match lint {
                Lint::ByteCharSlices => match parsed {
                    Parsed::Call => borrows && node.kind() == SyntaxKind::ARRAY_EXPR && is_whole_argument(&node),
                    Parsed::Body => false,
                    Parsed::WithErrors => is_before_an_arrow(&node) || (borrows && node.kind() == SyntaxKind::ARRAY_EXPR),
                },
                Lint::PanicInResultFn => {
                    let expression = node.parent().filter(|p| p.kind() == SyntaxKind::MACRO_EXPR);
                    hands_on_values(&self.name) && expression.is_some_and(|e| is_whole_argument(&e))
                }
                _ => false,
            };
            let Some(at) = usize::from(start).checked_sub(shift).filter(|_| !skipped) else { continue };
            if let Some(start) = self.in_file(at) {
                let mut scope = self.scope_at(at, &tree, &scopes, outer);
                if matches!(lint, Lint::ExpectUsed | Lint::UnwrapUsed) && scope.written && runs(&node, call, names) {
                    scope.constant = false;
                }
                out.push(Found { lint, start, message, scope });
            }
        }
    }

    /// The scope in `node`, when it isn't the one around it.
    fn scope_of(&self, node: &SyntaxNode, around: &Scope) -> Option<Scope> {
        let constant = match const_context(node) {
            Some(true) if node.kind() == SyntaxKind::STATIC && (self.static_ref || runs_a_static(&self.name)) => Some(false),
            // `field: T = x` in a struct is no stable Rust's, so it is the macro's own, which makes a `Default` of it or
            // the like.
            Some(true) if node.kind() == SyntaxKind::CONST_ARG && node.parent().is_some_and(|p| p.kind() == SyntaxKind::RECORD_FIELD) => {
                None
            }
            other => other,
        };
        let own: Vec<String> = source::own_attrs(node).collect();
        if own.is_empty() && constant.is_none_or(|c| (c, c) == (around.constant, around.written)) {
            return None;
        }
        let mut scope = around.clone();
        if let Some(constant) = constant {
            (scope.constant, scope.written) = (constant, constant);
        }
        Rc::make_mut(&mut scope.attrs).extend(own);
        Some(scope)
    }
}

/// How a macro's arguments parsed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Parsed {
    Call,
    Body,
    WithErrors,
}

/// The tree of a macro's arguments.
struct Tree {
    root: SyntaxNode,
    /// How long the text before them is.
    shift: usize,
    parsed: Parsed,
    /// Where the parser's errors are, in order.
    errors: Vec<TextSize>,
    /// What [`Tree::knows`] says of each attribute, once it is asked.
    known: OnceCell<Vec<bool>>,
}

impl Tree {
    /// Did the parser read `node` without an error, so that what is last in it is?
    fn is_sound(&self, node: &SyntaxNode) -> bool {
        let range = node.text_range();
        let error = self.errors.get(self.errors.partition_point(|e| *e < range.start()));
        error.is_none_or(|e| *e >= range.end())
    }

    /// Whether the tree says what the attribute `i` of the arguments' `attrs` is on: the `{ .. }` it is in, with statements,
    /// arms or items, has no error. Other errors may be the macro's own syntax around it, as in `cfg_if!`'s `if #[cfg(a)]`.
    fn knows(&self, attrs: &[Attribute], i: usize) -> bool {
        self.known.get_or_init(|| self.known(attrs))[i]
    }

    /// That for each of `attrs`, in one walk.
    fn known(&self, attrs: &[Attribute]) -> Vec<bool> {
        let braced = |n: &SyntaxNode| {
            matches!(
                n.kind(),
                SyntaxKind::ASSOC_ITEM_LIST
                    | SyntaxKind::EXTERN_ITEM_LIST
                    | SyntaxKind::ITEM_LIST
                    | SyntaxKind::MATCH_ARM_LIST
                    | SyntaxKind::STMT_LIST
            )
        };
        let sound = |list: &SyntaxNode| {
            let range = list.text_range();
            // A call's arguments aren't in braces, but the function's that is put around them.
            let own = usize::from(range.start()) >= self.shift;
            let error = self.errors.get(self.errors.partition_point(|e| *e < range.start()));
            (own || self.parsed != Parsed::Call) && error.is_none_or(|e| *e >= range.end())
        };
        // For each list around the token, the innermost last.
        let (mut lists, mut out) = (Vec::new(), Vec::new());
        for event in self.root.preorder_with_tokens() {
            #[cfg(test)]
            tests::STEPS.set(tests::STEPS.get() + 1);
            match event {
                WalkEvent::Enter(NodeOrToken::Node(n)) if braced(&n) => lists.push(sound(&n)),
                WalkEvent::Leave(NodeOrToken::Node(n)) if braced(&n) => _ = lists.pop(),
                WalkEvent::Enter(NodeOrToken::Token(t)) => {
                    while attrs.get(out.len()).is_some_and(|a| a.start + self.shift < usize::from(t.text_range().end())) {
                        out.push(lists.last() == Some(&true));
                    }
                }
                _ => {}
            }
        }
        out.resize(attrs.len(), false);
        out
    }
}

/// Does `node` hold a call that no constant can make, so that what looks like a constant in a macro's arguments is the
/// macro's own syntax: of a function in the file that isn't `const`, or of a few of std's? `outer` is the macro call.
fn runs(node: &SyntaxNode, outer: &SyntaxNode, names: &Names) -> bool {
    let mut walk = node.preorder();
    while let Some(event) = walk.next() {
        let WalkEvent::Enter(node) = event else { continue };
        // What is only written there may run later.
        if matches!(node.kind(), SyntaxKind::CLOSURE_EXPR | SyntaxKind::FN) {
            walk.skip_subtree();
            continue;
        }
        let by_path = || {
            let ast::Expr::PathExpr(function) = ast::CallExpr::cast(node.clone())?.expr()? else { return None };
            let path = function.path()?;
            let name = path.segment()?.name_ref()?;
            if let Some(single) = single_name(&path) {
                let found = names.in_scope(&node, Some(outer), single.text(), SyntaxKind::FN);
                return Some(!found.is_empty() && found.into_iter().filter_map(ast::Fn::cast).all(|f| f.const_token().is_none()));
            }
            let of = path.qualifier()?.segment()?.name_ref()?;
            Some(NOT_CONST.contains(&(of.text(), name.text())))
        };
        let by_method = || {
            let call = ast::MethodCallExpr::cast(node.clone())?;
            let on_text = matches!(call.receiver()?, ast::Expr::Literal(l) if l.token().kind() == SyntaxKind::STRING);
            let name = call.name_ref()?;
            Some(matches!(name.text(), "collect" | "to_owned" | "to_string") || (on_text && name.text() == "parse"))
        };
        if by_path().or_else(by_method).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// Functions of std's, and the usual one that returns a `Result`, that aren't `const`.
const NOT_CONST: &[(&str, &str)] = &[
    ("CString", "new"),
    ("File", "open"),
    ("Regex", "new"),
    ("String", "from"),
    ("String", "from_utf8"),
    ("env", "var"),
    ("fs", "read"),
    ("fs", "read_to_string"),
];

/// What a lint says of `node` itself, and where. `call` is the macro call in the file.
fn finding(node: &SyntaxNode, call: &SyntaxNode, names: &Names) -> Option<(Lint, TextSize, &'static str)> {
    match node.kind() {
        SyntaxKind::MACRO_CALL => {
            let (lint, message) = source::std_macro(&ast::MacroCall::cast(node.clone())?)?;
            // The prints are `syntax::idioms::print`'s there: clippy doesn't see one that another macro passes on whole.
            (!matches!(lint, Lint::PrintStdout | Lint::PrintStderr)).then(|| (lint, head_start(node), message))
        }
        SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::CALL_EXPR | SyntaxKind::REF_EXPR | SyntaxKind::ARRAY_EXPR => {
            let (lint, message) = source::expression(&ast::Expr::cast(node.clone())?, Some(call), names)?;
            Some((lint, expr_start(node), message))
        }
        _ => None,
    }
}

/// The closing delimiter for an opening one.
fn closer(open: SyntaxKind) -> Option<&'static str> {
    match open {
        SyntaxKind::L_PAREN => Some(")"),
        SyntaxKind::L_BRACK => Some("]"),
        SyntaxKind::L_CURLY => Some("}"),
        _ => None,
    }
}

fn is_closer(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::R_PAREN | SyntaxKind::R_BRACK | SyntaxKind::R_CURLY)
}

/// The token next to `token` on one side, past spaces and comments.
fn beside(token: &SyntaxToken, side: Direction) -> Option<SyntaxToken> {
    let step = |t: &SyntaxToken| if side == Direction::Next { t.next_token() } else { t.prev_token() };
    std::iter::successors(step(token), step).find(|t| !t.kind().is_trivia())
}

/// Is `token` the name in `name: x`, and not in `name::x`?
fn is_label(token: &SyntaxToken) -> bool {
    let colon = |t: &SyntaxToken| t.kind() == SyntaxKind::COLON;
    let after = beside(token, Direction::Next).filter(colon).and_then(|t| t.next_token());
    (token.kind() == SyntaxKind::IDENT || token.kind().is_keyword(Edition::LATEST)) && after.is_some_and(|t| !colon(&t))
}

/// The attribute that starts at the `#` token, as [`attr_text`] gives it.
fn attribute_after(pound: &SyntaxToken) -> Option<String> {
    let open = beside(pound, Direction::Next).filter(|t| t.kind() == SyntaxKind::L_BRACK)?;
    let text: String = open.parent()?.text().to_string().chars().filter(|c| !c.is_whitespace()).collect();
    Some(text.strip_prefix('[')?.strip_suffix(']')?.to_string())
}

/// Is there an `in` directly in `group`?
fn has_in(group: &SyntaxNode) -> bool {
    group.children_with_tokens().any(|e| e.kind() == SyntaxKind::IN_KW)
}

/// Is the expression `node` all of a macro's argument, or of a named one's value (`name = [b'a']`), or what `matches!` looks at? One
/// behind a reference isn't.
fn is_whole_argument(node: &SyntaxNode) -> bool {
    let parent = node.ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR);
    let list = match parent.clone().and_then(ast::BinExpr::cast) {
        Some(named) if named.op_kind() == Some(ast::BinaryOp::Assignment { op: None }) => named.syntax().parent(),
        _ => parent,
    };
    // The call that the arguments were given, and not one among them.
    let Some(list) = list.filter(|l| l.kind() == SyntaxKind::ARG_LIST) else { return false };
    // What `matches!` looks at is in a call of its own, in a `match` that starts the text.
    let of_match = list.parent().and_then(|call| call.parent()).filter(|m| m.kind() == SyntaxKind::MATCH_EXPR);
    usize::from(list.text_range().start()) + 1 == AS_CALL.len()
        || of_match.is_some_and(|m| usize::from(m.text_range().start()) == AS_BODY.len())
}

/// Is `node`, in arguments that don't parse, before a `=>`, a `|` or a guard? Then it is taken for (a part of) a pattern.
fn is_before_an_arrow(node: &SyntaxNode) -> bool {
    std::iter::successors(node.last_token().and_then(|t| t.next_token()), SyntaxToken::next_token)
        .find(|t| !t.kind().is_trivia() && !matches!(t.kind(), SyntaxKind::R_PAREN | SyntaxKind::R_BRACK))
        .is_some_and(|t| match t.kind() {
            SyntaxKind::FAT_ARROW | SyntaxKind::PIPE | SyntaxKind::IF_KW => true,
            // The parser leaves the two characters apart where it expects no `=>`.
            SyntaxKind::EQ => t.next_token().is_some_and(|n| n.kind() == SyntaxKind::R_ANGLE),
            _ => false,
        })
}

/// Whether what is in `node` is computed as a constant, where clippy accepts an `unwrap`: it fails the build and not the
/// program. None when `node` doesn't decide it.
pub(crate) fn const_context(node: &SyntaxNode) -> Option<bool> {
    let constant = match node.kind() {
        // A `const fn` can be called while the program runs.
        SyntaxKind::FN | SyntaxKind::CLOSURE_EXPR => return Some(false),
        SyntaxKind::CONST | SyntaxKind::STATIC | SyntaxKind::CONST_ARG | SyntaxKind::VARIANT => true,
        SyntaxKind::BLOCK_EXPR => ast::BlockExpr::cast(node.clone()).is_some_and(|b| b.const_token().is_some()),
        _ => false,
    };
    (constant || is_array_length(node)).then_some(true)
}

/// Is `node` the length in `[x; length]`?
fn is_array_length(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| p.kind() == SyntaxKind::ARRAY_EXPR)
        && std::iter::successors(node.prev_sibling_or_token(), SyntaxElement::prev_sibling_or_token)
            .find(|e| !e.kind().is_trivia())
            .is_some_and(|before| before.kind() == SyntaxKind::SEMICOLON)
}

/// Is `node` in a place where a constant is computed?
pub(crate) fn in_const_context(node: &SyntaxNode) -> bool {
    node.ancestors().find_map(|n| const_context(&n)).unwrap_or(false)
}

fn has_comment(node: &SyntaxNode) -> bool {
    node.descendants_with_tokens().any(|e| e.kind() == SyntaxKind::COMMENT)
}

/// `expr` without the parentheses around it.
fn inside_parens(mut expr: ast::Expr) -> Option<ast::Expr> {
    while let ast::Expr::ParenExpr(p) = expr {
        expr = p.expr()?;
    }
    Some(expr)
}

/// The array of `byte_char_slices`: not empty, byte literals only, and neither a comment nor a `#[cfg]` inside.
/// One behind a shared reference is reported at the `&`, so `expr` is the reference or a bare array.
pub(crate) fn is_byte_char_slice(expr: &ast::Expr) -> bool {
    let shared = |r: &ast::RefExpr| r.mut_token().is_none() && r.raw_token().is_none();
    let array = match expr {
        ast::Expr::RefExpr(r) if shared(r) => match r.expr().and_then(inside_parens) {
            Some(ast::Expr::ArrayExpr(a)) => a,
            _ => return false,
        },
        ast::Expr::ArrayExpr(a) => {
            let around = a.syntax().ancestors().skip(1).find(|n| n.kind() != SyntaxKind::PAREN_EXPR);
            if around.and_then(ast::RefExpr::cast).is_some_and(|r| shared(&r)) {
                return false;
            }
            a.clone()
        }
        _ => return false,
    };
    // Without its `]` it is the start of something else, such as `[b'a' => 1]` in a macro's arguments.
    array.r_brack_token().is_some()
        && array.semicolon_token().is_none()
        && array.exprs().next().is_some()
        && array.exprs().all(is_byte)
        && !has_comment(array.syntax())
}

fn is_byte(expr: ast::Expr) -> bool {
    match expr {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(is_byte),
        ast::Expr::Literal(l) => l.token().kind() == SyntaxKind::BYTE && !l.attrs().any(|a| attr_text(&a).starts_with("cfg(")),
        _ => false,
    }
}

/// Where clippy points at the expression `node`: the parentheses around it are part of it.
pub(crate) fn expr_start(node: &SyntaxNode) -> TextSize {
    let outer = node.ancestors().skip(1).take_while(|n| n.kind() == SyntaxKind::PAREN_EXPR).last();
    head_start(outer.as_ref().unwrap_or(node))
}

#[cfg(test)]
mod tests {
    use crate::{Config, Level, Lint, lint_source};
    use std::cell::Cell;

    thread_local! {
        /// The steps of [`super::Tree::known`]'s walks on this thread.
        pub(super) static STEPS: Cell<usize> = const { Cell::new(0) };
    }

    /// Line and column (from 1) of what `lint` finds in a function of the statements `body`, which starts on line 2.
    fn found(lint: Lint, body: &str) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        config.set(lint, Level::Warn);
        let found = lint_source(&format!("fn f() {{\n{body}\n}}\n"), &config);
        found.iter().filter(|f| f.lint == lint).map(|f| (f.line, f.column)).collect()
    }

    #[test]
    fn attributes_in_one_call_take_steps_by_their_number() {
        for (start, each, end) in [
            ("t! { k;", "#[allow(clippy::unwrap_used)] 0 => { 1 } -1 => { c.unwrap() }\n", "}"),
            ("t! { fn f() {", "#[allow(clippy::unwrap_used)] if k { } *b = c.unwrap();\n", "} }"),
        ] {
            let steps = |n: usize| {
                let before = STEPS.get();
                let _ = found(Lint::UnwrapUsed, &format!("{start}{}{end}", each.repeat(n)));
                STEPS.get() - before
            };
            let (some, more) = (steps(20), steps(200));
            assert!(0 < some && more <= some * 11, "{each}: {some} for 20, {more} for 200");
        }
    }

    // The places are clippy 0.1.100's (2026-12-19).
    #[test]
    fn a_method_call_is_reported_where_its_expression_starts() {
        for (body, want) in [
            ("let a = x\n.map(g)\n.unwrap();", (2, 9)),
            ("if !(\nx.unwrap()\n) {}", (2, 5)),
            ("id!(x\n.map(g)\n.unwrap());", (2, 5)),
            ("id!(&x.unwrap());", (2, 6)),
            ("id!(1 + v[0].unwrap());", (2, 9)),
            ("id!((1, x).1.unwrap());", (2, 5)),
            ("id!(Some::<u8>(1).unwrap());", (2, 5)),
            ("id!(a::B::<u8>::c(1)\n.iter().collect::<Vec<u8>>()\n.first().unwrap_err());", (2, 5)),
            ("id!(return x?.y(1)?.unwrap());", (2, 12)),
            ("id!(match 1 {\n_ => u,\n}.unwrap());", (2, 5)),
            ("id!(<Option<u8>>::from(1)\n.unwrap());", (2, 5)),
            ("assert!((u\n.unwrap()) > 1);", (2, 9)),
            ("id!(&(u.unwrap()));", (2, 6)),
            ("vec![match 1 {\n_ => u,\n}.unwrap(); 2];", (2, 6)),
            ("matches!(\nx.unwrap(),\n1);", (3, 1)),
            ("id!(a => b, c: x.unwrap());", (2, 16)),
            ("assert!(a.eq(gen, 1).unwrap());", (2, 9)),
        ] {
            assert_eq!(found(Lint::UnwrapUsed, body), [want], "{body}");
        }
        assert_eq!(found(Lint::DbgMacro, "id!(::std::dbg!(1));"), [(2, 5)]);
        assert_eq!(found(Lint::ByteCharSlices, "let a = &([b'a']);"), [(2, 9)]);
    }

    #[test]
    fn a_test_in_a_macro_s_arguments_is_test_code() {
        let mut config = Config::default();
        config.set(Lint::UnwrapUsed, Level::Warn);
        config.set(Lint::DbgMacro, Level::Warn);
        config.apply_clippy_toml("allow-unwrap-in-tests = true\nallow-dbg-in-tests = true\n").expect("valid");
        for (src, want) in [
            ("id! { #[test] fn t() { Some(1u8).unwrap(); dbg!(1); } }", 0),
            ("id! { #[cfg(test)] mod t { fn t() { assert_eq!(Some(1u8).unwrap(), dbg!(1)); } } }", 0),
            // proptest's functions, which don't parse as one.
            ("proptest! { #[test] fn t(a in 0..9u8, b in any::<u8>()) { Some(a).unwrap(); } }", 0),
            ("cfg_if! { if #[cfg(test)] { fn t() { Some(1u8).unwrap(); } } else { fn t() { Some(1u8).unwrap(); } } }", 1),
            ("id! { #[test] fn t() {} fn u() { Some(1u8).unwrap(); dbg!(1); } }", 2),
            // What isn't an item, as clippy has it when the macro makes a function of each.
            ("arrows! { #[test] a => { Some(1u8).unwrap(); dbg!(1); } b => { Some(1u8).unwrap(); } }", 1),
            ("entries! { #[test] a: Some(1u8).unwrap(), b: Some(1u8).unwrap() }", 1),
            ("entries! { #[test] a: V<u8, u8> = Some(1u8).unwrap(); b: u8 = Some(1u8).unwrap(); }", 1),
            ("prop! { #[test] fn t<A, B>(a in 0..3) { Some(a).unwrap(); } fn u() { Some(1u8).unwrap(); } }", 1),
        ] {
            assert_eq!(lint_source(src, &config).len(), want, "{src}");
        }
    }

    /// Clippy 0.1.100 reports each (2026-12-20), with macros that pass the tokens on.
    #[test]
    fn an_attribute_on_a_block_does_not_reach_the_next_statement_or_arm() {
        let allow = "#[allow(clippy::unwrap_used)]";
        for (body, want) in [
            (format!("cfg_if! {{ if #[cfg(unix)] {{ fn g() {{ {allow} if k {{ x.unwrap(); }}\n*b = c.unwrap(); }} }} else {{}} }}"), 3),
            (format!("id! {{ {allow} if k {{ x.unwrap(); }}\n*b = c.unwrap(); }}"), 3),
            (format!("id! {{ {allow} for _ in a {{}}\n-c.unwrap(); }}"), 3),
            (format!("id! {{ {allow} {{}}\n*b = vec![\nc.unwrap()]; }}"), 4),
            (format!("id!(match k {{ {allow} 0 => {{ x.unwrap() }}\n-1 => c.unwrap(), _ => 1 }});"), 3),
            (format!("id!(match k {{ {allow} 0 => {{ x.unwrap() }}\n..=1 => c.unwrap(), _ => 1 }});"), 3),
        ] {
            assert_eq!(found(Lint::UnwrapUsed, &body).iter().map(|f| f.0).collect::<Vec<_>>(), [want], "{body}");
        }
        // It still goes on where the arguments are the macro's own syntax, or parse as one expression: `Lint::gap` says so.
        for body in [format!("arms! {{ {allow} a => {{ 1 }}\n+ c.unwrap(), }}"), format!("id!({allow} for _ in a {{}}\n- c.unwrap());")] {
            assert_eq!(found(Lint::UnwrapUsed, &body), [], "{body}");
        }
    }

    #[test]
    fn a_constant_s_unwrap_counts_when_clippy_toml_says_so() {
        let mut config = Config::default();
        config.set(Lint::DeadCode, Level::Allow);
        config.set(Lint::UnwrapUsed, Level::Warn);
        let src = "const A: u8 = O.unwrap();\nid! { const B: u8 = O.unwrap(); }\nstatic C: [u8; O.unwrap()] = [O.unwrap()];\nid! { enum E { A = O.unwrap() } }\n";
        let lines = |config: &Config| lint_source(src, config).iter().map(|f| f.line).collect::<Vec<_>>();
        assert_eq!(lines(&config), [0; 0]);
        config.apply_clippy_toml("allow-unwrap-in-consts = true\n").expect("valid");
        assert_eq!(lines(&config), [0; 0]);
        config.apply_clippy_toml("allow-unwrap-in-consts = false\n").expect("valid");
        assert_eq!(lines(&config), [1, 2, 3, 3, 4]);
    }

    #[test]
    fn a_value_for_each_thread_is_no_constant() {
        assert_eq!(found(Lint::UnwrapUsed, "thread_local! { static A: u8 = O.unwrap(); static B: u8 = const { O.unwrap() }; }"), [(2, 32)]);
        assert_eq!(found(Lint::UnwrapUsed, "lazy_static! { static ref A: u8 = O.unwrap(); }"), [(2, 35)]);
        assert_eq!(found(Lint::UnwrapUsed, "id! { static A: u8 = O.unwrap(); }"), []);
    }

    #[test]
    fn a_call_many_groups_deep_is_found() {
        let body = |n: usize| format!("id!({}x.unwrap(){});", "(".repeat(n), ")".repeat(n));
        // clippy points at the outermost parentheses; past the depth of one parse, at a group between.
        assert_eq!(found(Lint::UnwrapUsed, &body(50)), [(2, 5)]);
        assert_eq!(found(Lint::UnwrapUsed, &body(350)).len(), 1);
    }

    #[test]
    fn a_name_that_is_no_call_of_the_method_is_not_found() {
        for body in
            ["id!(x.unwrap_or(0), x.unwrap, unwrap(), x.unwrap(1));", "stringify!(x.unwrap());", "macro_rules! m { () => { x.unwrap() } }"]
        {
            assert_eq!(found(Lint::UnwrapUsed, body), [], "{body}");
        }
    }

    #[test]
    fn only_std_s_macros_are_found_in_arguments() {
        assert_eq!(found(Lint::DbgMacro, "id!(dbg!(1), std::dbg!(1), my::dbg!(1), dbg);"), [(2, 5), (2, 14)]);
        assert_eq!(found(Lint::Todo, "id!({ todo!(); 1 });"), [(2, 7)]);
    }

    #[test]
    fn an_index_or_an_attribute_or_a_pattern_is_no_byte_array() {
        for body in
            ["id!(t[b'a']);", "id!(g(1)[b'a']);", "id!(match s { [b'a'] | [b'b'] => 1 });", "matches!(s, &[b'a']);", "id!(vec![b'a']);"]
        {
            assert_eq!(found(Lint::ByteCharSlices, body), [], "{body}");
        }
    }

    #[test]
    fn no_cut_of_a_file_makes_it_panic() {
        let src = "impl<'a> S<'a> { fn f(&self, x: Vec<Box<dyn for<'b> Fn(&'b u8)>>) -> <T as U>::V { id!(a::<B<u8>>(1)?.c[0].unwrap(), &[b'a']); self.y.unwrap() } }\n";
        for (end, _) in src.char_indices() {
            let _ = lint_source(&src[..end], &Config::default());
            let _ = lint_source(&src[end..], &Config::default());
        }
    }

    #[test]
    fn no_arguments_make_it_panic() {
        let mut config = Config::default();
        for &lint in Lint::ALL {
            config.set(lint, Level::Warn);
        }
        let tokens = [
            "(",
            ")",
            "[",
            "]",
            "{",
            "}",
            "x.unwrap()",
            "b'a'",
            ",",
            ";",
            "=>",
            "#[test]",
            "fn f",
            "static ref",
            "in",
            "dbg!(",
            "matches!(",
            "vec![",
            "macro_rules! m",
            "!",
            "::<",
            ">",
            "// é\n",
            "/*",
            "\"",
            "'",
            "if",
            "|",
            "#![allow(a)]",
        ];
        for name in ["id", "vec", "matches", "assert", "thread_local"] {
            for a in tokens {
                for b in tokens {
                    let _ = lint_source(&format!("{name}!({a} {b} x.unwrap() {a} [b'a', b'b'])"), &config);
                }
            }
        }
    }
}
