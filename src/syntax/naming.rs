//! `min_ident_chars` and `let_underscore_untyped` of clippy's `restriction` group: a name that is too short, and a value that nothing names nor gives a type.
//!
//! Ported from `min_ident_chars.rs` and `let_underscore.rs` of clippy's source at its `rust-1.100.0` tag, where both are late passes.
//!
//! - The names in an `impl` of a trait are the trait's. clippy looks at a parameter there whose name isn't the one that the trait gives it: this knows
//!   that of a trait of the same file and of some of std's ([`name_in_std`]).
//! - `let_underscore_untyped` leaves a value alone whose type can't be written, such as a closure's or that of an `impl Trait`: [`can_be_named`] says what this
//!   goes by.

use super::constructs::is_checked;
use super::options::ty::{Cx, Ty};
use super::scan::{Demand, wanted};
use super::scope::{self, Own};
use super::shadowing::is_binding;
use super::std_items::{Std, which};
use super::{Place, Sink, bare, resolve, segments};
use crate::source::{head_start, own_attrs};
use crate::work::counted;
use crate::{Config, Lint};
use ra_ap_syntax::ast::{self, AstNode, HasArgList, HasName};
use ra_ap_syntax::{NodeOrToken, SyntaxKind, SyntaxNode};
use std::borrow::Cow;

/// The lints of this module.
pub(super) const LINTS: &[Lint] = &[Lint::LetUnderscoreUntyped, Lint::MinIdentChars];

const ANY: Demand = Demand::of(LINTS);

/// The kinds of node that [`check`] is for.
pub(super) fn wants(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::LET_STMT || has_a_name(kind)
}

/// Is a node of `kind` one with a name that `min_ident_chars` looks at?
fn has_a_name(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::CONST
            | K::ENUM
            | K::EXTERN_CRATE
            | K::FN
            | K::IDENT_PAT
            | K::MACRO_DEF
            | K::MACRO_RULES
            | K::MODULE
            | K::RECORD_FIELD
            | K::STATIC
            | K::STRUCT
            | K::TRAIT
            | K::TYPE_ALIAS
            | K::UNION
            | K::USE_TREE
            | K::VARIANT
    )
}

/// Run the lints of this module on `node`.
pub(super) fn check(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !ANY.is_there() {
        return;
    }
    let sink: &mut Sink<'_> = &mut |lint, at: &SyntaxNode, start, message| {
        if is_checked(at, config, outside) {
            sink(lint, at, start, message);
        }
    };
    if node.kind() == SyntaxKind::LET_STMT {
        if wanted(Lint::LetUnderscoreUntyped) {
            untyped(node, outside, sink);
        }
    } else if has_a_name(node.kind()) && wanted(Lint::MinIdentChars) {
        short(node, config, outside, sink);
    }
}

/// Can the token, a `_`, have `let_underscore_untyped` find something in the arguments of a macro of std's? `solid` is the kind of the token before it that is no space.
pub(super) fn may_matter(kind: SyntaxKind, solid: SyntaxKind) -> bool {
    kind == SyntaxKind::UNDERSCORE && matches!(solid, SyntaxKind::LET_KW | SyntaxKind::L_PAREN) && wanted(Lint::LetUnderscoreUntyped)
}

/// Does the token bring in a pattern, which may bind a name: that of a closure, a `let`, a `for` or an arm of a `match`? `infix` says that a value ends before it.
pub(super) fn brings_a_pattern(kind: SyntaxKind, infix: bool) -> bool {
    matches!(kind, SyntaxKind::FAT_ARROW | SyntaxKind::FOR_KW | SyntaxKind::LET_KW) || (kind == SyntaxKind::PIPE && !infix)
}

/// Is `min_ident_chars` on, and `name` too short for it?
pub(super) fn is_short(name: &str, config: &Config) -> bool {
    wanted(Lint::MinIdentChars) && missing(name, config).is_some()
}

/// Is one of the lints of this module on?
pub(super) fn is_on() -> bool {
    ANY.is_there()
}

// --- min_ident_chars ---

/// How many characters `name` lacks, if it is too short.
fn missing(name: &str, config: &Config) -> Option<u64> {
    let threshold = config.items.min_ident_chars_threshold;
    let least = u64::try_from(name.len() / 4).ok()?;
    if threshold == 0 || least > threshold || name.starts_with('_') {
        return None;
    }
    // A raw name isn't the text that clippy compares it with, which it takes for a proc macro's work.
    if name.starts_with("r#") || config.items.allowed_idents_below_min_chars.iter().any(|allowed| allowed == name) {
        return None;
    }
    let count = u64::try_from(name.chars().count()).ok()?;
    threshold.checked_sub(count).map(|missing| missing + 1)
}

/// Has `node` a name that is too short, or what is in a `use` a new one? It reads the green tree, which allocates nothing: most names are long enough.
fn may_be_short(node: &SyntaxNode, config: &Config) -> bool {
    let green = node.green();
    let nodes = || green.children().filter_map(NodeOrToken::into_node);
    if matches!(node.kind(), SyntaxKind::EXTERN_CRATE | SyntaxKind::USE_TREE) {
        return node.kind() == SyntaxKind::EXTERN_CRATE || nodes().any(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::RENAME);
    }
    let name = nodes().find(|n| SyntaxKind::from(n.kind().0) == SyntaxKind::NAME);
    name.and_then(|n| n.children().find_map(NodeOrToken::into_token)).is_some_and(|token| missing(token.text(), config).is_some())
}

/// A name that is too short, of what `node` is.
fn short(node: &SyntaxNode, config: &Config, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    if !may_be_short(node, config) {
        return;
    }
    let name = match node.kind() {
        SyntaxKind::USE_TREE => ast::UseTree::cast(node.clone()).and_then(|t| t.rename()?.name()?.ident_token()),
        // `extern crate a as b` is left alone.
        SyntaxKind::EXTERN_CRATE => {
            ast::ExternCrate::cast(node.clone()).filter(|c| c.rename().is_none()).and_then(|c| c.name_ref()?.ident_token())
        }
        _ => ast::AnyHasName::cast(node.clone()).and_then(|n| n.name()?.ident_token()),
    };
    let Some(name) = name else { return };
    let Some(missing) = missing(name.text(), config) else { return };
    let looked_at = match node.kind() {
        SyntaxKind::IDENT_PAT => {
            ast::IdentPat::cast(node.clone()).is_some_and(|p| is_binding(&p, outside.map(Place::outermost)) && is_a_pattern(&p, config))
        }
        _ => is_an_item_of_its_own(node, config) && !(node.kind() == SyntaxKind::FN && is_for_the_linker(node)),
    };
    if !looked_at {
        return;
    }
    let message = if config.items.min_ident_chars_threshold == 1 {
        Cow::Borrowed("this identifier consists of only a single character")
    } else {
        Cow::Owned(format!("this identifier is {missing} character{} too short", if missing == 1 { "" } else { "s" }))
    };
    sink(Lint::MinIdentChars, node, name.text_range().start(), message);
}

/// Is the name of `node` its own: not one in an `extern` block, and not the trait's that an `impl` is of?
fn is_an_item_of_its_own(node: &SyntaxNode, config: &Config) -> bool {
    let Some(list) = node.parent() else { return true };
    match list.kind() {
        SyntaxKind::EXTERN_ITEM_LIST => false,
        SyntaxKind::ASSOC_ITEM_LIST => config.items.min_ident_chars_lint_trait_impl || trait_of(&list).is_none(),
        _ => true,
    }
}

/// The trait that the `impl` with the items `list` is of.
fn trait_of(list: &SyntaxNode) -> Option<ast::Type> {
    list.parent().and_then(ast::Impl::cast)?.trait_()
}

/// Does an attribute give the function a name for the linker, which others call it by?
fn is_for_the_linker(node: &SyntaxNode) -> bool {
    let names = |a: &str| ["no_mangle", "export_name", "linkage"].iter().any(|word| a.contains(word));
    own_attrs(node).any(|a| names(&a) && !a.contains("clippy::"))
}

/// Is the binding `pat` one that clippy looks at? A parameter of a function without a body is looked at in a trait alone, and one of an `impl` of a trait
/// where the trait has another name for it.
fn is_a_pattern(pat: &ast::IdentPat, config: &Config) -> bool {
    let Some(param) = pat.syntax().parent().and_then(ast::Param::cast) else { return true };
    let Some(list) = param.syntax().parent() else { return true };
    let Some(function) = list.parent().and_then(ast::Fn::cast) else {
        // A closure's; a type's names nothing.
        return list.parent().is_some_and(|p| p.kind() == SyntaxKind::CLOSURE_EXPR);
    };
    let Some(items) = function.syntax().parent() else { return true };
    if function.body().is_none() {
        return items.kind() == SyntaxKind::ASSOC_ITEM_LIST;
    }
    let Some(of) = trait_of(&items).filter(|_| items.kind() == SyntaxKind::ASSOC_ITEM_LIST) else { return true };
    config.items.min_ident_chars_lint_trait_impl || has_another_name(&of, &function, &param, pat).unwrap_or(false)
}

/// Does the trait `of` give the parameter `param` of its `function` another name than `pat`, or none? `None` where neither the file nor this has the trait.
fn has_another_name(of: &ast::Type, function: &ast::Fn, param: &ast::Param, pat: &ast::IdentPat) -> Option<bool> {
    let ast::Type::PathType(of) = of else { return None };
    let of = of.path()?;
    let name = function.name()?;
    let place = function.param_list()?.params().position(|p| p == *param)?;
    if let Some(of) = which(&resolve(&of)) {
        return Some(*name_in_std(of, bare(name.text()))?.get(place)? != bare(pat.name()?.text()));
    }
    let names = segments(&of)?;
    let [trait_name] = names.as_slice() else { return None };
    let Own::Item(item) = scope::own(trait_name, of.syntax()) else { return None };
    let declared = ast::Trait::cast(item)?.assoc_item_list()?.assoc_items().find_map(|item| match item {
        ast::AssocItem::Fn(f) if f.name().is_some_and(|n| bare(n.text()) == bare(name.text())) => Some(f),
        _ => None,
    })?;
    let there = declared.param_list()?.params().nth(place)?.pat();
    let Some(ast::Pat::IdentPat(there)) = there else { return Some(true) };
    Some(bare(there.name()?.text()) != bare(pat.name()?.text()))
}

/// The names of the parameters of `method` after `self`, as std's trait `of` has them.
fn name_in_std(of: Std, method: &str) -> Option<&'static [&'static str]> {
    use Std as S;
    Some(match (of, method) {
        (S::Debug | S::Display, "fmt") => &["f"],
        (S::From, "from") | (S::TryFrom, "try_from") => &["value"],
        (S::Future, "poll") => &["cx"],
        (S::Hash, "hash") => &["state"],
        (S::Ord, "cmp" | "max" | "min") | (S::PartialEq, "eq" | "ne") | (S::PartialOrd, "ge" | "gt" | "le" | "lt" | "partial_cmp") => {
            &["other"]
        }
        (
            S::Add
            | S::Sub
            | S::Mul
            | S::Div
            | S::Rem
            | S::BitAnd
            | S::BitOr
            | S::BitXor
            | S::Shl
            | S::Shr
            | S::AddAssign
            | S::SubAssign
            | S::MulAssign
            | S::DivAssign
            | S::RemAssign
            | S::BitAndAssign
            | S::BitOrAssign
            | S::BitXorAssign
            | S::ShlAssign
            | S::ShrAssign,
            _,
        ) => &["rhs"],
        _ => return None,
    })
}

// --- let_underscore_untyped ---

/// `let _ = a;`.
fn untyped(node: &SyntaxNode, outside: Option<&Place<'_>>, sink: &mut Sink<'_>) {
    let Some(stmt) = ast::LetStmt::cast(node.clone()).filter(|s| s.ty().is_none()) else { return };
    let mut pat = stmt.pat();
    while let Some(ast::Pat::ParenPat(p)) = pat {
        pat = p.pat();
    }
    if !matches!(pat, Some(ast::Pat::WildcardPat(_))) {
        return;
    }
    let Some(value) = stmt.initializer() else { return };
    if !is_taken_for_made(&value) && can_be_named(&value, &Cx::new(node, outside), MOST_LOCALS) {
        sink(Lint::LetUnderscoreUntyped, node, head_start(node), "non-binding `let` without a type annotation".into());
    }
}

/// The methods and functions that keep a closure or a function in the type of what they return when they are given one, and else nothing: `a.split('b')`.
const MAY_KEEP_A_CLOSURE: &[&str] = &[
    "chunk_by",
    "chunk_by_mut",
    "extract_if",
    "from_fn",
    "match_indices",
    "matches",
    "once_with",
    "repeat_with",
    "rmatch_indices",
    "rmatches",
    "rsplit",
    "rsplit_mut",
    "rsplit_terminator",
    "rsplitn",
    "rsplitn_mut",
    "split",
    "split_inclusive",
    "split_inclusive_mut",
    "split_mut",
    "split_terminator",
    "splitn",
    "splitn_mut",
    "successors",
];

/// How many locals are followed from one to the value of the next.
const MOST_LOCALS: u8 = 4;

/// The methods of an `Iterator` that keep the closure or the function they are given in the type of what they return. An `Option` has some of them, which keep nothing.
const KEEPS_ITS_CLOSURE: &[&str] = &["filter", "filter_map", "flat_map", "inspect", "map", "map_while", "scan", "skip_while", "take_while"];

/// The methods of an `Iterator` that keep the iterator they are called on in the type of what they return.
const KEEPS_ITS_RECEIVER: &[&str] = &[
    "by_ref",
    "chain",
    "clone",
    "cloned",
    "copied",
    "cycle",
    "enumerate",
    "flatten",
    "fuse",
    "into_iter",
    "iter",
    "peekable",
    "rev",
    "skip",
    "step_by",
    "take",
    "zip",
];

/// Does `value` start with a call of a macro that isn't std's, as `m!(a).b()` does? Or is it a range, or a `br##""##`? clippy compares the text of a value with
/// what it knows of it, for what a proc macro made, and takes those for such.
fn is_taken_for_made(value: &ast::Expr) -> bool {
    let first = match value {
        ast::Expr::RangeExpr(_) => return true,
        ast::Expr::Literal(l) => return l.token().text().starts_with("br##"),
        ast::Expr::ParenExpr(p) => return p.expr().is_some_and(|e| is_taken_for_made(&e)),
        ast::Expr::BinExpr(b) => b.lhs(),
        ast::Expr::CallExpr(c) => c.expr(),
        ast::Expr::CastExpr(c) => c.expr(),
        ast::Expr::FieldExpr(f) => f.expr(),
        ast::Expr::IndexExpr(i) => i.base(),
        ast::Expr::MethodCallExpr(m) => m.receiver(),
        _ => return false,
    };
    match first {
        Some(ast::Expr::MacroExpr(m)) => {
            let name = m.macro_call().and_then(|c| c.path()?.segment()?.name_ref());
            name.is_none_or(|n| !super::arguments::is_known(bare(n.text())))
        }
        Some(first) => is_taken_for_made(&first),
        None => true,
    }
}

/// Can the type of `value` be written, as far as this sees? It can't when a closure, a function, an `async` block or an `impl Trait` is in it. Those are looked for in
/// what is written, in the file's own functions and where a local comes from. A macro's value is left alone: clippy takes that of another crate's for one that a
/// proc macro made.
fn can_be_named(value: &ast::Expr, cx: &Cx<'_>, depth: u8) -> bool {
    match value {
        ast::Expr::ParenExpr(p) => p.expr().is_some_and(|e| can_be_named(&e, cx, depth)),
        ast::Expr::ClosureExpr(_) | ast::Expr::MacroExpr(_) => false,
        ast::Expr::BlockExpr(b) => {
            !matches!(b.modifier(), Some(ast::BlockModifier::Async(_) | ast::BlockModifier::AsyncGen(_) | ast::BlockModifier::Gen(_)))
                && b.stmt_list().and_then(|l| l.tail_expr()).is_none_or(|e| can_be_named(&e, cx, depth))
        }
        // What a macro in it gives has a type of its own.
        ast::Expr::RefExpr(r) => r.expr().is_some_and(|e| matches!(e, ast::Expr::MacroExpr(_)) || can_be_named(&e, cx, depth)),
        ast::Expr::RecordExpr(r) => {
            let fields = r.record_expr_field_list().into_iter().flat_map(|l| l.fields());
            fields.filter_map(|f| f.expr()).all(|e| !matches!(e, ast::Expr::ClosureExpr(_)))
        }
        ast::Expr::TupleExpr(t) => t.fields().all(|e| can_be_named(&e, cx, depth)),
        ast::Expr::ArrayExpr(a) => a.exprs().all(|e| can_be_named(&e, cx, depth)),
        ast::Expr::PathExpr(p) => path_can_be_named(p, cx, depth),
        ast::Expr::CallExpr(c) => {
            let callee = match c.expr() {
                Some(ast::Expr::PathExpr(p)) => p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()),
                // What a value that is called returns, the value says.
                _ => return true,
            };
            let Some(name) = callee.map(|n| bare(n.text()).to_string()) else { return true };
            if MAY_KEEP_A_CLOSURE.contains(&name.as_str()) {
                return false;
            }
            // `Some(|| 1)`, and `Box::new(async {})`.
            !returns_no_name(&name, cx) && c.arg_list().is_none_or(|l| l.args().all(|a| keeps_no_closure(&a, &name)))
        }
        ast::Expr::MethodCallExpr(m) => {
            let Some(name) = m.name_ref().map(|n| bare(n.text()).to_string()) else { return true };
            if returns_no_name(&name, cx) {
                return false;
            }
            if MAY_KEEP_A_CLOSURE.contains(&name.as_str()) {
                let of_a_function = |a: ast::Expr| matches!(a, ast::Expr::ClosureExpr(_) | ast::Expr::PathExpr(_));
                return !m.arg_list().is_some_and(|l| l.args().any(of_a_function));
            }
            let Some(receiver) = m.receiver() else { return true };
            if KEEPS_ITS_CLOSURE.contains(&name.as_str()) {
                return matches!(cx.expr(&receiver).peeled(), Ty::Option(_) | Ty::Result(_) | Ty::Sure(_));
            }
            !KEEPS_ITS_RECEIVER.contains(&name.as_str()) || can_be_named(&receiver, cx, depth)
        }
        _ => true,
    }
}

/// May `argument` of a call of `name` be in the type of what that returns? One of a variant or a constructor is.
fn keeps_no_closure(argument: &ast::Expr, name: &str) -> bool {
    let keeps = name == "new" || name.starts_with(char::is_uppercase);
    !keeps
        || !match argument {
            ast::Expr::ClosureExpr(_) => true,
            ast::Expr::BlockExpr(b) => matches!(b.modifier(), Some(ast::BlockModifier::Async(_))),
            _ => false,
        }
}

/// Has the file a function `name` that is `async` or returns an `impl Trait`?
fn returns_no_name(name: &str, cx: &Cx<'_>) -> bool {
    let mut functions = counted(cx.facts.defs.get(name).into_iter().flatten()).filter_map(|n| ast::Fn::cast(n.clone()));
    functions.any(|f| f.async_token().is_some() || f.ret_type().and_then(|r| r.ty()).is_some_and(|t| has_an_impl(&t)))
}

/// How many statements before a use a local's `let` is looked for.
const MOST_STATEMENTS: usize = 256;

/// A local's type can be written unless its value's can't, and that of a function never can.
fn path_can_be_named(p: &ast::PathExpr, cx: &Cx<'_>, depth: u8) -> bool {
    let Some(name) = p.path().and_then(|p| p.segment()).and_then(|s| s.name_ref()).map(|n| bare(n.text()).to_string()) else {
        // `self`.
        return true;
    };
    if !cx.is_local(p) {
        // A constant or a static, by its item or how it is written: else a function, a variant or a constructor.
        return match cx.facts.defs.get(&name) {
            Some(items) => items.iter().all(|n| matches!(n.kind(), SyntaxKind::CONST | SyntaxKind::STATIC)),
            None => name == "None" || (name.len() > 1 && !name.contains(char::is_lowercase)),
        };
    }
    let is_it = |pat: Option<ast::Pat>| matches!(pat, Some(ast::Pat::IdentPat(p)) if p.name().is_some_and(|n| bare(n.text()) == name));
    for around in p.syntax().ancestors() {
        // The statements before the one that has the path.
        let before = std::iter::successors(around.prev_sibling(), SyntaxNode::prev_sibling);
        let is_statement = around.parent().is_some_and(|l| l.kind() == SyntaxKind::STMT_LIST);
        for stmt in counted(before.take(if is_statement { MOST_STATEMENTS } else { 0 })).filter_map(ast::LetStmt::cast) {
            if is_it(stmt.pat()) {
                return stmt.ty().is_some() || stmt.initializer().is_none_or(|e| depth > 0 && can_be_named(&e, cx, depth - 1));
            }
        }
        let params = match around.kind() {
            SyntaxKind::FN => ast::Fn::cast(around).and_then(|f| f.param_list()),
            SyntaxKind::CLOSURE_EXPR => ast::ClosureExpr::cast(around).and_then(|c| c.param_list()),
            _ => continue,
        };
        if let Some(param) = params.into_iter().flat_map(|l| l.params()).find(|p| is_it(p.pat())) {
            return param.ty().is_none_or(|ty| !has_an_impl(&ty));
        }
    }
    true
}

fn has_an_impl(ty: &ast::Type) -> bool {
    super::any_token(ty.syntax(), |kind, _| kind == SyntaxKind::IMPL_KW as u16)
}

/// What the lints of this module get wrong, which [`Lint::gap`] says.
pub(crate) fn gap(lint: Lint) -> &'static str {
    match lint {
        Lint::MinIdentChars => {
            "a name that a macro writes or that is in the arguments of one that isn't std's; a parameter in an `impl` of a trait of another file (but for std's operators, `Debug` and the like), whose names \
             there nagz doesn't know, unless `min-ident-chars-lint-trait-impl` is on; a binding with a capital letter and no `mut`, `ref` or `@`, which is \
             taken for a constant, and a constant of another file with a small one, which is taken for a binding"
        }
        _ => {
            "a value whose type only its function's file shows: one of an `async fn` or with an `impl Trait` in what it returns is reported unless the file has the \
             function; a macro's value, which is left alone (clippy looks at that of a macro of the crate's own); a value that starts with a call of a macro that isn't std's, which clippy leaves alone when the macro gives its argument back, is left alone; a method such as `map` on a value that isn't \
             seen to be an `Option` or a `Result`, which is left alone, as it may be an iterator's; a local that a pattern or a macro binds, whose type may be a \
             closure's; a statement that a macro that nagz can't expand writes or gets, one that a `macro_rules!` and its call write together (`let _ = $e;`), and one that any macro \
             writes or gets and that has a name that the file declares or imports from another crate than std (`let _ = g();`)"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{found, places, places_with};
    use crate::{Config, Lint};

    // The answers in these tests are clippy 1.100.1's (2026-12-26).

    fn short(text: &str) -> Vec<(u32, u32)> {
        places(Lint::MinIdentChars, text)
    }

    /// The places in `text` with the options `options` of a `clippy.toml`.
    fn short_with(options: &str, text: &str) -> Vec<(u32, u32)> {
        let mut config = Config::default();
        config.apply_clippy_toml(options).expect("a valid file");
        places_with(Lint::MinIdentChars, text, config)
    }

    /// The weekly run's, on the way to #275: only the file of the module turns the lint on, for the `mod` too.
    #[test]
    fn a_module_s_file_turns_the_lint_on_for_its_mod() {
        let of = |lib: &str, b: &str| crate::crate_lints::tests::found(&[("src/lib.rs", lib), ("src/b.rs", b)], Lint::MinIdentChars);
        let on = "#![warn(clippy::min_ident_chars)]\nmod c {}";
        assert_eq!(of("mod a {}\nmod b;", on), ["src/b.rs:2", "src/lib.rs:2"]);
        assert_eq!(of("#[path = \"b.rs\"]\nmod d;", "#![deny(clippy::restriction)]"), ["src/lib.rs:2"]);
        assert_eq!(of("mod b;", ""), Vec::<String>::new());
    }

    #[test]
    fn a_name_of_one_character_is_too_short() {
        let text = "struct A { a: u8, i: u8, ab: u8 }\nenum B { C, D(u8), j }\nunion U { b: u8 }\nconst E: u8 = 1; static F: u8 = 1; const _: u8 = 1;\ntype G<T> = T;\nmacro_rules! m { () => {} }\nmod h {} mod k;\nfn o<T, const N: u8, 'a>() {}\nuse a::b as c; use a::{d, e as f, g as _}; extern crate p as q;\n";
        let expected = [
            (1, 8),
            (1, 12),
            (2, 6),
            (2, 10),
            (2, 13),
            (3, 7),
            (3, 11),
            (4, 7),
            (4, 25),
            (5, 6),
            (6, 14),
            (7, 5),
            (7, 14),
            (8, 4),
            (9, 13),
            (9, 32),
        ];
        assert_eq!(short(text), expected);
        assert_eq!(found(Lint::MinIdentChars, "fn a() {}"), [(1, 4, "this identifier consists of only a single character".to_string())]);
    }

    #[test]
    fn a_binding_is_too_short_wherever_it_is() {
        let text = "fn f1(a: u8, (b, _c): (u8, u8), mut d: u8) {\nlet (e, x) = 1; let r#f = 1; let é = 1;\nif let Some(g) = h {} for k in l {}\nlet S { m, o: p } = q; let r = |s: u8, (t, _)| s;\nassert!(u.iter().all(|v| v)); matches!(u, c if c > 1);\n}";
        let expected =
            [(1, 7), (1, 15), (1, 37), (2, 6), (2, 34), (3, 13), (3, 27), (4, 9), (4, 15), (4, 28), (4, 33), (4, 41), (5, 23), (5, 43)];
        assert_eq!(short(text), expected);
        // A constant's name isn't the pattern's.
        assert_eq!(short("const ab: u8 = 1; fn f1() { match 1 { S => {} ab => {} } }"), []);
    }

    #[test]
    fn a_name_that_others_give_is_left_alone() {
        assert_eq!(short("extern \"C\" { fn a(b: u8); static c: u8; } type Fp = fn(a: u8);"), []);
        assert_eq!(short("#[no_mangle] fn a() {} #[unsafe(export_name = \"b\")] fn b() {} #[inline] fn c() {}"), [(1, 76)]);
        assert_eq!(
            short("trait Tr { const A: u8; type B; fn c(&self, d: u8); fn ee(f: u8) {} }"),
            [(1, 18), (1, 30), (1, 36), (1, 45), (1, 59)]
        );
        assert_eq!(short("impl S1 { const A: u8 = 1; fn c(&self, d: u8) {} }"), [(1, 17), (1, 31), (1, 40)]);
        assert_eq!(
            short("impl Other for S1 { const A: u8 = 1; type B = u8; fn c(&self, d: u8, (e, f): u8) { let g = 1; } }"),
            [(1, 71), (1, 74), (1, 88)]
        );
        // std's, which this knows: `other` and `f`.
        assert_eq!(short("impl PartialEq for S1 { fn eq(&self, o: &S1) -> bool { true } }"), [(1, 38)]);
        let fmt = |name: &str| format!("impl std::fmt::Debug for S1 {{ fn fmt(&self, {name}: &mut F2) {{}} }}");
        assert_eq!((short(&fmt("f")), short(&fmt("g"))), (vec![], vec![(1, 45)]));
        let own = "trait Tr { fn ff(self, aa: u8, b: u8, _: u8); } ";
        assert_eq!(short(&format!("{own} impl Tr for S1 {{ fn ff(self, a: u8, b: u8, c: u8) {{}} }}")), [(1, 32), (1, 79), (1, 93)]);
    }

    #[test]
    fn the_options_say_what_is_too_short() {
        assert_eq!(short_with("min-ident-chars-threshold = 0", "fn a() {}"), []);
        assert_eq!(short_with("allowed-idents-below-min-chars = [\"a\"]", "fn a(b: u8, x: u8) {}"), [(1, 6), (1, 13)]);
        assert_eq!(short_with("allowed-idents-below-min-chars = [\"..\", \"a\"]", "fn a(b: u8, x: u8) {}"), [(1, 6)]);
        assert_eq!(short_with("min-ident-chars-lint-trait-impl = true", "impl Other for S1 { fn c(&self, d: u8) {} }"), [(1, 24), (1, 33)]);
        let mut config = Config::default();
        config.set(Lint::DeadCode, crate::Level::Allow);
        config.apply_clippy_toml("min-ident-chars-threshold = 3").expect("a valid file");
        config.set(Lint::MinIdentChars, crate::Level::Warn);
        let said: Vec<_> = crate::lint_source("fn a() {} fn abc() {} fn abcd() {}", &config).into_iter().map(|f| f.message).collect();
        assert_eq!(said, ["this identifier is 3 characters too short", "this identifier is 1 character too short"]);
    }

    #[test]
    fn a_value_without_a_name_or_a_type_is_found() {
        let of = |text: &str| {
            places(Lint::LetUnderscoreUntyped, &format!("async fn later() {{}} fn hidden() -> impl T {{}} fn shown() -> u8 {{}}\nfn f(p: u8, q: impl T) {{ let c = || 1; let d = shown(); {text} }}")).len()
        };
        for value in [
            "shown()",
            "Some(1)",
            "(p)",
            "&p",
            "d",
            "g(|| 1)",
            "later().await",
            "a.b()",
            "Some(1).map(|a| a)",
            "a.map(|a| a).collect::<B>()",
            "1 + 1",
            "[1, 2]",
            "return",
            "{ 1 }",
            "X::Y_Z",
            "async { 1 }.await",
            "None::<u8>",
        ] {
            assert_eq!(of(&format!("let _ = {value};")), 1, "{value}");
        }
        for value in [
            "|| 1",
            "async { 1 }",
            "later()",
            "hidden()",
            "q",
            "&q",
            "c",
            "shown",
            "Some::<u8>",
            "a.iter().map(|a| a)",
            "a.iter().map(|a| a).rev()",
            "(1, || 1)",
            "vec![1]",
            "m!()",
            "Some(|| 1)",
            "{ || 1 }",
        ] {
            assert_eq!(of(&format!("let _ = {value};")), 0, "{value}");
        }
        assert_eq!(of("let _: u8 = 1; let _a = 1; _ = 1; let (_, _) = 1; let _;"), 0);
        assert_eq!(
            of("let (_) = 1; let _ = 1 else { return }; assert!({ let _ = 1; true }); #[allow(clippy::let_underscore_untyped)] let _ = 1;"),
            3
        );
    }
}
